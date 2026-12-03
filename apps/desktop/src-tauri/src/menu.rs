//! The macOS menu bar. Typort shows it while an editor window is open (it is
//! a menu-bar accessory app otherwise). Besides the standard menus it holds
//! the editor's commands and their shortcuts:
//!
//! - window commands (Save, Reload, Copy Remote Path, Show Source) go to the
//!   focused editor window as a `typort://menu-action` event;
//! - view preferences (Theme, Bigger/Smaller, Hide Title Bar) go through
//!   `PrefsStore` and reach every window as a `typort://prefs` event.
//!
//! Items are enabled for what the focused window can do, which each editor
//! window reports with `set_menu_context`.

use std::collections::HashMap;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::menu::{CheckMenuItem, IsMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Emitter, Manager, Wry};

use crate::prefs::{PrefChange, Prefs, PrefsStore, FONT_DEFAULT, FONT_MAX, FONT_MIN, THEMES};

pub const MENU_ACTION_EVENT: &str = "typort://menu-action";
pub const PREFS_EVENT: &str = "typort://prefs";

/// Menu ids that act on the focused window; the id is the action's name.
const WINDOW_ACTIONS: &[&str] = &["save", "reload", "copy-path", "toggle-html"];

/// What an editor window can do right now.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuContext {
    pub can_zoom: bool,
    pub is_html: bool,
    pub html_source: bool,
    pub readonly: bool,
}

#[derive(Clone, Serialize)]
struct MenuAction<'a> {
    label: &'a str,
    action: &'a str,
}

