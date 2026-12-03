//! New editor windows open at the size the last editor window had.
//!
//! Every resize of an editor window is written (once resizing pauses) to
//! `window-state.json` in the app config dir, and `ensure_session_window`
//! builds new editor windows at that size. Only the size is kept, not the
//! position: several editor windows are often open at once, and one shared
//! position would stack them exactly on top of each other.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{LogicalSize, Manager, PhysicalSize, WebviewWindow};

use crate::AppState;

/// Editor window size until the user resizes one.
pub const DEFAULT: LogicalSize<f64> = LogicalSize {
    width: 1000.0,
    height: 720.0,
};
/// Smallest size an editor window can be resized to.
pub const MIN: LogicalSize<f64> = LogicalSize {
    width: 540.0,
    height: 360.0,
};

const FILE_NAME: &str = "window-state.json";

/// How long resizing must pause before the size is written. A drag-resize
/// fires a resize event every frame; this writes once, at the end.
const SAVE_DELAY: Duration = Duration::from_millis(500);

/// Counts resizes, so a delayed write can tell whether a newer one came in.
static RESIZES: AtomicU64 = AtomicU64::new(0);

/// Contents of `window-state.json`.
#[derive(Debug, Serialize, Deserialize)]
struct WindowState {
    editor: Option<Size>,
}

/// In logical points, so the size holds across Retina and non-Retina displays.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Size {
    width: u32,
    height: u32,
}

impl Size {
    /// False for sizes no editor window can have: below the minimum, as a
    /// minimized window or a hand-edited file may report.
    fn is_usable(self) -> bool {
        f64::from(self.width) >= MIN.width && f64::from(self.height) >= MIN.height
    }
}

/// Size for a new editor window: the last recorded one, else `DEFAULT`.
pub fn initial(config_dir: &Path) -> LogicalSize<f64> {
    load(&config_dir.join(FILE_NAME))
        .map(|s| LogicalSize::new(f64::from(s.width), f64::from(s.height)))
        .unwrap_or(DEFAULT)
}

/// Record an editor window's new size for the next editor window. Call on
/// every `WindowEvent::Resized`; the file is written once resizing pauses.
pub fn record(window: &WebviewWindow, size: PhysicalSize<u32>) {
    // Fullscreen is a mode, not a size the user picked: leaving it restores
    // the windowed size, which is what should be remembered.
    if window.is_fullscreen().unwrap_or(false) || window.is_minimized().unwrap_or(false) {
        return;
    }
    let Ok(scale) = window.scale_factor() else {
        return;
    };
    let logical = size.to_logical::<f64>(scale);
    let size = Size {
        width: logical.width.round() as u32,
        height: logical.height.round() as u32,
    };
    if !size.is_usable() {
        return;
    }

    let path = window.state::<AppState>().config.config_dir.join(FILE_NAME);
    let resize = RESIZES.fetch_add(1, Ordering::Relaxed) + 1;
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(SAVE_DELAY).await;
        if RESIZES.load(Ordering::Relaxed) != resize {
            return; // a later resize will write
        }
        if let Err(e) = save(&path, size) {
            log::warn!(
                "could not save editor window size to {}: {e}",
                path.display()
            );
        }
    });
}

/// Shrink a just-built window that doesn't fit the screen it opened on: the
/// remembered size may come from a bigger display. macOS clamps a new
/// window's height to the screen but not its width, so an over-wide window
/// would open with its close button off-screen. Like any resize, the fitted
/// size becomes the remembered one.
pub fn fit_to_monitor(window: &WebviewWindow) {
    let Ok(Some(monitor)) = window.current_monitor() else {
        return;
    };
    let (Ok(outer), Ok(inner)) = (window.outer_size(), window.inner_size()) else {
        return;
    };
    let area = monitor.work_area().size;
    if outer.width <= area.width && outer.height <= area.height {
        return;
    }
    // Decorations outside the inner size; zero on macOS, where the title bar
    // is part of it.
    let frame_width = outer.width.saturating_sub(inner.width);
    let frame_height = outer.height.saturating_sub(inner.height);
    let fitted = PhysicalSize::new(
        inner.width.min(area.width.saturating_sub(frame_width)),
        inner.height.min(area.height.saturating_sub(frame_height)),
    );
    let _ = window.set_size(fitted);
    let _ = window.center();
}

/// The recorded editor size, or `None` if missing, unreadable or unusable.
fn load(path: &Path) -> Option<Size> {
    let bytes = std::fs::read(path).ok()?;
    let state: WindowState = serde_json::from_slice(&bytes).ok()?;
    state.editor.filter(|s| s.is_usable())
}

fn save(path: &Path, size: Size) -> io::Result<()> {
    crate::config::write_json_atomic(path, &WindowState { editor: Some(size) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("typort-window-size-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn default_size_when_nothing_recorded() {
        let dir = temp_dir("missing");
        assert_eq!(initial(&dir), DEFAULT);
    }

    #[test]
    fn saved_size_is_used_for_the_next_window() {
        let dir = temp_dir("roundtrip");
        save(
            &dir.join(FILE_NAME),
            Size {
                width: 1280,
                height: 860,
            },
        )
        .unwrap();
        assert_eq!(initial(&dir), LogicalSize::new(1280.0, 860.0));
        assert!(!dir.join("window-state.json.tmp").exists());
    }

    #[test]
    fn unreadable_or_too_small_sizes_fall_back_to_default() {
        let dir = temp_dir("bad");
        let path = dir.join(FILE_NAME);
        for contents in [
            "not json",
            r#"{"editor":{"width":0,"height":0}}"#,
            r#"{"editor":{"width":1280,"height":100}}"#,
            r#"{"editor":{"width":-5,"height":800}}"#,
            r#"{}"#,
        ] {
            std::fs::write(&path, contents).unwrap();
            assert_eq!(initial(&dir), DEFAULT, "contents: {contents}");
        }
    }

    #[test]
    fn minimum_size_is_usable() {
        let min = Size {
            width: MIN.width as u32,
            height: MIN.height as u32,
        };
        assert!(min.is_usable());
        assert!(!Size {
            width: min.width - 1,
            height: min.height
        }
        .is_usable());
    }
}
