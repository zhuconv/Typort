/**
 * Code-editor theme catalogue.
 *
 * Kept dependency-free (no monaco / shiki import) so SessionEditor can render
 * the theme picker synchronously without pulling the heavy Monaco bundle into
 * markdown-only windows.
 */

export interface CodeTheme {
  /** Shiki theme id — also the Monaco theme id after shikiToMonaco(). */
  id: string;
  label: string;
  dark: boolean;
  /** The theme's editor background; the title bar above it matches. */
  background: string;
}

/** Ids must match `THEMES` in src-tauri/src/prefs.rs (the View ▸ Theme menu). */
export const CODE_THEMES: CodeTheme[] = [
  { id: "github-dark-default", label: "GitHub Dark", dark: true, background: "#0d1117" },
  { id: "github-light-default", label: "GitHub Light", dark: false, background: "#ffffff" },
  { id: "vitesse-dark", label: "Vitesse Dark", dark: true, background: "#121212" },
  { id: "vitesse-light", label: "Vitesse Light", dark: false, background: "#ffffff" },
];

export const DEFAULT_CODE_THEME = "github-dark-default";

/** The "Follow System" preference: GitHub Dark or Light, as macOS is set. */
export const THEME_AUTO = "auto";

export function isKnownCodeTheme(id: string): boolean {
  return CODE_THEMES.some((t) => t.id === id);
}

/** The theme to show for a preference (a theme id or `auto`). */
export function resolveCodeTheme(pref: string, systemDark: boolean): CodeTheme {
  const id =
    pref === THEME_AUTO ? (systemDark ? "github-dark-default" : "github-light-default") : pref;
  return CODE_THEMES.find((t) => t.id === id) ?? CODE_THEMES[0]!;
}
