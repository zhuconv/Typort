use std::collections::HashMap;

use parking_lot::Mutex;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

use crate::window_size;

/// The file an editor window shows. Opening the same file on the same server
/// again goes to its window instead of a new one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileKey {
    pub server: String,
    pub path: String,
    pub readonly: bool,
}

/// An editor window showing a given file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenWindow {
    pub label: String,
    pub session_id: String,
    /// The page has edits the server doesn't have (`set_document_edited`).
    pub edited: bool,
}

struct Entry {
    session_id: String,
    file: FileKey,
    edited: bool,
}

/// Editor windows by label. Kept apart from the session registry, because
/// a window stays open, showing "Disconnected", after its agent has gone.
#[derive(Default)]
pub struct EditorWindows(Mutex<HashMap<String, Entry>>);

impl EditorWindows {
    fn add(&self, label: &str, session_id: &str, file: FileKey) {
        let entry = Entry {
            session_id: session_id.to_string(),
            file,
            edited: false,
        };
        self.0.lock().insert(label.to_string(), entry);
    }

    fn remove(&self, label: &str) {
        self.0.lock().remove(label);
    }

    pub fn set_edited(&self, label: &str, edited: bool) {
        if let Some(entry) = self.0.lock().get_mut(label) {
            entry.edited = edited;
        }
    }

    /// The windows showing `file`; more than one only when an earlier one
    /// was kept for its unsaved edits.
    pub fn showing(&self, file: &FileKey) -> Vec<OpenWindow> {
        self.0
            .lock()
            .iter()
            .filter(|(_, entry)| entry.file == *file)
            .map(|(label, entry)| OpenWindow {
                label: label.clone(),
                session_id: entry.session_id.clone(),
                edited: entry.edited,
            })
            .collect()
    }
}

/// Brings an editor window to the front.
pub fn show(window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    crate::activate_app_macos();
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
}

