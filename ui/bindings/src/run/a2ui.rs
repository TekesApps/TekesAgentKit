//! Session-scoped A2UI 1.0 authorization binding, Kernel preset preflight,
//! and validated outbound action follow-up submission.

use super::{
    RunUiState, RunWorkbenchBinding, authoritative_archived_info, clear_session_error_if_not_newer,
    parse_rfc3339_ms, record_session_error,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::{Arc, Mutex},
};
use tekes_agent_contract::{
    CreateSessionRequest, Error, PromptMode, PromptRequest, Result, SessionPresetResolution,
    a2ui::{A2UI_PROTOCOL_VERSION, prepare_preflight, verify_resolution},
    require,
};
use tekes_agent_presentation::{
    ComposerDestination, RunController, RunScope, historical_read_only_reason,
};
use tekes_agent_session::{ConnectionState, SessionRuntime};

const MAX_A2UI_ACTION_RAW_BYTES: usize = 64 * 1024;
const MAX_ACTION_KEY_BYTES: usize = 256;

/// Mirrors TekesUI v0.6.0 `A2uiOutboundMessage::Action(A2uiActionPayload)` wire JSON.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct A2uiActionEnvelope {
    version: String,
    action: A2uiActionPayload,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct A2uiActionPayload {
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_message: Option<String>,
    surface_id: String,
    source_component_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    catalog_id: Option<String>,
    timestamp: String,
    context: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    metadata: Option<Value>,
}

pub(super) type A2uiBindCallback = Arc<dyn Fn(&str, bool) -> bool + Send + Sync>;

#[derive(Clone)]
pub(super) struct A2uiConfigSnapshot {
    pub(super) generation: u64,
    pub(super) kernel_prompt: Option<String>,
    pub(super) bind: Option<A2uiBindCallback>,
}

