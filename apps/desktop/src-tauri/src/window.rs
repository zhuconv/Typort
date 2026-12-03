use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

use crate::window_size;

pub fn ensure_session_window(
    app: &AppHandle,
    session_id: &str,
) -> Result<(), tauri::Error> {
    let label = session_window_label(session_id);

    if let Some(existing) = app.get_webview_window(&label) {
        #[cfg(target_os = "macos")]
        crate::activate_app_macos();
        let _ = existing.unminimize();
        let _ = existing.show();
        let _ = existing.set_focus();
        return Ok(());
    }

    let url_path = format!("index.html#/session/{}", urlencoding(session_id));
    let size = window_size::initial(&app.state::<crate::AppState>().config.config_dir);
    // The page sets the real title ("README.md — server") once it loads; it
    // names the window in the Window menu and Mission Control.
    #[allow(unused_mut)]
    let mut builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::App(url_path.into()))
        .title("Typort")
        .inner_size(size.width, size.height)
        .min_inner_size(window_size::MIN.width, window_size::MIN.height)
        .resizable(true)
        // Shown below, once it has been fitted to the screen, so a remembered
        // size that's too big for this screen never flashes on it.
        .visible(false);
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