pub struct AppMenu {
    save: MenuItem<Wry>,
    reload: MenuItem<Wry>,
    copy_path: MenuItem<Wry>,
    toggle_html: MenuItem<Wry>,
    toggle_title_bar: MenuItem<Wry>,
    bigger: MenuItem<Wry>,
    smaller: MenuItem<Wry>,
    actual_size: MenuItem<Wry>,
    themes: Vec<(&'static str, CheckMenuItem<Wry>)>,
    /// Editor windows by label, with what each reported it can do.
    contexts: Mutex<HashMap<String, MenuContext>>,
    focused: Mutex<Option<String>>,
}

/// Builds the menu bar and makes it the app menu.
pub fn install(app: &AppHandle) -> tauri::Result<()> {
    // Window commands start disabled: no editor window has reported yet.
    let command = |id: &str, text: &str, shortcut: &str| {
        MenuItem::with_id(app, id, text, false, Some(shortcut))
    };
    let save = command("save", "Save", "CmdOrCtrl+S")?;
    let reload = command("reload", "Reload from Server", "CmdOrCtrl+R")?;
    let copy_path = command("copy-path", "Copy Remote Path", "Shift+CmdOrCtrl+C")?;
    let toggle_html = command("toggle-html", "Show Source", "Shift+CmdOrCtrl+P")?;
    let toggle_title_bar = command("toggle-title-bar", "Hide Title Bar", "Alt+CmdOrCtrl+T")?;
    let bigger = command("font-bigger", "Bigger", "CmdOrCtrl+=")?;
    let smaller = command("font-smaller", "Smaller", "CmdOrCtrl+-")?;
    let actual_size = command("font-reset", "Actual Size", "CmdOrCtrl+0")?;

    let themes = THEMES
        .iter()
        .map(|(id, label)| {
            CheckMenuItem::with_id(
                app,
                format!("theme:{id}"),
                *label,
                true,
                false,
                None::<&str>,
            )
            .map(|item| (*id, item))
        })
        .collect::<tauri::Result<Vec<_>>>()?;
    let separator = || PredefinedMenuItem::separator(app);
    // Follow System, a separator, then the named themes.
    let theme_separator = separator()?;
    let mut theme_items: Vec<&dyn IsMenuItem<Wry>> = Vec::new();
    for (i, (_, item)) in themes.iter().enumerate() {
        theme_items.push(item);
        if i == 0 {
            theme_items.push(&theme_separator);
        }
    }
    let theme_menu = Submenu::with_items(app, "Theme", true, &theme_items)?;

    let app_name = app.package_info().name.clone();
    let menu = Menu::with_items(
        app,
        &[
            &Submenu::with_items(
                app,
                &app_name,
                true,
                &[
                    &PredefinedMenuItem::about(app, None, None)?,
                    &separator()?,
                    &PredefinedMenuItem::services(app, None)?,
                    &separator()?,
                    &PredefinedMenuItem::hide(app, None)?,
                    &PredefinedMenuItem::hide_others(app, None)?,
                    &PredefinedMenuItem::show_all(app, None)?,
                    &separator()?,
                    &PredefinedMenuItem::quit(app, None)?,
                ],
            )?,
            &Submenu::with_items(
                app,
                "File",
                true,
                &[
                    &save,
                    &reload,
                    &separator()?,
                    &copy_path,
                    &separator()?,
                    &PredefinedMenuItem::close_window(app, None)?,
                ],
            )?,
            &Submenu::with_items(
                app,
                "Edit",
                true,
                &[
                    &PredefinedMenuItem::undo(app, None)?,
                    &PredefinedMenuItem::redo(app, None)?,
                    &separator()?,
                    &PredefinedMenuItem::cut(app, None)?,
                    &PredefinedMenuItem::copy(app, None)?,
                    &PredefinedMenuItem::paste(app, None)?,
                    &PredefinedMenuItem::select_all(app, None)?,
                ],
            )?,
            &Submenu::with_items(
                app,
                "View",
                true,
                &[
                    &toggle_html,
                    &toggle_title_bar,
                    &separator()?,
                    &theme_menu,
                    &separator()?,
                    &bigger,
                    &smaller,
                    &actual_size,
                    &separator()?,
                    &PredefinedMenuItem::fullscreen(app, None)?,
                ],
            )?,
            &Submenu::with_items(
                app,
                "Window",
                true,
                &[
                    &PredefinedMenuItem::minimize(app, None)?,
                    &PredefinedMenuItem::maximize(app, None)?,
                ],
            )?,
        ],
    )?;
    app.set_menu(menu)?;

    let app_menu = AppMenu {
        save,
        reload,
        copy_path,
        toggle_html,
        toggle_title_bar,
        bigger,
        smaller,
        actual_size,
        themes,
        contexts: Mutex::new(HashMap::new()),
        focused: Mutex::new(None),
    };
    app_menu.refresh(&app.state::<PrefsStore>().get());
    app.manage(app_menu);
    Ok(())
}

/// Runs the menu item `id`.
pub fn handle_event(app: &AppHandle, id: &str) {
    if WINDOW_ACTIONS.contains(&id) {
        let Some(menu) = app.try_state::<AppMenu>() else {
            return;
        };
        if let Some(label) = menu.focused_editor() {
            let _ = app.emit(
                MENU_ACTION_EVENT,
                MenuAction {
                    label: &label,
                    action: id,
                },
            );
        }
    } else if let Some(change) = PrefChange::from_menu_id(id) {
        change_prefs(app, &change);
    }
}

/// Applies a preference change and tells every window.
pub fn change_prefs(app: &AppHandle, change: &PrefChange) {
    let prefs = app.state::<PrefsStore>().change(change);
    // Also after a no-op: clicking the checked theme unchecks its item.
    refresh(app, &prefs);
    let _ = app.emit(PREFS_EVENT, &prefs);
}

pub fn refresh(app: &AppHandle, prefs: &Prefs) {
    if let Some(menu) = app.try_state::<AppMenu>() {
        menu.refresh(prefs);
    }
}

pub fn set_context(app: &AppHandle, label: &str, context: MenuContext) {
    let Some(menu) = app.try_state::<AppMenu>() else {
        return;
    };
    menu.contexts.lock().insert(label.to_string(), context);
    if menu.focused.lock().as_deref() == Some(label) {
        menu.refresh(&app.state::<PrefsStore>().get());
    }
}

pub fn window_focused(app: &AppHandle, label: &str) {
    let Some(menu) = app.try_state::<AppMenu>() else {
        return;
    };
    *menu.focused.lock() = Some(label.to_string());
    menu.refresh(&app.state::<PrefsStore>().get());
}

pub fn window_destroyed(app: &AppHandle, label: &str) {
    let Some(menu) = app.try_state::<AppMenu>() else {
        return;
    };
    menu.contexts.lock().remove(label);
    let mut focused = menu.focused.lock();
    if focused.as_deref() == Some(label) {
        *focused = None;
        drop(focused);
        menu.refresh(&app.state::<PrefsStore>().get());
    }
}

impl AppMenu {
    /// The focused window, if it is an editor window.
    fn focused_editor(&self) -> Option<String> {
        let focused = self.focused.lock().clone()?;
        self.contexts
            .lock()
            .contains_key(&focused)
            .then_some(focused)
    }

    fn refresh(&self, prefs: &Prefs) {
        let context = self
            .focused_editor()
            .and_then(|label| self.contexts.lock().get(&label).cloned());
        let editor = context.is_some();
        let context = context.unwrap_or_default();

        let _ = self.save.set_enabled(editor && !context.readonly);
        let _ = self.reload.set_enabled(editor);
        let _ = self.copy_path.set_enabled(editor);
        let _ = self.toggle_html.set_enabled(editor && context.is_html);
        let _ = self.toggle_html.set_text(if context.html_source {
            "Show Preview"
        } else {
            "Show Source"
        });
        let _ = self.toggle_title_bar.set_enabled(editor);
        let _ = self.toggle_title_bar.set_text(if prefs.hide_title_bar {
            "Show Title Bar"
        } else {
            "Hide Title Bar"
        });
        let zoom = editor && context.can_zoom;
        let _ = self.bigger.set_enabled(zoom && prefs.font_size < FONT_MAX);
        let _ = self.smaller.set_enabled(zoom && prefs.font_size > FONT_MIN);
        let _ = self
            .actual_size
            .set_enabled(zoom && prefs.font_size != FONT_DEFAULT);
        for (id, item) in &self.themes {
            let _ = item.set_checked(*id == prefs.theme);
        }
    }
}
