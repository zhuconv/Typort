/**
 * The editor window's title bar, drawn by the page under the native traffic
 * lights (the window uses an overlay title bar, see src-tauri/src/window.rs).
 *
 * It shows the file and server centered, with the save state after them as
 * macOS document windows do ("README.md — devbox — Edited"); the ⋯ button
 * opens a native menu with the window's commands. With "Hide Title Bar" on,
 * the bar and the traffic lights stay hidden until the pointer reaches the
 * top edge, and a chip in the corner shows only a conflict or a lost
 * connection.
 */

import { useEffect, useRef, useState, type CSSProperties, type MouseEvent } from "react";
import { invoke, isTauri, type SessionStatus } from "../lib/tauriClient.js";

export type HtmlMode = "preview" | "source";

/** The bar's height until the window reports the height that centers the
 *  traffic lights (src-tauri/src/chrome.rs); also `--titlebar-height`. */
const DEFAULT_HEIGHT = 32;
/** How close to the top edge the pointer must come to reveal a hidden bar. */
const REVEAL_EDGE = 6;
/** How far below the bar the pointer must go before it hides again. */
const HIDE_MARGIN = 24;
const HIDE_DELAY_MS = 250;

export interface TitleBarProps {
  fileName: string;
  server: string;
  /** `server:/path/to/file`, shown on hover. */
  remotePath: string;
  status: SessionStatus;
  readonly: boolean;
  /** The page's background, so the bar reads as part of it; null for the
   *  chrome color (the HTML preview). */
  background: string | null;
  /** The Preview / Source switch, for HTML files. */
  html: { mode: HtmlMode; onChange: (mode: HtmlMode) => void } | null;
  hideTitleBar: boolean;
  onSave: () => void;
  onReload: () => void;
  onCopyPath: () => void;
  onResolveConflict: () => void;
}

export function TitleBar(props: TitleBarProps) {
  const { fileName, server, remotePath, status, readonly, background, html, hideTitleBar } =
    props;
  const height = useTitleBarHeight();
  const [revealed, setRevealed] = useState(false);
  const collapsed = hideTitleBar && !revealed;
  const hideTimer = useRef<ReturnType<typeof setTimeout>>();
  const openMoreMenu = useMoreMenu(props);

  const cancelHide = () => clearTimeout(hideTimer.current);
  const scheduleHide = () => {
    cancelHide();
    hideTimer.current = setTimeout(() => setRevealed(false), HIDE_DELAY_MS);
  };
  const reveal = () => {
    cancelHide();
    setRevealed(true);
  };

  useEffect(() => {
    if (!hideTitleBar) setRevealed(false);
  }, [hideTitleBar]);

  // The traffic lights are native, so they're hidden natively with the bar.
  useEffect(() => {
    invoke("set_traffic_lights_visible", { visible: !collapsed }).catch(() => {});
  }, [collapsed]);

  useEffect(() => {
    if (!hideTitleBar) return;
    // A negative y means the pointer is above the window, not at its edge.
    const onMove = (e: globalThis.MouseEvent) => {
      if (e.clientY < 0 || e.clientY > height + HIDE_MARGIN) scheduleHide();
      else if (e.clientY <= REVEAL_EDGE) reveal();
      else cancelHide();
    };
    document.addEventListener("mousemove", onMove);
    return () => {
      document.removeEventListener("mousemove", onMove);
      cancelHide();
    };
  }, [hideTitleBar, height]);

  // Leaving the bar downward onto an iframe (the HTML preview) sends no
  // mousemove to this page, so hide from here too.
  const onBarMouseLeave = (e: MouseEvent) => {
    if (hideTitleBar && e.clientY > height) scheduleHide();
  };

  const className = [
    "titlebar",
    hideTitleBar ? "is-collapsible" : "",
    revealed ? "is-revealed" : "",
  ].join(" ");
  const style = {
    "--titlebar-height": `${height}px`,
    "--titlebar-bg": background ?? undefined,
    // Room the centered title leaves on each side for the controls.
    "--titlebar-side": html ? "170px" : "90px",
  } as CSSProperties;

  return (
    <>
      {collapsed && (
        // Catches the pointer at the top edge even over the HTML preview's
        // iframe, which would otherwise swallow the mousemove.
        <div className="titlebar-reveal" aria-hidden="true" onMouseEnter={reveal} />
      )}
      <header
        className={className}
        style={style}
        data-tauri-drag-region="deep"
        onMouseLeave={onBarMouseLeave}
      >
        <div className="titlebar-title" title={remotePath}>
          {readonly && <LockIcon />}
          <span className="titlebar-name">{fileName}</span>
          <span className="titlebar-dim">— {server}</span>
          <StatusNote status={status} readonly={readonly} onResolve={props.onResolveConflict} />
        </div>
        <div className="titlebar-actions">
          {html && (
            <div className="titlebar-toggle" role="group" aria-label="HTML view">
              <button
                type="button"
                aria-pressed={html.mode === "preview"}
                onClick={() => html.onChange("preview")}
              >Preview</button>
              <button
                type="button"
                aria-pressed={html.mode === "source"}
                onClick={() => html.onChange("source")}
              >Source</button>
            </div>
          )}
          <button
            type="button"
            className="titlebar-more"
            aria-label="More"
            aria-haspopup="menu"
            title="More"
            onClick={(e) => void openMoreMenu(e.currentTarget)}
          >
            <MoreIcon />
          </button>
        </div>
      </header>
      {collapsed && (status === "conflict" || status === "disconnected") && (
        <div className="titlebar-attention">
          {status === "conflict" ? (
            <button type="button" className="titlebar-chip" onClick={props.onResolveConflict}>
              Conflict
            </button>
          ) : (
            <span className="titlebar-chip">Disconnected</span>
          )}
        </div>
      )}
    </>
  );
}

