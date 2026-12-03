//! Native macOS pieces of an editor window that Tauri doesn't expose: the
//! window's own light or dark appearance, where the traffic lights sit and
//! hiding them (for the hidden title bar), the "edited" dot in the close
//! button, and writing to the pasteboard. No-ops on other platforms.

use serde::Deserialize;
use tauri::{AppHandle, WebviewWindow};

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    Light,
    Dark,
}

/// Makes one window light or dark, or (`None`) follow the system. The page
/// sees it as `prefers-color-scheme`. Tauri's `set_theme` can't do this: on
/// macOS it changes every window of the app.
pub fn set_appearance(window: &WebviewWindow, appearance: Option<Appearance>) {
    #[cfg(target_os = "macos")]
    with_ns_window(window, move |ns_window| {
        use objc2_app_kit::{
            NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
        };
        let appearance = appearance.and_then(|appearance| {
            // SAFETY: AppKit's constants, valid for the life of the process.
            let name = unsafe {
                match appearance {
                    Appearance::Light => NSAppearanceNameAqua,
                    Appearance::Dark => NSAppearanceNameDarkAqua,
                }
            };
            NSAppearance::appearanceNamed(name)
        });
        ns_window.setAppearance(appearance.as_deref());
    });
    #[cfg(not(target_os = "macos"))]
    let _ = (window, appearance);
}

/// The page's title bar height when the system's can't be measured.
const DEFAULT_TITLE_BAR_HEIGHT: f64 = 32.0;

/// How tall the page's title bar must be to center the traffic lights: the
/// height of the system's own title bar, 32 pt on macOS 26 and 28 pt before.
/// The lights stay where macOS puts them, since it moves them back on its
/// own layout passes. Measured on the main thread, where sync commands run;
/// anywhere else this gives the default.
pub fn title_bar_height(window: &WebviewWindow) -> f64 {
    #[cfg(target_os = "macos")]
    if objc2::MainThreadMarker::new().is_some() {
        if let Some(height) = measure_title_bar(window) {
            return height;
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = window;
    DEFAULT_TITLE_BAR_HEIGHT
}

#[cfg(target_os = "macos")]
fn measure_title_bar(window: &WebviewWindow) -> Option<f64> {
    let ptr = window.ns_window().ok()?;
    // SAFETY: as in `with_ns_window`; the caller checked for the main thread.
    let ns_window = unsafe { objc2::rc::Retained::retain(ptr.cast::<objc2_app_kit::NSWindow>()) }?;
    let close = ns_window.standardWindowButton(objc2_app_kit::NSWindowButton::CloseButton)?;
    // In window coordinates, which start at the bottom-left corner.
    let button = close.convertRect_toView(close.bounds(), None);
    let top = ns_window.frame().size.height - (button.origin.y + button.size.height);
    let height = 2.0 * top + button.size.height;
    (24.0..=60.0).contains(&height).then_some(height)
}

/// Shows or hides the close, minimize and zoom buttons.
pub fn set_traffic_lights_visible(window: &WebviewWindow, visible: bool) {
    #[cfg(target_os = "macos")]
    with_ns_window(window, move |ns_window| {
        use objc2_app_kit::NSWindowButton;
        for kind in [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ] {
            if let Some(button) = ns_window.standardWindowButton(kind) {
                button.setHidden(!visible);
            }
        }
    });
    #[cfg(not(target_os = "macos"))]
    let _ = (window, visible);
}

/// Puts the dot macOS uses for unsaved documents in the close button.
pub fn set_document_edited(window: &WebviewWindow, edited: bool) {
    #[cfg(target_os = "macos")]
    with_ns_window(window, move |ns_window| ns_window.setDocumentEdited(edited));
    #[cfg(not(target_os = "macos"))]
    let _ = (window, edited);
}

/// Puts `text` on the clipboard. Natively, because WebKit only lets a page
/// write to it from a click, and menu commands don't count as one.
pub fn copy_text(app: &AppHandle, text: String) {
    #[cfg(target_os = "macos")]
    let _ = app.run_on_main_thread(move || {
        use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
        use objc2_foundation::NSString;
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        // SAFETY: AppKit's constant, valid for the life of the process.
        let string_type = unsafe { NSPasteboardTypeString };
        pasteboard.setString_forType(&NSString::from_str(&text), string_type);
    });
    #[cfg(not(target_os = "macos"))]
    let _ = (app, text);
}

/// Runs `f` with the window's NSWindow on the main thread, where AppKit
/// objects must be used. Skipped if the window is gone by then.
#[cfg(target_os = "macos")]
fn with_ns_window(
    window: &WebviewWindow,
    f: impl FnOnce(&objc2_app_kit::NSWindow) + Send + 'static,
) {
    let target = window.clone();
    let _ = window.run_on_main_thread(move || {
        let Ok(ptr) = target.ns_window() else {
            return;
        };
        // SAFETY: `ns_window` returns this window's live NSWindow, and we are
        // on the main thread; retaining keeps it alive while `f` runs.
        let ns_window =
            unsafe { objc2::rc::Retained::retain(ptr.cast::<objc2_app_kit::NSWindow>()) };
        if let Some(ns_window) = ns_window {
            f(&ns_window);
        }
    });
}
