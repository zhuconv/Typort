use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tokio::sync::oneshot;

use crate::menu::MenuContext;
use crate::prefs::{LegacyPrefs, PrefChange, Prefs, PrefsStore};
use crate::AppState;
use crate::protocol::{
    FileReload as PFileReload, FileSave as PFileSave, FileSaveSibling as PFileSaveSibling,
    HubToAgent,
};
use crate::session::{
    PendingReply, ReloadOutcome, SaveOutcome, SaveSiblingOutcome, SessionSnapshot, SessionStatus,
    SessionSummary,
};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppStatus {
    hub_bound: bool,
    hub_address: String,
    token_configured: bool,
    token: Option<String>,
    protocol_version: u32,
    active_sessions: usize,
}

#[tauri::command]
pub fn get_app_status(state: State<'_, AppState>) -> AppStatus {
    let bound = state.hub_address.lock();
    let address = match *bound {
        Some(addr) => format!("http://{addr}"),
        None => state.config.http_url(),
    };
    let active = state.registry.lock().len();
    AppStatus {
        hub_bound: bound.is_some(),
        hub_address: address,
        token_configured: !state.config.token.is_empty(),
        token: if state.config.token.is_empty() {
            None
        } else {
            Some(state.config.token.clone())
        },
        protocol_version: crate::protocol::PROTOCOL_VERSION,
        active_sessions: active,
    }
}

#[tauri::command]
pub fn copy_tunnel_help(state: State<'_, AppState>) -> String {
    format!(
        "ssh -R {port}:127.0.0.1:{port} user@server\n# then on the remote server:\nexport TYPORT_TOKEN={token}\ntyport open /path/to/file.md\n",
        port = state.config.port,
        token = if state.config.token.is_empty() {
            "<token-not-set>"
        } else {
            &state.config.token
        }
    )
}

#[tauri::command]
pub fn list_sessions(state: State<'_, AppState>) -> Vec<SessionSummary> {
    state.registry.lock().list()
}

