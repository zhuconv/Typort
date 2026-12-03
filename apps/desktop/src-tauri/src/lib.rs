mod chrome;
mod commands;
mod config;
mod hub;
mod menu;
mod prefs;
mod protocol;
mod session;
mod window;
mod window_size;

use std::sync::Arc;

use parking_lot::Mutex;
use tauri::{Manager, RunEvent, WindowEvent};

use crate::config::AppConfig;
use crate::session::SessionRegistry;

pub struct AppState {
    pub config: AppConfig,
    pub registry: Arc<Mutex<SessionRegistry>>,
    pub hub_address: parking_lot::Mutex<Option<std::net::SocketAddr>>,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if std::env::var("RUST_LOG").is_err() {
        std::env::set_var("RUST_LOG", "info,tower_http=warn");
    }
    let _ = env_logger::try_init();

    #[allow(unused_mut)]
    let mut builder = tauri::Builder::default()
        // Subsequent invocations of `pnpm tauri:dev` (or any second launch of the
        // binary) hit this callback inside the already-running instance. We
        // bring the welcome window forward instead of starting a second daemon.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            show_welcome_window(app);
        }))
        // Lets the frontend hand off `Cmd+click` on a hyperlink to the
        // user's default browser. Without this the embedded WKWebView
        // has no tab system and the link click is a no-op.
        .plugin(tauri_plugin_opener::init());

    // Debug-only MCP bridge so an external agent can drive the webview
    // for diagnosis. Stripped from release builds entirely.
    #[cfg(debug_assertions)]
    {
        builder = builder.plugin(tauri_plugin_mcp_bridge::init());
    }

    builder
        .setup(|app| {
            let config = AppConfig::load_or_init(&app.path())?;
            let registry = Arc::new(Mutex::new(SessionRegistry::new()));

            let state = AppState {
                config: config.clone(),
                registry: registry.clone(),
                hub_address: parking_lot::Mutex::new(None),
            };
            app.manage(state);
            app.manage(prefs::PrefsStore::load(&config.config_dir));
            app.manage(window::EditorWindows::default());
            menu::install(app.handle())?;

            // Start as a menu-bar/accessory app: hub runs, welcome window can
            // appear, but no Dock icon. We bump to Regular when the first
            // editor session opens (see window.rs::ensure_session_window) and
            // back to Accessory when the last session closes
            // (see commands.rs::close_session_internal).
            #[cfg(target_os = "macos")]
            {
                // Register the Dock icon BEFORE flipping to Accessory. In dev
                // mode the binary has no .icns (that's only embedded in the
                // .app bundle by `tauri build`), so without this NSApplication
                // falls back to a generic terminal/exec icon when we later
                // flip to Regular for editor sessions. Tauri v2 doesn't
                // expose a Rust-side setter for the macOS dock icon, so we
                // talk to AppKit directly.
                set_macos_dock_icon(include_bytes!("../icons/icon.png"));
                let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            }

            // Tauri's auto-creation of the "main" window from tauri.conf.json
            // happens before our setup hook, but in Accessory mode the window
            // isn't focus-stolen the way Regular apps do it. Show + focus it
            // explicitly so the user actually sees Welcome on first launch.
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.set_focus();
            }

            let app_handle = app.handle().clone();
            let registry_for_hub = registry.clone();
            let token_for_hub = config.token.clone();

            tauri::async_runtime::spawn(async move {
                if let Err(e) = hub::run_hub(
                    app_handle,
                    registry_for_hub,
                    token_for_hub,
                    config.dev_insecure,
                )
                .await
                {
                    log::error!("hub failed: {e:#}");
                }
            });

            Ok(())
        })
        .on_menu_event(|app, event| menu::handle_event(app, event.id().as_ref()))
        .on_window_event(|window, event| match event {
            // Welcome window's red close button hides the window instead of
            // quitting the app — the hub stays alive so remote `typort open`
            // can still bring up editor windows.
            WindowEvent::CloseRequested { api, .. } if window.label() == "main" => {
                api.prevent_close();
                let _ = window.hide();
            }
            // The menu bar acts on, and shows what's possible in, the
            // focused window.
            WindowEvent::Focused(true) => menu::window_focused(window.app_handle(), window.label()),
            WindowEvent::Destroyed => menu::window_destroyed(window.app_handle(), window.label()),
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_app_status,
            commands::copy_tunnel_help,
            commands::list_sessions,
            commands::get_session,
            commands::save_session,
            commands::save_merged,
            commands::reload_session,
            commands::close_session,
            commands::save_as_conflict,
            commands::get_prefs,
            commands::change_pref,
            commands::set_menu_context,
            commands::set_window_appearance,
            commands::title_bar_height,
            commands::set_traffic_lights_visible,
            commands::set_document_edited,
            commands::copy_text,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_app, event| {
            // Default Tauri behavior on macOS already keeps the process alive
            // when the last visible window closes, but we make it explicit:
            // the only legitimate exit is Cmd+Q (which produces ExitRequested
            // with code Some(0) — we let that through).
            if let RunEvent::ExitRequested { api, code, .. } = event {
                if code.is_none() {
                    api.prevent_exit();
                }
            }
        });
}

/// Bring the welcome window to the front. Used by the single-instance plugin
/// callback when a second `pnpm tauri:dev` is invoked.
fn show_welcome_window(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

#[cfg(target_os = "macos")]
fn set_macos_dock_icon(png_bytes: &[u8]) {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    // Tauri's setup hook + the window-event callbacks that invoke this
    // both run on the main thread. Guard just in case so a misuse logs
    // instead of UB.
    let Some(mtm) = MainThreadMarker::new() else {
        log::error!("set_macos_dock_icon called off the main thread");
        return;
    };
    let data = NSData::with_bytes(png_bytes);
    let allocated = NSImage::alloc();
    let Some(image) = NSImage::initWithData(allocated, &data) else {
        log::error!("set_macos_dock_icon: NSImage failed to decode PNG bytes");
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: assigning the icon is a normal AppKit-thread operation; the
    // unsafety marker on this method is generic to anything that mutates
    // NSApplication state.
    unsafe { app.setApplicationIconImage(Some(&image)) };
}

/// Re-apply the bundled dock icon. macOS resets the icon to the
/// Info.plist default whenever the app's activation policy flips back
/// to Regular — in dev mode (no .app bundle, so no embedded icon) that
/// shows the generic exec icon. Call this AFTER every Accessory→Regular
/// transition so the user always sees our brand.
#[cfg(target_os = "macos")]
pub(crate) fn reapply_macos_dock_icon() {
    set_macos_dock_icon(include_bytes!("../icons/icon.png"));
}

/// Force-activate the Typort app, stealing focus from whatever was on top
/// (typically the terminal that ran `typort open`). Tauri's WebviewWindow
/// `set_focus` brings the window to front of *our* app, but it doesn't make
/// the app active when the trigger came from an external WebSocket event.
#[cfg(target_os = "macos")]
pub(crate) fn activate_app_macos() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    let Some(mtm) = MainThreadMarker::new() else {
        log::error!("activate_app_macos called off the main thread");
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    // Foreground-activation; ignoring other apps is desired here (we want to
    // steal focus from the terminal that fired the WebSocket event).
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}
