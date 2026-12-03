import { useEffect, useMemo, useRef, useState } from "react";
import {
  invoke,
  isTauri,
  listen,
  MENU_ACTION_EVENT,
  type MenuActionEvent,
  type SessionSnapshot,
  type SessionStatus,
  type SessionStatusEvent,
  type SaveResult,
  type SaveSiblingResult,
} from "../lib/tauriClient.js";
import {
  buildConflictMarkerText,
  computeLineDiff,
  countUnresolvedMarkers,
  summarizeDiff,
  type DiffLine,
} from "../lib/diff.js";
import { detectLanguage, isHtmlPath, isMarkdownPath } from "../lib/fileLang.js";
import { resolveCodeTheme, THEME_AUTO } from "../lib/codeThemes.js";
import { usePrefs, useSystemDark } from "../lib/viewPrefs.js";
import { TitleBar, type HtmlMode } from "./TitleBar.js";

interface ConflictState {
  remoteContent: string;
  remoteHash: string;
}

function baseName(path: string): string {
  return path.split("/").filter(Boolean).pop() ?? path;
}

export function SessionEditor({ sessionId }: { sessionId: string }) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const editorRef = useRef<TyportEditor | null>(null);
  const [snap, setSnap] = useState<SessionSnapshot | null>(null);
  const [status, setStatus] = useState<SessionStatus>("loading");
  const [error, setError] = useState<string | null>(null);
  const [info, setInfo] = useState<string | null>(null);
  const [conflict, setConflict] = useState<ConflictState | null>(null);
  const [mergeMode, setMergeMode] = useState<{ initialMerged: string } | null>(null);
  const [mergedDraft, setMergedDraft] = useState<string>("");
  const [mergeSubmitting, setMergeSubmitting] = useState(false);
  const lastSavedHashRef = useRef<string | null>(null);
  const draftRef = useRef<string>("");
  // The draft has changes the server doesn't. Unlike `status`, this stays
  // set when the agent disconnects, so unsaved work still shows.
  const [dirty, setDirty] = useState(false);
  const statusRef = useRef(status);
  statusRef.current = status;
  // Theme, font size and the hidden title bar come from the menu bar and
  // apply to every window (src/lib/viewPrefs.ts).
  const prefs = usePrefs();
  const prefsReady = prefs !== null;
  const systemDark = useSystemDark();
  const codeTheme = resolveCodeTheme(prefs?.theme ?? THEME_AUTO, systemDark);
  const codeThemeRef = useRef(codeTheme.id);
  const codeFontSize = prefs?.fontSize ?? 14;
  const codeFontSizeRef = useRef(codeFontSize);
  const isMarkdown = useMemo(() => (snap ? isMarkdownPath(snap.path) : false), [snap]);
  const isHtml = useMemo(() => (snap ? isHtmlPath(snap.path) : false), [snap]);
  const [htmlMode, setHtmlMode] = useState<HtmlMode>("preview");
  // Monaco is the visible editor for code files, and for HTML in source mode.
  const monacoVisible = useMemo(
    () => !!snap && !isMarkdown && (!isHtml || htmlMode === "source"),
    [snap, isMarkdown, isHtml, htmlMode],
  );
  // The window chrome (header + native title bar) follows the code theme on
  // every non-markdown file — including HTML preview — so a dark-theme user
  // gets dark chrome there too, consistent with their code windows. The
  // previewed page renders however it renders, browser-style.
  const isDarkChrome = !!snap && !isMarkdown && codeTheme.dark;

  // 1. Fetch session snapshot from Rust backend.
  useEffect(() => {
    let cancelled = false;
    invoke<SessionSnapshot>("get_session", { sessionId })
      .then((s) => {
        if (cancelled) return;
        setSnap(s);
        lastSavedHashRef.current = s.baseHash;
        draftRef.current = s.initialContent;
        setStatus(s.status === "loading" ? "saved" : s.status);
      })
      .catch((e) => setError(`Failed to load session: ${String(e)}`));
    return () => {
      cancelled = true;
    };
  }, [sessionId]);

  // 2. Mount the editor once the snapshot is loaded. Markdown files open in
  //    the open-typora WYSIWYG editor; every other file opens in Monaco with
  //    Shiki syntax highlighting.
  useEffect(() => {
    if (!snap || !prefsReady || !hostRef.current) return;
    const host = hostRef.current;
    let active = true;
    let editor: TyportEditor | null = null;

    const debouncedSave = makeDebouncer(800);
    const handleChange = (content: string) => {
      draftRef.current = content;
      setDirty(true);
      setStatus((cur) => (cur === "conflict" ? cur : "unsaved"));
      debouncedSave(() => requestSave(content, "autosave"));
    };

    (async () => {
      if (isMarkdownPath(snap.path)) {
        const mod = await loadEditorModule();
        if (!active) return;
        editor = mod.createEditor(host, {
          initialContent: snap.initialContent,
          onChange: handleChange,
          // Cmd/Ctrl+click on a link → open the user's default browser via
          // the Tauri opener plugin. `window.open` inside WKWebView is a
          // no-op (no tab system) so without this links are unreachable.
          openLink: (href: string) => {
            import("@tauri-apps/plugin-opener")
              .then((m) => m.openUrl(href))
              .catch((err) => console.error("openLink failed:", err));
          },
        });
      } else {
        try {
          const { createCodeEditor } = await import("../lib/monacoEditor.js");
          if (!active) return;
          editor = await createCodeEditor(host, {
            initialContent: snap.initialContent,
            language: detectLanguage(snap.path),
            theme: codeThemeRef.current,
            fontSize: codeFontSizeRef.current,
            readonly: snap.readonly,
            onChange: handleChange,
          });
        } catch (err) {
          // Monaco/Shiki failed to load — fall back to a bare textarea so
          // the file stays editable.
          console.error("code editor failed to load:", err);
          if (!active) return;
          editor = makeFallbackEditorModule().createEditor(host, {
            initialContent: snap.initialContent,
            onChange: handleChange,
          });
        }
      }
      if (!active) {
        try {
          editor?.destroy();
        } catch {
          // ignore
        }
        return;
      }
      editorRef.current = editor;
    })();

    return () => {
      active = false;
      try {
        editor?.destroy();
      } catch {
        // ignore
      }
      editorRef.current = null;
    };
  }, [snap, prefsReady]);

  // 3. Subscribe to backend status events for this session.
  useEffect(() => {
    let unlistenStatus: (() => void) | null = null;
    listen<SessionStatusEvent>("session.status", (e) => {
      if (e.payload.sessionId !== sessionId) return;
      setStatus(e.payload.status);
      if (e.payload.status === "conflict" && e.payload.conflictContent && e.payload.conflictHash) {
        setConflict({
          remoteContent: e.payload.conflictContent,
          remoteHash: e.payload.conflictHash,
        });
      }
      if (e.payload.message) setError(e.payload.message);
    }).then((u) => {
      unlistenStatus = u;
    });
    return () => {
      if (unlistenStatus) unlistenStatus();
    };
  }, [sessionId]);

  // 4. Apply code-editor theme changes to the live Monaco instance.
  useEffect(() => {
    codeThemeRef.current = codeTheme.id;
    editorRef.current?.setTheme?.(codeTheme.id);
  }, [codeTheme.id]);

  // 5. Keep the native window chrome (traffic lights, menus, scrollbars) in
  //    sync. Markdown windows are always light. Code windows follow their
  //    theme, or macOS itself under Follow System (`null`), which is also
  //    what lets `useSystemDark` see the system appearance.
  const windowTheme =
    !snap || !prefs
      ? undefined
      : isMarkdown
        ? "light"
        : prefs.theme === THEME_AUTO
          ? null
          : codeTheme.dark
            ? "dark"
            : "light";
  useEffect(() => {
    if (windowTheme === undefined) return;
    invoke<void>("set_window_appearance", { appearance: windowTheme }).catch(() => {});
  }, [windowTheme]);

  // 6. Apply code-editor font-size changes to the live Monaco instance.
  useEffect(() => {
    codeFontSizeRef.current = codeFontSize;
    editorRef.current?.setFontSize?.(codeFontSize);
  }, [codeFontSize]);

  // 7. HTML switching to source view un-hides Monaco's container — force a
  //    re-layout so it sizes to the now-visible pane.
  useEffect(() => {
    if (isHtml && htmlMode === "source") {
      editorRef.current?.layout?.();
    }
  }, [isHtml, htmlMode]);

  async function requestSave(
    content: string,
    reason: "autosave" | "manual" | "close",
  ): Promise<SaveResult["kind"] | "skipped"> {
    if (!snap || snap.readonly) return "skipped";
    setStatus("saving");
    try {
      const result = await invoke<SaveResult>("save_session", {
        sessionId,
        content,
        reason,
      });
      if (result.kind === "ok") {
        if (result.hash) lastSavedHashRef.current = result.hash;
        // Edits made while this save was on its way are still unsaved.
        if (draftRef.current === content) setDirty(false);
        setStatus("saved");
      } else if (result.kind === "conflict") {
        setStatus("conflict");
        setConflict({
          remoteContent: result.conflictContent ?? "",
          remoteHash: result.conflictHash ?? "",
        });
      } else {
        setStatus("unsaved");
        setError(result.message ?? "save failed");
      }
      return result.kind;
    } catch (e) {
      setStatus("unsaved");
      setError(String(e));
      return "error";
    }
  }

  async function handleReload() {
    if (!snap) return;
    try {
      const reloaded = await invoke<SessionSnapshot>("reload_session", { sessionId });
      setSnap(reloaded);
      lastSavedHashRef.current = reloaded.baseHash;
      draftRef.current = reloaded.initialContent;
      editorRef.current?.setMarkdown(reloaded.initialContent);
      setDirty(false);
      setStatus("saved");
      setConflict(null);
    } catch (e) {
      setError(String(e));
    }
  }

  async function handleSaveNow() {
    const md = editorRef.current?.getMarkdown() ?? draftRef.current;
    await requestSave(md, "manual");
  }

  /** Reload from the menu (⌘R). Unlike the conflict dialog's "Reload
   *  remote", it keeps unsaved edits: they're saved first, and if that
   *  doesn't go through, the reload stops. */
  async function handleReloadCommand() {
    if (statusRef.current === "saving") return;
    if (statusRef.current === "unsaved") {
      const md = editorRef.current?.getMarkdown() ?? draftRef.current;
      if ((await requestSave(md, "manual")) !== "ok") return;
    }
    await handleReload();
  }

  function copyRemotePath() {
    if (snap) invoke<void>("copy_text", { text: snap.displayName }).catch(() => {});
  }

  // Menu bar commands (src-tauri/src/menu.rs) aimed at this window. Read
  // through a ref so the listener, set up once, calls the latest handlers.
  const menuActions = useRef<Record<MenuActionEvent["action"], () => void>>();
  menuActions.current = {
    save: () => void handleSaveNow(),
    reload: () => void handleReloadCommand(),
    "copy-path": copyRemotePath,
    "toggle-html": () => {
      if (isHtml) setHtmlMode((m) => (m === "preview" ? "source" : "preview"));
    },
  };
  useEffect(() => {
    if (!isTauri) return;
    let unlisten: (() => void) | null = null;
    let cancelled = false;
    void (async () => {
      const { getCurrentWindow } = await import("@tauri-apps/api/window");
      const label = getCurrentWindow().label;
      const stop = await listen<MenuActionEvent>(MENU_ACTION_EVENT, (e) => {
        if (e.payload.label === label) menuActions.current?.[e.payload.action]();
      });
      if (cancelled) stop();
      else unlisten = stop;
    })();
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  // Tell the menu bar what this window can do, so it can enable its items.
  useEffect(() => {
    if (!snap) return;
    invoke<void>("set_menu_context", {
      context: {
        canZoom: monacoVisible,
        isHtml,
        htmlSource: htmlMode === "source",
        readonly: snap.readonly,
      },
    }).catch(() => {});
  }, [snap, monacoVisible, isHtml, htmlMode]);

  // The native title names the window in the Window menu and Mission Control.
  useEffect(() => {
    if (!snap || !isTauri) return;
    const title = `${baseName(snap.path)} — ${snap.server}`;
    import("@tauri-apps/api/window")
      .then(({ getCurrentWindow }) => getCurrentWindow().setTitle(title))
      .catch(() => {});
  }, [snap]);

  // The dot in the close button while edits haven't reached the server. It
  // also keeps this window, with its draft, when the file is opened again
  // after a disconnect (src-tauri/src/window.rs).
  const edited = dirty || status === "conflict";
  useEffect(() => {
    invoke<void>("set_document_edited", { edited }).catch(() => {});
  }, [edited]);

  const titleBackground = !snap
    ? null
    : isMarkdown
      ? "#ffffff"
      : monacoVisible
        ? codeTheme.background
        : null;

  return (
    <div className={isDarkChrome ? "session chrome-dark" : "session"}>
      <TitleBar
        fileName={snap ? baseName(snap.path) : ""}
        server={snap?.server ?? ""}
        remotePath={snap?.displayName ?? ""}
        status={status}
        readonly={!!snap?.readonly}
        background={titleBackground}
        html={isHtml ? { mode: htmlMode, onChange: setHtmlMode } : null}
        hideTitleBar={!!prefs?.hideTitleBar}
        onSave={() => void handleSaveNow()}
        onReload={() => void handleReloadCommand()}
        onCopyPath={copyRemotePath}
        onResolveConflict={() => void handleSaveNow()}
      />
      <div className={isMarkdown ? "session-body" : "session-body code"}>
        {error && (
          <div className="session-banner error">
            {error} <button onClick={() => setError(null)}>dismiss</button>
          </div>
        )}
        {info && (
          <div className="session-banner ok">
            {info} <button onClick={() => setInfo(null)}>dismiss</button>
          </div>
        )}
        <div
          ref={hostRef}
          className={isHtml && htmlMode === "preview" ? "editor-host hidden" : "editor-host"}
        />
        {isHtml && htmlMode === "preview" && (
          <iframe
            className="html-preview"
            title="HTML preview"
            // allow-same-origin is needed alongside allow-scripts so that
            // contentWindow.focus() (below) actually transfers focus into
            // the iframe — without it the iframe is an opaque origin and
            // the call is silently no-op'd, leaving arrow keys / space
            // stuck in the parent. The HTML being previewed is a file the
            // user has chosen to open in the editor, so granting it same
            // origin is the same trust they extend to any local file.
            sandbox="allow-scripts allow-same-origin"
            srcDoc={editorRef.current?.getMarkdown() ?? draftRef.current}
            // Take focus on load so keyboard handlers inside the preview
            // (arrow keys, space, etc. — common in slide decks and demos)
            // actually receive events.
            onLoad={(e) => e.currentTarget.contentWindow?.focus()}
          />
        )}
      </div>

      {conflict && !mergeMode && (
        <div className="conflict-modal-bg" role="dialog" aria-modal="true">
          <div className="conflict-modal">
            <h2>Remote file changed</h2>
            <p>
              The remote file has changed since this editor was opened. Typort will not
              overwrite remote changes silently.
            </p>
            <ConflictDiffPanel
              remote={conflict.remoteContent}
              localGetter={() => editorRef.current?.getMarkdown() ?? draftRef.current}
            />
            <div className="actions">
              <button
                onClick={() => {
                  const draft = editorRef.current?.getMarkdown() ?? draftRef.current;
                  const merged = buildConflictMarkerText(conflict.remoteContent, draft);
                  setMergeMode({ initialMerged: merged });
                  setMergedDraft(merged);
                  setError(null);
                }}
              >Edit &amp; merge…</button>
              <button
                onClick={async () => {
                  const draft = editorRef.current?.getMarkdown() ?? draftRef.current;
                  try {
                    const result = await invoke<SaveSiblingResult>("save_as_conflict", {
                      sessionId,
                      content: draft,
                    });
                    if (result.kind === "ok" && result.path) {
                      setInfo(`Your draft was saved as ${result.path}`);
                    } else if (result.kind === "error") {
                      setError(`Could not save your draft as a sibling file: ${result.message ?? "unknown error"}`);
                      return;
                    }
                  } catch (e) {
                    setError(`save_as_conflict failed: ${String(e)}`);
                    return;
                  }
                  await handleReload();
                }}
              >Keep mine as .conflict.md</button>
              <button className="primary" onClick={handleReload}>Reload remote</button>
              <button onClick={() => setConflict(null)}>Cancel</button>
            </div>
          </div>
        </div>
      )}

      {conflict && mergeMode && (
        <div className="conflict-modal-bg" role="dialog" aria-modal="true">
          <div className="conflict-modal merge-modal">
            <MergeView
              initialMerged={mergeMode.initialMerged}
              draft={mergedDraft}
              onChange={setMergedDraft}
              submitting={mergeSubmitting}
              error={error}
              onCancel={() => {
                setMergeMode(null);
                setError(null);
              }}
              onSave={async () => {
                if (countUnresolvedMarkers(mergedDraft) > 0) return;
                setMergeSubmitting(true);
                setError(null);
                try {
                  const result = await invoke<SaveResult>("save_merged", {
                    sessionId,
                    content: mergedDraft,
                    baseHash: conflict.remoteHash,
                  });
                  if (result.kind === "ok") {
                    if (result.hash) lastSavedHashRef.current = result.hash;
                    editorRef.current?.setMarkdown(mergedDraft);
                    draftRef.current = mergedDraft;
                    setDirty(false);
                    setStatus("saved");
                    setMergeMode(null);
                    setConflict(null);
                    setInfo("Merge saved");
                  } else if (result.kind === "conflict") {
                    setError(
                      "Remote changed again while you were merging. Reload remote and re-merge.",
                    );
                  } else {
                    setError(result.message ?? "save_merged failed");
                  }
                } catch (e) {
                  setError(String(e));
                } finally {
                  setMergeSubmitting(false);
                }
              }}
            />
          </div>
        </div>
      )}
    </div>
  );
}

/* ---------------- merge view ---------------- */

interface MergeViewProps {
  initialMerged: string;
  draft: string;
  onChange: (s: string) => void;
  submitting: boolean;
  error: string | null;
  onCancel: () => void;
  onSave: () => void;
}

function MergeView({
  initialMerged,
  draft,
  onChange,
  submitting,
  error,
  onCancel,
  onSave,
}: MergeViewProps) {
  const taRef = useRef<HTMLTextAreaElement | null>(null);
  const unresolved = useMemo(() => countUnresolvedMarkers(draft), [draft]);
  const dirty = draft !== initialMerged;
  const lineCount = useMemo(() => draft.split("\n").length, [draft]);

  // Auto-focus the textarea when entering merge mode.
  useEffect(() => {
    if (taRef.current) taRef.current.focus();
  }, []);

  return (
    <>
      <h2>Merge edits</h2>
      <p>
        Resolve each <code>&lt;&lt;&lt;&lt;&lt;&lt;&lt; / ======= / &gt;&gt;&gt;&gt;&gt;&gt;&gt;</code> block:
        keep your draft, the remote, both, or hand-edit the result. Save is enabled once
        no markers remain.
      </p>
      <div className="merge-meta">
        <span className={"marker-count" + (unresolved === 0 ? " ok" : " pending")}>
          {unresolved === 0 ? "✓ no markers" : `${unresolved} marker${unresolved === 1 ? "" : "s"} left`}
        </span>
        <span className="marker-spacer" />
        <span className="marker-info">{lineCount} lines{dirty ? " · edited" : ""}</span>
      </div>
      <textarea
        ref={taRef}
        className="merge-textarea"
        spellCheck={false}
        value={draft}
        onChange={(e) => onChange(e.target.value)}
      />
      {error && (
        <div className="merge-error">{error}</div>
      )}
      <div className="actions">
        <button onClick={onCancel} disabled={submitting}>Back</button>
        <button
          className="primary"
          disabled={submitting || unresolved > 0}
          title={unresolved > 0 ? "Remove all conflict markers first" : "Save merged content"}
          onClick={onSave}
        >
          {submitting ? "Saving…" : "Save merged"}
        </button>
      </div>
    </>
  );
}

/* ---------------- conflict diff panel ---------------- */

interface ConflictDiffPanelProps {
  remote: string;
  /**
   * Captured at render time, so the diff reflects exactly what the editor
   * held at the moment the conflict modal appeared. Re-renders when the
   * panel opens, not on every keystroke.
   */
  localGetter: () => string;
}

function ConflictDiffPanel({ remote, localGetter }: ConflictDiffPanelProps) {
  const local = useMemo(() => localGetter(), [localGetter]);
  const [expanded, setExpanded] = useState(true);
  const lines = useMemo(
    () => computeLineDiff(remote, local, { contextLines: 3 }),
    [remote, local],
  );
  const stats = useMemo(() => summarizeDiff(lines), [lines]);

  if (stats.added === 0 && stats.removed === 0) {
    return (
      <div className="conflict-diff empty">
        Local draft and remote are byte-identical (the conflict came from a hash
        race, not a real divergence). Reloading is safe.
      </div>
    );
  }

  return (
    <div className="conflict-diff">
      <div className="conflict-diff-header">
        <button
          className="link"
          onClick={() => setExpanded((v) => !v)}
          aria-expanded={expanded}
        >
          {expanded ? "▾" : "▸"} Diff
        </button>
        <span className="diff-stats">
          <span className="diff-stat removed">−{stats.removed}</span>
          <span className="diff-stat added">+{stats.added}</span>
        </span>
        <span className="diff-legend">
          <span className="legend-removed">− remote</span>
          <span className="legend-added">+ your draft</span>
        </span>
      </div>
      {expanded && (
        <pre className="conflict-diff-body" tabIndex={0}>
          {lines.map((l, i) => (
            <DiffRow key={i} line={l} />
          ))}
        </pre>
      )}
    </div>
  );
}

function DiffRow({ line }: { line: DiffLine }) {
  if (line.kind === "skip") {
    return (
      <div className="diff-line skip">
        <span className="diff-num" />
        <span className="diff-num" />
        <span className="diff-marker"> </span>
        <span className="diff-text">… {line.count} unchanged lines …</span>
      </div>
    );
  }
  const oldNum = "oldNum" in line ? String(line.oldNum) : "";
  const newNum = "newNum" in line ? String(line.newNum) : "";
  const marker = line.kind === "added" ? "+" : line.kind === "removed" ? "−" : " ";
  return (
    <div className={`diff-line ${line.kind}`}>
      <span className="diff-num">{oldNum}</span>
      <span className="diff-num">{newNum}</span>
      <span className="diff-marker">{marker}</span>
      <span className="diff-text">{line.line || " "}</span>
    </div>
  );
}

function makeDebouncer(ms: number): (fn: () => void) => void {
  let timer: ReturnType<typeof setTimeout> | null = null;
  return (fn: () => void) => {
    if (timer) clearTimeout(timer);
    timer = setTimeout(fn, ms);
  };
}

/* ---------------- editor adapter ---------------- */

interface TyportEditor {
  getMarkdown(): string;
  setMarkdown(md: string): void;
  focus(): void;
  destroy(): void;
  /** Code (Monaco) editor only — switch the Shiki theme at runtime. */
  setTheme?(theme: string): void;
  /** Code (Monaco) editor only — update the font size (px). */
  setFontSize?(px: number): void;
  /** Code (Monaco) editor only — force a re-layout. */
  layout?(): void;
}

interface CreateEditorOptions {
  initialContent: string;
  onChange?: (md: string) => void;
  openLink?: (href: string) => void;
}

interface EditorModule {
  createEditor: (host: HTMLElement, opts: CreateEditorOptions) => TyportEditor;
}

let editorModulePromise: Promise<EditorModule> | null = null;

async function loadEditorModule(): Promise<EditorModule> {
  // bust-vite-deps-cache: force re-transform
  if (editorModulePromise) return editorModulePromise;
  editorModulePromise = (async () => {
    try {
      // Style imports
      await import("open-typora/widgets.css");
      await import("open-typora/theme-typora.css");
      const mod = await import("open-typora");
      return mod as unknown as EditorModule;
    } catch {
      // Fallback: a bare textarea if open-typora fails to load (offline, etc.).
      return makeFallbackEditorModule();
    }
  })();
  return editorModulePromise;
}

function makeFallbackEditorModule(): EditorModule {
  return {
    createEditor(host, opts) {
      const ta = document.createElement("textarea");
      ta.value = opts.initialContent;
      ta.style.width = "100%";
      ta.style.height = "70vh";
      ta.style.fontFamily = "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace";
      ta.addEventListener("input", () => opts.onChange?.(ta.value));
      host.innerHTML = "";
      host.appendChild(ta);
      return {
        getMarkdown: () => ta.value,
        setMarkdown: (md: string) => { ta.value = md; },
        focus: () => ta.focus(),
        destroy: () => ta.remove(),
      };
    },
  };
}
