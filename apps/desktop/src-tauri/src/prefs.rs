//! View preferences shared by every editor window: the code theme, the code
//! font size, and whether the title bar is hidden. Rust owns them so the menu
//! bar can show their state and every open window gets a change at once (as
//! the `typort://prefs` event). Stored in `prefs.json` in the config dir.

use std::path::{Path, PathBuf};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

/// GitHub Dark or GitHub Light, whichever matches the macOS appearance.
pub const THEME_AUTO: &str = "auto";

/// Every theme View ▸ Theme offers, in menu order: (id, label). The ids
/// other than `auto` must match `CODE_THEMES` in `src/lib/codeThemes.ts`.
pub const THEMES: &[(&str, &str)] = &[
    (THEME_AUTO, "Follow System"),
    ("github-dark-default", "GitHub Dark"),
    ("github-light-default", "GitHub Light"),
    ("vitesse-dark", "Vitesse Dark"),
    ("vitesse-light", "Vitesse Light"),
];

pub const FONT_MIN: u32 = 10;
pub const FONT_MAX: u32 = 24;
pub const FONT_DEFAULT: u32 = 14;

/// The theme older versions stored on first launch whether or not the user
/// picked it, so finding it says nothing about the user's choice.
const OLD_DEFAULT_THEME: &str = "github-dark-default";

const FILE_NAME: &str = "prefs.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefs {
    pub theme: String,
    pub font_size: u32,
    pub hide_title_bar: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: THEME_AUTO.into(),
            font_size: FONT_DEFAULT,
            hide_title_bar: false,
        }
    }
}

/// What a window found in its localStorage, where versions before
/// `prefs.json` kept the theme and font size.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyPrefs {
    pub code_theme: Option<String>,
    pub code_font_size: Option<u32>,
}

/// One change, from the menu bar or a window's ⋯ menu.
#[derive(Debug, Clone, PartialEq)]
pub enum PrefChange {
    ToggleTitleBar,
    FontBigger,
    FontSmaller,
    FontReset,
    Theme(String),
}

impl PrefChange {
    /// The change a menu item id stands for (`font-bigger`, `theme:auto`, …).
    pub fn from_menu_id(id: &str) -> Option<Self> {
        match id {
            "toggle-title-bar" => Some(Self::ToggleTitleBar),
            "font-bigger" => Some(Self::FontBigger),
            "font-smaller" => Some(Self::FontSmaller),
            "font-reset" => Some(Self::FontReset),
            _ => id
                .strip_prefix("theme:")
                .filter(|theme| is_known_theme(theme))
                .map(|theme| Self::Theme(theme.to_string())),
        }
    }
}

impl Prefs {
    /// Applies `change`; returns whether anything changed.
    pub fn apply(&mut self, change: &PrefChange) -> bool {
        let before = self.clone();
        match change {
            PrefChange::ToggleTitleBar => self.hide_title_bar = !self.hide_title_bar,
            PrefChange::FontBigger => self.font_size = (self.font_size + 1).min(FONT_MAX),
            PrefChange::FontSmaller => {
                self.font_size = self.font_size.saturating_sub(1).max(FONT_MIN)
            }
            PrefChange::FontReset => self.font_size = FONT_DEFAULT,
            PrefChange::Theme(theme) => self.theme = theme.clone(),
        }
        *self != before
    }

    fn from_legacy(legacy: &LegacyPrefs) -> Self {
        let theme = legacy
            .code_theme
            .as_deref()
            .filter(|t| *t != OLD_DEFAULT_THEME)
            .unwrap_or(THEME_AUTO);
        Self {
            theme: theme.to_string(),
            font_size: legacy.code_font_size.unwrap_or(FONT_DEFAULT),
            hide_title_bar: false,
        }
        .sanitized()
    }

    /// Replaces values no menu offers (a hand-edited or newer file).
    fn sanitized(mut self) -> Self {
        if !is_known_theme(&self.theme) {
            self.theme = THEME_AUTO.into();
        }
        self.font_size = self.font_size.clamp(FONT_MIN, FONT_MAX);
        self
    }
}

pub fn is_known_theme(id: &str) -> bool {
    THEMES.iter().any(|(theme, _)| *theme == id)
}