#[tauri::command]
pub fn get_session(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<SessionSnapshot, String> {
    let reg = state.registry.lock();
    reg.get(&session_id)
        .map(|s| s.snapshot())
        .ok_or_else(|| format!("no such session: {session_id}"))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveResult {
    pub kind: String,
    pub hash: Option<String>,
    pub message: Option<String>,
    pub conflict_content: Option<String>,
    pub conflict_hash: Option<String>,
}

#[tauri::command]
pub async fn save_session(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    content: String,
    reason: Option<String>,
) -> Result<SaveResult, String> {
    do_save(
        &app,
        &state,
        &session_id,
        content,
        reason.unwrap_or_else(|| "autosave".into()),
        None,
    )
    .await
}

/// Save a hand-merged version against a caller-supplied base_hash (typically
/// the remote's hash from the conflict response). Used by the "Edit & merge"
/// branch — without this, save_session would still try to use the session's
/// now-stale base_hash and immediately re-conflict.
#[tauri::command]
pub async fn save_merged(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    content: String,
    base_hash: String,
) -> Result<SaveResult, String> {
    do_save(&app, &state, &session_id, content, "merge".into(), Some(base_hash)).await
}

async fn do_save(
    app: &AppHandle,
    state: &State<'_, AppState>,
    session_id: &str,
    content: String,
    reason: String,
    base_hash_override: Option<String>,
) -> Result<SaveResult, String> {
    let (tx, rx) = oneshot::channel::<SaveOutcome>();

    let (msg, agent_tx) = {
        let mut reg = state.registry.lock();
        let s = reg
            .get_mut(session_id)
            .ok_or_else(|| format!("no such session: {session_id}"))?;
        if s.readonly {
            return Ok(SaveResult::error("session is readonly"));
        }
        let seq = s.next_seq();
        s.pending.insert(seq, PendingReply::Save(tx));
        s.status = SessionStatus::Saving;
        let base_hash = base_hash_override.unwrap_or_else(|| s.base_hash.clone());
        let msg = HubToAgent::Save(PFileSave {
            session_id: session_id.to_string(),
            seq,
            base_hash,
            content,
            reason,
        });
        (msg, s.agent_tx.clone())
    };

    let _ = app.emit(
        "session.status",
        serde_json::json!({ "sessionId": session_id, "status": "saving" }),
    );

    if agent_tx.send(msg).await.is_err() {
        return Err("agent disconnected".into());
    }

    let outcome = tokio::time::timeout(std::time::Duration::from_secs(15), rx)
        .await
        .map_err(|_| "save timed out".to_string())?
        .map_err(|_| "save canceled".to_string())?;

    Ok(match outcome {
        SaveOutcome::Ok { hash, .. } => SaveResult {
            kind: "ok".into(),
            hash: Some(hash),
            message: None,
            conflict_content: None,
            conflict_hash: None,
        },
        SaveOutcome::Conflict {
            current_hash,
            current_content,
            ..
        } => SaveResult {
            kind: "conflict".into(),
            hash: None,
            message: None,
            conflict_content: Some(current_content),
            conflict_hash: Some(current_hash),
        },
        SaveOutcome::Error { message, .. } => SaveResult::error(&message),
    })
}

impl SaveResult {
    fn error(msg: &str) -> Self {
        Self {
            kind: "error".into(),
            hash: None,
            message: Some(msg.into()),
            conflict_content: None,
            conflict_hash: None,
        }
    }
}

#[tauri::command]
pub async fn reload_session(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<SessionSnapshot, String> {
    let (tx, rx) = oneshot::channel::<ReloadOutcome>();

    let agent_tx = {
        let mut reg = state.registry.lock();
        let s = reg
            .get_mut(&session_id)
            .ok_or_else(|| format!("no such session: {session_id}"))?;
        s.pending.insert(0, PendingReply::Reload(tx));
        s.agent_tx.clone()
    };

    let msg = HubToAgent::Reload(PFileReload {
        session_id: session_id.clone(),
    });
    if agent_tx.send(msg).await.is_err() {
        return Err("agent disconnected".into());
    }

    let outcome = tokio::time::timeout(std::time::Duration::from_secs(15), rx)
        .await
        .map_err(|_| "reload timed out".to_string())?
        .map_err(|_| "reload canceled".to_string())?;

    match outcome {
        ReloadOutcome::Ok {
            content, hash, ..
        } => {
            let mut reg = state.registry.lock();
            if let Some(s) = reg.get_mut(&session_id) {
                s.initial_content = content.clone();
                s.base_hash = hash.clone();
                s.status = SessionStatus::Saved;
                Ok(s.snapshot())
            } else {
                Err("session vanished during reload".into())
            }
        }
        ReloadOutcome::Error { message } => Err(message),
    }
}

#[tauri::command]
pub async fn close_session(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
) -> Result<(), String> {
    close_session_internal(&app, state.registry.clone(), &session_id).await;
    Ok(())
}

/// Shared cleanup used by both the explicit close_session command (in-app
/// "Close" button) and the OS-level window-destroyed event handler.
/// Idempotent: if the session is already gone, this is a no-op.
///
/// Side effect: when this drops the session count to 0, the macOS app flips
/// back to menu-bar/accessory mode (no Dock icon). The complement is in
/// window::ensure_session_window when the count goes 0→1.
pub(crate) async fn close_session_internal(
    app: &AppHandle,
    registry: std::sync::Arc<parking_lot::Mutex<crate::session::SessionRegistry>>,
    session_id: &str,
) {
    let agent_tx = {
        let reg = registry.lock();
        reg.get(session_id).map(|s| s.agent_tx.clone())
    };
    if let Some(tx) = agent_tx {
        let _ = tx
            .send(HubToAgent::Close(crate::protocol::SessionClose {
                session_id: session_id.to_string(),
                reason: "editorClosed".into(),
            }))
            .await;
    }
    let remaining = {
        let mut reg = registry.lock();
        reg.remove(session_id);
        reg.len()
    };
    #[cfg(target_os = "macos")]
    {
        if remaining == 0 {
            let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, remaining);
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveSiblingResult {
    pub kind: String,
    pub path: Option<String>,
    pub message: Option<String>,
}

/// Write the editor's current draft as a `.typort-conflict-<ts>.md` sibling
/// next to the originally-opened path. The agent picks the timestamped
/// suffix; the hub never specifies an arbitrary path. This is the "Keep mine"
/// branch of the conflict-resolution UI.
#[tauri::command]
pub async fn save_as_conflict(
    state: State<'_, AppState>,
    session_id: String,
    content: String,
) -> Result<SaveSiblingResult, String> {
    let (tx, rx) = oneshot::channel::<SaveSiblingOutcome>();

    let (msg, agent_tx) = {
        let mut reg = state.registry.lock();
        let s = reg
            .get_mut(&session_id)
            .ok_or_else(|| format!("no such session: {session_id}"))?;
        let seq = s.next_seq();
        s.pending.insert(seq, PendingReply::SaveSibling(tx));
        let msg = HubToAgent::SaveSibling(PFileSaveSibling {
            session_id: session_id.clone(),
            seq,
            content,
        });
        (msg, s.agent_tx.clone())
    };

    if agent_tx.send(msg).await.is_err() {
        return Err("agent disconnected".into());
    }

    let outcome = tokio::time::timeout(std::time::Duration::from_secs(15), rx)
        .await
        .map_err(|_| "saveSibling timed out".to_string())?
        .map_err(|_| "saveSibling canceled".to_string())?;

    Ok(match outcome {
        SaveSiblingOutcome::Ok { path, .. } => SaveSiblingResult {
            kind: "ok".into(),
            path: Some(path),
            message: None,
        },
        SaveSiblingOutcome::Error { message } => SaveSiblingResult {
            kind: "error".into(),
            path: None,
            message: Some(message),
        },
    })
}

/// View prefs for a window that just opened; `legacy` is what it found in
/// localStorage, where older versions kept the theme and font size.
#[tauri::command]
pub fn get_prefs(
    app: AppHandle,
    prefs: State<'_, PrefsStore>,
    legacy: Option<LegacyPrefs>,
) -> Prefs {
    let prefs = prefs.get_or_migrate(legacy);
    crate::menu::refresh(&app, &prefs);
    prefs
}

/// A preference change from a window's ⋯ menu, by menu item id
/// (`toggle-title-bar`, …). The result reaches every window as an event.
#[tauri::command]
pub fn change_pref(app: AppHandle, id: String) -> Result<(), String> {
    let change =
        PrefChange::from_menu_id(&id).ok_or_else(|| format!("unknown pref change: {id}"))?;
    crate::menu::change_prefs(&app, &change);
    Ok(())
}

/// What the calling editor window can do, for enabling menu bar items.
#[tauri::command]
pub fn set_menu_context(app: AppHandle, window: WebviewWindow, context: MenuContext) {
    crate::menu::set_context(&app, window.label(), context);
}

/// Light or dark for the calling window only; `null` follows the system.
#[tauri::command]
pub fn set_window_appearance(window: WebviewWindow, appearance: Option<crate::chrome::Appearance>) {
    crate::chrome::set_appearance(&window, appearance);
}

/// How tall the page's title bar is, to center the traffic lights in it.
#[tauri::command]
pub fn title_bar_height(window: WebviewWindow) -> f64 {
    crate::chrome::title_bar_height(&window)
}

#[tauri::command]
pub fn set_traffic_lights_visible(window: WebviewWindow, visible: bool) {
    crate::chrome::set_traffic_lights_visible(&window, visible);
}

/// Whether the calling window has edits the server doesn't: the dot in its
/// close button, and what keeps the window when its file is opened again
/// after its agent has gone.
#[tauri::command]
pub fn set_document_edited(window: WebviewWindow, edited: bool) {
    window.state::<crate::window::EditorWindows>().set_edited(window.label(), edited);
    crate::chrome::set_document_edited(&window, edited);
}

#[tauri::command]
pub fn copy_text(app: AppHandle, text: String) {
    crate::chrome::copy_text(&app, text);
}
