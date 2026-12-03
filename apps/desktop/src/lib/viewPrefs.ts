/**
 * View preferences (theme, font size, hidden title bar) as React state.
 * The Rust side owns them (src-tauri/src/prefs.rs); every window gets each
 * change from the menu bar as a `typort://prefs` event.
 */

import { useEffect, useState } from "react";
import { invoke, listen, PREFS_EVENT, type Prefs } from "./tauriClient.js";

export const FONT_MIN = 10;
export const FONT_MAX = 24;

const DEFAULT_PREFS: Prefs = { theme: "auto", fontSize: 14, hideTitleBar: false };

/** The current prefs, or null until they've loaded. */
export function usePrefs(): Prefs | null {
  const [prefs, setPrefs] = useState<Prefs | null>(null);
  useEffect(() => {
    let active = true;
    invoke<Prefs>("get_prefs", { legacy: readLegacyPrefs() })
      .then((p) => active && setPrefs(p))
      .catch(() => active && setPrefs(DEFAULT_PREFS));
    const unlisten = listen<Prefs>(PREFS_EVENT, (e) => setPrefs(e.payload));
    return () => {
      active = false;
      void unlisten.then((u) => u());
    };
  }, []);
  return prefs;
}

/** Whether the window currently looks dark: macOS's appearance, unless the
 *  window has its own (the `set_window_appearance` command). */
export function useSystemDark(): boolean {
  const [dark, setDark] = useState(() => darkQuery().matches);
  useEffect(() => {
    const query = darkQuery();
    const onChange = (e: MediaQueryListEvent) => setDark(e.matches);
    query.addEventListener("change", onChange);
    return () => query.removeEventListener("change", onChange);
  }, []);
  return dark;
}

function darkQuery(): MediaQueryList {
  return window.matchMedia("(prefers-color-scheme: dark)");
}

/** Theme and font size as versions before prefs.json kept them, so the
 *  first window after an upgrade can hand them over. */
function readLegacyPrefs(): { codeTheme?: string; codeFontSize?: number } | null {
  try {
    const theme = localStorage.getItem("typort.codeTheme") ?? undefined;
    const size = parseInt(localStorage.getItem("typort.codeFontSize") ?? "", 10);
    const inRange = Number.isFinite(size) && size >= FONT_MIN && size <= FONT_MAX;
    return { codeTheme: theme, codeFontSize: inRange ? size : undefined };
  } catch {
    return null;
  }
}