/// Opens the window for a new session. `replace` names a window for the same
/// file whose agent has gone: the new window takes its place and size, and
/// that one closes.
pub fn ensure_session_window(
    app: &AppHandle,
    session_id: &str,
    file: FileKey,
    replace: Option<&str>,
) -> Result<(), tauri::Error> {
    let label = session_window_label(session_id);

    if let Some(existing) = app.get_webview_window(&label) {
        show(&existing);
        return Ok(());
    }

    let frame = replace
        .and_then(|old| app.get_webview_window(old))
        .and_then(|old| {
            let scale = old.scale_factor().ok()?;
            let position = old.outer_position().ok()?.to_logical::<f64>(scale);
            let size = old.inner_size().ok()?.to_logical::<f64>(scale);
            let _ = old.destroy();
            Some((position, size))
        });
    let size = match frame {
        Some((_, size)) => size,
        None => window_size::initial(&app.state::<crate::AppState>().config.config_dir),
    };

    let url_path = format!("index.html#/session/{}", urlencoding(session_id));
    // The page sets the real title ("README.md — server") once it loads; it
    // names the window in the Window menu and Mission Control.
    let mut builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::App(url_path.into()))
        .title("Typort")
        .inner_size(size.width, size.height)
        .min_inner_size(window_size::MIN.width, window_size::MIN.height)
        .resizable(true)
        // Shown below, once it has been fitted to the screen, so a remembered
        // size that's too big for this screen never flashes on it.
        .visible(false);
    if let Some((position, _)) = frame {
        builder = builder.position(position.x, position.y);
    }
    // The page draws its own title bar under the traffic lights (TitleBar.tsx),
    // so the native one is transparent and untitled. The lights keep their
    // system position; the page sizes its bar around them instead
    // (chrome::title_bar_height), since a custom `traffic_light_position`
    // is undone, or put at the top edge, whenever the window redraws.
    #[cfg(target_os = "macos")]
    {
        builder = builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true);
    }
    let window = builder.build()?;
    window_size::fit_to_monitor(&window);
    app.state::<EditorWindows>().add(&label, session_id, file);
    // With Hide Title Bar on, the page hides the traffic lights once it
    // loads; hiding them now keeps them from flashing as the window opens.
    if app.state::<crate::prefs::PrefsStore>().get().hide_title_bar {
        crate::chrome::set_traffic_lights_visible(&window, false);
    }

    // First session window opening flips the app from menu-bar/accessory mode
    // (no Dock icon) to a regular Dock-visible app. Cleanup in
    // commands::close_session_internal flips it back when the last session
    // closes. We do this BEFORE activating + focusing so the Dock icon is
    // already in place by the time the user looks.
    //
    // The flip also resets the dock icon to the Info.plist default (which
    // in dev mode is the generic exec icon — there's no .app bundle yet),
    // so we re-apply our bundled icon right after.
    #[cfg(target_os = "macos")]
    {
        let state: tauri::State<crate::AppState> = app.state();
        let session_count = state.registry.lock().len();
        if session_count == 1 {
            let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
            crate::reapply_macos_dock_icon();
        }
        crate::activate_app_macos();
    }

    // Pop the new editor window in front of whatever app currently has focus.
    // Without this the window opens behind the terminal that ran
    // `typort open`, because trigger came via WebSocket and macOS doesn't
    // auto-activate Typort.
    let _ = window.show();
    let _ = window.set_focus();

    // When the user closes this window via the OS (red close button), we still
    // need to tell the remote agent to exit. Without this, the agent's
    // `typort open` process keeps running and holds the file watcher.
    let app_for_close = app.clone();
    let session_id_for_close = session_id.to_string();
    let window_for_events = window.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::Resized(size) => window_size::record(&window_for_events, *size),
        WindowEvent::Destroyed => {
            app_for_close
                .state::<EditorWindows>()
                .remove(window_for_events.label());
            let app = app_for_close.clone();
            let sid = session_id_for_close.clone();
            tauri::async_runtime::spawn(async move {
                let state: tauri::State<crate::AppState> = app.state();
                crate::commands::close_session_internal(&app, state.registry.clone(), &sid).await;
            });
        }
        _ => {}
    });

    Ok(())
}

pub fn session_window_label(session_id: &str) -> String {
    // Tauri labels must be alphanumeric / `_-/`. UUIDs are fine; sanitize anyway.
    let safe: String = session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("session-{safe}")
}

fn urlencoding(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => c.to_string(),
            _ => format!("%{:02X}", c as u32),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, readonly: bool) -> FileKey {
        FileKey {
            server: "a5k".into(),
            path: path.into(),
            readonly,
        }
    }

    #[test]
    fn finds_windows_by_file() {
        let windows = EditorWindows::default();
        windows.add("session-1", "1", file("/notes.md", false));
        windows.add("session-2", "2", file("/other.md", false));
        windows.add("session-3", "3", file("/notes.md", true));

        let found = windows.showing(&file("/notes.md", false));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].label, "session-1");
        assert_eq!(found[0].session_id, "1");
        assert!(!found[0].edited);
        assert!(windows
            .showing(&FileKey {
                server: "2a5k".into(),
                ..file("/notes.md", false)
            })
            .is_empty());
    }

    #[test]
    fn tracks_unsaved_edits_until_the_window_goes() {
        let windows = EditorWindows::default();
        windows.add("session-1", "1", file("/notes.md", false));
        windows.set_edited("session-1", true);
        assert!(windows.showing(&file("/notes.md", false))[0].edited);
        windows.set_edited("session-1", false);
        assert!(!windows.showing(&file("/notes.md", false))[0].edited);
        windows.remove("session-1");
        assert!(windows.showing(&file("/notes.md", false)).is_empty());
        // A window that never registered (the main window) is ignored.
        windows.set_edited("main", true);
        assert!(windows.0.lock().is_empty());
    }
}