pub struct PrefsStore {
    path: PathBuf,
    state: Mutex<State>,
}

struct State {
    prefs: Prefs,
    /// Whether `prefs.json` holds these prefs; until it does, the first
    /// window's localStorage values may seed it.
    saved: bool,
}

impl PrefsStore {
    pub fn load(config_dir: &Path) -> Self {
        let path = config_dir.join(FILE_NAME);
        let loaded = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Prefs>(&bytes).ok());
        let saved = loaded.is_some();
        Self {
            path,
            state: Mutex::new(State {
                prefs: loaded.unwrap_or_default().sanitized(),
                saved,
            }),
        }
    }

    pub fn get(&self) -> Prefs {
        self.state.lock().prefs.clone()
    }

    /// Prefs for a window that just opened. The first window after an
    /// upgrade passes the values it finds in localStorage to seed the file.
    pub fn get_or_migrate(&self, legacy: Option<LegacyPrefs>) -> Prefs {
        let mut state = self.state.lock();
        if !state.saved {
            if let Some(legacy) = legacy {
                state.prefs = Prefs::from_legacy(&legacy);
            }
            self.save(&state.prefs);
            state.saved = true;
        }
        state.prefs.clone()
    }

    /// Applies `change` and saves the result.
    pub fn change(&self, change: &PrefChange) -> Prefs {
        let mut state = self.state.lock();
        if state.prefs.apply(change) {
            self.save(&state.prefs);
            state.saved = true;
        }
        state.prefs.clone()
    }

    fn save(&self, prefs: &Prefs) {
        if let Err(e) = crate::config::write_json_atomic(&self.path, prefs) {
            log::warn!("could not save prefs to {}: {e}", self.path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("typort-prefs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn menu_ids_map_to_changes() {
        assert_eq!(
            PrefChange::from_menu_id("font-bigger"),
            Some(PrefChange::FontBigger)
        );
        assert_eq!(
            PrefChange::from_menu_id("theme:vitesse-dark"),
            Some(PrefChange::Theme("vitesse-dark".into()))
        );
        assert_eq!(PrefChange::from_menu_id("theme:solarized"), None);
        assert_eq!(PrefChange::from_menu_id("save"), None);
    }

    #[test]
    fn font_size_stays_within_bounds() {
        let mut prefs = Prefs {
            font_size: FONT_MAX,
            ..Prefs::default()
        };
        assert!(!prefs.apply(&PrefChange::FontBigger));
        prefs.font_size = FONT_MIN;
        assert!(!prefs.apply(&PrefChange::FontSmaller));
        assert!(prefs.apply(&PrefChange::FontReset));
        assert_eq!(prefs.font_size, FONT_DEFAULT);
    }

    #[test]
    fn old_default_theme_becomes_follow_system() {
        let legacy = |theme: &str, size| LegacyPrefs {
            code_theme: Some(theme.into()),
            code_font_size: Some(size),
        };
        let migrated = Prefs::from_legacy(&legacy("github-dark-default", 16));
        assert_eq!(
            (migrated.theme.as_str(), migrated.font_size),
            (THEME_AUTO, 16)
        );
        assert_eq!(
            Prefs::from_legacy(&legacy("vitesse-light", 14)).theme,
            "vitesse-light"
        );
        assert_eq!(
            Prefs::from_legacy(&legacy("made-up", 99)).font_size,
            FONT_MAX
        );
    }

    #[test]
    fn legacy_values_only_seed_a_missing_file() {
        let dir = temp_dir("migrate");
        let legacy = || {
            Some(LegacyPrefs {
                code_theme: Some("vitesse-dark".into()),
                code_font_size: Some(12),
            })
        };
        let store = PrefsStore::load(&dir);
        assert_eq!(store.get_or_migrate(legacy()).theme, "vitesse-dark");
        store.change(&PrefChange::Theme(THEME_AUTO.into()));

        let reopened = PrefsStore::load(&dir);
        let prefs = reopened.get_or_migrate(legacy());
        assert_eq!((prefs.theme.as_str(), prefs.font_size), (THEME_AUTO, 12));
    }
}