function useTitleBarHeight(): number {
  const [height, setHeight] = useState(DEFAULT_HEIGHT);
  useEffect(() => {
    invoke<number>("title_bar_height")
      .then((h) => setHeight(Math.round(h)))
      .catch(() => {});
  }, []);
  return height;
}

function StatusNote({
  status,
  readonly,
  onResolve,
}: {
  status: SessionStatus;
  readonly: boolean;
  onResolve: () => void;
}) {
  if (status === "conflict") {
    return (
      <button type="button" className="titlebar-chip" onClick={onResolve} title="Resolve the conflict">
        Conflict
      </button>
    );
  }
  if (status === "disconnected") return <span className="titlebar-dim is-bad">— Disconnected</span>;
  if (readonly) return <span className="titlebar-dim">— Read-only</span>;
  if (status === "loading") return <span className="titlebar-dim">— Loading…</span>;
  if (status === "saving") return <span className="titlebar-dim">— Saving…</span>;
  if (status === "unsaved") return <span className="titlebar-dim">— Edited</span>;
  return null;
}

interface MoreMenu {
  menu: import("@tauri-apps/api/menu").Menu;
  save: import("@tauri-apps/api/menu").MenuItem;
  titleBar: import("@tauri-apps/api/menu").MenuItem;
}

/** Opens the ⋯ menu under its button. The native menu is built once per
 *  window and its items read the latest props when clicked. */
function useMoreMenu(props: TitleBarProps): (anchor: HTMLElement) => Promise<void> {
  const latest = useRef(props);
  latest.current = props;
  const menu = useRef<Promise<MoreMenu> | null>(null);

  return async (anchor) => {
    if (!isTauri) return;
    if (!menu.current) menu.current = createMoreMenu(latest);
    const m = await menu.current;
    const p = latest.current;
    await Promise.all([
      m.save.setEnabled(!p.readonly && p.status !== "saving"),
      m.titleBar.setText(p.hideTitleBar ? "Show Title Bar" : "Hide Title Bar"),
    ]);
    const { LogicalPosition } = await import("@tauri-apps/api/dpi");
    const r = anchor.getBoundingClientRect();
    await m.menu.popup(new LogicalPosition(r.left, r.bottom + 4));
  };
}

async function createMoreMenu(latest: { current: TitleBarProps }): Promise<MoreMenu> {
  const { Menu, MenuItem, PredefinedMenuItem } = await import("@tauri-apps/api/menu");
  const item = (text: string, accelerator: string, action: () => void) =>
    MenuItem.new({ text, accelerator, action });
  const reload = await item("Reload from Server", "CmdOrCtrl+R", () => latest.current.onReload());
  const save = await item("Save Now", "CmdOrCtrl+S", () => latest.current.onSave());
  const copy = await item("Copy Remote Path", "Shift+CmdOrCtrl+C", () => latest.current.onCopyPath());
  const titleBar = await item("Hide Title Bar", "Alt+CmdOrCtrl+T", () => {
    invoke("change_pref", { id: "toggle-title-bar" }).catch(() => {});
  });
  const menu = await Menu.new({
    items: [
      reload,
      save,
      await PredefinedMenuItem.new({ item: "Separator" }),
      copy,
      await PredefinedMenuItem.new({ item: "Separator" }),
      titleBar,
    ],
  });
  return { menu, save, titleBar };
}

function LockIcon() {
  return (
    <svg className="titlebar-lock" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-label="Read-only">
      <rect x="3.5" y="7" width="9" height="6.5" rx="1.5" />
      <path d="M5.5 7V5a2.5 2.5 0 0 1 5 0v2" />
    </svg>
  );
}

function MoreIcon() {
  return (
    <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
      <circle cx="3.5" cy="8" r="1.35" />
      <circle cx="8" cy="8" r="1.35" />
      <circle cx="12.5" cy="8" r="1.35" />
    </svg>
  );
}