impl A2uiConfigSnapshot {
    pub(super) fn is_opt_in(&self) -> bool {
        self.kernel_prompt.is_some() || self.bind.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct A2uiAuthorizedSession {
    pub(super) scope: RunScope,
    pub(super) connection_epoch: u64,
    pub(super) config_generation: u64,
    pub(super) bound_via_callback: bool,
}

#[derive(Default)]
pub(super) struct A2uiState {
    pub(super) config_generation: u64,
    pub(super) kernel_prompt: Option<String>,
    pub(super) bind: Option<A2uiBindCallback>,
    pub(super) authorized: Option<A2uiAuthorizedSession>,
    pub(super) submitted_action_keys: BTreeSet<(String, String, String)>,
    pub(super) last_fallback_reason: Option<String>,
}

impl A2uiState {
    pub(super) fn snapshot_config(&self) -> A2uiConfigSnapshot {
        A2uiConfigSnapshot {
            generation: self.config_generation,
            kernel_prompt: self.kernel_prompt.clone(),
            bind: self.bind.clone(),
        }
    }

    pub(super) fn take_revoke_locked(&mut self) -> Option<(A2uiBindCallback, String)> {
        let auth = self.authorized.take()?;
        self.submitted_action_keys.clear();
        if auth.bound_via_callback {
            self.bind
                .as_ref()
                .map(|cb| (Arc::clone(cb), auth.scope.session_id))
        } else {
            None
        }
    }

    pub(super) fn revoke_if_session_matches_locked(
        &mut self,
        session_id: &str,
    ) -> Option<(A2uiBindCallback, String)> {
        if self
            .authorized
            .as_ref()
            .is_some_and(|auth| auth.scope.session_id == session_id)
        {
            self.take_revoke_locked()
        } else {
            None
        }
    }

    pub(super) fn revoke_if_session_differs_locked(
        &mut self,
        session_id: &str,
    ) -> Option<(A2uiBindCallback, String)> {
        if self
            .authorized
            .as_ref()
            .is_some_and(|auth| auth.scope.session_id != session_id)
        {
            self.take_revoke_locked()
        } else {
            None
        }
    }

    pub(super) fn revoke_all_on_drop_locked(&mut self) -> Option<(A2uiBindCallback, String)> {
        self.config_generation = self.config_generation.saturating_add(1);
        self.kernel_prompt = None;
        let bind = self.bind.take();
        let auth = self.authorized.take();
        self.submitted_action_keys.clear();
        match (auth, bind) {
            (Some(auth), Some(cb)) if auth.bound_via_callback => Some((cb, auth.scope.session_id)),
            _ => None,
        }
    }
}

/// Invokes a deferred session-grant revocation strictly outside any `MutexGuard`.
pub(super) fn invoke_revoke(revoke: Option<(A2uiBindCallback, String)>) {
    if let Some((bind, session_id)) = revoke {
        let _ = bind(&session_id, false);
    }
}

impl RunWorkbenchBinding {
    /// Installs or clears A2UI 1.0 session authorization for this connection binding.
    ///
    /// Passing `(None, None)` disables A2UI and immediately revokes any active grant.
    /// `bind` is a lightweight synchronous per-connection callback `(session_id, grant) -> ok`.
    /// Non-Kernel endpoints pass `(None, Some(bind))`; Kernel endpoints also pass `kernel_prompt`.
    pub fn set_a2ui(
        &self,
        kernel_prompt: Option<String>,
        bind: Option<Arc<dyn Fn(&str, bool) -> bool + Send + Sync>>,
    ) {
        let normalized_prompt = kernel_prompt.and_then(|p| (!p.trim().is_empty()).then_some(p));
        let prev_revoke = {
            let mut guard = self.ui.lock().expect("run ui lock");
            guard.a2ui.config_generation = guard.a2ui.config_generation.saturating_add(1);
            let prev_revoke = guard.a2ui.take_revoke_locked();
            guard.a2ui.submitted_action_keys.clear();
            guard.a2ui.last_fallback_reason = None;
            if guard.dropped {
                guard.a2ui.kernel_prompt = None;
                guard.a2ui.bind = None;
            } else {
                guard.a2ui.kernel_prompt = normalized_prompt;
                guard.a2ui.bind = bind;
                guard.revision = guard.revision.saturating_add(1);
            }
            prev_revoke
        };
        invoke_revoke(prev_revoke);
        self.wake.wake();
    }

    /// Returns the most recent reason A2UI was skipped/degraded during session creation, if any.
    pub fn a2ui_fallback_reason(&self) -> Option<String> {
        self.ui
            .lock()
            .expect("run ui lock")
            .a2ui
            .last_fallback_reason
            .clone()
    }

    /// Returns the currently authorized foreground session scope and connection epoch,
    /// revoking immediately if the session switched, reconnected, archived, became read-only,
    /// or was revoked.
    pub fn a2ui_scope(&self) -> Option<(RunScope, u64)> {
        let auth = {
            let guard = self.ui.lock().expect("run ui lock");
            if guard.dropped {
                return None;
            }
            guard.a2ui.authorized.clone()?
        };
        let current_dest = self
            .controller
            .snapshot()
            .selection
            .as_ref()
            .map(|t| t.destination.clone());
        let runtime_state = inspect_session_live_state(&self.runtime, &auth.scope);
        let revoke = {
            let mut guard = self.ui.lock().expect("run ui lock");
            if guard.a2ui.authorized.as_ref() != Some(&auth) {
                return None;
            }
            if is_auth_still_valid(&guard, &auth, current_dest.as_ref(), &runtime_state) {
                return Some((auth.scope.clone(), auth.connection_epoch));
            }
            let revoke = guard.a2ui.take_revoke_locked();
            guard.revision = guard.revision.saturating_add(1);
            revoke
        };
        invoke_revoke(revoke);
        self.wake.wake();
        None
    }

    /// Validates and submits a direct form-click A2UI 1.0 `action` envelope as a visible
    /// structured follow-up message on the original authorized session without touching the
    /// user's Composer draft. Never retries automatically.
    pub fn submit_a2ui_action(
        &self,
        scope: &RunScope,
        epoch: u64,
        key: &str,
        raw: &str,
    ) -> Result<()> {
        scope.validate()?;
        require(
            scope.session_id == scope.thread_id,
            "A2UI actions require a foreground main session",
        )?;
        let trimmed_key = key.trim();
        require(
            !trimmed_key.is_empty()
                && trimmed_key == key
                && key.len() <= MAX_ACTION_KEY_BYTES
                && !key.chars().any(char::is_control),
            "Invalid A2UI action key",
        )?;
        let validated = validate_and_format_a2ui_action(key, raw)?;
        let dedup_key = (
            key.to_owned(),
            validated.source_component_id.clone(),
            validated.action_name.clone(),
        );
        let visible_text = validated.visible_text;

        let current_auth = self.a2ui_scope();
        require(
            current_auth
                .as_ref()
                .is_some_and(|(auth_scope, auth_epoch)| {
                    auth_scope == scope && *auth_epoch == epoch
                }),
            "A2UI action rejected: session authorization expired or scope/epoch mismatch",
        )?;

        self.runtime.inspect(|state| {
            require(
                state.connection == ConnectionState::Ready
                    && state.connection_epoch == epoch
                    && state.endpoint_capabilities.supports("session.prompt"),
                "A2UI action endpoint is unavailable or connection epoch changed",
            )
        })?;

        let (expected_auth, start_error_seq) = {
            let mut guard = self.ui.lock().expect("run ui lock");
            require(!guard.dropped, "A2UI binding has been dropped")?;
            let Some(auth) = guard.a2ui.authorized.clone() else {
                return Err(Error::Protocol("A2UI session is not authorized".into()));
            };
            require(
                auth.scope == *scope
                    && auth.connection_epoch == epoch
                    && auth.config_generation == guard.a2ui.config_generation,
                "A2UI action rejected: session authorization expired or changed",
            )?;
            if guard
                .controls_for_read(Some(&scope.session_id))
                .pending_approval
                .is_some()
            {
                return Err(Error::Protocol(
                    "Action not sent while permissions were changing. Try again.".into(),
                ));
            }
            require(
                guard.a2ui.submitted_action_keys.insert(dedup_key),
                "Duplicate A2UI action ignored",
            )?;
            let start_error_seq = guard
                .session_errors
                .get(&scope.session_id)
                .map_or(0, |entry| entry.seq);
            (auth, start_error_seq)
        };

        let prompt_req = PromptRequest {
            session_id: scope.session_id.clone(),
            mode: PromptMode::Queue,
            content: vec![json!({ "type": "text", "text": visible_text })],
            client_time_zone: None,
        };
        let payload = serde_json::to_value(prompt_req)?;
        let rpc_id = format!(
            "a2ui-action-{epoch}-{}",
            short_action_digest(
                &scope.session_id,
                key,
                &validated.source_component_id,
                &validated.action_name,
            )
        );
        let runtime = Arc::clone(&self.runtime);
        let controller = Arc::clone(&self.controller);
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        let target_scope = scope.clone();
        self.handle.spawn(async move {
            let sid = target_scope.session_id.clone();
            let ui_check = Arc::clone(&ui);
            let controller_check = Arc::clone(&controller);
            let scope_check = target_scope.clone();
            let outcome = runtime
                .call_optional_at_epoch_with_validation(
                    epoch,
                    "session.prompt",
                    payload,
                    &rpc_id,
                    move || {
                        let current_dest = controller_check
                            .snapshot()
                            .selection
                            .as_ref()
                            .map(|t| t.destination.clone());
                        let guard = ui_check.lock().expect("run ui lock");
                        require(
                            !guard.dropped
                                && guard.a2ui.authorized.as_ref() == Some(&expected_auth)
                                && expected_auth.config_generation == guard.a2ui.config_generation
                                && current_dest
                                    == Some(ComposerDestination::Run { scope: scope_check }),
                            "A2UI action authorization revoked before admission",
                        )
                    },
                )
                .await
                .and_then(|reply| {
                    require(
                        reply["accepted"] == true,
                        "A2UI action prompt admission was not confirmed",
                    )
                });
            match outcome {
                Ok(()) => {
                    clear_session_error_if_not_newer(&ui, &sid, start_error_seq);
                }
                Err(err) => {
                    // Never remove the dedup key or auto-retry an uncertain/failed action.
                    let msg = format!("Action failed: {}", err.user_facing_message());
                    record_session_error(&ui, &sid, Some(msg));
                }
            }
            wake.wake();
        });
        self.bump_ui();
        Ok(())
    }
}

struct LiveSessionState {
    ready: bool,
    connection_epoch: u64,
    archived: bool,
    read_only: bool,
    endpoint_matches: bool,
}

fn inspect_session_live_state(runtime: &SessionRuntime, scope: &RunScope) -> LiveSessionState {
    runtime.inspect(|store| {
        let (_, archived) = authoritative_archived_info(store, &scope.session_id);
        let read_only = store
            .sessions
            .get(&scope.session_id)
            .and_then(historical_read_only_reason)
            .is_some();
        let endpoint_matches =
            store.endpoint_id.is_empty() || store.endpoint_id == scope.endpoint_id;
        LiveSessionState {
            ready: store.connection == ConnectionState::Ready,
            connection_epoch: store.connection_epoch,
            archived,
            read_only,
            endpoint_matches,
        }
    })
}

fn is_auth_still_valid(
    guard: &RunUiState,
    auth: &A2uiAuthorizedSession,
    current_dest: Option<&ComposerDestination>,
    live: &LiveSessionState,
) -> bool {
    !guard.dropped
        && live.ready
        && live.connection_epoch == auth.connection_epoch
        && live.endpoint_matches
        && !live.archived
        && !live.read_only
        && auth.config_generation == guard.a2ui.config_generation
        && auth.scope.endpoint_id == guard.endpoint_id
        && auth.scope.session_id == auth.scope.thread_id
        && current_dest
            == Some(&ComposerDestination::Run {
                scope: auth.scope.clone(),
            })
}

/// Reconciles active A2UI authorization against live controller selection and runtime state.
/// Returns `true` only when an existing authorization was revoked.
pub(super) fn reconcile_a2ui_authorization(
    runtime: &SessionRuntime,
    controller: &RunController,
    ui: &Mutex<RunUiState>,
) -> bool {
    let auth = {
        let guard = ui.lock().expect("run ui lock");
        let Some(auth) = guard.a2ui.authorized.clone() else {
            return false;
        };
        if guard.dropped { None } else { Some(auth) }
    };
    let (revoke, revoked_any) = match auth {
        None => {
            let mut guard = ui.lock().expect("run ui lock");
            let had_auth = guard.a2ui.authorized.is_some();
            let revoke = guard.a2ui.take_revoke_locked();
            if had_auth {
                guard.revision = guard.revision.saturating_add(1);
            }
            (revoke, had_auth)
        }
        Some(auth) => {
            let current_dest = controller
                .snapshot()
                .selection
                .as_ref()
                .map(|t| t.destination.clone());
            let live = inspect_session_live_state(runtime, &auth.scope);
            let mut guard = ui.lock().expect("run ui lock");
            if guard.a2ui.authorized.as_ref() != Some(&auth) {
                return false;
            }
            if is_auth_still_valid(&guard, &auth, current_dest.as_ref(), &live) {
                return false;
            }
            let revoke = guard.a2ui.take_revoke_locked();
            guard.revision = guard.revision.saturating_add(1);
            (revoke, true)
        }
    };
    invoke_revoke(revoke);
    revoked_any
}

fn record_fallback_reason(ui: &Mutex<RunUiState>, reason: String) {
    eprintln!("AgentKit A2UI Kernel preset skipped: {reason}");
    let mut guard = ui.lock().expect("run ui lock");
    guard.a2ui.last_fallback_reason = Some(reason);
    guard.revision = guard.revision.saturating_add(1);
}

fn clear_fallback_reason(ui: &Mutex<RunUiState>) {
    let mut guard = ui.lock().expect("run ui lock");
    if guard.a2ui.last_fallback_reason.take().is_some() {
        guard.revision = guard.revision.saturating_add(1);
    }
}

/// Composes the Kernel A2UI inline duty layer using `tekes_agent_contract::a2ui::prepare_preflight`
/// and verifies the `session.presets.resolve` response with `verify_resolution`.
///
/// Always returns the original unmodified request when `kernel_prompt` is `None`, when the
/// target harness is not Kernel, when the request is `Auto` (without explicit identity/preset),
/// or when composition/preflight fails. Never calls `session.create`.
pub(super) async fn prepare_create_request_for_a2ui(
    runtime: &SessionRuntime,
    ui: &Mutex<RunUiState>,
    harness_kind: &str,
    start_epoch: u64,
    config: &A2uiConfigSnapshot,
    original_req: CreateSessionRequest,
) -> (CreateSessionRequest, bool) {
    let Some(prompt) = config.kernel_prompt.as_deref() else {
        return (original_req, false);
    };
    if harness_kind != "native" {
        record_fallback_reason(
            ui,
            format!("kernel_prompt is only valid for native Kernel harness, got '{harness_kind}'"),
        );
        return (original_req, false);
    }

    let prepared = match prepare_preflight(&original_req, prompt) {
        Ok(prepared) => prepared,
        Err(reason) => {
            record_fallback_reason(ui, reason);
            return (original_req, false);
        }
    };

    let can_resolve = runtime.inspect(|state| {
        state.connection == ConnectionState::Ready
            && state.connection_epoch == start_epoch
            && state
                .endpoint_capabilities
                .supports("session.presets.resolve")
    });
    if !can_resolve {
        record_fallback_reason(
            ui,
            "endpoint is not ready or does not support session.presets.resolve".into(),
        );
        return (original_req, false);
    }

    let preview_payload = match serde_json::to_value(&prepared.preview) {
        Ok(val) => val,
        Err(err) => {
            record_fallback_reason(
                ui,
                format!("failed to encode preset preview request: {err}"),
            );
            return (original_req, false);
        }
    };
    let rpc_id = format!("a2ui-preset-resolve-{}", uuid::Uuid::new_v4());
    let raw_resolution = match runtime
        .call_at_epoch(
            start_epoch,
            "session.presets.resolve",
            preview_payload,
            &rpc_id,
        )
        .await
    {
        Ok(val) => val,
        Err(err) => {
            record_fallback_reason(
                ui,
                format!(
                    "session.presets.resolve failed: {}",
                    err.user_facing_message()
                ),
            );
            return (original_req, false);
        }
    };
    let resolution: SessionPresetResolution = match serde_json::from_value(raw_resolution) {
        Ok(res) => res,
        Err(err) => {
            record_fallback_reason(
                ui,
                format!("invalid session.presets.resolve payload: {err}"),
            );
            return (original_req, false);
        }
    };
    if let Err(reason) = verify_resolution(&original_req, &prepared, &resolution) {
        record_fallback_reason(ui, reason);
        return (original_req, false);
    }

    let still_ready = runtime.inspect(|state| {
        state.connection == ConnectionState::Ready && state.connection_epoch == start_epoch
    });
    let config_valid = {
        let guard = ui.lock().expect("run ui lock");
        !guard.dropped && guard.a2ui.config_generation == config.generation
    };
    if !still_ready || !config_valid {
        record_fallback_reason(
            ui,
            "A2UI configuration or connection epoch changed during preset preflight".into(),
        );
        return (original_req, false);
    }

    clear_fallback_reason(ui);
    (prepared.request, true)
}

/// Authorizes a freshly created foreground session strictly after its authoritative
/// `session_id` is selected and before the first prompt is dispatched.
#[allow(clippy::too_many_arguments)]
pub(super) fn authorize_created_foreground_session(
    runtime: &SessionRuntime,
    controller: &RunController,
    ui: &Mutex<RunUiState>,
    wake: &dyn crate::UiWakeNotifier,
    scope: &RunScope,
    start_epoch: u64,
    config: &A2uiConfigSnapshot,
    kernel_prompt_applied: bool,
) {
    if !config.is_opt_in() || scope.session_id != scope.thread_id || scope.validate().is_err() {
        return;
    }
    if config.kernel_prompt.is_some() && !kernel_prompt_applied {
        return;
    }

    let can_proceed = || {
        let current_dest = controller
            .snapshot()
            .selection
            .as_ref()
            .map(|t| t.destination.clone());
        let live = inspect_session_live_state(runtime, scope);
        let guard = ui.lock().expect("run ui lock");
        !guard.dropped
            && guard.a2ui.config_generation == config.generation
            && scope.endpoint_id == guard.endpoint_id
            && live.ready
            && live.connection_epoch == start_epoch
            && live.endpoint_matches
            && !live.archived
            && !live.read_only
            && current_dest
                == Some(ComposerDestination::Run {
                    scope: scope.clone(),
                })
    };
    if !can_proceed() {
        return;
    }

    let bound_via_callback = if let Some(bind_fn) = &config.bind {
        if !bind_fn(&scope.session_id, true) {
            return;
        }
        true
    } else {
        false
    };

    let current_dest = controller
        .snapshot()
        .selection
        .as_ref()
        .map(|t| t.destination.clone());
    let live = inspect_session_live_state(runtime, scope);
    let (prev_revoke, rolled_back) = {
        let mut guard = ui.lock().expect("run ui lock");
        let still_valid = !guard.dropped
            && guard.a2ui.config_generation == config.generation
            && scope.endpoint_id == guard.endpoint_id
            && live.ready
            && live.connection_epoch == start_epoch
            && live.endpoint_matches
            && !live.archived
            && !live.read_only
            && current_dest
                == Some(ComposerDestination::Run {
                    scope: scope.clone(),
                });
        if still_valid {
            let prev = guard.a2ui.take_revoke_locked();
            guard.a2ui.authorized = Some(A2uiAuthorizedSession {
                scope: scope.clone(),
                connection_epoch: start_epoch,
                config_generation: config.generation,
                bound_via_callback,
            });
            guard.a2ui.submitted_action_keys.clear();
            guard.revision = guard.revision.saturating_add(1);
            (prev, false)
        } else {
            (None, true)
        }
    };
    if rolled_back {
        if bound_via_callback && let Some(bind_fn) = &config.bind {
            let _ = bind_fn(&scope.session_id, false);
        }
        return;
    }
    invoke_revoke(prev_revoke);
    wake.wake();
}

struct ValidatedAction {
    source_component_id: String,
    action_name: String,
    visible_text: String,
}

fn short_action_digest(
    session_id: &str,
    creator_key: &str,
    source_component_id: &str,
    action_name: &str,
) -> String {
    use fmt::Write as _;
    let mut hasher = Sha256::new();
    hasher.update(session_id.as_bytes());
    hasher.update([0u8]);
    hasher.update(creator_key.as_bytes());
    hasher.update([0u8]);
    hasher.update(source_component_id.as_bytes());
    hasher.update([0u8]);
    hasher.update(action_name.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(24);
    for byte in &digest[..12] {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn require_non_empty_single_line(value: &str, label: &str) -> Result<()> {
    let trimmed = value.trim();
    require(
        !trimmed.is_empty() && !value.chars().any(char::is_control),
        label,
    )
}

fn replace_ascii_tag_ci(input: &str, needle: &str, replacement: &str) -> String {
    let hay = input.as_bytes();
    let pat = needle.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let mut last = 0;
    while i + pat.len() <= hay.len() {
        if hay[i..i + pat.len()].eq_ignore_ascii_case(pat) {
            out.push_str(&input[last..i]);
            out.push_str(replacement);
            i += pat.len();
            last = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&input[last..]);
    out
}

fn escape_json_for_markdown(json: String) -> String {
    let out = json.replace("```", "\\u0060\\u0060\\u0060");
    let out = replace_ascii_tag_ci(&out, "<a2ui-json>", "\\u003ca2ui-json\\u003e");
    replace_ascii_tag_ci(&out, "</a2ui-json>", "\\u003c/a2ui-json\\u003e")
}

/// Validates the TekesUI v0.6.0 `action` wire envelope and formats it as a visible
/// structured follow-up message without rejecting normal user form content.
fn validate_and_format_a2ui_action(key: &str, raw: &str) -> Result<ValidatedAction> {
    require(
        !raw.trim().is_empty() && raw.len() <= MAX_A2UI_ACTION_RAW_BYTES && !raw.contains('\0'),
        "A2UI action payload is empty, oversized, or contains NUL bytes",
    )?;
    let envelope: A2uiActionEnvelope = serde_json::from_str(raw)
        .map_err(|err| Error::Protocol(format!("Invalid A2UI action envelope: {err}")))?;
    require(
        envelope.version == A2UI_PROTOCOL_VERSION,
        "A2UI action version must be '1.0'",
    )?;
    let action = &envelope.action;
    require_non_empty_single_line(&action.name, "Invalid A2UI action name")?;
    require_non_empty_single_line(&action.surface_id, "Invalid A2UI action surfaceId")?;
    require_non_empty_single_line(
        &action.source_component_id,
        "Invalid A2UI action sourceComponentId",
    )?;
    require(
        parse_rfc3339_ms(&action.timestamp).is_some(),
        "Invalid A2UI action timestamp",
    )?;
    if let Some(catalog_id) = &action.catalog_id {
        require_non_empty_single_line(catalog_id, "Invalid A2UI action catalogId")?;
    }

    let safe_json = escape_json_for_markdown(serde_json::to_string(&envelope)?);
    let mut header = format!(
        "[A2UI Action] {} (surface: {}, source: {}, eventKey: {key})",
        action.name, action.surface_id, action.source_component_id
    );
    if let Some(msg) = action.user_message.as_deref() {
        let single_line: String = msg
            .chars()
            .map(|c| if matches!(c, '\r' | '\n') { ' ' } else { c })
            .collect();
        let trimmed = single_line.trim();
        if !trimmed.is_empty() {
            header.push('\n');
            header.push_str(trimmed);
        }
    }
    Ok(ValidatedAction {
        source_component_id: action.source_component_id.trim().to_owned(),
        action_name: action.name.trim().to_owned(),
        visible_text: format!("{header}\n```json\n{safe_json}\n```"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use futures_util::{StreamExt, stream};
    use std::time::Duration;
    use tekes_agent_contract::{
        EndpointCapabilities, EndpointConnector, FrameStream, HistoryPage, HistoryRequest,
        HostDescription, SessionEndpoint, SessionPreset, StreamTarget,
        a2ui::{KERNEL_A2UI_LAYER_ID, with_kernel_prompt},
        unsupported,
    };

    const SAMPLE_ACTION_JSON: &str = r#"{"version":"1.0","action":{"name":"submitTicket","userMessage":"提交工单","surfaceId":"ticket-1","sourceComponentId":"submit_btn","timestamp":"2026-12-25T06:00:00Z","context":{"summary":"登录失败","priority":["high"]}}}"#;

    #[derive(Default)]
    struct MockServerState {
        calls: Vec<(String, Value)>,
        prompt_calls: Vec<Value>,
        prompt_rpc_ids: Vec<String>,
        create_calls: Vec<Value>,
        resolve_calls: Vec<Value>,
        resolve_error: Option<Value>,
        next_session: u64,
        sessions: Vec<String>,
    }

    struct MockConnector {
        endpoint_id: String,
        product_name: String,
        caps: EndpointCapabilities,
        state: Arc<Mutex<MockServerState>>,
    }

    #[async_trait]
    impl EndpointConnector for MockConnector {
        async fn connect(&self) -> Result<Arc<dyn SessionEndpoint>> {
            Ok(Arc::new(MockEndpoint {
                endpoint_id: self.endpoint_id.clone(),
                host: serde_json::from_value(json!({
                    "protocolVersion": 4,
                    "product": { "name": self.product_name, "version": "1.0.0" },
                    "capabilities": [
                        "session-journal",
                        "actionable-sync",
                        "session-control-sync",
                        "session-inventory-sync"
                    ],
                    "cwd": "/fixture",
                    "home": "/fixture",
                    "attachedSessions": 0,
                    "canOpenPath": false
                }))
                .unwrap(),
                caps: self.caps.clone(),
                state: Arc::clone(&self.state),
            }))
        }
    }

    struct MockEndpoint {
        endpoint_id: String,
        host: HostDescription,
        caps: EndpointCapabilities,
        state: Arc<Mutex<MockServerState>>,
    }

    #[async_trait]
    impl SessionEndpoint for MockEndpoint {
        fn identity(&self) -> &str {
            &self.endpoint_id
        }

        fn host(&self) -> &HostDescription {
            &self.host
        }

        fn capabilities(&self) -> EndpointCapabilities {
            self.caps.clone()
        }

        async fn follow(&self, target: StreamTarget) -> Result<FrameStream> {
            match target {
                StreamTarget::SessionInventory => {
                    let items: Vec<Value> = self
                        .state
                        .lock()
                        .unwrap()
                        .sessions
                        .iter()
                        .map(|sid| {
                            json!({
                                "sessionId": sid,
                                "title": sid,
                                "cwd": "/fixture",
                                "running": false,
                                "blank": false,
                                "status": "active",
                                "updatedAt": 100
                            })
                        })
                        .collect();
                    Ok(Box::pin(
                        stream::once(async move {
                            Ok(json!({
                                "type": "baseline",
                                "generation": "g1",
                                "snapshot": { "items": items }
                            }))
                        })
                        .chain(stream::pending()),
                    ))
                }
                StreamTarget::SessionControl => Ok(Box::pin(
                    stream::once(async {
                        Ok(json!({
                            "type": "baseline",
                            "generation": "g1",
                            "snapshot": { "queues": [], "jobs": [], "projections": [] }
                        }))
                    })
                    .chain(stream::pending()),
                )),
                StreamTarget::Actionables => Ok(Box::pin(
                    stream::once(async { Ok(json!({ "type": "reset", "generation": "g1" })) })
                        .chain(stream::pending()),
                )),
                StreamTarget::SessionJournal { address, .. } => {
                    let frame = json!({
                        "type": "snapshot",
                        "snapshot": {
                            "sessionId": address.session_id,
                            "generation": "g1",
                            "historyRevision": "rev-1",
                            "throughSequence": -1,
                            "windowLimit": 200,
                            "entries": [],
                            "hasMoreBefore": false
                        }
                    });
                    Ok(Box::pin(
                        stream::once(async move { Ok(frame) }).chain(stream::pending()),
                    ))
                }
                _ => Err(unsupported("unsupported stream")),
            }
        }

        async fn history_page(&self, request: HistoryRequest) -> Result<HistoryPage> {
            Ok(HistoryPage {
                session_id: request.session_id,
                through_sequence: -1,
                entries: Vec::new(),
                has_more_before: false,
            })
        }

        async fn respond(&self, _: &str, _: i64, _: Value) -> Result<()> {
            Ok(())
        }

        async fn call(&self, method: &str, payload: Value, rpc_id: &str) -> Result<Value> {
            let mut st = self.state.lock().unwrap();
            st.calls.push((method.to_owned(), payload.clone()));
            match method {
                "session.create" => {
                    st.create_calls.push(payload.clone());
                    st.next_session += 1;
                    let sid = payload["sessionId"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("created-{}", st.next_session));
                    st.sessions.push(sid.clone());
                    Ok(json!({ "sessionId": sid }))
                }
                "session.prompt" => {
                    st.prompt_rpc_ids.push(rpc_id.to_owned());
                    st.prompt_calls.push(payload);
                    Ok(json!({ "accepted": true }))
                }
                "session.presets.describe" => Ok(json!({
                    "format": 1,
                    "renderVersion": 1,
                    "bases": [
                        { "id": "general", "identity": "General identity", "rules": "General rules" },
                        { "id": "blank" }
                    ],
                    "kernelLayers": [
                        { "kind": "kernel", "id": "coding", "version": "1", "title": "Coding" }
                    ],
                    "limits": {
                        "maxLayers": 8,
                        "maxIdBytes": 64,
                        "maxVersionBytes": 32,
                        "maxIdentityBytes": 4096,
                        "maxDutyBytes": 16384,
                        "maxTextBytes": 32768,
                        "maxTools": 32,
                        "maxMcpServers": 16,
                        "maxMcpToolsPerServer": 64,
                        "maxSkills": 32
                    },
                    "invalidReasons": [],
                    "selectableTools": ["read", "write"]
                })),
                "session.presets.resolve" => {
                    st.resolve_calls.push(payload.clone());
                    if let Some(err) = st.resolve_error.clone() {
                        return Err(Error::Remote(err));
                    }
                    let layers = payload["preset"]["layers"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    let mut summaries = Vec::new();
                    let mut text = String::new();
                    for layer in &layers {
                        let kind = layer["kind"].as_str().unwrap_or("inline");
                        let id = layer["id"].as_str().unwrap_or("");
                        let version = layer["version"].as_str().unwrap_or("1");
                        summaries.push(json!({ "kind": kind, "id": id, "version": version }));
                        if let Some(duty) = layer["duty"].as_str() {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(duty);
                        }
                    }
                    Ok(json!({
                        "base": "general",
                        "layers": summaries,
                        "presetText": text,
                        "digest": "sha256:resolved"
                    }))
                }
                _ => Ok(json!({ "ok": true })),
            }
        }

        async fn close(&self) {}
    }

    fn setup_binding(
        rt: &tokio::runtime::Runtime,
        endpoint_id: &str,
        product_name: &str,
        caps: &[&str],
        initial_sessions: Vec<String>,
    ) -> (
        Arc<SessionRuntime>,
        Arc<RunWorkbenchBinding>,
        Arc<Mutex<MockServerState>>,
    ) {
        let state = Arc::new(Mutex::new(MockServerState {
            sessions: initial_sessions,
            ..Default::default()
        }));
        let connector = Arc::new(MockConnector {
            endpoint_id: endpoint_id.to_owned(),
            product_name: product_name.to_owned(),
            caps: EndpointCapabilities::methods(caps),
            state: Arc::clone(&state),
        });
        let runtime = rt.block_on(async {
            let runtime = Arc::new(SessionRuntime::spawn(endpoint_id, connector));
            runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
            runtime
        });
        let controller =
            rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
        let binding = {
            let _guard = rt.enter();
            RunWorkbenchBinding::new(
                endpoint_id,
                Arc::clone(&runtime),
                controller,
                rt.handle().clone(),
                Arc::new(crate::NoopWakeNotifier),
            )
        };
        (runtime, binding, state)
    }

    fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
        let start = std::time::Instant::now();
        while start.elapsed() < timeout {
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        cond()
    }

    #[test]
    fn non_kernel_bind_only_authorizes_before_first_prompt_submits_action_preserves_draft_and_revokes_on_switch()
     {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (runtime, binding, state) = setup_binding(
            &rt,
            "pi-local",
            "Pi",
            &["session.create", "session.prompt"],
            vec!["hist-1".to_owned()],
        );
        let events = Arc::new(Mutex::new(Vec::<(String, bool, usize)>::new()));
        let events_cb = Arc::clone(&events);
        let state_cb = Arc::clone(&state);
        binding.set_a2ui(
            None,
            Some(Arc::new(move |sid, grant| {
                let prompts_at_bind = state_cb.lock().unwrap().prompt_calls.len();
                events_cb
                    .lock()
                    .unwrap()
                    .push((sid.to_owned(), grant, prompts_at_bind));
                true
            })),
        );

        binding.open_initial_session("hist-1").unwrap();
        assert!(binding.a2ui_scope().is_none());
        assert!(events.lock().unwrap().is_empty());

        let dest = ComposerDestination::NewThread {
            endpoint_id: "pi-local".to_owned(),
            workspace_id: "ws-1".to_owned(),
        };
        binding.begin_new_thread_draft(crate::DraftProjectTarget {
            endpoint_id: "pi-local".to_owned(),
            workspace_id: "ws-1".to_owned(),
            cwd: "/fixture".to_owned(),
            label: "fixture".to_owned(),
            is_remote: false,
        });
        binding.set_draft_text(&dest, "Create ticket form".to_owned());
        binding.try_submit_destination(&dest).unwrap();

        assert!(wait_until(Duration::from_secs(2), || {
            !state.lock().unwrap().prompt_calls.is_empty()
        }));
        let (scope, epoch) = binding.a2ui_scope().expect("expected active a2ui scope");
        {
            let recorded = events.lock().unwrap();
            assert_eq!(recorded.len(), 1);
            assert_eq!(recorded[0].0, scope.session_id);
            assert!(recorded[0].1);
            assert_eq!(recorded[0].2, 0);
        }

        let run_dest = ComposerDestination::Run {
            scope: scope.clone(),
        };
        binding.set_draft_text(&run_dest, "unrelated draft text".to_owned());
        binding
            .submit_a2ui_action(&scope, epoch, "evt-submit-1", SAMPLE_ACTION_JSON)
            .unwrap();
        assert!(wait_until(Duration::from_secs(2), || {
            state.lock().unwrap().prompt_calls.len() == 2
        }));
        assert_eq!(binding.draft_snapshot().text, "unrelated draft text");
        let sent_text = state.lock().unwrap().prompt_calls[1]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(sent_text.starts_with("[A2UI Action] submitTicket"));
        assert!(sent_text.contains("eventKey: evt-submit-1"));

        binding.select_session("hist-1");
        assert!(binding.a2ui_scope().is_none());
        let recorded = events.lock().unwrap().clone();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[1].0, scope.session_id);
        assert!(!recorded[1].1);

        drop(binding);
        rt.block_on(runtime.stop()).unwrap();
    }

    #[test]
    fn submit_a2ui_action_rejects_wrong_scope_child_scope_stale_epoch_duplicate_and_revoked() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (runtime, binding, state) = setup_binding(
            &rt,
            "pi-local",
            "Pi",
            &["session.create", "session.prompt"],
            vec![],
        );
        binding.set_a2ui(None, Some(Arc::new(|_, _| true)));
        let sid = binding.create_session_blocking("/fixture").unwrap();
        let (scope, epoch) = binding.a2ui_scope().expect("expected authorized scope");
        assert_eq!(scope.session_id, sid);

        let wrong_scope = RunScope::main("pi-local", "other-session");
        assert!(
            binding
                .submit_a2ui_action(&wrong_scope, epoch, "k-wrong", SAMPLE_ACTION_JSON)
                .is_err()
        );
        let child_scope = RunScope {
            endpoint_id: "pi-local".to_owned(),
            thread_id: sid.clone(),
            session_id: "child-1".to_owned(),
        };
        assert!(
            binding
                .submit_a2ui_action(&child_scope, epoch, "k-child", SAMPLE_ACTION_JSON)
                .is_err()
        );
        assert!(
            binding
                .submit_a2ui_action(
                    &scope,
                    epoch.saturating_add(1),
                    "k-epoch",
                    SAMPLE_ACTION_JSON
                )
                .is_err()
        );
        binding
            .submit_a2ui_action(&scope, epoch, "k-dup", SAMPLE_ACTION_JSON)
            .unwrap();
        assert!(
            binding
                .submit_a2ui_action(&scope, epoch, "k-dup", SAMPLE_ACTION_JSON)
                .is_err()
        );
        assert!(wait_until(Duration::from_secs(2), || {
            state.lock().unwrap().prompt_calls.len() == 1
        }));

        binding.set_a2ui(None, None);
        assert!(binding.a2ui_scope().is_none());
        assert!(
            binding
                .submit_a2ui_action(&scope, epoch, "k-after-revoke", SAMPLE_ACTION_JSON)
                .is_err()
        );

        drop(binding);
        rt.block_on(runtime.stop()).unwrap();
    }

    #[test]
    fn bind_returning_false_never_records_authorization_and_drop_revokes_active_grant() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (runtime, binding, _) = setup_binding(
            &rt,
            "dsh-local",
            "DeepSeek Harness",
            &["session.create", "session.prompt"],
            vec![],
        );
        let calls = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
        let calls_cb = Arc::clone(&calls);
        binding.set_a2ui(
            None,
            Some(Arc::new(move |sid, grant| {
                calls_cb.lock().unwrap().push((sid.to_owned(), grant));
                false
            })),
        );
        let _ = binding.create_session_blocking("/fixture").unwrap();
        assert!(binding.a2ui_scope().is_none());
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert!(calls.lock().unwrap()[0].1);

        let calls_drop = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
        let calls_drop_cb = Arc::clone(&calls_drop);
        binding.set_a2ui(
            None,
            Some(Arc::new(move |sid, grant| {
                calls_drop_cb.lock().unwrap().push((sid.to_owned(), grant));
                true
            })),
        );
        let sid = binding.create_session_blocking("/fixture").unwrap();
        assert!(binding.a2ui_scope().is_some());
        drop(binding);
        assert_eq!(
            *calls_drop.lock().unwrap(),
            vec![(sid.clone(), true), (sid, false)]
        );
        rt.block_on(runtime.stop()).unwrap();
    }

    #[test]
    fn kernel_prompt_preserves_auto_surfaces_fallback_reason_and_composes_explicit_preset() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (runtime, binding, state) = setup_binding(
            &rt,
            "kernel-local",
            "Kernel",
            &[
                "session.create",
                "session.prompt",
                "session.presets.describe",
                "session.presets.resolve",
            ],
            vec![],
        );
        let prompt = "A2UI 1.0 test instruction body";
        let grants = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
        let grants_cb = Arc::clone(&grants);
        binding.set_a2ui(
            Some(prompt.to_owned()),
            Some(Arc::new(move |sid, grant| {
                grants_cb.lock().unwrap().push((sid.to_owned(), grant));
                true
            })),
        );

        let dest = ComposerDestination::NewThread {
            endpoint_id: "kernel-local".to_owned(),
            workspace_id: "ws-1".to_owned(),
        };
        binding.begin_new_thread_draft(crate::DraftProjectTarget {
            endpoint_id: "kernel-local".to_owned(),
            workspace_id: "ws-1".to_owned(),
            cwd: "/fixture".to_owned(),
            label: "fixture".to_owned(),
            is_remote: false,
        });
        binding.set_draft_text(&dest, "Auto prompt".to_owned());
        binding.try_submit_destination(&dest).unwrap();
        assert!(wait_until(Duration::from_secs(2), || {
            !state.lock().unwrap().prompt_calls.is_empty()
        }));
        {
            let st = state.lock().unwrap();
            assert_eq!(st.create_calls.len(), 1);
            assert!(st.create_calls[0].get("identityProfile").is_none());
            assert!(st.create_calls[0].get("preset").is_none());
        }
        assert!(binding.a2ui_scope().is_none());
        assert!(grants.lock().unwrap().is_empty());
        assert!(binding.a2ui_fallback_reason().is_some());
        assert!(
            binding
                .error_for_session(None)
                .is_some_and(|msg| msg.contains("A2UI disabled"))
        );

        binding.refresh_session_preset_catalog_blocking();
        state.lock().unwrap().resolve_error = Some(json!({ "code": "invalid", "message": "boom" }));
        binding.begin_new_thread_draft(crate::DraftProjectTarget {
            endpoint_id: "kernel-local".to_owned(),
            workspace_id: "ws-1".to_owned(),
            cwd: "/fixture".to_owned(),
            label: "fixture".to_owned(),
            is_remote: false,
        });
        binding.set_draft_session_preset(Some("coding"));
        binding.set_draft_text(&dest, "Coding fallback".to_owned());
        binding.try_submit_destination(&dest).unwrap();
        assert!(wait_until(Duration::from_secs(2), || {
            state.lock().unwrap().prompt_calls.len() == 2
        }));
        {
            let st = state.lock().unwrap();
            assert_eq!(st.create_calls.len(), 2);
            assert_eq!(st.create_calls[1]["identityProfile"], json!("coding"));
            assert!(st.create_calls[1].get("preset").is_none());
        }
        assert!(binding.a2ui_scope().is_none());
        assert!(
            binding
                .a2ui_fallback_reason()
                .is_some_and(|msg| msg.contains("session.presets.resolve failed"))
        );

        state.lock().unwrap().resolve_error = None;
        binding.begin_new_thread_draft(crate::DraftProjectTarget {
            endpoint_id: "kernel-local".to_owned(),
            workspace_id: "ws-1".to_owned(),
            cwd: "/fixture".to_owned(),
            label: "fixture".to_owned(),
            is_remote: false,
        });
        binding.set_draft_session_preset(Some("coding"));
        binding.set_draft_text(&dest, "Coding with A2UI".to_owned());
        binding.try_submit_destination(&dest).unwrap();
        assert!(wait_until(Duration::from_secs(2), || {
            state.lock().unwrap().prompt_calls.len() == 3
        }));
        {
            let st = state.lock().unwrap();
            assert_eq!(st.create_calls.len(), 3);
            assert_eq!(st.resolve_calls.len(), 2);
            assert!(st.create_calls[2].get("identityProfile").is_none());
            let layers = st.create_calls[2]["preset"]["layers"].as_array().unwrap();
            assert_eq!(layers.len(), 2);
            assert_eq!(layers[0]["id"], json!("coding"));
            assert_eq!(layers[1]["id"], json!(KERNEL_A2UI_LAYER_ID));
            assert_eq!(layers[1]["duty"], json!(prompt));
        }
        assert!(binding.a2ui_fallback_reason().is_none());
        let (scope, _) = binding.a2ui_scope().expect("expected Kernel A2UI scope");
        assert_eq!(grants.lock().unwrap().len(), 1);
        assert_eq!(grants.lock().unwrap()[0], (scope.session_id, true));

        let base_req = CreateSessionRequest {
            cwd: Some("/fixture".to_owned()),
            workspace_id: None,
            session_id: None,
            agent_preset: None,
            identity_profile: None,
            preset: Some(SessionPreset {
                tools: Some(vec!["read".to_owned()]),
                ..SessionPreset::default()
            }),
            execution: None,
        };
        let composed = with_kernel_prompt(&base_req, prompt).unwrap();
        assert!(composed.identity_profile.is_none());
        assert_eq!(
            composed.preset.unwrap().tools,
            Some(vec!["read".to_owned()])
        );

        drop(binding);
        rt.block_on(runtime.stop()).unwrap();
    }

    #[test]
    fn same_card_distinct_buttons_allowed_while_double_click_is_deduplicated() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (runtime, binding, state) = setup_binding(
            &rt,
            "pi-local",
            "Pi",
            &["session.create", "session.prompt"],
            vec![],
        );
        binding.set_a2ui(None, Some(Arc::new(|_, _| true)));
        let _ = binding.create_session_blocking("/fixture").unwrap();
        let (scope, epoch) = binding.a2ui_scope().expect("expected authorized scope");

        let creator_key = "msg-1:block-0";
        let cancel_action_json = r#"{"version":"1.0","action":{"name":"cancelTicket","userMessage":"取消工单","surfaceId":"ticket-1","sourceComponentId":"cancel_btn","timestamp":"2026-12-25T06:00:01Z","context":{"reason":"changed mind"}}}"#;

        // First submit succeeds; double-clicking the exact same button is rejected.
        binding
            .submit_a2ui_action(&scope, epoch, creator_key, SAMPLE_ACTION_JSON)
            .unwrap();
        assert!(
            binding
                .submit_a2ui_action(&scope, epoch, creator_key, SAMPLE_ACTION_JSON)
                .is_err()
        );

        // Distinct button/action on the same card (same creator key) succeeds with a distinct rpc_id.
        binding
            .submit_a2ui_action(&scope, epoch, creator_key, cancel_action_json)
            .unwrap();
        assert!(
            binding
                .submit_a2ui_action(&scope, epoch, creator_key, cancel_action_json)
                .is_err()
        );

        assert!(wait_until(Duration::from_secs(2), || {
            state.lock().unwrap().prompt_calls.len() == 2
        }));
        let st = state.lock().unwrap();
        assert_eq!(st.prompt_rpc_ids.len(), 2);
        assert_ne!(st.prompt_rpc_ids[0], st.prompt_rpc_ids[1]);
        let texts: Vec<&str> = st
            .prompt_calls
            .iter()
            .map(|p| p["content"][0]["text"].as_str().unwrap())
            .collect();
        assert!(
            texts
                .iter()
                .any(|t| t.starts_with("[A2UI Action] submitTicket"))
        );
        assert!(
            texts
                .iter()
                .any(|t| t.starts_with("[A2UI Action] cancelTicket"))
        );
        drop(st);

        drop(binding);
        rt.block_on(runtime.stop()).unwrap();
    }

    #[test]
    fn validate_a2ui_action_matches_tekesui_v060_and_preserves_normal_ticket_content() {
        let with_optional_fields = r#"{"version":"1.0","action":{"name":"submitBillingIssue","userMessage":"/api/v1 returns 500; system: login error","surfaceId":"ticket-1","sourceComponentId":"submit_btn","catalogId":"https://tekes.app/a2ui/v1_0/catalogs/basic-core-v3/catalog.json","timestamp":"2026-12-25T06:00:00Z","context":{"summary":"支付 checkout token 刷新失败","snippet":"```<a2ui-json>{}</a2ui-json>```"},"metadata":{"extensions":{"traceId":"t-1"}}}}"#;
        let formatted = validate_and_format_a2ui_action("k1", with_optional_fields)
            .unwrap()
            .visible_text;
        assert!(formatted.starts_with("[A2UI Action] submitBillingIssue"));
        assert!(formatted.contains("eventKey: k1"));
        assert!(!formatted.contains("<a2ui-json>"));
        assert!(formatted.contains("\\u003ca2ui-json\\u003e"));
        assert!(formatted.contains("\\u0060\\u0060\\u0060"));

        let invalid_cases = [
            r#"{"version":"1.0","createSurface":{"surfaceId":"s1"}}"#,
            r#"{"version":"1.0","callAgentFunction":{"surfaceId":"s1","functionCallId":"f1","callFunction":{}}}"#,
            r#"{"version":"0.9","action":{"name":"submitTicket","surfaceId":"s","sourceComponentId":"b","timestamp":"2026-12-25T06:00:00Z","context":{}}}"#,
            r#"{"version":"1.0","action":{"name":"submitTicket","surfaceId":"s","sourceComponentId":"b","timestamp":"2026-12-25T06:00:00Z","context":{}},"extra":true}"#,
            r#"{"version":"1.0","action":{"name":"submitTicket","surfaceId":"s","sourceComponentId":"b","timestamp":"2026-12-25T06:00:00Z","context":{},"extra":1}}"#,
            r#"{"version":"1.0","action":{"name":"submitTicket","name":"submitTicket","surfaceId":"s","sourceComponentId":"b","timestamp":"2026-12-25T06:00:00Z","context":{}}}"#,
            r#"{"version":"1.0","action":{"name":" ","surfaceId":"s","sourceComponentId":"b","timestamp":"2026-12-25T06:00:00Z","context":{}}}"#,
            r#"{"version":"1.0","action":{"name":"submitTicket","surfaceId":"s","sourceComponentId":"b","timestamp":"not-a-timestamp","context":{}}}"#,
            r#"{"version":"1.0","action":{"name":"submitTicket","surfaceId":"s","sourceComponentId":"b","timestamp":"2026-12-25T06:00:00Z"}}"#,
        ];
        for bad in invalid_cases {
            assert!(
                validate_and_format_a2ui_action("k-bad", bad).is_err(),
                "expected rejection for payload: {bad}"
            );
        }
    }

    #[test]
    fn other_binding_instance_and_fork_never_inherit_authorization() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (rt1, binding1, _) = setup_binding(
            &rt,
            "pi-one",
            "Pi",
            &["session.create", "session.prompt", "session.fork"],
            vec![],
        );
        let (rt2, binding2, _) = setup_binding(
            &rt,
            "pi-two",
            "Pi",
            &["session.create", "session.prompt"],
            vec![],
        );
        binding1.set_a2ui(None, Some(Arc::new(|_, _| true)));
        let sid1 = binding1.create_session_blocking("/fixture").unwrap();
        assert_eq!(binding1.a2ui_scope().map(|(s, _)| s.session_id), Some(sid1));
        assert!(binding2.a2ui_scope().is_none());

        binding1.select_session("forked-session");
        assert!(binding1.a2ui_scope().is_none());

        drop(binding1);
        drop(binding2);
        rt.block_on(rt1.stop()).unwrap();
        rt.block_on(rt2.stop()).unwrap();
    }
}
