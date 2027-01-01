//! UI-friendly bindings over `SessionRuntime`, `RunController`, `ActionablePrompt`,
//! `SummaryFacts`, and Sidebar session inventory/preferences.

mod a2ui;
mod context_usage;
mod effort;
pub mod shortcuts;
use crate::UiWakeNotifier;
pub use context_usage::{ContextUsageBasis, SessionContextUsage};
pub use effort::{EffortLevelPreset, EffortScalePreset, EffortToolbarOption, EffortToolbarState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use tekes_agent_contract::{
    ComposerAnnotation, ForkRequest, PromptMode, Result, SessionAddress, SessionFeedbackFailure,
    SessionMessageFeedback, SessionMessageFeedbackList, SessionMessageFeedbackRating,
    SessionPreset, SessionPresetDescription, SessionPresetLayer, SessionPresetResolution,
};
use tekes_agent_presentation::{
    ActionableApprovalLabels, ActionablePrompt, ComposerArtifact, ComposerDestination,
    ComposerDraft, FeedbackChange, FeedbackWritePlan, HarnessArchivedHint, PreparedSubmission,
    RunController, RunPhase, RunScope, RunSnapshot, SidebarEndpointSource, SidebarPreferences,
    SidebarProjection, SubmissionPreparation, SummaryFacts, ThreadPreferences, TranscriptDocument,
    TurnFeedbackTarget, canonical_session_title, increased_fork_title, normalize_timestamp_ms,
    plan_feedback_change, project_sidebar, thread_activity,
};
use tekes_agent_session::{
    ConnectionState, MemoryProjectionStore, SessionHistoryLease, SessionProjection, SessionRuntime,
};
use tokio::runtime::Handle;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidebarFilterMode {
    #[default]
    All,
    Pinned,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarSessionRow {
    pub session_id: String,
    pub endpoint_id: String,
    pub title: String,
    pub folder: String,
    pub activity: String,
    pub running: bool,
    pub pinned: bool,
    pub archived: bool,
    pub updated_at_order: u64,
    pub is_child: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelCatalogEntry {
    pub provider: String,
    pub id: String,
    pub label: String,
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelToolbarOption {
    pub value: String,
    pub provider: String,
    pub model_id: String,
    pub display_label: String,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalModeOption {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftProjectTarget {
    pub endpoint_id: String,
    pub workspace_id: String,
    pub cwd: String,
    pub label: String,
    pub is_remote: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostDirectoryEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct PreviousModelSelection {
    selected_provider: Option<String>,
    selected_model: String,
    selected_effort: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPresetEntry {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub preset: SessionPreset,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionPresetSubmission {
    Auto,
    IdentityProfile(String),
    Structured(SessionPreset),
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionPresetChoice {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub preset: SessionPreset,
}

impl SessionPresetChoice {
    #[must_use]
    pub fn identity_profile(&self) -> Option<&'static str> {
        let has_selections = self.preset.tools.is_some()
            || self.preset.mcp.is_some()
            || self.preset.skills.is_some()
            || self.preset.defaults.is_some();
        if has_selections {
            return None;
        }
        match self.preset.layers.as_deref() {
            None | Some([]) => Some("general"),
            Some([SessionPresetLayer::Kernel { id }]) if id == "coding" => Some("coding"),
            _ => None,
        }
    }

    #[must_use]
    pub fn to_submission(&self) -> SessionPresetSubmission {
        if let Some(profile) = self.identity_profile() {
            SessionPresetSubmission::IdentityProfile(profile.to_owned())
        } else {
            SessionPresetSubmission::Structured(self.preset.clone())
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionPresetCatalogStatus {
    Loading,
    Ready {
        fetched_epoch: u64,
        description: SessionPresetDescription,
        choices: Vec<SessionPresetChoice>,
    },
    Unavailable {
        reason: String,
    },
    Failed {
        reason: String,
    },
    Stale {
        reason: String,
        choices: Vec<SessionPresetChoice>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockedSessionPreset {
    pub session_id: String,
    pub title: String,
}

#[derive(Clone, Debug)]
struct SessionControlState {
    selected_provider: Option<String>,
    selected_model: String,
    selected_preset: String,
    selected_approval_value: Option<String>,
    selected_effort: String,
    models_catalog: Vec<ModelCatalogEntry>,
    catalog_provider_labels: BTreeMap<String, String>,
    approval_options: Vec<ApprovalModeOption>,
    model_generation: u64,
    approval_generation: u64,
    pending_approval: Option<String>,
    user_chose_model_controls: bool,
}

impl Default for SessionControlState {
    fn default() -> Self {
        Self {
            selected_provider: None,
            selected_model: AVAILABLE_MODELS[0].to_owned(),
            selected_preset: AVAILABLE_PRESETS[0].to_owned(),
            selected_approval_value: Some("workspace-write".to_owned()),
            selected_effort: AVAILABLE_EFFORTS[1].to_owned(),
            models_catalog: Vec::new(),
            catalog_provider_labels: BTreeMap::new(),
            approval_options: ["workspace-write", "read-only", "danger-full-access"]
                .into_iter()
                .zip(AVAILABLE_PRESETS)
                .map(|(value, label)| ApprovalModeOption {
                    value: value.to_owned(),
                    label: label.to_owned(),
                })
                .collect(),
            model_generation: 0,
            approval_generation: 0,
            pending_approval: None,
            user_chose_model_controls: false,
        }
    }
}

impl SessionControlState {
    fn snapshot_model_selection(&self) -> PreviousModelSelection {
        PreviousModelSelection {
            selected_provider: self.selected_provider.clone(),
            selected_model: self.selected_model.clone(),
            selected_effort: self.selected_effort.clone(),
        }
    }

    fn restore_model_selection(&mut self, prev: PreviousModelSelection) {
        self.selected_provider = prev.selected_provider;
        self.selected_model = prev.selected_model;
        self.selected_effort = prev.selected_effort;
    }

    fn to_preparation(&self) -> RunSubmissionPreparation {
        let matched = self.models_catalog.iter().find(|m| {
            m.id == self.selected_model
                && self
                    .selected_provider
                    .as_deref()
                    .is_none_or(|p| p == m.provider)
        });
        let effort_id = match matched {
            Some(entry) if !effort::has_selectable_efforts(&entry.efforts) => None,
            Some(entry) => effort_id_from_label(&self.selected_effort, &entry.efforts),
            None => effort_id_from_label(&self.selected_effort, &[]),
        };
        RunSubmissionPreparation {
            provider: self.selected_provider.clone(),
            model: self.selected_model.clone(),
            effort_id,
            approval_mode: self.selected_approval_value.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct CancelTurnTarget {
    turn_start_seq: i64,
    turn_id: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
struct UncertainCancel {
    op_id: u64,
    target: CancelTurnTarget,
}

#[derive(Clone, Debug, PartialEq)]
struct ConfirmedCancel {
    op_id: u64,
    target: CancelTurnTarget,
}

#[derive(Default)]
struct SessionCancelTracking {
    in_flight_ops: BTreeSet<u64>,
    confirmed: Vec<ConfirmedCancel>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionErrorKind {
    Cancel,
    Archive,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UncertainArchive {
    op_id: u64,
    target: ArchiveTargetState,
    start_epoch: u64,
}

#[derive(Clone, Debug, PartialEq)]
struct SessionErrorEntry {
    seq: u64,
    kind: SessionErrorKind,
    cancel_op_id: Option<u64>,
    cancel_target: Option<CancelTurnTarget>,
    message: String,
    uncertain_cancel: Option<UncertainCancel>,
    uncertain_archive: Option<UncertainArchive>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TurnTerminal {
    Pending,
    ConfirmedAborted,
    ConfirmedOther,
}

#[derive(Clone, Debug)]
struct PendingRename {
    op_id: u64,
    title: String,
    start_epoch: u64,
    baseline_seq: Option<i64>,
    baseline_title: String,
    confirmed_seq: Option<i64>,
    in_flight: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArchiveTargetState {
    Archived,
    Active,
}

#[derive(Clone, Debug)]
struct PendingArchiveOp {
    op_id: u64,
    target: ArchiveTargetState,
    start_epoch: u64,
}

const EMPTY_THREAD_SEARCH_CATALOG_DIGEST: &str =
    "sha256-4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945";
const UNTITLED_ARCHIVE_VERIFY_QUERY: &str = "a";

#[derive(Clone, Debug)]
struct ArchivedSessionRecord {
    summary: Value,
    has_queryable_title: bool,
    verified_epoch: Option<u64>,
    verifying_epoch: Option<u64>,
    confirmed_in_process: bool,
    confirmed_absent_or_archived_in_runtime: bool,
    persisted_hint: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct SessionSidebarOpTracking {
    latest_op_id: u64,
    in_flight_count: usize,
}

fn begin_sidebar_op(
    tracking: &mut BTreeMap<String, SessionSidebarOpTracking>,
    session_id: &str,
    op_id: u64,
) {
    let entry = tracking.entry(session_id.to_owned()).or_default();
    entry.latest_op_id = entry.latest_op_id.max(op_id);
    entry.in_flight_count = entry.in_flight_count.saturating_add(1);
}

fn finish_sidebar_op(
    tracking: &mut BTreeMap<String, SessionSidebarOpTracking>,
    session_id: &str,
    op_id: u64,
) -> bool {
    let Some(entry) = tracking.get_mut(session_id) else {
        return false;
    };
    let is_latest = entry.latest_op_id == op_id;
    entry.in_flight_count = entry.in_flight_count.saturating_sub(1);
    if entry.in_flight_count == 0 {
        tracking.remove(session_id);
    }
    is_latest
}

type LiveApprovalHook = Arc<dyn Fn(&str, &str) + Send + Sync>;

struct RunUiState {
    endpoint_id: String,
    default_cwd: String,
    active_draft_target: Option<DraftProjectTarget>,
    active_draft_project_folders: Option<(String, String, String, Vec<String>)>,
    project_approval_modes: BTreeMap<String, String>,
    pending_project_approvals: BTreeMap<String, u64>,
    live_approval_hook: Option<LiveApprovalHook>,
    live_kernel_tools: bool,
    filter_mode: SidebarFilterMode,
    search_query: String,
    selected_harness: String,
    draft_model_default: Option<(Option<String>, String)>,
    default_controls: SessionControlState,
    session_controls: BTreeMap<String, SessionControlState>,
    desired_history_session: Option<String>,
    history_lease: Option<SessionHistoryLease>,
    history_lease_generation: u64,
    published_lease_generation: u64,
    history_acquire_attempted: Option<(u64, u64, String)>,
    dropped: bool,
    local_pins: BTreeSet<String>,
    pending_renames: BTreeMap<String, PendingRename>,
    pending_archive_ops: BTreeMap<String, PendingArchiveOp>,
    pending_archive_summaries: BTreeMap<String, (Value, bool)>,
    uncertain_archives: BTreeMap<String, UncertainArchive>,
    archived_records: BTreeMap<String, ArchivedSessionRecord>,
    archived_search_gen: u64,
    archived_hint_store: Option<Arc<ThreadPreferences>>,
    rename_op_tracking: BTreeMap<String, SessionSidebarOpTracking>,
    archive_op_tracking: BTreeMap<String, SessionSidebarOpTracking>,
    next_sidebar_op_id: u64,
    host_summary_sections: Vec<(String, Vec<(String, String)>)>,
    last_error: Option<String>,
    session_errors: BTreeMap<String, SessionErrorEntry>,
    next_error_seq: u64,
    next_cancel_op_id: u64,
    cancel_tracking: BTreeMap<String, SessionCancelTracking>,
    shows_session_preset_control: bool,
    compact_toolbar: bool,
    host_session_preset_entries: Vec<SessionPresetEntry>,
    provider_labels: BTreeMap<String, String>,
    draft_models: DraftModelsTracker,
    model_sync_in_flight: BTreeSet<String>,
    pending_model_sync: BTreeMap<String, PendingModelSync>,
    pi_context: PiContextTracker,
    session_preset_catalog: SessionPresetCatalogStatus,
    draft_selected_preset_id: Option<String>,
    draft_preset_stale_notice: Option<String>,
    preset_catalog_generation: u64,
    feedback_by_session: BTreeMap<String, BTreeMap<String, SessionMessageFeedback>>,
    optimistic_feedback: BTreeMap<(String, String), (u64, Option<SessionMessageFeedbackRating>)>,
    feedback_loaded: BTreeMap<String, u64>,
    next_feedback_op_id: u64,
    pending_fork_navigation: Option<SessionAddress>,
    a2ui: a2ui::A2uiState,
    revision: u64,
}

impl RunUiState {
    fn begin_cancel_op(&mut self, session_id: &str) -> (u64, u64) {
        self.next_cancel_op_id = self.next_cancel_op_id.saturating_add(1);
        let op_id = self.next_cancel_op_id;
        let start_error_seq = self
            .session_errors
            .get(session_id)
            .map_or(0, |entry| entry.seq);
        self.cancel_tracking
            .entry(session_id.to_owned())
            .or_default()
            .in_flight_ops
            .insert(op_id);
        (op_id, start_error_seq)
    }

    fn record_confirmed_cancel(
        &mut self,
        session_id: &str,
        op_id: u64,
        cancel_target: &Option<CancelTurnTarget>,
    ) {
        let Some(target) = cancel_target else {
            return;
        };
        let Some(tracking) = self.cancel_tracking.get_mut(session_id) else {
            return;
        };
        if !tracking.in_flight_ops.iter().any(|&id| id < op_id) {
            return;
        }
        if let Some(existing) = tracking.confirmed.iter_mut().find(|c| &c.target == target) {
            existing.op_id = existing.op_id.max(op_id);
        } else {
            tracking.confirmed.push(ConfirmedCancel {
                op_id,
                target: target.clone(),
            });
        }
    }

    fn is_superseded_by_confirmed_cancel(
        &self,
        session_id: &str,
        op_id: u64,
        cancel_target: &Option<CancelTurnTarget>,
    ) -> bool {
        let Some(target) = cancel_target else {
            return false;
        };
        self.cancel_tracking
            .get(session_id)
            .is_some_and(|tracking| {
                tracking
                    .confirmed
                    .iter()
                    .any(|c| c.op_id > op_id && &c.target == target)
            })
    }

    fn finish_cancel_op(&mut self, session_id: &str, op_id: u64) {
        let Some(tracking) = self.cancel_tracking.get_mut(session_id) else {
            return;
        };
        tracking.in_flight_ops.remove(&op_id);
        if let Some(&min_in_flight) = tracking.in_flight_ops.first() {
            tracking.confirmed.retain(|c| c.op_id > min_in_flight);
        } else {
            self.cancel_tracking.remove(session_id);
        }
    }

    fn restore_draft_approval(&mut self) {
        let cwd = self
            .active_draft_target
            .as_ref()
            .map_or(self.default_cwd.as_str(), |t| t.cwd.as_str());
        let controls = &mut self.default_controls;
        if let Some(mode) = self.project_approval_modes.get(&normalize_cwd_key(cwd)) {
            apply_approval_value_to_controls(controls, mode);
        } else if controls
            .approval_options
            .iter()
            .any(|o| o.value == "workspace-write")
        {
            apply_approval_value_to_controls(controls, "workspace-write");
        } else {
            // Pi has no workspace-write mode. Leave its policy to the endpoint
            // instead of replaying a different project's choice or the first menu item.
            controls.selected_approval_value = None;
            controls.selected_preset = "Default".to_owned();
        }
    }

    fn controls_for_read(&self, session_id: Option<&str>) -> &SessionControlState {
        session_id
            .and_then(|sid| self.session_controls.get(sid))
            .unwrap_or(&self.default_controls)
    }

    fn controls_for_mut(&mut self, session_id: Option<&str>) -> &mut SessionControlState {
        if let Some(sid) = session_id {
            let defaults = self.default_controls.clone();
            self.session_controls
                .entry(sid.to_owned())
                .or_insert(defaults)
        } else {
            &mut self.default_controls
        }
    }
}

pub const AVAILABLE_HARNESSES: [&str; 3] = ["Tekes", "Pi", "DSH"];
pub const AVAILABLE_MODELS: [&str; 3] = ["claude-sonnet-4", "gpt-5", "gemini-2.5-pro"];
pub const AVAILABLE_PRESETS: [&str; 3] = ["Workspace Write", "Read Only", "Full Access"];
pub const AVAILABLE_EFFORTS: [&str; 3] = ["Low", "Medium", "High"];

fn effort_label(raw: &str) -> String {
    effort::EffortLevelPreset::display_label(raw)
}

fn encode_model_option_key(provider: &str, model_id: &str) -> String {
    serde_json::to_string(&[provider, model_id]).unwrap_or_default()
}

fn decode_model_option_key(raw: &str) -> Option<(String, String)> {
    let parsed: Vec<String> = serde_json::from_str(raw).ok()?;
    if parsed.len() == 2 {
        Some((parsed[0].clone(), parsed[1].clone()))
    } else {
        None
    }
}

fn effort_id_from_label(label: &str, catalog_efforts: &[String]) -> Option<String> {
    if label.trim().eq_ignore_ascii_case("Default") {
        return None;
    }
    if let Some(exact) = catalog_efforts.iter().find(|raw| raw.as_str() == label) {
        return Some(exact.clone());
    }
    if let Some(matched) = catalog_efforts
        .iter()
        .find(|raw| effort::effort_matches_raw(raw, label))
    {
        return Some(matched.clone());
    }
    match label.trim().to_ascii_lowercase().as_str() {
        "extra high" | "extra_high" | "extra-high" => Some("xhigh".to_owned()),
        "" => None,
        other => Some(other.to_owned()),
    }
}

fn approval_label_for(value: &str, title: Option<&str>) -> String {
    if let Some(title) = title.filter(|title| !title.trim().is_empty()) {
        return title.to_owned();
    }
    match value {
        "workspace-write" => "Workspace Write".to_owned(),
        "read-only" => "Read Only".to_owned(),
        "danger-full-access" => "Full Access".to_owned(),
        "allow-tools" => "Allow Tools".to_owned(),
        "ask-tools" => "Ask Every Time".to_owned(),
        "deny-tools" => "Deny Tools".to_owned(),
        _ => value.to_owned(),
    }
}

fn clean_non_empty(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn parse_models_catalog(
    val: &Value,
) -> (
    Vec<ModelCatalogEntry>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let (entries, _group_labels, cur_provider, cur_model, cur_effort) =
        parse_models_catalog_with_labels(val);
    (entries, cur_provider, cur_model, cur_effort)
}

type ParsedModelsCatalog = (
    Vec<ModelCatalogEntry>,
    BTreeMap<String, String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn parse_models_catalog_with_labels(val: &Value) -> ParsedModelsCatalog {
    let groups = val
        .get("groups")
        .or_else(|| val.get("providers"))
        .and_then(Value::as_array);
    let mut entries = Vec::new();
    let mut group_labels = BTreeMap::new();
    if let Some(groups) = groups {
        for group in groups {
            let provider_id = group
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if !provider_id.is_empty()
                && let Some(label) = clean_non_empty(
                    group
                        .get("name")
                        .or_else(|| group.get("title"))
                        .and_then(Value::as_str),
                )
                && label != provider_id
            {
                group_labels.entry(provider_id.clone()).or_insert(label);
            }
            if let Some(models) = group.get("models").and_then(Value::as_array) {
                for model in models {
                    let Some(id) = model.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    if model.get("enabled").and_then(Value::as_bool) == Some(false) {
                        continue;
                    }
                    let label = model
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(id)
                        .to_owned();
                    let efforts = model
                        .get("reasoning")
                        .and_then(|r| r.get("efforts"))
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|e| {
                                    e.get("id").and_then(Value::as_str).or_else(|| e.as_str())
                                })
                                .map(str::to_owned)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let default_effort = model
                        .get("reasoning")
                        .and_then(|r| r.get("defaultEffort"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    entries.push(ModelCatalogEntry {
                        provider: provider_id.clone(),
                        id: id.to_owned(),
                        label,
                        efforts,
                        default_effort,
                    });
                }
            }
        }
    }
    let current = val.get("current").or_else(|| val.get("selected"));
    let cur_provider = current
        .and_then(|c| c.get("provider"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let cur_model = current
        .and_then(|c| c.get("model"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let cur_effort = current
        .and_then(|c| c.get("reasoningEffort"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    (entries, group_labels, cur_provider, cur_model, cur_effort)
}

fn parse_approval_policy(
    policy: &Value,
    current_mode: Option<&str>,
) -> (Vec<ApprovalModeOption>, Option<String>, Option<String>) {
    let list = policy
        .get("threadLevel")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
        .or_else(|| {
            policy
                .get("serverLevel")
                .and_then(|s| s.get("options"))
                .and_then(Value::as_array)
        });
    let mut options = Vec::new();
    if let Some(arr) = list {
        for opt in arr {
            let Some(value) = opt.get("value").and_then(Value::as_str) else {
                continue;
            };
            let label = approval_label_for(value, opt.get("title").and_then(Value::as_str));
            options.push(ApprovalModeOption {
                value: value.to_owned(),
                label,
            });
        }
    }
    let server_cur = policy
        .get("serverLevel")
        .and_then(|s| s.get("currentValue"))
        .and_then(Value::as_str);
    let desired_val = current_mode
        .filter(|s| !s.is_empty())
        .or(server_cur)
        .or_else(|| {
            options
                .iter()
                .find(|o| o.value == "workspace-write")
                .map(|o| o.value.as_str())
        })
        .or_else(|| options.first().map(|o| o.value.as_str()));
    let chosen = desired_val.and_then(|val| options.iter().find(|o| o.value == val));
    let chosen_val = chosen.map(|o| o.value.clone());
    let chosen_label = chosen.map(|o| o.label.clone());
    (options, chosen_val, chosen_label)
}

struct RunSubmissionPreparation {
    provider: Option<String>,
    model: String,
    effort_id: Option<String>,
    approval_mode: Option<String>,
}

impl RunSubmissionPreparation {
    async fn apply_model_if_needed(
        &self,
        runtime: &SessionRuntime,
        session_id: &str,
        diag: bool,
    ) -> Result<bool> {
        let caps = runtime.inspect(|s| s.endpoint_capabilities.clone());
        let Some(provider) = self.provider.as_deref().filter(|p| !p.is_empty()) else {
            return Ok(false);
        };
        if !caps.supports("session.selectModel") || self.model.is_empty() {
            return Ok(false);
        }
        let mut effort = self.effort_id.as_deref();
        if caps.supports("session.models") {
            let t_q = diag.then(std::time::Instant::now);
            let val = runtime
                .call(
                    "session.models",
                    json!({ "sessionId": session_id }),
                    &format!("verify-model-{}", uuid::Uuid::new_v4()),
                )
                .await?;
            let (catalog, cur_provider, cur_model, cur_effort) = parse_models_catalog(&val);
            // A fresh draft can still carry the previous model's effort while
            // its catalog loads. Never send it to a non-reasoning model.
            if let Some(entry) = catalog
                .iter()
                .find(|m| m.provider == provider && m.id == self.model)
                && entry.efforts.is_empty()
                && entry.default_effort.is_none()
            {
                effort = None;
            }
            if cur_provider.as_deref() == Some(provider)
                && cur_model.as_deref() == Some(self.model.as_str())
                && cur_effort.as_deref() == effort
            {
                if let Some(t_q) = t_q {
                    eprintln!(
                        "TEKES_SUBMIT_DIAG stage=select_model live_verified_skip=true ms={:.2}",
                        t_q.elapsed().as_secs_f64() * 1000.0
                    );
                }
                return Ok(false);
            }
            if let Some(t_q) = t_q {
                eprintln!(
                    "TEKES_SUBMIT_DIAG stage=verify_model_mismatch ms={:.2}",
                    t_q.elapsed().as_secs_f64() * 1000.0
                );
            }
        }
        let mut payload = json!({
            "sessionId": session_id,
            "provider": provider,
            "model": self.model,
        });
        if let Some(effort) = effort {
            payload["reasoningEffort"] = json!(effort);
        }
        let rpc = format!("select-model-{}", uuid::Uuid::new_v4());
        let t_sm = diag.then(std::time::Instant::now);
        runtime.call("session.selectModel", payload, &rpc).await?;
        if let Some(t_sm) = t_sm {
            eprintln!(
                "TEKES_SUBMIT_DIAG stage=select_model live_verified_skip=false ms={:.2}",
                t_sm.elapsed().as_secs_f64() * 1000.0
            );
        }
        Ok(true)
    }

    async fn apply_approval_if_needed(
        &self,
        runtime: &SessionRuntime,
        session_id: &str,
        diag: bool,
    ) -> Result<bool> {
        let caps = runtime.inspect(|s| s.endpoint_capabilities.clone());
        let Some(mode) = self.approval_mode.as_deref().filter(|m| !m.is_empty()) else {
            return Ok(false);
        };
        if !caps.supports("approvals.select") {
            return Ok(false);
        }
        if caps.supports("approvals.mode") {
            let t_q = diag.then(std::time::Instant::now);
            let val = runtime
                .call(
                    "approvals.mode",
                    json!({ "sessionId": session_id }),
                    &format!("verify-approval-{}", uuid::Uuid::new_v4()),
                )
                .await?;
            if val.get("mode").and_then(Value::as_str) == Some(mode) {
                if let Some(t_q) = t_q {
                    eprintln!(
                        "TEKES_SUBMIT_DIAG stage=approvals_select live_verified_skip=true ms={:.2}",
                        t_q.elapsed().as_secs_f64() * 1000.0
                    );
                }
                return Ok(false);
            }
            if let Some(t_q) = t_q {
                eprintln!(
                    "TEKES_SUBMIT_DIAG stage=verify_approval_mismatch ms={:.2}",
                    t_q.elapsed().as_secs_f64() * 1000.0
                );
            }
        }
        let rpc = format!("approvals-select-{}", uuid::Uuid::new_v4());
        let t_ap = diag.then(std::time::Instant::now);
        runtime
            .call(
                "approvals.select",
                json!({
                    "sessionId": session_id,
                    "mode": mode,
                }),
                &rpc,
            )
            .await?;
        if let Some(t_ap) = t_ap {
            eprintln!(
                "TEKES_SUBMIT_DIAG stage=approvals_select live_verified_skip=false ms={:.2}",
                t_ap.elapsed().as_secs_f64() * 1000.0
            );
        }
        Ok(true)
    }
}

#[async_trait::async_trait]
impl tekes_agent_presentation::SubmissionPreparation for RunSubmissionPreparation {
    async fn prepare(
        &self,
        runtime: &SessionRuntime,
        _ticket: &tekes_agent_presentation::PreparedSubmission,
        scope: &RunScope,
    ) -> Result<()> {
        let diag = std::env::var("TEKES_SUBMIT_DIAG").as_deref() == Ok("1");
        let t_prep = diag.then(std::time::Instant::now);
        self.apply_model_if_needed(runtime, &scope.session_id, diag)
            .await?;
        self.apply_approval_if_needed(runtime, &scope.session_id, diag)
            .await?;
        if let Some(t_prep) = t_prep {
            eprintln!(
                "TEKES_SUBMIT_DIAG stage=run_prepare_total ms={:.2}",
                t_prep.elapsed().as_secs_f64() * 1000.0
            );
        }
        Ok(())
    }
}

struct NewThreadSubmissionPreparation {
    staging: crate::attachments::Staging,
    controller: Arc<RunController>,
    inner: RunSubmissionPreparation,
    skip_initial_model_select: bool,
    runtime: Arc<SessionRuntime>,
    ui: Arc<Mutex<RunUiState>>,
    wake: Arc<dyn UiWakeNotifier>,
    cwd: String,
    default_controls: SessionControlState,
    a2ui_start_epoch: u64,
    a2ui_config: a2ui::A2uiConfigSnapshot,
    a2ui_kernel_prompt_applied: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl SubmissionPreparation for NewThreadSubmissionPreparation {
    async fn prepare(
        &self,
        runtime: &SessionRuntime,
        ticket: &PreparedSubmission,
        scope: &RunScope,
    ) -> Result<()> {
        let diag = std::env::var("TEKES_SUBMIT_DIAG").as_deref() == Ok("1");
        let t0 = diag.then(std::time::Instant::now);
        self.staging.follow_creation(ticket.destination(), scope);
        let lease = self.runtime.acquire_history(&scope.session_id).await?;
        let t1 = diag.then(std::time::Instant::now);
        let epoch = runtime.inspect(|s| s.connection_epoch);
        let is_selected = current_selected_session_id(&self.controller).as_deref()
            == Some(scope.session_id.as_str());
        let old_lease = {
            let mut guard = self.ui.lock().expect("run ui lock");
            if !is_selected {
                None
            } else {
                guard.active_draft_target = None;
                if !self.cwd.trim().is_empty() {
                    guard.default_cwd = self.cwd.clone();
                }
                guard
                    .session_controls
                    .entry(scope.session_id.clone())
                    .or_insert_with(|| self.default_controls.clone());
                guard.history_lease_generation = guard.history_lease_generation.saturating_add(1);
                let lease_gen = guard.history_lease_generation;
                guard.published_lease_generation = guard.published_lease_generation.max(lease_gen);
                guard.desired_history_session = Some(scope.session_id.clone());
                guard.history_acquire_attempted =
                    Some((lease_gen, epoch, scope.session_id.clone()));
                guard.revision = guard.revision.saturating_add(1);
                guard.history_lease.replace(lease)
            }
        };
        drop(old_lease);
        if is_selected {
            let prompt_applied = self
                .a2ui_kernel_prompt_applied
                .load(std::sync::atomic::Ordering::Acquire);
            a2ui::authorize_created_foreground_session(
                runtime,
                &self.controller,
                &self.ui,
                self.wake.as_ref(),
                scope,
                self.a2ui_start_epoch,
                &self.a2ui_config,
                prompt_applied,
            );
        }
        if self.skip_initial_model_select {
            self.inner
                .apply_approval_if_needed(runtime, &scope.session_id, diag)
                .await?;
        } else {
            self.inner.prepare(runtime, ticket, scope).await?;
        }
        if let (Some(t0), Some(t1)) = (t0, t1) {
            eprintln!(
                "TEKES_SUBMIT_DIAG stage=new_thread_prepare_seq acquire_ms={:.2} controls_ms={:.2} total_ms={:.2}",
                t1.duration_since(t0).as_secs_f64() * 1000.0,
                t1.elapsed().as_secs_f64() * 1000.0,
                t0.elapsed().as_secs_f64() * 1000.0,
            );
        }
        Ok(())
    }
}

/// Coordinates one `SessionRuntime` + `RunController` with UI containers via `UiWakeNotifier`.
pub struct RunWorkbenchBinding {
    staging: crate::attachments::Staging,
    preview: crate::attachments::PreviewSlot,
    runtime: Arc<SessionRuntime>,
    controller: Arc<RunController>,
    handle: Handle,
    wake: Arc<dyn UiWakeNotifier>,
    ui: Arc<Mutex<RunUiState>>,
    selection_publish: Arc<Mutex<()>>,
    _watcher: tokio::task::JoinHandle<()>,
}

impl Drop for RunWorkbenchBinding {
    fn drop(&mut self) {
        self._watcher.abort();
        let (old_lease, a2ui_revoke) = self
            .ui
            .lock()
            .ok()
            .map(|mut guard| {
                guard.dropped = true;
                guard.desired_history_session = None;
                guard.history_acquire_attempted = None;
                guard.history_lease_generation = guard.history_lease_generation.saturating_add(1);
                let old_lease = guard.history_lease.take();
                let a2ui_revoke = guard.a2ui.revoke_all_on_drop_locked();
                (old_lease, a2ui_revoke)
            })
            .unwrap_or((None, None));
        drop(old_lease);
        a2ui::invoke_revoke(a2ui_revoke);
    }
}

impl std::fmt::Debug for RunWorkbenchBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunWorkbenchBinding")
            .field("endpoint_id", &self.endpoint_id())
            .finish_non_exhaustive()
    }
}

fn draft_accepts_transfer(draft: &ComposerDraft) -> bool {
    draft.text.is_empty()
        && draft.artifacts.is_empty()
        && draft.annotations.is_empty()
        && draft.settings.keys().all(|k| k == "harness")
}

impl RunWorkbenchBinding {
    pub fn new(
        endpoint_id: impl Into<String>,
        runtime: Arc<SessionRuntime>,
        controller: Arc<RunController>,
        handle: Handle,
        wake: Arc<dyn UiWakeNotifier>,
    ) -> Arc<Self> {
        let endpoint_id = endpoint_id.into();
        let lower_endpoint = endpoint_id.to_ascii_lowercase();
        let selected_harness = if lower_endpoint.contains("pi") {
            AVAILABLE_HARNESSES[1].to_owned()
        } else if lower_endpoint.contains("dsh") {
            AVAILABLE_HARNESSES[2].to_owned()
        } else {
            AVAILABLE_HARNESSES[0].to_owned()
        };
        let ui = Arc::new(Mutex::new(RunUiState {
            endpoint_id,
            default_cwd: "/fixture/tekes-agentkit".to_owned(),
            active_draft_target: None,
            active_draft_project_folders: None,
            project_approval_modes: BTreeMap::new(),
            pending_project_approvals: BTreeMap::new(),
            live_approval_hook: None,
            live_kernel_tools: false,
            filter_mode: SidebarFilterMode::All,
            search_query: String::new(),
            selected_harness,
            draft_model_default: None,
            default_controls: SessionControlState::default(),
            session_controls: BTreeMap::new(),
            desired_history_session: None,
            history_lease: None,
            history_lease_generation: 0,
            published_lease_generation: 0,
            history_acquire_attempted: None,
            dropped: false,
            local_pins: BTreeSet::new(),
            pending_renames: BTreeMap::new(),
            pending_archive_ops: BTreeMap::new(),
            pending_archive_summaries: BTreeMap::new(),
            uncertain_archives: BTreeMap::new(),
            archived_records: BTreeMap::new(),
            archived_search_gen: 0,
            archived_hint_store: None,
            rename_op_tracking: BTreeMap::new(),
            archive_op_tracking: BTreeMap::new(),
            next_sidebar_op_id: 0,
            host_summary_sections: Vec::new(),
            last_error: None,
            session_errors: BTreeMap::new(),
            next_error_seq: 0,
            next_cancel_op_id: 0,
            cancel_tracking: BTreeMap::new(),
            shows_session_preset_control: false,
            compact_toolbar: false,
            host_session_preset_entries: Vec::new(),
            provider_labels: BTreeMap::new(),
            draft_models: DraftModelsTracker::default(),
            model_sync_in_flight: BTreeSet::new(),
            pending_model_sync: BTreeMap::new(),
            pi_context: PiContextTracker::default(),
            session_preset_catalog: SessionPresetCatalogStatus::Loading,
            draft_selected_preset_id: None,
            draft_preset_stale_notice: None,
            preset_catalog_generation: 0,
            feedback_by_session: BTreeMap::new(),
            optimistic_feedback: BTreeMap::new(),
            feedback_loaded: BTreeMap::new(),
            next_feedback_op_id: 0,
            pending_fork_navigation: None,
            a2ui: a2ui::A2uiState::default(),
            revision: 1,
        }));
        let selection_publish = Arc::new(Mutex::new(()));
        let mut run_rx = controller.subscribe();
        let mut store_rx = runtime.subscribe();
        let wake_clone = Arc::clone(&wake);
        let runtime_w = Arc::clone(&runtime);
        let controller_w = Arc::clone(&controller);
        let ui_weak = Arc::downgrade(&ui);
        let handle_w = handle.clone();
        let watcher = handle.spawn(async move {
            loop {
                tokio::select! {
                    changed = run_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        if let Some(ui_strong) = ui_weak.upgrade() {
                            a2ui::reconcile_a2ui_authorization(
                                &runtime_w,
                                &controller_w,
                                &ui_strong,
                            );
                            maybe_refresh_pi_context_usage(
                                &runtime_w,
                                &controller_w,
                                &ui_strong,
                                &wake_clone,
                                &handle_w,
                            );
                            maybe_refresh_draft_model_catalog(
                                &runtime_w,
                                &controller_w,
                                &ui_strong,
                                &wake_clone,
                                &handle_w,
                                false,
                            );
                        } else {
                            break;
                        }
                        wake_clone.wake();
                    }
                    changed = store_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        if let Some(ui_strong) = ui_weak.upgrade() {
                            reconcile_uncertain_archives(
                                &runtime_w,
                                &ui_strong,
                            );
                            try_spawn_history_acquire(
                                &runtime_w,
                                &controller_w,
                                &ui_strong,
                                &wake_clone,
                                &handle_w,
                            );
                            reconcile_uncertain_cancels(&runtime_w, &ui_strong);
                            reconcile_sidebar_overrides(&runtime_w, &ui_strong);
                            reconcile_archived_records(
                                &runtime_w,
                                &ui_strong,
                                &wake_clone,
                                &handle_w,
                            );
                            sync_default_cwd_from_active_summary(&runtime_w, &ui_strong);
                            reconcile_preset_catalog_epoch(&runtime_w, &ui_strong);
                            maybe_refresh_pi_context_usage(
                                &runtime_w,
                                &controller_w,
                                &ui_strong,
                                &wake_clone,
                                &handle_w,
                            );
                            maybe_refresh_draft_model_catalog(
                                &runtime_w,
                                &controller_w,
                                &ui_strong,
                                &wake_clone,
                                &handle_w,
                                false,
                            );
                            a2ui::reconcile_a2ui_authorization(
                                &runtime_w,
                                &controller_w,
                                &ui_strong,
                            );
                        } else {
                            break;
                        }
                        wake_clone.wake();
                    }
                }
            }
        });
        Arc::new(Self {
            runtime,
            controller,
            handle,
            wake,
            ui,
            selection_publish,
            _watcher: watcher,
            staging: Default::default(),
            preview: Default::default(),
        })
    }

    pub fn runtime(&self) -> &Arc<SessionRuntime> {
        &self.runtime
    }

    pub fn controller(&self) -> &Arc<RunController> {
        &self.controller
    }

    pub fn handle(&self) -> &Handle {
        &self.handle
    }

    pub fn endpoint_id(&self) -> String {
        self.ui.lock().expect("run ui lock").endpoint_id.clone()
    }

    pub fn endpoint_label(&self) -> String {
        let product = self.runtime.inspect(|s| {
            s.host
                .as_ref()
                .map(|h| h.product.name.trim().to_owned())
                .filter(|n| !n.is_empty())
        });
        product.unwrap_or_else(|| self.endpoint_id())
    }

    pub fn harness_kind(&self) -> String {
        let lower_id = self.endpoint_id().to_ascii_lowercase();
        let lower_label = self.endpoint_label().to_ascii_lowercase();
        if lower_id.contains("pi") || lower_label == "pi" {
            "pi".to_owned()
        } else if lower_id.contains("dsh") || lower_label.contains("deepseek") {
            "dsh".to_owned()
        } else {
            "native".to_owned()
        }
    }

    pub fn supports_harness_archive(&self) -> bool {
        self.runtime
            .inspect(|s| s.endpoint_capabilities.supports("session.archive"))
    }

    pub fn supports_feedback(&self) -> bool {
        self.runtime.inspect(|s| {
            s.connection == ConnectionState::Ready
                && s.endpoint_capabilities.supports("feedback.list")
                && s.endpoint_capabilities.supports("feedback.put")
        })
    }

    pub fn can_fork_turn(&self) -> bool {
        let running = self
            .controller
            .snapshot()
            .run
            .as_ref()
            .is_some_and(|r| r.phase == RunPhase::Running);
        !running
            && self.runtime.inspect(|s| {
                s.connection == ConnectionState::Ready
                    && s.endpoint_capabilities.supports("session.fork")
            })
    }

    pub fn take_pending_fork_navigation(&self) -> Option<SessionAddress> {
        self.ui
            .lock()
            .expect("run ui lock")
            .pending_fork_navigation
            .take()
    }

    pub fn schedule_revision_wake(&self, delay: std::time::Duration) {
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        self.handle.spawn(async move {
            tokio::time::sleep(delay).await;
            {
                let mut guard = ui.lock().expect("run ui lock");
                if guard.dropped {
                    return;
                }
                guard.revision = guard.revision.saturating_add(1);
            }
            wake.wake();
        });
    }

    pub fn ensure_feedback_loaded(&self, session_id: &str) {
        let (ready, epoch, can_list) = self.runtime.inspect(|s| {
            (
                s.connection == ConnectionState::Ready,
                s.connection_epoch,
                s.endpoint_capabilities.supports("feedback.list"),
            )
        });
        if !ready || !can_list || session_id.trim().is_empty() {
            return;
        }
        {
            let mut guard = self.ui.lock().expect("run ui lock");
            if guard.dropped || guard.feedback_loaded.get(session_id) == Some(&epoch) {
                return;
            }
            guard.feedback_loaded.insert(session_id.to_owned(), epoch);
        }
        let runtime = Arc::clone(&self.runtime);
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        let sid = session_id.to_owned();
        self.handle.spawn(async move {
            let rpc = format!("feedback-list-{}", uuid::Uuid::new_v4());
            let result = runtime
                .call_optional_at_epoch_with_validation(
                    epoch,
                    "feedback.list",
                    json!({ "sessionId": sid }),
                    &rpc,
                    || Ok(()),
                )
                .await;
            match result.and_then(SessionMessageFeedbackList::read) {
                Ok(list) => {
                    let map: BTreeMap<String, SessionMessageFeedback> = list
                        .items
                        .into_iter()
                        .map(|item| (item.message_id.clone(), item))
                        .collect();
                    let mut guard = ui.lock().expect("run ui lock");
                    if !guard.dropped && guard.feedback_loaded.get(&sid) == Some(&epoch) {
                        guard.feedback_by_session.insert(sid, map);
                        guard.revision = guard.revision.saturating_add(1);
                    }
                }
                Err(_) => {
                    let mut guard = ui.lock().expect("run ui lock");
                    if guard.feedback_loaded.get(&sid) == Some(&epoch) {
                        guard.feedback_loaded.remove(&sid);
                    }
                    return;
                }
            }
            wake.wake();
        });
    }

    pub fn feedback_eligible_turns(&self, snapshot: &RunSnapshot) -> BTreeSet<String> {
        let mut eligible = BTreeSet::new();
        if let Ok(doc) = TranscriptDocument::read(&snapshot.transcript) {
            for section in &doc.sections {
                if TurnFeedbackTarget::read(section).is_some() {
                    eligible.insert(section.id.to_owned());
                }
            }
        }
        eligible
    }

    pub fn turn_feedback_ratings(
        &self,
        snapshot: &RunSnapshot,
    ) -> BTreeMap<String, SessionMessageFeedbackRating> {
        let mut ratings = BTreeMap::new();
        let Some(session_id) = snapshot
            .selection
            .as_ref()
            .and_then(|s| match &s.destination {
                ComposerDestination::Run { scope } => Some(scope.session_id.as_str()),
                _ => None,
            })
        else {
            return ratings;
        };
        let Ok(doc) = TranscriptDocument::read(&snapshot.transcript) else {
            return ratings;
        };
        let guard = self.ui.lock().expect("run ui lock");
        let committed = guard.feedback_by_session.get(session_id);
        for section in &doc.sections {
            let Some(target) = TurnFeedbackTarget::read(section) else {
                continue;
            };
            let key = (session_id.to_owned(), target.message_id.to_owned());
            if let Some((_, opt)) = guard.optimistic_feedback.get(&key) {
                if let Some(rating) = *opt {
                    ratings.insert(section.id.to_owned(), rating);
                }
            } else if let Some(record) = committed.and_then(|m| m.get(target.message_id)) {
                ratings.insert(section.id.to_owned(), record.rating);
            }
        }
        ratings
    }

    pub fn toggle_turn_feedback(&self, session_id: &str, turn_id: &str, positive: bool) {
        let (ready, epoch, can_list, can_put) = self.runtime.inspect(|s| {
            (
                s.connection == ConnectionState::Ready,
                s.connection_epoch,
                s.endpoint_capabilities.supports("feedback.list"),
                s.endpoint_capabilities.supports("feedback.put"),
            )
        });
        if !ready || !can_list || !can_put {
            record_session_error(
                &self.ui,
                session_id,
                Some("Feedback is unavailable for this connection.".to_owned()),
            );
            self.wake.wake();
            return;
        }
        let snapshot = self.controller.snapshot();
        let Ok(doc) = TranscriptDocument::read(&snapshot.transcript) else {
            return;
        };
        let message_id = if turn_id.is_empty() {
            doc.sections.iter().rev().find_map(|section| {
                TurnFeedbackTarget::read(section).map(|t| t.message_id.to_owned())
            })
        } else {
            doc.sections
                .iter()
                .find(|section| section.id == turn_id)
                .and_then(|section| {
                    TurnFeedbackTarget::read(section).map(|t| t.message_id.to_owned())
                })
        };
        let Some(message_id) = message_id else {
            return;
        };
        let target_rating = if positive {
            SessionMessageFeedbackRating::Positive
        } else {
            SessionMessageFeedbackRating::Negative
        };
        let op_id = {
            let mut guard = self.ui.lock().expect("run ui lock");
            guard.next_feedback_op_id = guard.next_feedback_op_id.saturating_add(1);
            let op_id = guard.next_feedback_op_id;
            let opt_key = (session_id.to_owned(), message_id.clone());
            let current = guard
                .optimistic_feedback
                .get(&opt_key)
                .map(|(_, r)| *r)
                .unwrap_or_else(|| {
                    guard
                        .feedback_by_session
                        .get(session_id)
                        .and_then(|m| m.get(&message_id))
                        .map(|r| r.rating)
                });
            let next = if current == Some(target_rating) {
                None
            } else {
                Some(target_rating)
            };
            guard.optimistic_feedback.insert(opt_key, (op_id, next));
            guard.revision = guard.revision.saturating_add(1);
            op_id
        };
        self.wake.wake();

        let runtime = Arc::clone(&self.runtime);
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        let sid = session_id.to_owned();
        self.handle.spawn(async move {
            let list_rpc = format!("feedback-preflight-{}", uuid::Uuid::new_v4());
            let outcome: std::result::Result<
                (Option<SessionMessageFeedback>, bool),
                tekes_agent_contract::Error,
            > = async {
                let raw = runtime
                    .call_optional_at_epoch_with_validation(
                        epoch,
                        "feedback.list",
                        json!({ "sessionId": sid }),
                        &list_rpc,
                        || Ok(()),
                    )
                    .await?;
                let list = SessionMessageFeedbackList::read(raw)?;
                let current = list.get(&message_id);
                let plan = plan_feedback_change(
                    &message_id,
                    current,
                    FeedbackChange::ToggleRating(target_rating),
                )?;
                let Some(method) = plan.method() else {
                    return Ok((current.cloned(), false));
                };
                let payload = plan.payload(&sid).expect("feedback mutation has payload");
                let write_rpc = format!("feedback-write-{}", uuid::Uuid::new_v4());
                let receipt = runtime
                    .call_optional_at_epoch_with_validation(
                        epoch,
                        method,
                        payload,
                        &write_rpc,
                        || Ok(()),
                    )
                    .await?;
                match plan {
                    FeedbackWritePlan::Put { .. } => {
                        let saved: SessionMessageFeedback = serde_json::from_value(receipt)?;
                        saved.validate()?;
                        Ok((Some(saved), true))
                    }
                    FeedbackWritePlan::Delete { .. } => Ok((None, true)),
                    FeedbackWritePlan::Unchanged => Ok((current.cloned(), false)),
                }
            }
            .await;

            let opt_key = (sid.clone(), message_id.clone());
            match outcome {
                Ok((saved, _)) => {
                    let mut guard = ui.lock().expect("run ui lock");
                    let is_latest = guard
                        .optimistic_feedback
                        .get(&opt_key)
                        .is_some_and(|(id, _)| *id == op_id);
                    if is_latest {
                        guard.optimistic_feedback.remove(&opt_key);
                        let session_map = guard.feedback_by_session.entry(sid).or_default();
                        match saved {
                            Some(record) => {
                                session_map.insert(message_id, record);
                            }
                            None => {
                                session_map.remove(&message_id);
                            }
                        }
                        guard.revision = guard.revision.saturating_add(1);
                    }
                }
                Err(err) => {
                    let mut guard = ui.lock().expect("run ui lock");
                    if guard
                        .optimistic_feedback
                        .get(&opt_key)
                        .is_some_and(|(id, _)| *id == op_id)
                    {
                        guard.optimistic_feedback.remove(&opt_key);
                    }
                    if let tekes_agent_contract::Error::Remote(ref val) = err
                        && let Ok(SessionFeedbackFailure::VersionConflict { current }) =
                            SessionFeedbackFailure::read(val, &message_id)
                    {
                        let session_map = guard.feedback_by_session.entry(sid.clone()).or_default();
                        match current {
                            Some(record) => {
                                session_map.insert(message_id, record);
                            }
                            None => {
                                session_map.remove(&message_id);
                            }
                        }
                    }
                    record_session_error_locked(
                        &mut guard,
                        &sid,
                        Some(format!("Feedback failed: {err}")),
                    );
                }
            }
            wake.wake();
        });
    }

    pub fn fork_from_turn(&self, session_id: &str, turn_id: Option<&str>) {
        let (ready, epoch, can_fork, can_rename, current_title) = self.runtime.inspect(|s| {
            let title = s
                .sessions
                .get(session_id)
                .and_then(authoritative_title_info)
                .map(|(t, _)| t)
                .unwrap_or_else(|| "Conversation".to_owned());
            (
                s.connection == ConnectionState::Ready,
                s.connection_epoch,
                s.endpoint_capabilities.supports("session.fork"),
                s.endpoint_capabilities.supports("session.rename"),
                title,
            )
        });
        if !ready || !can_fork {
            record_session_error(
                &self.ui,
                session_id,
                Some("Fork is unavailable for this connection.".to_owned()),
            );
            self.wake.wake();
            return;
        }
        let snapshot = self.controller.snapshot();
        if snapshot
            .run
            .as_ref()
            .is_some_and(|r| r.phase == RunPhase::Running)
        {
            record_session_error(
                &self.ui,
                session_id,
                Some("Wait for the current turn to finish before forking.".to_owned()),
            );
            self.wake.wake();
            return;
        }
        let boundary = match turn_id {
            Some(tid) => snapshot
                .transcript
                .turns
                .iter()
                .find(|t| t.id == tid)
                .and_then(|t| t.fork_boundary.as_ref()),
            None => snapshot
                .transcript
                .turns
                .iter()
                .rev()
                .find(|t| t.status == "completed")
                .and_then(|t| t.fork_boundary.as_ref()),
        };
        let at_seq = boundary.and_then(|b| b.get("atSeq").and_then(Value::as_i64));
        let entry_id = boundary
            .and_then(|b| b.get("entryId").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let req = ForkRequest {
            session_id: session_id.to_owned(),
            at_seq: if entry_id.is_some() { None } else { at_seq },
            entry_id,
            ephemeral: false,
        };
        let fork_title = increased_fork_title(&current_title);
        let runtime = Arc::clone(&self.runtime);
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        let sid = session_id.to_owned();
        let endpoint_id = self.endpoint_id();
        self.handle.spawn(async move {
            let rpc = format!("fork-{}", uuid::Uuid::new_v4());
            match runtime
                .fork_at_epoch_with_validation(epoch, req, &rpc, || Ok(()))
                .await
            {
                Ok(created) => {
                    if can_rename {
                        let rename_rpc = format!("fork-rename-{}", uuid::Uuid::new_v4());
                        let _ = runtime
                            .rename_at_epoch(epoch, &created.session_id, &fork_title, &rename_rpc)
                            .await;
                    }
                    let mut guard = ui.lock().expect("run ui lock");
                    if !guard.dropped {
                        guard.pending_fork_navigation = Some(SessionAddress {
                            endpoint_id,
                            session_id: created.session_id,
                        });
                        guard.revision = guard.revision.saturating_add(1);
                    }
                }
                Err(err) => {
                    record_session_error(&ui, &sid, Some(format!("Fork failed: {err}")));
                }
            }
            wake.wake();
        });
    }

    pub fn supports_harness_unarchive(&self) -> bool {
        self.runtime
            .inspect(|s| s.endpoint_capabilities.supports("session.unarchive"))
    }

    pub(crate) fn attach_archived_hint_store(&self, store: Arc<ThreadPreferences>) {
        let endpoint_id = self.endpoint_id();
        let hints = store.harness_archived_hints(&endpoint_id);
        {
            let mut guard = self.ui.lock().expect("run ui lock");
            guard.archived_hint_store = Some(store);
            for hint in hints {
                if guard.archived_records.contains_key(&hint.session_id) {
                    continue;
                }
                let (summary, has_queryable_title) = build_archived_summary(
                    &hint.session_id,
                    hint.title.as_deref(),
                    hint.cwd.as_deref(),
                    hint.folder.as_deref(),
                    hint.updated_at_ms,
                    None,
                );
                guard.archived_records.insert(
                    hint.session_id,
                    ArchivedSessionRecord {
                        summary,
                        has_queryable_title,
                        verified_epoch: None,
                        verifying_epoch: None,
                        confirmed_in_process: false,
                        confirmed_absent_or_archived_in_runtime: true,
                        persisted_hint: true,
                    },
                );
            }
            guard.revision = guard.revision.saturating_add(1);
        }
        reconcile_archived_records(&self.runtime, &self.ui, &self.wake, &self.handle);
        self.wake.wake();
    }

    pub fn is_harness_archived(&self, session_id: &str) -> bool {
        let (present, runtime_archived) = self
            .runtime
            .inspect(|store| authoritative_archived_info(store, session_id));
        if runtime_archived {
            return true;
        }
        if present {
            return false;
        }
        let guard = self.ui.lock().expect("run ui lock");
        guard
            .archived_records
            .get(session_id)
            .is_some_and(|record| record.confirmed_in_process || record.verified_epoch.is_some())
    }

    /// Whether `session_id` currently exists in runtime inventory and is not archived.
    pub fn has_session(&self, session_id: &str) -> bool {
        let (present, runtime_archived) = self
            .runtime
            .inspect(|store| authoritative_archived_info(store, session_id));
        present && !runtime_archived && !self.is_harness_archived(session_id)
    }

    /// Whether the currently selected session has cached message history in runtime memory
    /// (live journal or hydrated offline mirror). Defaults to `true` for non-session drafts.
    pub fn selected_history_cached(&self) -> bool {
        let Some(scope) = self.current_scope() else {
            return true;
        };
        self.runtime.inspect(|store| {
            store
                .sessions
                .get(&scope.session_id)
                .is_some_and(|session| session.has_cached_history())
        })
    }

    pub fn connection_state(&self) -> ConnectionState {
        self.runtime.inspect(|store| store.connection.clone())
    }

    pub fn cancel_archived_search(&self) {
        let mut guard = self.ui.lock().expect("run ui lock");
        guard.archived_search_gen = guard.archived_search_gen.saturating_add(1);
    }

    pub fn search_archived_threads(&self, query: &str) {
        let trimmed = truncated_search_query(query.trim());
        if trimmed.is_empty() {
            self.cancel_archived_search();
            return;
        }
        let (is_ready, epoch, supported) = self.runtime.inspect(|s| {
            (
                s.connection == ConnectionState::Ready && s.ready(),
                s.connection_epoch,
                s.endpoint_capabilities.supports("thread.search"),
            )
        });
        if !is_ready || !supported {
            return;
        }
        let search_gen = {
            let mut guard = self.ui.lock().expect("run ui lock");
            guard.archived_search_gen = guard.archived_search_gen.saturating_add(1);
            guard.archived_search_gen
        };
        let query_owned = trimmed.to_owned();
        let runtime = Arc::clone(&self.runtime);
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        self.handle.spawn(async move {
            let mut pages: Vec<Vec<Value>> = Vec::new();
            let mut after_cursor: Option<String> = None;
            let mut seen_cursors: BTreeSet<String> = BTreeSet::new();
            let mut catalog_digest: Option<String> = None;
            let mut retried_stale = false;

            loop {
                let current_gen_ok = {
                    let guard = ui.lock().expect("run ui lock");
                    !guard.dropped && guard.archived_search_gen == search_gen
                };
                let same_epoch = runtime.inspect(|store| {
                    store.connection == ConnectionState::Ready
                        && store.ready()
                        && store.connection_epoch == epoch
                });
                if !current_gen_ok || !same_epoch {
                    return;
                }
                let rpc_id = format!("archived-search-{}", uuid::Uuid::new_v4());
                let mut payload = json!({
                    "query": query_owned,
                    "visibility": "archived",
                    "limit": 50,
                });
                if let Some(cursor) = &after_cursor {
                    payload["after"] = Value::String(cursor.clone());
                }
                let value = match runtime
                    .call_at_epoch(epoch, "thread.search", payload, &rpc_id)
                    .await
                {
                    Ok(v) => v,
                    Err(err) => {
                        if !retried_stale && is_cursor_stale_error(&err) {
                            retried_stale = true;
                            after_cursor = None;
                            seen_cursors.clear();
                            pages.clear();
                            catalog_digest = None;
                            continue;
                        }
                        return;
                    }
                };
                let page_digest = value
                    .get("catalogDigest")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if let (Some(prev), Some(curr)) = (&catalog_digest, &page_digest)
                    && prev != curr
                {
                    if !retried_stale {
                        retried_stale = true;
                        after_cursor = None;
                        seen_cursors.clear();
                        pages.clear();
                        catalog_digest = None;
                        continue;
                    }
                    return;
                }
                if catalog_digest.is_none() {
                    catalog_digest = page_digest;
                }
                let Some(results) = value.get("results").and_then(Value::as_array) else {
                    return;
                };
                pages.push(results.clone());

                let reached_end = value.get("reachedEnd").and_then(Value::as_bool);
                let next_cursor = value
                    .get("nextCursor")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let Some(cursor) = next_cursor else {
                    break;
                };
                if reached_end == Some(true)
                    || after_cursor.as_ref() == Some(&cursor)
                    || !seen_cursors.insert(cursor.clone())
                {
                    break;
                }
                after_cursor = Some(cursor);
            }

            let results: Vec<Value> = pages.into_iter().flatten().collect();
            let (current_epoch, active_ids): (u64, BTreeSet<String>) = runtime.inspect(|store| {
                let active = results
                    .iter()
                    .filter_map(|item| item.get("session_id").and_then(Value::as_str))
                    .filter(|sid| {
                        let (present, archived) = authoritative_archived_info(store, sid);
                        present && !archived
                    })
                    .map(str::to_owned)
                    .collect();
                (store.connection_epoch, active)
            });
            if current_epoch != epoch {
                return;
            }
            let (hint_store, hints_to_save, changed) = {
                let mut guard = ui.lock().expect("run ui lock");
                if guard.dropped || guard.archived_search_gen != search_gen {
                    return;
                }
                let endpoint_id = guard.endpoint_id.clone();
                let mut hints_to_save = Vec::new();
                let mut changed = false;
                for item in &results {
                    if item.get("archived").and_then(Value::as_bool) != Some(true) {
                        continue;
                    }
                    let Some(sid) = item
                        .get("session_id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    if active_ids.contains(sid) {
                        continue;
                    }
                    let title = item.get("title").and_then(Value::as_str);
                    let updated_ms = item
                        .get("updated_at")
                        .and_then(Value::as_str)
                        .and_then(parse_rfc3339_ms)
                        .unwrap_or(0);
                    let existing_summary =
                        guard.archived_records.get(sid).map(|r| r.summary.clone());
                    let existing_persisted = guard
                        .archived_records
                        .get(sid)
                        .is_some_and(|r| r.persisted_hint);
                    let (summary, has_queryable_title) = build_archived_summary(
                        sid,
                        title,
                        None,
                        None,
                        updated_ms,
                        existing_summary.as_ref(),
                    );
                    let hint = hint_from_archived_summary(&endpoint_id, sid, &summary);
                    hints_to_save.push(hint);
                    guard.archived_records.insert(
                        sid.to_owned(),
                        ArchivedSessionRecord {
                            summary,
                            has_queryable_title,
                            verified_epoch: Some(epoch),
                            verifying_epoch: None,
                            confirmed_in_process: true,
                            confirmed_absent_or_archived_in_runtime: true,
                            persisted_hint: existing_persisted,
                        },
                    );
                    changed = true;
                }
                if changed {
                    guard.revision = guard.revision.saturating_add(1);
                }
                (guard.archived_hint_store.clone(), hints_to_save, changed)
            };
            if let Some(store) = hint_store {
                let _ = store.record_harness_archived_hints(hints_to_save);
            }
            if changed {
                wake.wake();
            }
        });
    }

    pub fn ui_revision(&self) -> u64 {
        let run_rev = self.controller.snapshot().revision;
        let ui_rev = self.ui.lock().expect("run ui lock").revision;
        let rt_rev = self.runtime.inspect_with_revision(|rev, _| rev);
        run_rev.wrapping_add(ui_rev).wrapping_add(rt_rev)
    }

    fn bump_ui(&self) {
        {
            let mut guard = self.ui.lock().expect("run ui lock");
            guard.revision = guard.revision.saturating_add(1);
        }
        self.wake.wake();
    }

    pub fn last_error(&self) -> Option<String> {
        self.ui.lock().expect("run ui lock").last_error.clone()
    }

    pub fn clear_error(&self) {
        let mut guard = self.ui.lock().expect("run ui lock");
        guard.last_error = None;
        guard.a2ui.last_fallback_reason = None;
        drop(guard);
        self.bump_ui();
    }

    pub fn session_error(&self, session_id: &str) -> Option<String> {
        self.ui
            .lock()
            .expect("run ui lock")
            .session_errors
            .get(session_id)
            .map(|entry| entry.message.clone())
    }

    /// Returns the active error to display for `session_id`: session-scoped failures
    /// first, falling back to endpoint-level failures (`last_error`), then any active
    /// A2UI session-opening fallback notice.
    pub fn error_for_session(&self, session_id: Option<&str>) -> Option<String> {
        let guard = self.ui.lock().expect("run ui lock");
        session_id
            .and_then(|sid| {
                guard
                    .session_errors
                    .get(sid)
                    .map(|entry| entry.message.clone())
            })
            .or_else(|| guard.last_error.clone())
            .or_else(|| {
                guard
                    .a2ui
                    .last_fallback_reason
                    .as_deref()
                    .map(|reason| format!("A2UI disabled for this session: {reason}"))
            })
    }

    pub fn clear_session_error(&self, session_id: &str) {
        let removed = self
            .ui
            .lock()
            .expect("run ui lock")
            .session_errors
            .remove(session_id)
            .is_some();
        if removed {
            self.bump_ui();
        }
    }

    fn active_session_id(&self) -> Option<String> {
        self.current_scope().map(|scope| scope.session_id)
    }

    pub fn set_host_summary_sections(&self, sections: Vec<(String, Vec<(String, String)>)>) {
        self.ui.lock().expect("run ui lock").host_summary_sections = sections;
        self.bump_ui();
    }

    pub fn host_summary_sections(&self) -> Vec<(String, Vec<(String, String)>)> {
        self.ui
            .lock()
            .expect("run ui lock")
            .host_summary_sections
            .clone()
    }

    pub fn run_snapshot(&self) -> Arc<RunSnapshot> {
        self.controller.snapshot()
    }

    pub fn current_scope(&self) -> Option<RunScope> {
        self.controller
            .snapshot()
            .selection
            .as_ref()
            .and_then(|token| match &token.destination {
                ComposerDestination::Run { scope } => Some(scope.clone()),
                _ => None,
            })
    }

    pub fn current_destination(&self) -> Option<ComposerDestination> {
        self.controller
            .snapshot()
            .selection
            .as_ref()
            .map(|token| token.destination.clone())
    }

    /// Synchronously selects `session_id` and opens its history lease.
    ///
    /// Atomic on error: if acquiring history fails (for example,
    /// `Error::Disconnected`), the previous selection, existing history lease,
    /// and subscription intent remain unchanged without scheduling a deferred
    /// open. Use [`Self::select_session`] for non-blocking selection with
    /// automatic history acquisition on reconnect.
    pub fn open_initial_session(&self, session_id: &str) -> Result<()> {
        let scope = RunScope::main(self.endpoint_id(), session_id);
        scope.validate()?;
        let runtime = Arc::clone(&self.runtime);
        let sid = session_id.to_owned();
        let start_lease_gen = {
            let guard = self.ui.lock().expect("run ui lock");
            if guard.dropped {
                return Err(tekes_agent_contract::Error::Disconnected);
            }
            guard.history_lease_generation
        };
        let lease = self
            .handle
            .block_on(async move { runtime.acquire_history(&sid).await })?;
        let epoch = self.runtime.inspect(|s| s.connection_epoch);
        let pub_guard = self
            .selection_publish
            .lock()
            .expect("selection publish lock");
        let (lease_gen, prev_desired, prev_attempted, prev_lease) = {
            let mut guard = self.ui.lock().expect("run ui lock");
            if guard.dropped || guard.history_lease_generation != start_lease_gen {
                drop(guard);
                drop(pub_guard);
                let _ = self.handle.block_on(lease.release());
                return Err(tekes_agent_contract::Error::Disconnected);
            }
            let prev_desired = guard.desired_history_session.clone();
            let prev_attempted = guard.history_acquire_attempted.clone();
            guard.history_lease_generation = guard.history_lease_generation.saturating_add(1);
            let lease_gen = guard.history_lease_generation;
            guard.desired_history_session = Some(session_id.to_owned());
            guard.history_acquire_attempted = Some((lease_gen, epoch, session_id.to_owned()));
            guard.revision = guard.revision.saturating_add(1);
            let prev_lease = guard.history_lease.replace(lease);
            (lease_gen, prev_desired, prev_attempted, prev_lease)
        };
        if let Err(err) = publish_latest_selection_locked(&pub_guard, &self.ui, &self.controller) {
            let rolled_back_lease = {
                let mut guard = self.ui.lock().expect("run ui lock");
                if guard.history_lease_generation == lease_gen {
                    guard.desired_history_session = prev_desired;
                    guard.history_acquire_attempted = prev_attempted;
                    guard.published_lease_generation =
                        guard.published_lease_generation.max(lease_gen);
                    let current = guard.history_lease.take();
                    guard.history_lease = prev_lease;
                    current
                } else {
                    prev_lease
                }
            };
            drop(pub_guard);
            if let Some(rolled_back) = rolled_back_lease {
                let _ = self.handle.block_on(rolled_back.release());
            }
            return Err(err);
        }
        drop(pub_guard);
        let a2ui_revoke = {
            let mut guard = self.ui.lock().expect("run ui lock");
            guard.a2ui.last_fallback_reason = None;
            guard.a2ui.take_revoke_locked()
        };
        drop(prev_lease);
        a2ui::invoke_revoke(a2ui_revoke);
        reconcile_uncertain_cancels(&self.runtime, &self.ui);
        self.wake.wake();
        Ok(())
    }

    /// Seed a fresh binding before its first catalog refresh. Existing sessions
    /// keep the selection reported by session.models, including on cold restore.
    pub fn set_draft_model_default(&self, provider: Option<String>, model: String) {
        let mut ui = self.ui.lock().expect("run ui lock");
        ui.draft_model_default = Some((provider.clone(), model.clone()));
        ui.default_controls.selected_provider = provider;
        ui.default_controls.selected_model = model;
    }

    pub fn set_default_cwd(&self, cwd: impl Into<String>) {
        self.ui.lock().expect("run ui lock").default_cwd = cwd.into();
    }

    pub fn default_cwd(&self) -> String {
        self.ui.lock().expect("run ui lock").default_cwd.clone()
    }

    /// Read only this session's sidebar title, including an outstanding rename.
    pub fn session_title(&self, session_id: &str) -> Option<String> {
        let pending = self
            .ui
            .lock()
            .expect("run ui lock")
            .pending_renames
            .get(session_id)
            .cloned();
        self.runtime.inspect(|store| {
            let projection = store.sessions.get(session_id)?;
            let (title, seq) = authoritative_title_info(projection)?;
            if let Some(rename) = pending
                && !pending_rename_is_retired_fields(
                    &rename,
                    store.connection_epoch,
                    Some((&title, seq)),
                )
            {
                return Some(rename.title);
            }
            Some(tekes_agent_presentation::session_display_title(
                projection, title,
            ))
        })
    }

    pub fn session_cwd(&self, session_id: &str) -> Option<String> {
        self.runtime.inspect(|store| {
            store
                .sessions
                .get(session_id)
                .and_then(|proj| proj.summary.as_ref())
                .and_then(extract_summary_cwd)
        })
    }

    pub fn active_cwd(&self) -> Option<String> {
        if let Some(target) = self.active_draft_target() {
            return (!target.cwd.trim().is_empty()).then_some(target.cwd);
        }
        if let Some(sid) = self.active_session_id()
            && let Some(cwd) = self.session_cwd(&sid)
        {
            return Some(cwd);
        }
        let fallback = self.default_cwd();
        (!fallback.trim().is_empty()).then_some(fallback)
    }

    pub fn active_draft_target(&self) -> Option<DraftProjectTarget> {
        self.ui
            .lock()
            .expect("run ui lock")
            .active_draft_target
            .clone()
    }

    /// Record the ordered associated folders bound to the exact active draft target
    /// `(endpoint_id, workspace_id, cwd)`. Automatically ignored or cleared if the
    /// draft switches destination, preventing cross-project/cross-endpoint leakage.
    /// Forwarded on `CreateSessionRequest::project_folders` without modifying `execution.writable_roots`.
    pub fn set_active_draft_project_folders(&self, folders: Vec<String>) {
        let mut guard = self.ui.lock().expect("run ui lock");
        guard.active_draft_project_folders = if folders.is_empty() {
            None
        } else {
            guard.active_draft_target.as_ref().map(|t| {
                (
                    t.endpoint_id.clone(),
                    t.workspace_id.clone(),
                    t.cwd.clone(),
                    folders,
                )
            })
        };
    }

    pub fn active_draft_project_folders(&self) -> Vec<String> {
        let guard = self.ui.lock().expect("run ui lock");
        match (
            &guard.active_draft_target,
            &guard.active_draft_project_folders,
        ) {
            (Some(t), Some((ep, ws, cwd, folders)))
                if t.endpoint_id == *ep && t.workspace_id == *ws && t.cwd == *cwd =>
            {
                folders.clone()
            }
            _ => Vec::new(),
        }
    }

    pub fn is_new_thread_draft(&self) -> bool {
        matches!(
            self.current_destination(),
            Some(ComposerDestination::NewThread { .. })
        )
    }

    /// Called off the UI thread only after an explicit main-session selection succeeds.
    pub fn set_live_approval_hook(&self, hook: impl Fn(&str, &str) + Send + Sync + 'static) {
        self.ui.lock().expect("run ui lock").live_approval_hook = Some(Arc::new(hook));
    }

    pub fn project_approval_mode(&self, cwd: &str) -> Option<String> {
        let key = normalize_cwd_key(cwd);
        self.ui
            .lock()
            .expect("run ui lock")
            .project_approval_modes
            .get(&key)
            .cloned()
    }

    pub fn set_project_approval_mode(&self, cwd: &str, mode: impl Into<String>) {
        let key = normalize_cwd_key(cwd);
        if key.is_empty() {
            return;
        }
        let mode = mode.into();
        let mut guard = self.ui.lock().expect("run ui lock");
        guard.pending_project_approvals.remove(&key);
        guard
            .project_approval_modes
            .insert(key.clone(), mode.clone());
        let apply_default = guard
            .active_draft_target
            .as_ref()
            .is_some_and(|t| normalize_cwd_key(&t.cwd) == key)
            || normalize_cwd_key(&guard.default_cwd) == key;
        if apply_default {
            apply_approval_value_to_controls(&mut guard.default_controls, &mode);
        }
        guard.revision = guard.revision.saturating_add(1);
    }

    pub fn draft_snapshot(&self) -> ComposerDraft {
        self.controller.snapshot().draft.clone()
    }

    pub fn apply_draft_snapshot(&self, destination: &ComposerDestination, draft: ComposerDraft) {
        let _ = self.controller.edit(destination, draft);
        self.bump_ui();
    }

    pub fn begin_new_thread_draft(&self, target: DraftProjectTarget) {
        let endpoint_id = self.endpoint_id();
        if target.endpoint_id != endpoint_id || target.workspace_id.trim().is_empty() {
            return;
        }
        let dest = ComposerDestination::NewThread {
            endpoint_id: target.endpoint_id.clone(),
            workspace_id: target.workspace_id.clone(),
        };
        let (old_lease, a2ui_revoke) = {
            let mut guard = self.ui.lock().expect("run ui lock");
            guard.active_draft_project_folders = None;
            if guard.dropped {
                return;
            }
            guard.desired_history_session = None;
            guard.history_acquire_attempted = None;
            guard.history_lease_generation = guard.history_lease_generation.saturating_add(1);
            guard.published_lease_generation = guard.history_lease_generation;
            let prev = guard.history_lease.take();
            guard.a2ui.last_fallback_reason = None;
            let a2ui_revoke = guard.a2ui.take_revoke_locked();
            guard.active_draft_target = Some(target.clone());
            if !target.cwd.trim().is_empty() {
                guard.default_cwd = target.cwd.clone();
            }
            guard.restore_draft_approval();
            guard.revision = guard.revision.saturating_add(1);
            (prev, a2ui_revoke)
        };
        drop(old_lease);
        a2ui::invoke_revoke(a2ui_revoke);
        let pub_guard = self
            .selection_publish
            .lock()
            .expect("selection publish lock");
        let _ = self.controller.select(dest);
        drop(pub_guard);
        maybe_refresh_draft_model_catalog(
            &self.runtime,
            &self.controller,
            &self.ui,
            &self.wake,
            &self.handle,
            true,
        );
        self.wake.wake();
    }

    pub fn retarget_new_thread_draft(&self, target: DraftProjectTarget) {
        if let Err(error) = self.retarget_new_thread_draft_from(self, target) {
            self.ui.lock().expect("run ui lock").last_error = Some(error.user_facing_message());
            self.bump_ui();
        }
    }

    /// A project picker can select an independent draft or move the original one.
    /// Return the two identities only when the move completed, including an empty
    /// draft whose only explicit choice is stored by the host.
    pub fn retarget_new_thread_draft_from(
        &self,
        source: &Self,
        target: DraftProjectTarget,
    ) -> Result<Option<(ComposerDestination, ComposerDestination)>> {
        use tekes_agent_contract::{Error, require};
        let snap = source.run_snapshot();
        let Some(previous @ ComposerDestination::NewThread { .. }) =
            snap.selection.as_ref().map(|s| &s.destination)
        else {
            return Err(Error::Protocol(
                "Only a new thread can change projects".into(),
            ));
        };
        let next = ComposerDestination::NewThread {
            endpoint_id: target.endpoint_id.clone(),
            workspace_id: target.workspace_id.clone(),
        };
        if previous == &next {
            return Ok(None);
        }
        require(
            !snap.submissions.iter().any(|s| s.blocks_submission()),
            "Source requires reconciliation",
        )?;
        require(
            target.endpoint_id == self.endpoint_id(),
            "Target endpoint changed",
        )?;
        let existing = self.controller.available_new_thread_draft(&next)?;
        let separate = !draft_accepts_transfer(&existing)
            || snap
                .draft
                .artifacts
                .iter()
                .any(|a| matches!(a, ComposerArtifact::Attachment { .. }));
        self.begin_new_thread_draft(target);
        require(
            self.current_destination().as_ref() == Some(&next),
            "Target project is unavailable",
        )?;
        if separate {
            return Ok(None);
        }
        let mut incoming = snap.draft.clone();
        // The binding's harness label belongs to its endpoint. The host moves
        // any explicit instance choice with the draft via the returned pair.
        incoming.settings.remove("harness");
        incoming.settings.extend(existing.settings);
        self.controller.edit(&next, incoming)?;
        source.controller.forget_destination(previous);
        self.wake.wake();
        Ok(Some((previous.clone(), next)))
    }

    pub fn supports_host_directory_picker(&self) -> bool {
        self.runtime.inspect(|store| {
            store.endpoint_capabilities.supports("directoryPicker/list")
                || store.endpoint_capabilities.supports("directories.list")
        })
    }

    pub fn list_host_directories_blocking(
        &self,
        path: Option<&str>,
    ) -> Result<Vec<HostDirectoryEntry>> {
        let use_slash = self
            .runtime
            .inspect(|store| store.endpoint_capabilities.supports("directoryPicker/list"));
        let method = if use_slash {
            "directoryPicker/list"
        } else {
            "directories.list"
        };
        let payload = match path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => json!({ "path": p }),
            None => json!({}),
        };
        let rpc_id = format!("dir-list-{}", uuid::Uuid::new_v4());
        let runtime = Arc::clone(&self.runtime);
        let value = self
            .handle
            .block_on(async move { runtime.call(method, payload, &rpc_id).await })?;
        Ok(parse_host_directory_entries(&value))
    }

    pub fn set_live_kernel_tools(&self, enabled: bool) {
        self.ui.lock().expect("run ui lock").live_kernel_tools = enabled;
    }

    pub fn set_shows_session_preset_control(&self, enabled: bool) {
        let mut guard = self.ui.lock().expect("run ui lock");
        if guard.shows_session_preset_control != enabled {
            guard.shows_session_preset_control = enabled;
            guard.revision = guard.revision.saturating_add(1);
            drop(guard);
            self.wake.wake();
        }
    }

    pub fn shows_session_preset_control(&self) -> bool {
        self.ui
            .lock()
            .expect("run ui lock")
            .shows_session_preset_control
    }

    pub fn set_host_session_preset_entries(&self, entries: Vec<SessionPresetEntry>) {
        let mut guard = self.ui.lock().expect("run ui lock");
        if guard.host_session_preset_entries == entries {
            return;
        }
        guard.host_session_preset_entries = entries.clone();
        match &mut guard.session_preset_catalog {
            SessionPresetCatalogStatus::Ready {
                description,
                choices,
                ..
            } => {
                *choices = build_session_preset_choices(description, &entries);
            }
            SessionPresetCatalogStatus::Stale { .. } => {}
            SessionPresetCatalogStatus::Loading
            | SessionPresetCatalogStatus::Unavailable { .. }
            | SessionPresetCatalogStatus::Failed { .. } => {}
        }
        guard.revision = guard.revision.saturating_add(1);
        drop(guard);
        self.wake.wake();
    }

    pub fn host_session_preset_entries(&self) -> Vec<SessionPresetEntry> {
        self.ui
            .lock()
            .expect("run ui lock")
            .host_session_preset_entries
            .clone()
    }

    pub fn session_preset_catalog_status(&self) -> SessionPresetCatalogStatus {
        self.ui
            .lock()
            .expect("run ui lock")
            .session_preset_catalog
            .clone()
    }

    pub fn selected_draft_session_preset_id(&self) -> Option<String> {
        self.ui
            .lock()
            .expect("run ui lock")
            .draft_selected_preset_id
            .clone()
    }

    pub fn selected_draft_session_preset_label(&self) -> String {
        let guard = self.ui.lock().expect("run ui lock");
        let Some(id) = guard.draft_selected_preset_id.as_deref() else {
            return "Auto".to_owned();
        };
        let choices = match &guard.session_preset_catalog {
            SessionPresetCatalogStatus::Ready { choices, .. }
            | SessionPresetCatalogStatus::Stale { choices, .. } => Some(choices.as_slice()),
            _ => None,
        };
        choices
            .and_then(|list| list.iter().find(|c| c.id == id))
            .map(|c| c.title.clone())
            .unwrap_or_else(|| id.to_owned())
    }

    pub fn draft_preset_stale_notice(&self) -> Option<String> {
        self.ui
            .lock()
            .expect("run ui lock")
            .draft_preset_stale_notice
            .clone()
    }

    pub fn set_draft_session_preset(&self, preset_id: Option<&str>) {
        let cleaned = preset_id.map(str::trim).filter(|s| !s.is_empty());
        let mut guard = self.ui.lock().expect("run ui lock");
        if let Some(id) = cleaned {
            let valid = match &guard.session_preset_catalog {
                SessionPresetCatalogStatus::Ready { choices, .. }
                | SessionPresetCatalogStatus::Stale { choices, .. } => {
                    choices.iter().any(|c| c.id == id)
                }
                _ => false,
            };
            if !valid {
                return;
            }
        }
        guard.draft_selected_preset_id = cleaned.map(str::to_owned);
        guard.draft_preset_stale_notice = None;
        guard.revision = guard.revision.saturating_add(1);
        drop(guard);
        self.commit_draft_setting(
            "sessionPreset",
            cleaned.map_or(Value::Null, |id| Value::String(id.to_owned())),
        );
    }

    pub fn refresh_session_preset_catalog(&self) {
        let runtime = Arc::clone(&self.runtime);
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        self.handle.spawn(async move {
            refresh_preset_catalog_async(&runtime, &ui).await;
            wake.wake();
        });
    }

    pub fn refresh_session_preset_catalog_blocking(&self) {
        let runtime = Arc::clone(&self.runtime);
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        self.handle.block_on(async move {
            refresh_preset_catalog_async(&runtime, &ui).await;
        });
        wake.wake();
    }

    pub fn locked_session_preset(&self, session_id: Option<&str>) -> Option<LockedSessionPreset> {
        let sid = session_id
            .map(str::to_owned)
            .or_else(|| self.active_session_id())?;
        let summary = self
            .runtime
            .inspect(|store| store.sessions.get(&sid).and_then(|p| p.summary.clone()))?;
        let guard = self.ui.lock().expect("run ui lock");
        let title = locked_preset_title_for_summary(
            &summary,
            &guard.session_preset_catalog,
            &guard.host_session_preset_entries,
        )?;
        Some(LockedSessionPreset {
            session_id: sid,
            title,
        })
    }

    pub fn preview_session_preset_blocking(
        &self,
        cwd: &str,
        preset: SessionPreset,
    ) -> Result<SessionPresetResolution> {
        let runtime = Arc::clone(&self.runtime);
        let cwd_owned = cwd.to_owned();
        self.handle.block_on(async move {
            let caps = runtime.inspect(|s| s.endpoint_capabilities.clone());
            tekes_agent_contract::require(
                caps.supports("session.presets.resolve"),
                "structured preset preview is unavailable for this endpoint",
            )?;
            let rpc = format!("preset-resolve-{}", uuid::Uuid::new_v4());
            let raw = runtime
                .call(
                    "session.presets.resolve",
                    json!({
                        "execution": { "cwd": cwd_owned },
                        "preset": preset,
                    }),
                    &rpc,
                )
                .await?;
            Ok(serde_json::from_value(raw)?)
        })
    }

    /// The compatibility catalog is not evidence that a runtime has selected a model.
    pub fn has_model_selection(&self) -> bool {
        let active_sid = self.active_session_id();
        let ui = self.ui.lock().expect("run ui lock");
        let controls = ui.controls_for_read(active_sid.as_deref());
        !controls.models_catalog.is_empty()
    }

    /// Inject host-supplied readable provider display names (`provider_id -> label`)
    /// for this binding instance. Overrides catalog group names without mutating raw IDs.
    pub fn set_provider_labels(&self, labels: BTreeMap<String, String>) {
        let normalized: BTreeMap<String, String> = labels
            .into_iter()
            .filter_map(|(id, label)| {
                let key = id.trim();
                let value = clean_non_empty(Some(&label))?;
                (!key.is_empty()).then(|| (key.to_owned(), value))
            })
            .collect();
        let mut guard = self.ui.lock().expect("run ui lock");
        if guard.provider_labels == normalized {
            return;
        }
        guard.provider_labels = normalized;
        guard.revision = guard.revision.saturating_add(1);
        drop(guard);
        self.wake.wake();
    }

    /// Toggle compact icon-only presentation for Focus toolbar Harness, Approval, and Effort
    /// menus. Model menus always stay text. Idempotent; wakes observers only on state changes.
    pub fn set_compact_toolbar(&self, compact: bool) {
        let mut guard = self.ui.lock().expect("run ui lock");
        if guard.compact_toolbar == compact {
            return;
        }
        guard.compact_toolbar = compact;
        guard.revision = guard.revision.saturating_add(1);
        drop(guard);
        self.wake.wake();
    }

    pub fn compact_toolbar(&self) -> bool {
        self.ui.lock().expect("run ui lock").compact_toolbar
    }

    /// Snapshot resolved readable provider display names for the active session in one lock:
    /// catalog group `name`/`title` (excluding values identical to raw IDs), overlaid by
    /// explicit host-supplied labels from [`Self::set_provider_labels`].
    pub fn resolved_provider_labels(&self) -> BTreeMap<String, String> {
        let active_sid = self.active_session_id();
        let guard = self.ui.lock().expect("run ui lock");
        let mut resolved = guard
            .controls_for_read(active_sid.as_deref())
            .catalog_provider_labels
            .clone();
        for (id, label) in &guard.provider_labels {
            resolved.insert(id.clone(), label.clone());
        }
        resolved
    }

    /// Actionable model choices from the live endpoint catalog only.
    /// Never synthesizes entries from the compatibility fallback catalog.
    pub fn model_options(&self) -> Vec<ModelToolbarOption> {
        let active_sid = self.active_session_id();
        let ui = self.ui.lock().expect("run ui lock");
        let controls = ui.controls_for_read(active_sid.as_deref());
        if controls.models_catalog.is_empty() {
            return Vec::new();
        }
        let mut matched_selected = false;
        controls
            .models_catalog
            .iter()
            .map(|m| {
                let duplicate_count = controls
                    .models_catalog
                    .iter()
                    .filter(|other| other.id == m.id)
                    .count();
                let display_label = if duplicate_count > 1 && !m.provider.is_empty() {
                    format!("{} · {}", m.id, m.provider)
                } else {
                    m.id.clone()
                };
                let is_match = controls.selected_model == m.id
                    && controls
                        .selected_provider
                        .as_deref()
                        .is_none_or(|p| p == m.provider);
                let selected = if is_match && !matched_selected {
                    matched_selected = true;
                    true
                } else {
                    false
                };
                ModelToolbarOption {
                    value: encode_model_option_key(&m.provider, &m.id),
                    provider: m.provider.clone(),
                    model_id: m.id.clone(),
                    display_label,
                    selected,
                }
            })
            .collect()
    }

    /// Selectable reasoning-effort levels for the active model in the live catalog.
    /// Returns empty when no catalog entry matches, no levels exist, or only the
    /// `"Default"` sentinel is present.
    pub fn catalog_efforts(&self) -> Vec<String> {
        let active_sid = self.active_session_id();
        let ui = self.ui.lock().expect("run ui lock");
        let controls = ui.controls_for_read(active_sid.as_deref());
        let Some(entry) = controls.models_catalog.iter().find(|m| {
            m.id == controls.selected_model
                && controls
                    .selected_provider
                    .as_deref()
                    .is_none_or(|p| p == m.provider)
        }) else {
            return Vec::new();
        };
        if !effort::has_selectable_efforts(&entry.efforts) {
            return Vec::new();
        }
        entry.efforts.iter().map(|e| effort_label(e)).collect()
    }

    /// Presentation state for the active model's reasoning-effort toolbar menu.
    /// Keeps exact endpoint wire values and classifies preset scales without fabricating tiers.
    pub fn effort_toolbar_state(&self) -> Option<EffortToolbarState> {
        let active_sid = self.active_session_id();
        let ui = self.ui.lock().expect("run ui lock");
        let controls = ui.controls_for_read(active_sid.as_deref());
        let entry = controls.models_catalog.iter().find(|m| {
            m.id == controls.selected_model
                && controls
                    .selected_provider
                    .as_deref()
                    .is_none_or(|p| p == m.provider)
        })?;
        effort::build_effort_toolbar_state(&entry.efforts, &controls.selected_effort)
    }

    /// Current session's validated context-window occupancy (never cumulative billing totals).
    /// Returns `None` for drafts, disconnected states, or unknown/invalidated projections.
    pub fn active_context_usage(&self) -> Option<SessionContextUsage> {
        let snap = self.controller.snapshot();
        let sid = match snap.selection.as_ref()?.destination {
            ComposerDestination::Run { ref scope } => scope.session_id.as_str(),
            _ => return None,
        };
        let harness_kind = self.harness_kind();
        let (ready, epoch, supports_pi_stats, session_exists, from_projection) =
            self.runtime.inspect(|state| {
                let ready = state.connection == ConnectionState::Ready;
                let epoch = state.connection_epoch;
                let supports_pi_stats = state.endpoint_capabilities.supports("pi.getSessionStats");
                let session = ready.then(|| state.sessions.get(sid)).flatten();
                let session_exists = session.is_some();
                let from_projection = session.and_then(|session| {
                    context_usage::extract_session_context_usage(
                        &session.projections,
                        &harness_kind,
                    )
                });
                (
                    ready,
                    epoch,
                    supports_pi_stats,
                    session_exists,
                    from_projection,
                )
            });
        if !ready {
            return None;
        }
        if from_projection.is_some() {
            return from_projection;
        }
        if supports_pi_stats && session_exists {
            let guard = self.ui.lock().expect("run ui lock");
            if guard.pi_context.epoch == epoch {
                return guard
                    .pi_context
                    .sessions
                    .get(sid)
                    .and_then(|entry| entry.usage.clone());
            }
        }
        None
    }

    /// Select a model using its stable encoded `(provider, model_id)` menu key
    /// (or exact catalog display label/id fallback within the live catalog only).
    pub fn select_model_option_key(&self, key: &str) -> bool {
        let target_idx = {
            let active_sid = self.active_session_id();
            let ui = self.ui.lock().expect("run ui lock");
            let controls = ui.controls_for_read(active_sid.as_deref());
            if controls.models_catalog.is_empty() {
                None
            } else if let Some((provider, model_id)) = decode_model_option_key(key) {
                controls
                    .models_catalog
                    .iter()
                    .position(|m| m.provider == provider && m.id == model_id)
            } else {
                controls
                    .models_catalog
                    .iter()
                    .position(|m| {
                        let dup = controls
                            .models_catalog
                            .iter()
                            .filter(|other| other.id == m.id)
                            .count();
                        let display = if dup > 1 && !m.provider.is_empty() {
                            format!("{} · {}", m.id, m.provider)
                        } else {
                            m.id.clone()
                        };
                        display == key
                    })
                    .or_else(|| {
                        let mut matches = controls
                            .models_catalog
                            .iter()
                            .enumerate()
                            .filter(|(_, m)| m.id == key);
                        let first = matches.next()?;
                        matches.next().is_none().then_some(first.0)
                    })
            }
        };
        if let Some(idx) = target_idx {
            self.set_model(idx);
            true
        } else {
            false
        }
    }

    /// Select a reasoning-effort level on the active catalog model by raw id or
    /// canonical English label.
    pub fn select_effort_value(&self, value: &str) -> bool {
        let target_idx = {
            let active_sid = self.active_session_id();
            let ui = self.ui.lock().expect("run ui lock");
            let controls = ui.controls_for_read(active_sid.as_deref());
            let Some(entry) = controls.models_catalog.iter().find(|m| {
                m.id == controls.selected_model
                    && controls
                        .selected_provider
                        .as_deref()
                        .is_none_or(|p| p == m.provider)
            }) else {
                return false;
            };
            entry
                .efforts
                .iter()
                .position(|raw| raw.as_str() == value)
                .or_else(|| {
                    entry
                        .efforts
                        .iter()
                        .position(|raw| effort::effort_matches_raw(raw, value))
                })
        };
        if let Some(idx) = target_idx {
            self.set_effort(idx);
            true
        } else {
            false
        }
    }

    pub fn available_models(&self) -> Vec<String> {
        let active_sid = self.active_session_id();
        let ui = self.ui.lock().expect("run ui lock");
        let controls = ui.controls_for_read(active_sid.as_deref());
        if controls.models_catalog.is_empty() {
            AVAILABLE_MODELS.iter().map(|s| (*s).to_owned()).collect()
        } else {
            controls
                .models_catalog
                .iter()
                .map(|m| {
                    let duplicate_count = controls
                        .models_catalog
                        .iter()
                        .filter(|other| other.id == m.id)
                        .count();
                    if duplicate_count > 1 && !m.provider.is_empty() {
                        format!("{} · {}", m.id, m.provider)
                    } else {
                        m.id.clone()
                    }
                })
                .collect()
        }
    }

    pub fn available_efforts(&self) -> Vec<String> {
        let active_sid = self.active_session_id();
        let ui = self.ui.lock().expect("run ui lock");
        let controls = ui.controls_for_read(active_sid.as_deref());
        if let Some(entry) = controls.models_catalog.iter().find(|m| {
            m.id == controls.selected_model
                && controls
                    .selected_provider
                    .as_deref()
                    .is_none_or(|p| p == m.provider)
        }) {
            if entry.efforts.is_empty() {
                vec!["Default".to_owned()]
            } else {
                entry.efforts.iter().map(|e| effort_label(e)).collect()
            }
        } else {
            AVAILABLE_EFFORTS.iter().map(|s| (*s).to_owned()).collect()
        }
    }

    pub fn approval_options(&self) -> Vec<ApprovalModeOption> {
        let active_sid = self.active_session_id();
        let ui = self.ui.lock().expect("run ui lock");
        ui.controls_for_read(active_sid.as_deref())
            .approval_options
            .clone()
    }

    pub fn available_presets(&self) -> Vec<String> {
        self.approval_options()
            .into_iter()
            .map(|option| option.label)
            .collect()
    }

    pub fn selected_approval_value(&self) -> Option<String> {
        let active_sid = self.active_session_id();
        let ui = self.ui.lock().expect("run ui lock");
        ui.controls_for_read(active_sid.as_deref())
            .selected_approval_value
            .clone()
    }

    pub fn refresh_controls(&self) {
        let runtime = Arc::clone(&self.runtime);
        let controller = Arc::clone(&self.controller);
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        let target_session = self.active_session_id();
        self.handle.spawn(async move {
            refresh_controls_async(runtime, controller, ui, wake, target_session).await;
        });
    }

    pub fn refresh_controls_blocking(&self) {
        let runtime = Arc::clone(&self.runtime);
        let controller = Arc::clone(&self.controller);
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        let target_session = self.active_session_id();
        self.handle.block_on(async move {
            refresh_controls_async(runtime, controller, ui, wake, target_session).await;
        });
    }

    fn preparation_for_destination(
        &self,
        destination: &ComposerDestination,
    ) -> RunSubmissionPreparation {
        let session_id = match destination {
            ComposerDestination::Run { scope } => Some(scope.session_id.as_str()),
            _ => None,
        };
        let ui = self.ui.lock().expect("run ui lock");
        ui.controls_for_read(session_id).to_preparation()
    }

    /// Updates selection immediately and schedules history acquisition when ready.
    ///
    /// Unlike [`Self::open_initial_session`], selection made while disconnected
    /// is preserved and acquires the selected session's history lease as soon as
    /// `SessionRuntime` becomes `Ready`.
    pub fn select_session(&self, session_id: &str) {
        let resolved_cwd = self.session_cwd(session_id);
        let (need_acquire, old_lease, a2ui_revoke) = {
            let mut guard = self.ui.lock().expect("run ui lock");
            if guard.dropped {
                return;
            }
            let scope = RunScope::main(guard.endpoint_id.clone(), session_id);
            if scope.validate().is_err() {
                return;
            }
            guard.active_draft_target = None;
            if let Some(cwd) = resolved_cwd {
                guard.default_cwd = cwd;
            }
            let switching_session = guard.desired_history_session.as_deref() != Some(session_id);
            guard.history_lease_generation = guard.history_lease_generation.saturating_add(1);
            guard.desired_history_session = Some(session_id.to_owned());
            guard.history_acquire_attempted = None;
            guard.revision = guard.revision.saturating_add(1);
            let same_lease = guard
                .history_lease
                .as_ref()
                .is_some_and(|lease| lease.session_id() == session_id);
            let old_lease = if same_lease {
                None
            } else {
                guard.history_lease.take()
            };
            if switching_session {
                guard.a2ui.last_fallback_reason = None;
            }
            let a2ui_revoke = guard.a2ui.revoke_if_session_differs_locked(session_id);
            (!same_lease, old_lease, a2ui_revoke)
        };
        drop(old_lease);
        a2ui::invoke_revoke(a2ui_revoke);
        let pub_guard = self
            .selection_publish
            .lock()
            .expect("selection publish lock");
        let _ = publish_latest_selection_locked(&pub_guard, &self.ui, &self.controller);
        drop(pub_guard);
        if need_acquire {
            try_spawn_history_acquire(
                &self.runtime,
                &self.controller,
                &self.ui,
                &self.wake,
                &self.handle,
            );
        } else {
            let runtime = Arc::clone(&self.runtime);
            let controller = Arc::clone(&self.controller);
            let ui = Arc::clone(&self.ui);
            let sid = session_id.to_owned();
            let wake = Arc::clone(&self.wake);
            self.handle.spawn(async move {
                refresh_controls_async(runtime, controller, ui, Arc::clone(&wake), Some(sid)).await;
                wake.wake();
            });
        }
        maybe_refresh_pi_context_usage(
            &self.runtime,
            &self.controller,
            &self.ui,
            &self.wake,
            &self.handle,
        );
        self.wake.wake();
    }

    pub fn create_session(&self, cwd: &str) {
        let runtime = Arc::clone(&self.runtime);
        let controller = Arc::clone(&self.controller);
        let ui = Arc::clone(&self.ui);
        let selection_publish = Arc::clone(&self.selection_publish);
        let wake = Arc::clone(&self.wake);
        let harness_kind = self.harness_kind();
        let cwd = cwd.to_owned();
        self.handle.spawn(async move {
            match create_session_async(
                runtime,
                controller,
                Arc::clone(&ui),
                selection_publish,
                Arc::clone(&wake),
                harness_kind,
                cwd,
            )
            .await
            {
                Ok(_) => {
                    let mut guard = ui.lock().expect("run ui lock");
                    guard.last_error = None;
                    guard.revision = guard.revision.saturating_add(1);
                    drop(guard);
                    wake.wake();
                }
                Err(err) => {
                    eprintln!("AgentKit create session failed: {err:#}");
                    let mut guard = ui.lock().expect("run ui lock");
                    guard.last_error = Some(err.to_string());
                    guard.revision = guard.revision.saturating_add(1);
                    drop(guard);
                    wake.wake();
                }
            }
        });
    }

    pub fn create_session_blocking(&self, cwd: &str) -> Result<String> {
        let runtime = Arc::clone(&self.runtime);
        let controller = Arc::clone(&self.controller);
        let ui = Arc::clone(&self.ui);
        let selection_publish = Arc::clone(&self.selection_publish);
        let wake = Arc::clone(&self.wake);
        let harness_kind = self.harness_kind();
        let cwd = cwd.to_owned();
        self.handle.block_on(create_session_async(
            runtime,
            controller,
            ui,
            selection_publish,
            wake,
            harness_kind,
            cwd,
        ))
    }

    pub fn set_draft_text(&self, destination: &ComposerDestination, text: String) {
        let _ = self.controller.edit_text(destination, text);
        self.wake.wake();
    }

    pub fn attachment_preview(&self, snapshot: &RunSnapshot) -> Option<crate::HistoryPreview> {
        self.preview.current(snapshot)
    }

    pub fn toggle_attachment_preview(
        &self,
        key: tekes_agent_components_ui::transcript::AttachmentKey,
    ) {
        let snapshot = self.controller.snapshot();
        let preview = self.preview.clone();
        let request = preview.toggle(&snapshot, &key);
        self.bump_ui();
        let Some(id) = request else {
            return;
        };
        let runtime = Arc::clone(&self.runtime);
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        self.handle.spawn(async move {
            preview.load(id, &runtime, snapshot, key).await;
            let mut guard = ui.lock().expect("run ui lock");
            guard.revision = guard.revision.saturating_add(1);
            drop(guard);
            wake.wake();
        });
    }

    /// Stage only an explicitly selected local source. Workspace paths remain text references.
    pub fn stage_attachments(
        &self,
        destination: &ComposerDestination,
        inputs: Vec<crate::LocalAttachment>,
    ) -> bool {
        let snapshot = self.controller.snapshot();
        let Some(baseline) = tekes_agent_presentation::ComposerContextBaseline::read(&snapshot)
        else {
            return false;
        };
        if &baseline.selection.destination != destination || inputs.is_empty() {
            return false;
        }
        let mut artifacts = baseline.artifacts.clone();
        let mut pending = Vec::with_capacity(inputs.len());
        for input in inputs {
            let artifact = self.staging.insert(destination, &input);
            pending.push((artifact.id().to_owned(), Arc::new(input)));
            artifacts.push(artifact);
        }
        if !matches!(
            self.controller
                .patch_context(&baseline, artifacts, baseline.annotations.clone()),
            Ok(true)
        ) {
            for (id, _) in pending {
                self.staging.remove(&id);
            }
            return false;
        }
        self.read_attachments(pending);
        true
    }

    fn read_attachments(&self, pending: Vec<(String, Arc<crate::LocalAttachment>)>) {
        let staging = self.staging.clone();
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        self.handle.spawn_blocking(move || {
            // One worker per batch keeps large multi-selects from decoding all images in parallel.
            for (id, source) in pending {
                staging.read(id, source);
            }
            let mut guard = ui.lock().expect("run ui lock");
            guard.revision = guard.revision.saturating_add(1);
            drop(guard);
            wake.wake();
        });
        self.bump_ui();
    }

    pub fn retry_attachment(&self, destination: &ComposerDestination, id: &str) {
        if let Some(source) = self.staging.retry(destination, id) {
            self.read_attachments(vec![(id.to_owned(), source)]);
        }
    }

    pub fn attachment_statuses(
        &self,
        draft: &ComposerDraft,
    ) -> BTreeMap<String, tekes_agent_components_ui::composer::AttachmentStatus> {
        self.staging.statuses(draft)
    }

    pub fn attach_file_path(&self, destination: Option<ComposerDestination>, path: String) {
        let snapshot = self.controller.snapshot();
        let Some(target) =
            destination.or_else(|| snapshot.selection.as_ref().map(|t| t.destination.clone()))
        else {
            return;
        };
        let artifact = ComposerArtifact::Reference {
            id: format!("file:{}", uuid::Uuid::new_v4()),
            mention: None,
            path: Some(path),
            excerpt: None,
        };
        if self.controller.append_artifact(&target, artifact).is_ok() {
            self.bump_ui();
        }
    }

    pub fn apply_quote(&self, request: crate::ComposerQuoteRequest) {
        let snapshot = self.controller.snapshot();
        let Some(target) = request
            .destination
            .or_else(|| snapshot.selection.as_ref().map(|t| t.destination.clone()))
        else {
            return;
        };
        let annotation = ComposerAnnotation {
            id: format!("ann-{}", uuid::Uuid::new_v4()),
            source: request.reference.artifact_id.clone(),
            excerpt: request.reference.quote.clone(),
            comment: request.comment,
            source_locator: None,
            artifact_reference: Some(Box::new(request.reference)),
        };
        if self
            .controller
            .append_annotation(&target, annotation)
            .is_ok()
        {
            self.bump_ui();
        }
    }

    pub fn remove_artifact(&self, destination: &ComposerDestination, artifact_id: &str) {
        if self
            .controller
            .remove_artifact(destination, artifact_id)
            .unwrap_or(false)
        {
            self.staging.remove(artifact_id);
            self.bump_ui();
        }
    }

    pub fn remove_annotation(&self, destination: &ComposerDestination, annotation_id: &str) {
        if self
            .controller
            .remove_annotation(destination, annotation_id)
            .unwrap_or(false)
        {
            self.bump_ui();
        }
    }

    pub fn submit_destination(&self, destination: &ComposerDestination) {
        let _ = self.try_submit_destination(destination);
    }

    /// Success means a ticket was prepared and dispatched. A later RPC failure
    /// is reconciled by the destination controller, never replayed at the source.
    pub fn try_submit_destination(&self, destination: &ComposerDestination) -> Result<()> {
        let snap = self.controller.snapshot();
        tekes_agent_contract::require(
            snap.selection.as_ref().map(|s| &s.destination) == Some(destination),
            "Draft selection changed",
        )?;
        // Submission preparation reapplies the mode. Do not undo a pending downgrade.
        if let ComposerDestination::Run { scope } = destination {
            let mut guard = self.ui.lock().expect("run ui lock");
            if guard
                .controls_for_read(Some(&scope.session_id))
                .pending_approval
                .is_some()
            {
                let message = "Message not sent while permissions were changing. Send again.";
                record_session_error_locked(
                    &mut guard,
                    &scope.session_id,
                    Some(message.to_owned()),
                );
                drop(guard);
                self.wake.wake();
                return Err(tekes_agent_contract::Error::Protocol(message.into()));
            }
        }
        let batch = self
            .staging
            .batch(destination, &snap.draft, snap.connection_epoch)?;
        let ticket =
            self.controller
                .prepare_inputs(destination, PromptMode::Queue, batch.is_some())?;
        let prep = self.preparation_for_destination(destination);
        let controller = Arc::clone(&self.controller);
        let runtime = Arc::clone(&self.runtime);
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        match destination {
            ComposerDestination::NewThread {
                endpoint_id: _,
                workspace_id,
            } => {
                let (
                    target_cwd,
                    live_tools,
                    default_controls_snap,
                    preset_resolution,
                    a2ui_config,
                    project_folders,
                ) = {
                    let guard = self.ui.lock().expect("run ui lock");
                    let cwd = guard
                        .active_draft_target
                        .as_ref()
                        .filter(|t| t.workspace_id == *workspace_id && !t.cwd.trim().is_empty())
                        .map(|t| t.cwd.clone())
                        .unwrap_or_else(|| guard.default_cwd.clone());
                    let resolved_preset = resolve_draft_preset_for_submission(&guard);
                    let project_folders = match (
                        &guard.active_draft_target,
                        &guard.active_draft_project_folders,
                    ) {
                        (Some(t), Some((ep, ws, stored_cwd, folders)))
                            if t.endpoint_id == *ep
                                && t.workspace_id == *ws
                                && *stored_cwd == cwd
                                && *ws == *workspace_id =>
                        {
                            folders.clone()
                        }
                        _ => Vec::new(),
                    };
                    (
                        cwd,
                        guard.live_kernel_tools,
                        guard.default_controls.clone(),
                        resolved_preset,
                        guard.a2ui.snapshot_config(),
                        project_folders,
                    )
                };
                let submission = match preset_resolution {
                    std::result::Result::Ok(sub) => sub,
                    std::result::Result::Err(err_msg) => {
                        let _ = self.controller.cancel_prepared(ticket);
                        let mut guard = self.ui.lock().expect("run ui lock");
                        guard.last_error = Some(err_msg.clone());
                        guard.revision = guard.revision.saturating_add(1);
                        drop(guard);
                        self.wake.wake();
                        return Err(tekes_agent_contract::Error::Protocol(err_msg));
                    }
                };
                let execution = if live_tools && !target_cwd.trim().is_empty() {
                    Some(json!({
                        "cwd": target_cwd,
                        "read_roots": [target_cwd],
                        "writable_roots": [target_cwd],
                        "toolchain_roots": ["/bin", "/usr/bin", "/opt/homebrew/bin", "/usr/local/bin"],
                        "network": false,
                        "allowed_tools": ["read", "write", "edit", "shell"],
                        "mcp": []
                    }))
                } else {
                    None
                };
                let (identity_profile, preset, preset_has_defaults) = match &submission {
                    SessionPresetSubmission::Auto => (None, None, false),
                    SessionPresetSubmission::IdentityProfile(profile) => {
                        (Some(profile.clone()), None, false)
                    }
                    SessionPresetSubmission::Structured(p) => {
                        (None, Some(p.clone()), p.has_defaults())
                    }
                };
                let skip_initial_model_select =
                    preset_has_defaults && !default_controls_snap.user_chose_model_controls;
                let create_req = tekes_agent_contract::CreateSessionRequest {
                    cwd: Some(target_cwd.clone()),
                    workspace_id: Some(workspace_id.clone()),
                    session_id: None,
                    agent_preset: None,
                    identity_profile,
                    preset,
                    execution,
                    project_folders,
                };
                let a2ui_start_epoch = snap.connection_epoch;
                let a2ui_harness_kind = self.harness_kind();
                let a2ui_kernel_prompt_applied =
                    Arc::new(std::sync::atomic::AtomicBool::new(false));
                let new_prep = NewThreadSubmissionPreparation {
                    staging: self.staging.clone(),
                    controller: Arc::clone(&controller),
                    inner: prep,
                    skip_initial_model_select,
                    runtime: Arc::clone(&runtime),
                    ui: Arc::clone(&ui),
                    wake: Arc::clone(&wake),
                    cwd: target_cwd,
                    default_controls: default_controls_snap,
                    a2ui_start_epoch,
                    a2ui_config: a2ui_config.clone(),
                    a2ui_kernel_prompt_applied: Arc::clone(&a2ui_kernel_prompt_applied),
                };
                let controller_ref = Arc::clone(&controller);
                let runtime_ref = Arc::clone(&runtime);
                let ui_ref = Arc::clone(&ui);
                let wake_ref = Arc::clone(&wake);
                self.handle.spawn(async move {
                    let (effective_create_req, prompt_applied) =
                        a2ui::prepare_create_request_for_a2ui(
                            &runtime,
                            &ui,
                            &a2ui_harness_kind,
                            a2ui_start_epoch,
                            &a2ui_config,
                            create_req,
                        )
                        .await;
                    a2ui_kernel_prompt_applied
                        .store(prompt_applied, std::sync::atomic::Ordering::Release);
                    let outcome = crate::attachments::dispatch(
                        &controller,
                        ticket,
                        Some(effective_create_req),
                        &new_prep,
                        batch.as_ref(),
                    )
                    .await;
                    match outcome {
                        Ok(receipt) => {
                            let created_sid = receipt
                                .get("sessionId")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .or_else(|| {
                                    receipt
                                        .get("scope")
                                        .and_then(|s| s.get("sessionId"))
                                        .and_then(Value::as_str)
                                        .map(str::to_owned)
                                })
                                .or_else(|| current_selected_session_id(&controller_ref));
                            {
                                let mut guard = ui.lock().expect("run ui lock");
                                if batch.is_none() {
                                    guard.last_error = None;
                                }
                                guard.draft_selected_preset_id = None;
                                guard.draft_preset_stale_notice = None;
                                guard.default_controls.user_chose_model_controls = false;
                                guard.revision = guard.revision.saturating_add(1);
                            }
                            if let Some(sid) = created_sid {
                                refresh_controls_async(
                                    runtime_ref,
                                    controller_ref,
                                    ui_ref,
                                    Arc::clone(&wake_ref),
                                    Some(sid),
                                )
                                .await;
                            }
                        }
                        Err(err) => {
                            let msg = err.user_facing_message();
                            eprintln!("AgentKit submit failed: {msg}");
                            let _ = runtime;
                            let mut guard = ui.lock().expect("run ui lock");
                            // A staged failure is already actionable on its restored draft.
                            // Endpoint-wide errors would leak it into every other session.
                            if batch.is_none() {
                                guard.last_error = Some(msg);
                            }
                            guard.revision = guard.revision.saturating_add(1);
                        }
                    }
                    wake.wake();
                });
            }
            ComposerDestination::Run { scope } => {
                let target_session = scope.session_id.clone();
                let start_error_seq = current_session_error_seq(&self.ui, &target_session);
                self.handle.spawn(async move {
                    let outcome = crate::attachments::dispatch(
                        &controller,
                        ticket,
                        None,
                        &prep,
                        batch.as_ref(),
                    )
                    .await;
                    match outcome {
                        Ok(_) => {
                            clear_session_error_if_not_newer(&ui, &target_session, start_error_seq);
                        }
                        Err(err) => {
                            let msg = err.user_facing_message();
                            eprintln!("AgentKit submit failed: {msg}");
                            record_session_error(&ui, &target_session, Some(msg));
                        }
                    }
                    wake.wake();
                });
            }
        }
        self.bump_ui();
        Ok(())
    }

    /// Hand off an unchanged new-thread draft to a different local endpoint.
    /// Only the receiving binding's controls and approval defaults apply.
    pub fn submit_new_thread_from(
        &self,
        source: &Self,
        expected: &tekes_agent_presentation::SelectionToken,
        draft: &ComposerDraft,
        target: DraftProjectTarget,
        policy: Option<&tekes_agent_contract::AttachmentPolicy>,
    ) -> Result<()> {
        use tekes_agent_contract::{Error, require};
        let original = source.run_snapshot();
        require(
            matches!(&expected.destination, ComposerDestination::NewThread { .. })
                && original.selection.as_ref() == Some(expected)
                && &original.draft == draft
                && !original.submissions.iter().any(|s| s.blocks_submission()),
            "Source draft changed or requires reconciliation",
        )?;
        require(
            target.endpoint_id == self.endpoint_id()
                && target.endpoint_id != source.endpoint_id()
                && !target.is_remote
                && source
                    .active_draft_target()
                    .is_some_and(|p| !p.is_remote && p.cwd == target.cwd),
            "Target project is incompatible",
        )?;
        require(!draft.artifacts.iter().any(|a| matches!(a, ComposerArtifact::Attachment { content, .. } if content["type"] != "staged")), "Only local attachments can change endpoints")?;
        let batch =
            source
                .staging
                .batch(&expected.destination, draft, original.connection_epoch)?;
        let dest = ComposerDestination::NewThread {
            endpoint_id: target.endpoint_id.clone(),
            workspace_id: target.workspace_id.clone(),
        };
        let existing = self.controller.available_new_thread_draft(&dest)?;
        require(
            draft_accepts_transfer(&existing),
            "Target already has a draft",
        )?;
        let preset = draft.settings.get("sessionPreset").and_then(Value::as_str);
        require(
            preset == self.selected_draft_session_preset_id().as_deref(),
            "Select a compatible session preset before switching endpoints",
        )?;
        let caps = self
            .runtime
            .inspect(|state| state.endpoint_capabilities.clone());
        require(
            caps.supports("session.create"),
            "Target cannot create sessions",
        )?;
        if let Some(batch) = &batch {
            let policy = policy
                .ok_or_else(|| Error::Protocol("Target attachment policy unavailable".into()))?;
            require(
                caps.supports("attachments.policy"),
                "Target does not support attachments",
            )?;
            batch.copy_to(
                &self.staging,
                &dest,
                policy,
                caps.supports("session.uploadFile"),
            )?;
        }
        let result = (|| {
            self.begin_new_thread_draft(target);
            let receiver = self.run_snapshot();
            require(
                receiver.selection.as_ref().map(|s| &s.destination) == Some(&dest)
                    && receiver.can_submit,
                "Target draft is unavailable",
            )?;
            let mut incoming = draft.clone();
            incoming.settings.clone_from(&existing.settings);
            self.controller.edit(&dest, incoming)?;
            if let Err(error) = self.try_submit_destination(&dest) {
                self.controller.edit(&dest, existing)?;
                return Err(error);
            }
            Ok(())
        })();
        if let Some(batch) = batch {
            batch.remove_from(if result.is_ok() {
                &source.staging
            } else {
                &self.staging
            });
        }
        result?;
        source.controller.forget_destination(&expected.destination);
        source.bump_ui();
        Ok(())
    }

    pub fn cancel_scope(&self, scope: &RunScope) {
        let expected_epoch = self.runtime.inspect(|s| s.connection_epoch);
        self.cancel_scope_at_epoch(expected_epoch, scope);
    }

    pub fn cancel_scope_at_epoch(&self, expected_epoch: u64, scope: &RunScope) {
        let controller = Arc::clone(&self.controller);
        let runtime = Arc::clone(&self.runtime);
        let scope = scope.clone();
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        let (epoch_matched, cancel_target) = self.runtime.inspect(|state| {
            let epoch_matched = state.connection == ConnectionState::Ready
                && state.connection_epoch == expected_epoch;
            let target = active_turn_target(state, &scope.session_id);
            (epoch_matched, target)
        });
        let (op_id, start_error_seq) = self
            .ui
            .lock()
            .expect("run ui lock")
            .begin_cancel_op(&scope.session_id);
        self.handle.spawn(async move {
            struct CancelOpGuard {
                ui: Arc<Mutex<RunUiState>>,
                session_id: String,
                op_id: u64,
            }
            impl Drop for CancelOpGuard {
                fn drop(&mut self) {
                    self.ui
                        .lock()
                        .expect("run ui lock")
                        .finish_cancel_op(&self.session_id, self.op_id);
                }
            }
            let _op_guard = CancelOpGuard {
                ui: Arc::clone(&ui),
                session_id: scope.session_id.clone(),
                op_id,
            };
            match controller.cancel_at_epoch(expected_epoch, &scope).await {
                Ok(()) => {
                    clear_superseded_cancel_error(&ui, &scope.session_id, op_id, &cancel_target);
                }
                Err(err) => {
                    let message = format!("Cancel failed: {err}");
                    let is_unconfirmed = matches!(
                        &err,
                        tekes_agent_contract::Error::Disconnected
                            | tekes_agent_contract::Error::Transport(_)
                            | tekes_agent_contract::Error::Timeout
                    );
                    if is_unconfirmed
                        && epoch_matched
                        && let Some(target) = cancel_target.clone()
                    {
                        match runtime
                            .inspect(|s| inspect_turn_terminal(s, &scope.session_id, &target))
                        {
                            TurnTerminal::ConfirmedAborted => {
                                clear_superseded_cancel_error(
                                    &ui,
                                    &scope.session_id,
                                    op_id,
                                    &cancel_target,
                                );
                            }
                            TurnTerminal::ConfirmedOther => {
                                record_cancel_error_if_not_newer(
                                    &ui,
                                    &scope.session_id,
                                    op_id,
                                    start_error_seq,
                                    Some(target),
                                    message,
                                    None,
                                );
                            }
                            TurnTerminal::Pending => {
                                let inserted_uncertain = record_cancel_error_if_not_newer(
                                    &ui,
                                    &scope.session_id,
                                    op_id,
                                    start_error_seq,
                                    Some(target.clone()),
                                    message,
                                    Some(UncertainCancel { op_id, target }),
                                );
                                if inserted_uncertain {
                                    reconcile_uncertain_cancels(&runtime, &ui);
                                }
                            }
                        }
                    } else {
                        record_cancel_error_if_not_newer(
                            &ui,
                            &scope.session_id,
                            op_id,
                            start_error_seq,
                            cancel_target,
                            message,
                            None,
                        );
                    }
                }
            }
            wake.wake();
        });
    }

    pub fn load_earlier(&self, scope: &RunScope) {
        let controller = Arc::clone(&self.controller);
        let scope = scope.clone();
        let wake = Arc::clone(&self.wake);
        self.handle.spawn(async move {
            let _ = controller.load_earlier(&scope).await;
            wake.wake();
        });
    }

    pub fn reconnect(&self) {
        let runtime = Arc::clone(&self.runtime);
        let wake = Arc::clone(&self.wake);
        self.handle.spawn(async move {
            let _ = runtime.reconnect().await;
            wake.wake();
        });
    }

    pub fn respond_actionable(
        &self,
        scope: &RunScope,
        actionable_id: &str,
        revision: i64,
        outcome: Value,
    ) {
        let controller = Arc::clone(&self.controller);
        let scope = scope.clone();
        let id = actionable_id.to_owned();
        let wake = Arc::clone(&self.wake);
        self.handle.spawn(async move {
            let _ = controller.respond(&scope, &id, revision, outcome).await;
            wake.wake();
        });
    }

    pub fn sidebar_filter(&self) -> SidebarFilterMode {
        self.ui.lock().expect("run ui lock").filter_mode
    }

    pub fn set_sidebar_filter(&self, mode: SidebarFilterMode) {
        self.ui.lock().expect("run ui lock").filter_mode = mode;
        self.bump_ui();
    }

    pub fn search_query(&self) -> String {
        self.ui.lock().expect("run ui lock").search_query.clone()
    }

    pub fn set_search_query(&self, query: String) {
        self.ui.lock().expect("run ui lock").search_query = query;
        self.bump_ui();
    }

    pub fn toggle_pin(&self, session_id: &str) {
        let mut guard = self.ui.lock().expect("run ui lock");
        if !guard.local_pins.remove(session_id) {
            guard.local_pins.insert(session_id.to_owned());
        }
        guard.revision = guard.revision.saturating_add(1);
        drop(guard);
        self.wake.wake();
    }

    pub fn rename_session(&self, session_id: &str, title: String) {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return;
        }
        let next_title = trimmed.to_owned();
        let (start_epoch, (baseline_title, baseline_seq)) = self.runtime.inspect(|store| {
            (
                store.connection_epoch,
                store
                    .sessions
                    .get(session_id)
                    .and_then(authoritative_title_info)
                    .unwrap_or_else(|| ("New conversation".to_owned(), None)),
            )
        });
        let (op_id, start_error_seq) = {
            let mut guard = self.ui.lock().expect("run ui lock");
            guard.next_sidebar_op_id = guard.next_sidebar_op_id.saturating_add(1);
            let op_id = guard.next_sidebar_op_id;
            let start_error_seq = guard
                .session_errors
                .get(session_id)
                .map_or(0, |entry| entry.seq);
            begin_sidebar_op(&mut guard.rename_op_tracking, session_id, op_id);
            guard.pending_renames.insert(
                session_id.to_owned(),
                PendingRename {
                    op_id,
                    title: next_title.clone(),
                    start_epoch,
                    baseline_seq,
                    baseline_title,
                    confirmed_seq: None,
                    in_flight: true,
                },
            );
            guard.revision = guard.revision.saturating_add(1);
            (op_id, start_error_seq)
        };
        let runtime = Arc::clone(&self.runtime);
        let ui = Arc::clone(&self.ui);
        let sid = session_id.to_owned();
        let wake = Arc::clone(&self.wake);
        self.handle.spawn(async move {
            let rpc = format!("rename-{}", uuid::Uuid::new_v4());
            match runtime.rename(&sid, &next_title, &rpc).await {
                Ok(value) => {
                    let confirmed_seq = value.get("seq").and_then(Value::as_i64);
                    let (current_epoch, current_auth) = runtime.inspect(|store| {
                        (
                            store.connection_epoch,
                            store.sessions.get(&sid).and_then(authoritative_title_info),
                        )
                    });
                    let mut guard = ui.lock().expect("run ui lock");
                    let is_latest = finish_sidebar_op(&mut guard.rename_op_tracking, &sid, op_id);
                    if is_latest {
                        let should_retire = if let Some(pending) =
                            guard.pending_renames.get_mut(&sid)
                            && pending.op_id == op_id
                        {
                            pending.confirmed_seq = confirmed_seq;
                            pending.in_flight = false;
                            pending_rename_is_retired_fields(
                                pending,
                                current_epoch,
                                current_auth.as_ref().map(|(t, s)| (t.as_str(), *s)),
                            )
                        } else {
                            false
                        };
                        if should_retire {
                            guard.pending_renames.remove(&sid);
                        }
                        clear_session_error_if_not_newer_locked(&mut guard, &sid, start_error_seq);
                        guard.revision = guard.revision.saturating_add(1);
                    }
                }
                Err(err) => {
                    let mut guard = ui.lock().expect("run ui lock");
                    let is_latest = finish_sidebar_op(&mut guard.rename_op_tracking, &sid, op_id);
                    let mut changed = false;
                    if guard
                        .pending_renames
                        .get(&sid)
                        .is_some_and(|pending| pending.op_id == op_id)
                    {
                        guard.pending_renames.remove(&sid);
                        changed = true;
                    }
                    if is_latest {
                        record_session_error_locked(
                            &mut guard,
                            &sid,
                            Some(format!("Rename failed: {err}")),
                        );
                    } else if changed {
                        guard.revision = guard.revision.saturating_add(1);
                    }
                }
            }
            wake.wake();
        });
        self.wake.wake();
    }

    pub fn archive_session(&self, session_id: &str) {
        self.submit_archive_transition(session_id, ArchiveTargetState::Archived);
    }

    pub fn unarchive_session(&self, session_id: &str) {
        self.submit_archive_transition(session_id, ArchiveTargetState::Active);
    }

    fn submit_archive_transition(&self, session_id: &str, target: ArchiveTargetState) {
        let (start_epoch, (present, archived), pre_archive_summary, has_archived_record) = {
            let guard = self.ui.lock().expect("run ui lock");
            let has_record = guard.archived_records.contains_key(session_id);
            let pending_renames = guard.pending_renames.clone();
            drop(guard);
            let (epoch, info, pre_archive) = self.runtime.inspect(|store| {
                let info = authoritative_archived_info(store, session_id);
                let pre = (target == ArchiveTargetState::Archived)
                    .then(|| pre_archive_summary_from_snapshot(store, &pending_renames, session_id))
                    .flatten();
                (store.connection_epoch, info, pre)
            });
            (epoch, info, pre_archive, has_record)
        };
        let should_stage_optimistic = match target {
            ArchiveTargetState::Archived => present && !archived,
            ArchiveTargetState::Active => archived || (!present && has_archived_record),
        };
        let (op_id, start_error_seq) = {
            let mut guard = self.ui.lock().expect("run ui lock");
            guard.next_sidebar_op_id = guard.next_sidebar_op_id.saturating_add(1);
            let op_id = guard.next_sidebar_op_id;
            let start_error_seq = guard
                .session_errors
                .get(session_id)
                .map_or(0, |entry| entry.seq);
            begin_sidebar_op(&mut guard.archive_op_tracking, session_id, op_id);
            guard.uncertain_archives.remove(session_id);
            if let Some(summary) = pre_archive_summary {
                guard
                    .pending_archive_summaries
                    .insert(session_id.to_owned(), summary);
            } else if target == ArchiveTargetState::Active {
                guard.pending_archive_summaries.remove(session_id);
            }
            if should_stage_optimistic {
                guard.pending_archive_ops.insert(
                    session_id.to_owned(),
                    PendingArchiveOp {
                        op_id,
                        target,
                        start_epoch,
                    },
                );
            } else {
                guard.pending_archive_ops.remove(session_id);
            }
            guard.revision = guard.revision.saturating_add(1);
            (op_id, start_error_seq)
        };
        let runtime = Arc::clone(&self.runtime);
        let ui = Arc::clone(&self.ui);
        let sid = session_id.to_owned();
        let wake = Arc::clone(&self.wake);
        self.handle.spawn(async move {
            let result = match target {
                ArchiveTargetState::Archived => {
                    let rpc = format!("archive-{}", uuid::Uuid::new_v4());
                    runtime.archive(&sid, &rpc).await
                }
                ArchiveTargetState::Active => {
                    let rpc = format!("unarchive-{}", uuid::Uuid::new_v4());
                    runtime.unarchive(&sid, &rpc).await
                }
            };
            match result {
                Ok(response) => {
                    let pending_renames_snapshot = {
                        let guard = ui.lock().expect("run ui lock");
                        guard.pending_renames.clone()
                    };
                    let (current_epoch, (present, archived), refreshed_pre_archive) = runtime
                        .inspect(|store| {
                            (
                                store.connection_epoch,
                                authoritative_archived_info(store, &sid),
                                (target == ArchiveTargetState::Archived)
                                    .then(|| {
                                        pre_archive_summary_from_snapshot(
                                            store,
                                            &pending_renames_snapshot,
                                            &sid,
                                        )
                                    })
                                    .flatten(),
                            )
                        });
                    let mut hints_to_save = Vec::new();
                    let mut hint_to_remove: Option<(String, String)> = None;
                    let (hint_store, retired_lease, a2ui_revoke) = {
                        let mut guard = ui.lock().expect("run ui lock");
                        guard.uncertain_archives.remove(&sid);
                        let is_latest =
                            finish_sidebar_op(&mut guard.archive_op_tracking, &sid, op_id);
                        if is_latest {
                            let should_retire =
                                guard.pending_archive_ops.get(&sid).is_some_and(|pending| {
                                    pending.op_id == op_id
                                        && pending_archive_is_retired_fields(
                                            pending,
                                            current_epoch,
                                            present,
                                            archived,
                                        )
                                });
                            if should_retire {
                                guard.pending_archive_ops.remove(&sid);
                            }
                            match target {
                                ArchiveTargetState::Archived => {
                                    if let Some(refreshed) = refreshed_pre_archive {
                                        guard
                                            .pending_archive_summaries
                                            .insert(sid.clone(), refreshed);
                                    } else if let Some(pending) =
                                        guard.pending_renames.get(&sid).cloned()
                                        && let Some((summary, has_queryable)) =
                                            guard.pending_archive_summaries.get_mut(&sid)
                                    {
                                        let (updated, updated_queryable) = build_archived_summary(
                                            &sid,
                                            Some(&pending.title),
                                            summary.get("cwd").and_then(Value::as_str),
                                            summary.get("folder").and_then(Value::as_str),
                                            normalize_timestamp_ms(
                                                summary["updatedAt"].as_f64().unwrap_or(0.0),
                                            ),
                                            Some(summary),
                                        );
                                        *summary = updated;
                                        *has_queryable = updated_queryable;
                                    }
                                    hints_to_save = record_confirmed_archive_locked(
                                        &mut guard,
                                        &sid,
                                        Some(&response),
                                        current_epoch,
                                        !present || archived,
                                    );
                                }
                                ArchiveTargetState::Active => {
                                    let endpoint_id = guard.endpoint_id.clone();
                                    if present && !archived {
                                        guard.archived_records.remove(&sid);
                                    }
                                    hint_to_remove = Some((endpoint_id, sid.clone()));
                                }
                            }
                            clear_session_error_if_not_newer_locked(
                                &mut guard,
                                &sid,
                                start_error_seq,
                            );
                        }
                        let a2ui_revoke = if target == ArchiveTargetState::Archived {
                            guard.a2ui.revoke_if_session_matches_locked(&sid)
                        } else {
                            None
                        };
                        let lease = if target == ArchiveTargetState::Archived
                            && guard
                                .history_lease
                                .as_ref()
                                .is_some_and(|lease| lease.session_id() == sid)
                        {
                            if guard.desired_history_session.as_deref() == Some(sid.as_str()) {
                                guard.desired_history_session = None;
                            }
                            guard.history_acquire_attempted = None;
                            guard.history_lease.take()
                        } else {
                            None
                        };
                        guard.revision = guard.revision.saturating_add(1);
                        (guard.archived_hint_store.clone(), lease, a2ui_revoke)
                    };
                    drop(retired_lease);
                    a2ui::invoke_revoke(a2ui_revoke);
                    persist_archive_hints(hint_store.as_deref(), hints_to_save, hint_to_remove);
                }
                Err(err) => {
                    let prefix = match target {
                        ArchiveTargetState::Archived => "Archive failed",
                        ArchiveTargetState::Active => "Unarchive failed",
                    };
                    let is_uncertain = matches!(
                        &err,
                        tekes_agent_contract::Error::Disconnected
                            | tekes_agent_contract::Error::Transport(_)
                            | tekes_agent_contract::Error::Timeout
                    );
                    let (current_epoch, present, archived, already_confirmed) = if is_uncertain {
                        runtime.inspect(|store| {
                            let (p, a) = authoritative_archived_info(store, &sid);
                            let conf = authoritative_archive_target_confirmed(
                                store,
                                &sid,
                                target,
                                start_epoch,
                            );
                            (store.connection_epoch, p, a, conf)
                        })
                    } else {
                        (start_epoch, false, false, false)
                    };
                    let mut hints_to_save = Vec::new();
                    let mut hint_to_remove: Option<(String, String)> = None;
                    let (hint_store, retired_lease, a2ui_revoke) = {
                        let mut guard = ui.lock().expect("run ui lock");
                        let is_latest =
                            finish_sidebar_op(&mut guard.archive_op_tracking, &sid, op_id);
                        let mut changed = false;
                        if guard
                            .pending_archive_ops
                            .get(&sid)
                            .is_some_and(|pending| pending.op_id == op_id)
                        {
                            guard.pending_archive_ops.remove(&sid);
                            changed = true;
                        }
                        if already_confirmed {
                            guard.uncertain_archives.remove(&sid);
                            if is_latest {
                                match target {
                                    ArchiveTargetState::Archived => {
                                        hints_to_save = record_confirmed_archive_locked(
                                            &mut guard,
                                            &sid,
                                            None,
                                            current_epoch,
                                            !present || archived,
                                        );
                                    }
                                    ArchiveTargetState::Active => {
                                        let endpoint_id = guard.endpoint_id.clone();
                                        if present && !archived {
                                            guard.archived_records.remove(&sid);
                                        }
                                        hint_to_remove = Some((endpoint_id, sid.clone()));
                                    }
                                }
                                clear_session_error_if_not_newer_locked(
                                    &mut guard,
                                    &sid,
                                    start_error_seq,
                                );
                            }
                            let a2ui_revoke = if target == ArchiveTargetState::Archived {
                                guard.a2ui.revoke_if_session_matches_locked(&sid)
                            } else {
                                None
                            };
                            let lease = if target == ArchiveTargetState::Archived {
                                retire_session_history_lease_locked(&mut guard, &sid)
                            } else {
                                None
                            };
                            guard.revision = guard.revision.saturating_add(1);
                            (guard.archived_hint_store.clone(), lease, a2ui_revoke)
                        } else if is_latest {
                            if is_uncertain {
                                let uncertain = UncertainArchive {
                                    op_id,
                                    target,
                                    start_epoch,
                                };
                                guard.uncertain_archives.insert(sid.clone(), uncertain);
                                guard.next_error_seq = guard.next_error_seq.saturating_add(1);
                                let seq = guard.next_error_seq;
                                guard.session_errors.insert(
                                    sid.clone(),
                                    SessionErrorEntry {
                                        seq,
                                        kind: SessionErrorKind::Archive,
                                        cancel_op_id: None,
                                        cancel_target: None,
                                        message: format!("{prefix}: {err}"),
                                        uncertain_cancel: None,
                                        uncertain_archive: Some(uncertain),
                                    },
                                );
                                guard.revision = guard.revision.saturating_add(1);
                            } else {
                                guard.uncertain_archives.remove(&sid);
                                if !guard.archive_op_tracking.contains_key(&sid) {
                                    guard.pending_archive_summaries.remove(&sid);
                                }
                                record_session_error_locked(
                                    &mut guard,
                                    &sid,
                                    Some(format!("{prefix}: {err}")),
                                );
                            }
                            (None, None, None)
                        } else {
                            if changed {
                                guard.revision = guard.revision.saturating_add(1);
                            }
                            (None, None, None)
                        }
                    };
                    drop(retired_lease);
                    a2ui::invoke_revoke(a2ui_revoke);
                    persist_archive_hints(hint_store.as_deref(), hints_to_save, hint_to_remove);
                    if is_uncertain && !already_confirmed {
                        reconcile_uncertain_archives(&runtime, &ui);
                    }
                }
            }
            wake.wake();
        });
        self.wake.wake();
    }

    fn commit_draft_setting(&self, key: &str, value: Value) {
        let snap = self.controller.snapshot();
        if let Some(token) = &snap.selection {
            self.commit_draft_setting_on(Some(token), &snap.draft.settings, key, value);
        }
        self.wake.wake();
    }

    fn commit_draft_setting_on(
        &self,
        token: Option<&tekes_agent_presentation::SelectionToken>,
        base_settings: &BTreeMap<String, Value>,
        key: &str,
        value: Value,
    ) {
        if let Some(token) = token {
            let mut settings = base_settings.clone();
            settings.insert(key.to_owned(), value);
            self.controller.commit_settings(token, settings, false);
        }
        self.wake.wake();
    }

    pub fn selected_harness(&self) -> String {
        self.ui
            .lock()
            .expect("run ui lock")
            .selected_harness
            .clone()
    }

    pub fn set_harness(&self, index: usize) {
        let snap = self.controller.snapshot();
        // Established threads lock their Harness identity once transcript turns exist.
        if snap.run.is_some() && !snap.transcript.items.is_empty() {
            return;
        }
        if let Some(harness) = AVAILABLE_HARNESSES.get(index) {
            {
                let mut guard = self.ui.lock().expect("run ui lock");
                guard.selected_harness = (*harness).to_owned();
                guard.revision = guard.revision.saturating_add(1);
            }
            self.commit_draft_setting("harness", json!(*harness));
        }
    }

    pub fn selected_provider(&self) -> Option<String> {
        let active_sid = self.active_session_id();
        self.ui
            .lock()
            .expect("run ui lock")
            .controls_for_read(active_sid.as_deref())
            .selected_provider
            .clone()
    }

    pub fn selected_model(&self) -> String {
        let active_sid = self.active_session_id();
        let ui = self.ui.lock().expect("run ui lock");
        let controls = ui.controls_for_read(active_sid.as_deref());
        let model_id = controls.selected_model.clone();
        if controls.models_catalog.is_empty() {
            return model_id;
        }
        let duplicate_count = controls
            .models_catalog
            .iter()
            .filter(|m| m.id == model_id)
            .count();
        if duplicate_count > 1
            && let Some(provider) = controls.selected_provider.as_deref()
            && !provider.is_empty()
        {
            return format!("{model_id} · {provider}");
        }
        model_id
    }

    pub fn select_provider_and_model(&self, provider: Option<&str>, model: &str) -> bool {
        let target_idx = {
            let active_sid = self.active_session_id();
            let ui = self.ui.lock().expect("run ui lock");
            let controls = ui.controls_for_read(active_sid.as_deref());
            if controls.models_catalog.is_empty() {
                AVAILABLE_MODELS.iter().position(|item| *item == model)
            } else if let Some(pid) = provider.filter(|s| !s.is_empty()) {
                controls
                    .models_catalog
                    .iter()
                    .position(|m| m.provider == pid && m.id == model)
                    .or_else(|| controls.models_catalog.iter().position(|m| m.id == model))
            } else {
                controls.models_catalog.iter().position(|m| m.id == model)
            }
        };
        if let Some(idx) = target_idx {
            self.set_model(idx);
            true
        } else {
            false
        }
    }

    pub fn set_model(&self, index: usize) {
        let catalog_entry = {
            let active_sid = self.active_session_id();
            let ui = self.ui.lock().expect("run ui lock");
            ui.controls_for_read(active_sid.as_deref())
                .models_catalog
                .get(index)
                .cloned()
        };
        let model = if let Some(entry) = &catalog_entry {
            entry.id.clone()
        } else {
            let Some(m) = AVAILABLE_MODELS.get(index).map(|s| (*s).to_owned()) else {
                return;
            };
            m
        };
        let snap = self.controller.snapshot();
        let target_scope = snap.selection.as_ref().and_then(|t| match &t.destination {
            ComposerDestination::Run { scope } => Some(scope.clone()),
            _ => None,
        });
        let target_sid = target_scope.as_ref().map(|s| s.session_id.clone());
        let expected_epoch = self.runtime.inspect(|s| s.connection_epoch);
        let (previous, cmd_gen, prep) = {
            let mut guard = self.ui.lock().expect("run ui lock");
            let controls = guard.controls_for_mut(target_sid.as_deref());
            let previous = controls.snapshot_model_selection();
            controls.selected_model = model.clone();
            controls.user_chose_model_controls = true;
            controls.model_generation = controls.model_generation.saturating_add(1);
            let cmd_gen = controls.model_generation;
            if let Some(entry) = catalog_entry.or_else(|| {
                controls
                    .models_catalog
                    .iter()
                    .find(|m| m.id == model)
                    .cloned()
            }) {
                controls.selected_provider = Some(entry.provider.clone());
                if !effort::has_selectable_efforts(&entry.efforts) {
                    controls.selected_effort = "Default".to_owned();
                } else {
                    let cur_valid = effort_id_from_label(&controls.selected_effort, &entry.efforts)
                        .is_some_and(|raw| entry.efforts.iter().any(|e| e == &raw));
                    if !cur_valid {
                        if let Some(next_raw) = entry
                            .default_effort
                            .as_deref()
                            .filter(|def| entry.efforts.iter().any(|e| e == *def))
                        {
                            controls.selected_effort = effort_label(next_raw);
                        } else if entry.default_effort.is_some()
                            && let Some(first) = entry.efforts.first()
                        {
                            controls.selected_effort = effort_label(first);
                        } else {
                            controls.selected_effort = "Default".to_owned();
                        }
                    }
                }
            }
            let prep = controls.to_preparation();
            guard.revision = guard.revision.saturating_add(1);
            (previous, cmd_gen, prep)
        };
        self.commit_draft_setting_on(
            snap.selection.as_ref(),
            &snap.draft.settings,
            "model",
            json!(model),
        );
        if let Some(scope) = target_scope {
            self.sync_selected_model_to_session(scope, expected_epoch, prep, previous, cmd_gen);
        }
    }

    pub fn select_model_explicit(&self, provider: &str, model: &str, effort: Option<&str>) {
        let snap = self.controller.snapshot();
        let target_scope = snap.selection.as_ref().and_then(|t| match &t.destination {
            ComposerDestination::Run { scope } => Some(scope.clone()),
            _ => None,
        });
        let target_sid = target_scope.as_ref().map(|s| s.session_id.clone());
        let expected_epoch = self.runtime.inspect(|s| s.connection_epoch);
        let (previous, cmd_gen, prep) = {
            let mut guard = self.ui.lock().expect("run ui lock");
            let controls = guard.controls_for_mut(target_sid.as_deref());
            let previous = controls.snapshot_model_selection();
            controls.selected_provider = Some(provider.to_owned());
            controls.selected_model = model.to_owned();
            controls.user_chose_model_controls = true;
            if let Some(raw) = effort.filter(|s| !s.is_empty()) {
                controls.selected_effort = effort_label(raw);
            }
            controls.model_generation = controls.model_generation.saturating_add(1);
            let cmd_gen = controls.model_generation;
            let prep = RunSubmissionPreparation {
                provider: Some(provider.to_owned()),
                model: model.to_owned(),
                effort_id: effort.map(str::to_owned),
                approval_mode: controls.selected_approval_value.clone(),
            };
            guard.revision = guard.revision.saturating_add(1);
            (previous, cmd_gen, prep)
        };
        if let Some(scope) = target_scope {
            self.sync_selected_model_to_session(scope, expected_epoch, prep, previous, cmd_gen);
        }
    }

    pub fn selected_preset(&self) -> String {
        let active_sid = self.active_session_id();
        self.ui
            .lock()
            .expect("run ui lock")
            .controls_for_read(active_sid.as_deref())
            .selected_preset
            .clone()
    }

    pub fn set_preset(&self, index: usize) {
        self.apply_preset_on(&self.controller.snapshot(), |controls| {
            controls.approval_options.get(index)
        });
    }

    /// Apply a raw policy choice only to the selection that requested it.
    pub fn select_approval_value(&self, value: &str, target: &RunSnapshot) -> bool {
        let snap = self.controller.snapshot();
        if snap.selection.is_none()
            || snap.selection != target.selection
            || snap.connection_epoch != target.connection_epoch
        {
            return false;
        }
        self.apply_preset_on(&snap, |controls| {
            if controls.selected_approval_value.as_deref() == Some(value) {
                return None;
            }
            controls
                .approval_options
                .iter()
                .find(|option| option.value == value)
        })
    }

    fn apply_preset_on(
        &self,
        snap: &RunSnapshot,
        choose: impl FnOnce(&SessionControlState) -> Option<&ApprovalModeOption>,
    ) -> bool {
        let scope = snap.selection.as_ref().and_then(|t| match &t.destination {
            ComposerDestination::Run { scope } => Some(scope),
            _ => None,
        });
        let sid = scope.map(|s| s.session_id.as_str());
        let live = scope.filter(|_| {
            self.runtime
                .inspect(|s| s.endpoint_capabilities.supports("approvals.select"))
        });
        let cwd = self
            .active_cwd()
            .map(|cwd| normalize_cwd_key(&cwd))
            .filter(|key| !key.is_empty());
        let (option, generation, request_id) = {
            let mut guard = self.ui.lock().expect("run ui lock");
            let Some(option) = choose(guard.controls_for_read(sid)).cloned() else {
                return false;
            };
            let controls = guard.controls_for_mut(sid);
            if controls.pending_approval.as_deref() == Some(option.value.as_str()) {
                return false;
            }
            controls.approval_generation = controls.approval_generation.saturating_add(1);
            let generation = controls.approval_generation;
            controls.pending_approval = live.map(|_| option.value.clone());
            if live.is_none() {
                apply_approval_value_to_controls(controls, &option.value);
            }
            guard.revision = guard.revision.saturating_add(1);
            let request_id = guard.revision;
            if let Some(key) = &cwd {
                if let Some(scope) = live {
                    if scope.thread_id == scope.session_id {
                        guard
                            .pending_project_approvals
                            .insert(key.clone(), request_id);
                    }
                } else {
                    guard.pending_project_approvals.remove(key);
                    guard
                        .project_approval_modes
                        .insert(key.clone(), option.value.clone());
                }
            }
            (option, generation, request_id)
        };
        let Some(scope) = live else {
            self.commit_draft_setting_on(
                snap.selection.as_ref(),
                &snap.draft.settings,
                "preset",
                json!(option.label),
            );
            return true;
        };
        let sid = scope.session_id.clone();
        let selection = snap.selection.clone();
        let expected_epoch = snap.connection_epoch;
        let runtime = Arc::clone(&self.runtime);
        let controller = Arc::clone(&self.controller);
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        let start_error_seq = current_session_error_seq(&ui, &sid);
        self.handle.spawn(async move {
            let rpc = format!("approvals-select-{}", uuid::Uuid::new_v4());
            let result = runtime
                .call_optional_at_epoch_with_validation(
                    expected_epoch,
                    "approvals.select",
                    json!({ "sessionId": sid, "mode": option.value }),
                    &rpc,
                    || {
                        let guard = ui.lock().expect("run ui lock");
                        tekes_agent_contract::require(
                            !guard.dropped
                                && guard.controls_for_read(Some(&sid)).approval_generation
                                    == generation,
                            "Superseded permission change",
                        )
                    },
                )
                .await
                .and_then(|reply| {
                    // Kernel and Pi return the effective mode. DSH acknowledges the command.
                    tekes_agent_contract::require(
                        reply.get("mode").map_or_else(
                            || reply["accepted"] == true || reply["ok"] == true,
                            |actual| actual.as_str() == Some(option.value.as_str()),
                        ),
                        "Endpoint did not confirm the requested permission",
                    )
                });
            let current = runtime.inspect(|s| {
                s.connection_epoch == expected_epoch && s.connection == ConnectionState::Ready
            });
            let mut guard = ui.lock().expect("run ui lock");
            let project =
                cwd.filter(|key| guard.pending_project_approvals.get(key) == Some(&request_id));
            if let Some(key) = &project {
                guard.pending_project_approvals.remove(key);
            }
            if guard.dropped
                || guard.controls_for_read(Some(&sid)).approval_generation != generation
            {
                return;
            }
            let controls = guard.controls_for_mut(Some(&sid));
            controls.pending_approval = None;
            controls.approval_generation = controls.approval_generation.saturating_add(1);
            if !current {
                drop(guard);
                wake.wake();
                return;
            }
            if let Err(err) = result {
                let message = format!("Permission change failed: {}", err.user_facing_message());
                record_session_error_locked(&mut guard, &sid, Some(message));
                drop(guard);
                wake.wake();
                return;
            }
            apply_approval_value_to_controls(controls, &option.value);
            clear_session_error_if_not_newer_locked(&mut guard, &sid, start_error_seq);
            let hook = project.and_then(|key| {
                guard
                    .project_approval_modes
                    .insert(key.clone(), option.value.clone());
                guard.live_approval_hook.clone().map(|hook| (hook, key))
            });
            guard.revision = guard.revision.saturating_add(1);
            drop(guard);
            let now = controller.snapshot();
            if let Some(token) = &selection
                && now.selection.as_ref() == Some(token)
            {
                let mut settings = now.draft.settings.clone();
                settings.insert("preset".into(), json!(option.label));
                controller.commit_settings(token, settings, false);
            }
            if let Some((hook, key)) = hook {
                hook(&key, &option.value);
            }
            wake.wake();
        });
        true
    }

    pub fn selected_effort(&self) -> String {
        let active_sid = self.active_session_id();
        self.ui
            .lock()
            .expect("run ui lock")
            .controls_for_read(active_sid.as_deref())
            .selected_effort
            .clone()
    }

    pub fn set_effort(&self, index: usize) {
        let efforts = self.available_efforts();
        let Some(effort) = efforts.get(index).cloned() else {
            return;
        };
        let snap = self.controller.snapshot();
        let target_scope = snap.selection.as_ref().and_then(|t| match &t.destination {
            ComposerDestination::Run { scope } => Some(scope.clone()),
            _ => None,
        });
        let target_sid = target_scope.as_ref().map(|s| s.session_id.clone());
        let expected_epoch = self.runtime.inspect(|s| s.connection_epoch);
        let (raw_effort, previous, cmd_gen, prep) = {
            let mut guard = self.ui.lock().expect("run ui lock");
            let controls = guard.controls_for_mut(target_sid.as_deref());
            let previous = controls.snapshot_model_selection();
            let catalog_raw = controls
                .models_catalog
                .iter()
                .find(|m| {
                    m.id == controls.selected_model
                        && controls
                            .selected_provider
                            .as_deref()
                            .is_none_or(|p| p == m.provider)
                })
                .and_then(|m| {
                    effort::has_selectable_efforts(&m.efforts)
                        .then(|| m.efforts.get(index).cloned())
                        .flatten()
                });
            let (next_label, raw) = if let Some(exact_raw) = catalog_raw {
                (effort_label(&exact_raw), Some(exact_raw))
            } else {
                let matched_efforts = controls
                    .models_catalog
                    .iter()
                    .find(|m| {
                        m.id == controls.selected_model
                            && controls
                                .selected_provider
                                .as_deref()
                                .is_none_or(|p| p == m.provider)
                    })
                    .map(|m| m.efforts.as_slice());
                let raw = match matched_efforts {
                    Some(effs) if !effort::has_selectable_efforts(effs) => None,
                    Some(effs) => effort_id_from_label(&effort, effs),
                    None => effort_id_from_label(&effort, &[]),
                };
                (effort.clone(), raw)
            };
            controls.selected_effort = next_label;
            controls.user_chose_model_controls = true;
            controls.model_generation = controls.model_generation.saturating_add(1);
            let cmd_gen = controls.model_generation;
            let prep = controls.to_preparation();
            guard.revision = guard.revision.saturating_add(1);
            (raw, previous, cmd_gen, prep)
        };
        if let Some(raw) = raw_effort {
            self.commit_draft_setting_on(
                snap.selection.as_ref(),
                &snap.draft.settings,
                "reasoningEffort",
                json!(raw),
            );
        }
        if let Some(scope) = target_scope {
            self.sync_selected_model_to_session(scope, expected_epoch, prep, previous, cmd_gen);
        }
    }

    fn sync_selected_model_to_session(
        &self,
        scope: RunScope,
        expected_epoch: u64,
        prep: RunSubmissionPreparation,
        previous: PreviousModelSelection,
        cmd_gen: u64,
    ) {
        if !self
            .runtime
            .inspect(|s| s.endpoint_capabilities.supports("session.selectModel"))
        {
            return;
        }
        let Some(provider) = prep.provider else {
            return;
        };
        if provider.is_empty() || prep.model.is_empty() {
            return;
        }
        let start_error_seq = current_session_error_seq(&self.ui, &scope.session_id);
        let session_id = scope.session_id.clone();
        let req = PendingModelSync {
            scope,
            expected_epoch,
            provider,
            model: prep.model,
            effort_id: prep.effort_id,
            previous,
            cmd_gen,
            start_error_seq,
        };
        let should_spawn = {
            let mut guard = self.ui.lock().expect("run ui lock");
            if guard.dropped {
                return;
            }
            guard.pending_model_sync.insert(session_id.clone(), req);
            guard.model_sync_in_flight.insert(session_id.clone())
        };
        if !should_spawn {
            return;
        }
        let runtime = Arc::clone(&self.runtime);
        let controller = Arc::clone(&self.controller);
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        let handle = self.handle.clone();
        self.handle.spawn(async move {
            loop {
                let req = {
                    let mut guard = ui.lock().expect("run ui lock");
                    if guard.dropped {
                        guard.model_sync_in_flight.remove(&session_id);
                        guard.pending_model_sync.remove(&session_id);
                        return;
                    }
                    match guard.pending_model_sync.remove(&session_id) {
                        Some(req) => req,
                        None => {
                            guard.model_sync_in_flight.remove(&session_id);
                            return;
                        }
                    }
                };
                let mut payload = json!({
                    "sessionId": req.scope.session_id,
                    "provider": req.provider,
                    "model": req.model,
                });
                if let Some(effort) = req.effort_id {
                    payload["reasoningEffort"] = json!(effort);
                }
                let rpc = format!("select-model-{}", uuid::Uuid::new_v4());
                let runtime_check = Arc::clone(&runtime);
                let ui_check = Arc::clone(&ui);
                let check_sid = req.scope.session_id.clone();
                let check_epoch = req.expected_epoch;
                let check_gen = req.cmd_gen;
                let mut wake_needed = false;
                match runtime
                    .call_at_epoch_with_validation(
                        req.expected_epoch,
                        "session.selectModel",
                        payload,
                        &rpc,
                        move || {
                            runtime_check.inspect(|state| {
                                tekes_agent_contract::require(
                                    state.connection == ConnectionState::Ready
                                        && state.connection_epoch == check_epoch,
                                    "stale connection epoch at model update",
                                )
                            })?;
                            let guard = ui_check.lock().expect("run ui lock");
                            let controls = guard.controls_for_read(Some(&check_sid));
                            tekes_agent_contract::require(
                                !guard.dropped && controls.model_generation == check_gen,
                                "stale model selection generation",
                            )
                        },
                    )
                    .await
                {
                    Ok(val) => {
                        let current_epoch = runtime.inspect(|s| s.connection_epoch);
                        if req.expected_epoch == 0 || current_epoch == req.expected_epoch {
                            let mut updated_model = false;
                            {
                                let mut guard = ui.lock().expect("run ui lock");
                                let controls = guard.controls_for_mut(Some(&req.scope.session_id));
                                if controls.model_generation == req.cmd_gen {
                                    if let Some(sel) = val.get("selected") {
                                        if let Some(p) = sel.get("provider").and_then(Value::as_str)
                                        {
                                            controls.selected_provider = Some(p.to_owned());
                                        }
                                        if let Some(m) = sel.get("model").and_then(Value::as_str) {
                                            controls.selected_model = m.to_owned();
                                        }
                                        if let Some(e) =
                                            sel.get("reasoningEffort").and_then(Value::as_str)
                                        {
                                            controls.selected_effort = effort_label(e);
                                        }
                                    }
                                    clear_session_error_if_not_newer_locked(
                                        &mut guard,
                                        &req.scope.session_id,
                                        req.start_error_seq,
                                    );
                                    guard.revision = guard.revision.saturating_add(1);
                                    updated_model = true;
                                }
                            }
                            if updated_model {
                                wake_needed = true;
                                notify_pi_context_session_invalidated(
                                    &runtime,
                                    &controller,
                                    &ui,
                                    &wake,
                                    &handle,
                                    &req.scope.session_id,
                                );
                            }
                        }
                    }
                    Err(err) => {
                        let detail = err.user_facing_message();
                        let msg = format!(
                            "Model unavailable; previous selection kept. Choose another model or check Settings.\nDetails: {detail}"
                        );
                        let should_refresh = {
                            let mut guard = ui.lock().expect("run ui lock");
                            let controls = guard.controls_for_mut(Some(&req.scope.session_id));
                            if controls.model_generation == req.cmd_gen {
                                controls.restore_model_selection(req.previous);
                                record_session_error_locked(
                                    &mut guard,
                                    &req.scope.session_id,
                                    Some(msg),
                                );
                                true
                            } else {
                                false
                            }
                        };
                        if should_refresh {
                            wake_needed = true;
                            refresh_controls_async(
                                Arc::clone(&runtime),
                                Arc::clone(&controller),
                                Arc::clone(&ui),
                                Arc::clone(&wake),
                                Some(req.scope.session_id),
                            )
                            .await;
                        }
                    }
                }
                if wake_needed {
                    wake.wake();
                }
            }
        });
    }

    pub fn effective_sidebar_snapshot(&self) -> MemoryProjectionStore {
        self.with_effective_sidebar(|store| store.into_owned())
    }

    pub fn project_directories(&self) -> BTreeSet<String> {
        self.with_effective_sidebar(|store| {
            store
                .sessions
                .values()
                .filter_map(|s| s.summary.as_ref().and_then(extract_summary_cwd))
                .collect()
        })
    }

    /// Read the uncontended inventory without copying journals. The callback must
    /// only project data, never re-enter this runtime or perform file I/O.
    pub(crate) fn with_effective_sidebar<T>(
        &self,
        read: impl FnOnce(Cow<'_, MemoryProjectionStore>) -> T,
    ) -> T {
        let (endpoint_id, pending_renames, pending_archive_ops, archived_records) = {
            let ui = self.ui.lock().expect("run ui lock");
            (
                ui.endpoint_id.clone(),
                ui.pending_renames.clone(),
                ui.pending_archive_ops.clone(),
                ui.archived_records
                    .iter()
                    .filter(|(_, record)| {
                        record.confirmed_in_process || record.verified_epoch.is_some()
                    })
                    .map(|(sid, record)| (sid.clone(), record.clone()))
                    .collect::<Vec<_>>(),
            )
        };
        if pending_renames.is_empty()
            && pending_archive_ops.is_empty()
            && archived_records.is_empty()
        {
            return self.runtime.inspect(|store| {
                let mut inventory = Cow::Borrowed(store);
                if store.endpoint_id.is_empty() {
                    inventory.to_mut().endpoint_id = endpoint_id;
                }
                read(inventory)
            });
        }
        let mut store = self.runtime.inspect(Clone::clone);
        if store.endpoint_id.is_empty() {
            store.endpoint_id = endpoint_id;
        }
        let archive_overrides: Vec<(String, ArchiveTargetState)> = pending_archive_ops
            .iter()
            .filter_map(|(id, pending)| {
                let (present, authoritative_archived) = authoritative_archived_info(&store, id);
                (!pending_archive_is_retired_fields(
                    pending,
                    store.connection_epoch,
                    present,
                    authoritative_archived,
                ))
                .then_some((id.clone(), pending.target))
            })
            .collect();
        for (sid, record) in archived_records {
            if !record.confirmed_in_process && record.verified_epoch != Some(store.connection_epoch)
            {
                continue;
            }
            if store
                .sessions
                .get(&sid)
                .and_then(|projection| projection.summary.as_ref())
                .is_some()
            {
                continue;
            }
            store.sessions.entry(sid.clone()).or_default().summary = Some(record.summary);
            if !store
                .archived_session_ids
                .iter()
                .any(|existing| existing == &sid)
            {
                store.archived_session_ids.push(sid);
            }
        }
        let connection_epoch = store.connection_epoch;
        for (id, pending) in &pending_renames {
            let Some(projection) = store.sessions.get_mut(id) else {
                continue;
            };
            let auth_title = authoritative_title_info(projection);
            if !pending_rename_is_retired_fields(
                pending,
                connection_epoch,
                auth_title.as_ref().map(|(t, s)| (t.as_str(), *s)),
            ) && let Some(summary) = &mut projection.summary
            {
                summary["title"] = Value::String(pending.title.clone());
                if let Some(values) = summary
                    .get_mut("projections")
                    .and_then(|p| p.get_mut("values"))
                    .and_then(Value::as_object_mut)
                {
                    values.remove("title");
                    values.remove("sessionTitle");
                }
                projection.projections.remove("title");
            }
        }
        for (id, target) in archive_overrides {
            match target {
                ArchiveTargetState::Archived => {
                    if !store
                        .archived_session_ids
                        .iter()
                        .any(|existing| existing == &id)
                    {
                        store.archived_session_ids.push(id.clone());
                    }
                    if let Some(summary) = store
                        .sessions
                        .get_mut(&id)
                        .and_then(|projection| projection.summary.as_mut())
                    {
                        summary["status"] = Value::String("archived".to_owned());
                    }
                }
                ArchiveTargetState::Active => {
                    store
                        .archived_session_ids
                        .retain(|existing| existing != &id);
                    if let Some(summary) = store
                        .sessions
                        .get_mut(&id)
                        .and_then(|projection| projection.summary.as_mut())
                        && summary.get("status").and_then(Value::as_str) == Some("archived")
                    {
                        summary["status"] = Value::String("active".to_owned());
                    }
                }
            }
        }
        read(Cow::Owned(store))
    }

    pub fn local_pins(&self) -> BTreeSet<String> {
        self.ui.lock().expect("run ui lock").local_pins.clone()
    }

    pub fn has_pending_archive_op(&self, session_id: &str) -> bool {
        self.ui
            .lock()
            .expect("run ui lock")
            .pending_archive_ops
            .contains_key(session_id)
    }

    pub fn sidebar_projection(&self, preferences: &SidebarPreferences) -> SidebarProjection {
        let store = self.effective_sidebar_snapshot();
        let endpoint_label = self.endpoint_label();
        let harness_kind = self.harness_kind();
        let (local_pins, search_query, filter_pinned) = {
            let ui = self.ui.lock().expect("run ui lock");
            (
                ui.local_pins.clone(),
                ui.search_query.clone(),
                matches!(ui.filter_mode, SidebarFilterMode::Pinned),
            )
        };
        let pinned_addresses: BTreeSet<SessionAddress> = local_pins
            .into_iter()
            .map(|sid| SessionAddress {
                endpoint_id: store.endpoint_id.clone(),
                session_id: sid,
            })
            .collect();
        let application_archived = BTreeSet::new();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let mut projection = project_sidebar(
            &[SidebarEndpointSource {
                endpoint_id: &store.endpoint_id,
                endpoint_label: &endpoint_label,
                harness_kind: &harness_kind,
                store: &store,
                application_archived: &application_archived,
            }],
            &pinned_addresses,
            preferences,
            &search_query,
            now_ms,
        );
        if filter_pinned {
            projection.groups.clear();
            projection.archived = None;
        }
        projection
    }

    pub fn sidebar_rows(&self) -> Vec<SidebarSessionRow> {
        let (filter_mode, query, local_pins, pending_renames, pending_archive_ops) = {
            let ui = self.ui.lock().expect("run ui lock");
            (
                ui.filter_mode,
                ui.search_query.trim().to_lowercase(),
                ui.local_pins.clone(),
                ui.pending_renames.clone(),
                ui.pending_archive_ops.clone(),
            )
        };
        let mut rows = self.runtime.inspect(|store| {
            let mut rows = Vec::new();
            for (id, projection) in &store.sessions {
                let Some(summary) = projection.summary.as_ref() else {
                    continue;
                };
                let is_child = summary
                    .get("parentSessionId")
                    .and_then(Value::as_str)
                    .is_some();
                if is_child {
                    continue;
                }
                let auth_title = authoritative_title_info(projection);
                let title = pending_renames
                    .get(id)
                    .filter(|pending| {
                        !pending_rename_is_retired_fields(
                            pending,
                            store.connection_epoch,
                            auth_title.as_ref().map(|(t, s)| (t.as_str(), *s)),
                        )
                    })
                    .map_or_else(
                        || {
                            auth_title
                                .map(|(title, _)| {
                                    tekes_agent_presentation::session_display_title(
                                        projection, title,
                                    )
                                })
                                .unwrap_or_else(|| "New conversation".to_owned())
                        },
                        |pending| pending.title.clone(),
                    );
                let folder = summary["folder"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("默认")
                    .to_owned();
                let (present, authoritative_archived) = authoritative_archived_info(store, id);
                let archived = pending_archive_ops
                    .get(id)
                    .filter(|pending| {
                        !pending_archive_is_retired_fields(
                            pending,
                            store.connection_epoch,
                            present,
                            authoritative_archived,
                        )
                    })
                    .map_or(authoritative_archived, |pending| {
                        pending.target == ArchiveTargetState::Archived
                    });
                let pinned = store.pinned_session_ids.contains(id) || local_pins.contains(id);
                if matches!(filter_mode, SidebarFilterMode::Pinned) && !pinned {
                    continue;
                }
                if !query.is_empty()
                    && !title.to_lowercase().contains(&query)
                    && !id.to_lowercase().contains(&query)
                    && !folder.to_lowercase().contains(&query)
                {
                    continue;
                }
                let activity = thread_activity(store, id);
                let running =
                    activity.status == "running" || summary["running"].as_bool() == Some(true);
                let updated_at_order = summary["updatedAt"].as_f64().unwrap_or(0.0).max(0.0) as u64;
                rows.push(SidebarSessionRow {
                    session_id: id.clone(),
                    endpoint_id: store.endpoint_id.clone(),
                    title,
                    folder,
                    activity: activity.status,
                    running,
                    pinned,
                    archived,
                    updated_at_order,
                    is_child,
                });
            }
            rows
        });
        rows.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated_at_order.cmp(&a.updated_at_order))
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        rows
    }

    pub fn actionables_for(&self, snapshot: &RunSnapshot) -> Vec<ActionablePrompt> {
        self.actionables_for_with_labels(snapshot, &ActionableApprovalLabels::default())
    }

    pub fn actionables_for_with_labels(
        &self,
        snapshot: &RunSnapshot,
        labels: &ActionableApprovalLabels,
    ) -> Vec<ActionablePrompt> {
        let Some(run) = snapshot.run.as_ref() else {
            return Vec::new();
        };
        run.actionables
            .iter()
            .filter_map(|raw| {
                ActionablePrompt::read_with_labels(run.scope.clone(), raw.clone(), labels).ok()
            })
            .collect()
    }

    pub fn summary_facts_for(&self, snapshot: &RunSnapshot) -> Option<SummaryFacts> {
        let scope = match snapshot.selection.as_ref()?.destination.clone() {
            ComposerDestination::Run { scope } => scope,
            _ => return None,
        };
        if let Some(facts) = &snapshot.summary {
            return Some(facts.clone());
        }
        self.runtime.inspect(|store| {
            SummaryFacts::read_with_store(&scope, store, &snapshot.transcript).ok()
        })
    }

    pub fn transcript_sections_text<'a>(
        &self,
        snapshot: &'a RunSnapshot,
    ) -> Option<TranscriptDocument<'a>> {
        TranscriptDocument::read(&snapshot.transcript).ok()
    }

    pub fn active_session_address(&self) -> Option<SessionAddress> {
        self.current_scope().map(|scope| scope.address())
    }

    pub fn connection_epoch(&self) -> u64 {
        self.runtime.inspect(|state| state.connection_epoch)
    }

    fn verify_queue_epoch(&self, expected_epoch: u64) -> Result<()> {
        self.runtime.inspect(|state| {
            tekes_agent_contract::require(
                state.connection == tekes_agent_session::ConnectionState::Ready
                    && state.connection_epoch == expected_epoch,
                "队列变更被拒绝：连接状态未就绪或 connectionEpoch 已过期",
            )
        })
    }

    /// Epoch-fenced queued-prompt removal (`session.updateQueue` Remove).
    pub fn remove_queued_prompt_at_epoch(
        &self,
        expected_epoch: u64,
        session_id: &str,
        item_id: &str,
    ) -> Result<()> {
        if let Err(err) = self.verify_queue_epoch(expected_epoch) {
            record_session_error(&self.ui, session_id, Some(err.to_string()));
            self.wake.wake();
            return Err(err);
        }
        let start_error_seq = current_session_error_seq(&self.ui, session_id);
        let runtime = Arc::clone(&self.runtime);
        let runtime_check = Arc::clone(&self.runtime);
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        let sid = session_id.to_owned();
        let iid = item_id.to_owned();
        let rpc_id = format!("queue-rm-{}", uuid::Uuid::new_v4());
        self.handle.spawn(async move {
            let outcome = runtime
                .call_optional_at_epoch_with_validation(
                    expected_epoch,
                    "session.updateQueue",
                    json!({
                        "sessionId": sid,
                        "itemId": iid,
                        "action": tekes_agent_contract::QueueAction::Remove,
                    }),
                    &rpc_id,
                    move || {
                        runtime_check.inspect(|state| {
                            tekes_agent_contract::require(
                                state.connection == tekes_agent_session::ConnectionState::Ready
                                    && state.connection_epoch == expected_epoch,
                                "stale connection epoch at queue removal admission",
                            )
                        })
                    },
                )
                .await
                .err()
                .map(|err| err.to_string());
            match outcome {
                Some(err) => record_session_error(&ui, &sid, Some(err)),
                None => clear_session_error_if_not_newer(&ui, &sid, start_error_seq),
            }
            wake.wake();
        });
        self.bump_ui();
        Ok(())
    }

    /// Blocking variant of `remove_queued_prompt_at_epoch` for deterministic verification.
    pub fn remove_queued_prompt_at_epoch_blocking(
        &self,
        expected_epoch: u64,
        session_id: &str,
        item_id: &str,
    ) -> Result<()> {
        if let Err(err) = self.verify_queue_epoch(expected_epoch) {
            record_session_error(&self.ui, session_id, Some(err.to_string()));
            self.wake.wake();
            return Err(err);
        }
        let start_error_seq = current_session_error_seq(&self.ui, session_id);
        let runtime = Arc::clone(&self.runtime);
        let runtime_check = Arc::clone(&self.runtime);
        let sid = session_id.to_owned();
        let iid = item_id.to_owned();
        let rpc_id = format!("queue-rm-{}", uuid::Uuid::new_v4());
        let res = self.handle.block_on(async move {
            runtime
                .call_optional_at_epoch_with_validation(
                    expected_epoch,
                    "session.updateQueue",
                    json!({
                        "sessionId": sid,
                        "itemId": iid,
                        "action": tekes_agent_contract::QueueAction::Remove,
                    }),
                    &rpc_id,
                    move || {
                        runtime_check.inspect(|state| {
                            tekes_agent_contract::require(
                                state.connection == tekes_agent_session::ConnectionState::Ready
                                    && state.connection_epoch == expected_epoch,
                                "stale connection epoch at queue removal admission",
                            )
                        })
                    },
                )
                .await
        });
        match &res {
            Ok(_) => clear_session_error_if_not_newer(&self.ui, session_id, start_error_seq),
            Err(err) => record_session_error(&self.ui, session_id, Some(err.to_string())),
        }
        self.wake.wake();
        res.map(|_| ())
    }

    /// Epoch-fenced queued-prompt text edit (`session.updateQueue` Edit).
    pub fn edit_queued_prompt_at_epoch(
        &self,
        expected_epoch: u64,
        session_id: &str,
        item_id: &str,
        new_text: String,
    ) -> Result<()> {
        if let Err(err) = self.verify_queue_epoch(expected_epoch) {
            record_session_error(&self.ui, session_id, Some(err.to_string()));
            self.wake.wake();
            return Err(err);
        }
        let start_error_seq = current_session_error_seq(&self.ui, session_id);
        let runtime = Arc::clone(&self.runtime);
        let runtime_check = Arc::clone(&self.runtime);
        let ui = Arc::clone(&self.ui);
        let wake = Arc::clone(&self.wake);
        let sid = session_id.to_owned();
        let iid = item_id.to_owned();
        let rpc_id = format!("queue-edit-{}", uuid::Uuid::new_v4());
        let action = tekes_agent_contract::QueueAction::Edit {
            content: vec![json!({ "type": "text", "text": new_text })],
        };
        self.handle.spawn(async move {
            let outcome = runtime
                .call_optional_at_epoch_with_validation(
                    expected_epoch,
                    "session.updateQueue",
                    json!({
                        "sessionId": sid,
                        "itemId": iid,
                        "action": action,
                    }),
                    &rpc_id,
                    move || {
                        runtime_check.inspect(|state| {
                            tekes_agent_contract::require(
                                state.connection == tekes_agent_session::ConnectionState::Ready
                                    && state.connection_epoch == expected_epoch,
                                "stale connection epoch at queue edit admission",
                            )
                        })
                    },
                )
                .await
                .err()
                .map(|err| err.to_string());
            match outcome {
                Some(err) => record_session_error(&ui, &sid, Some(err)),
                None => clear_session_error_if_not_newer(&ui, &sid, start_error_seq),
            }
            wake.wake();
        });
        self.bump_ui();
        Ok(())
    }

    /// Blocking variant of `edit_queued_prompt_at_epoch` for deterministic verification.
    pub fn edit_queued_prompt_at_epoch_blocking(
        &self,
        expected_epoch: u64,
        session_id: &str,
        item_id: &str,
        new_text: String,
    ) -> Result<()> {
        if let Err(err) = self.verify_queue_epoch(expected_epoch) {
            record_session_error(&self.ui, session_id, Some(err.to_string()));
            self.wake.wake();
            return Err(err);
        }
        let start_error_seq = current_session_error_seq(&self.ui, session_id);
        let runtime = Arc::clone(&self.runtime);
        let runtime_check = Arc::clone(&self.runtime);
        let sid = session_id.to_owned();
        let iid = item_id.to_owned();
        let rpc_id = format!("queue-edit-{}", uuid::Uuid::new_v4());
        let action = tekes_agent_contract::QueueAction::Edit {
            content: vec![json!({ "type": "text", "text": new_text })],
        };
        let res = self.handle.block_on(async move {
            runtime
                .call_optional_at_epoch_with_validation(
                    expected_epoch,
                    "session.updateQueue",
                    json!({
                        "sessionId": sid,
                        "itemId": iid,
                        "action": action,
                    }),
                    &rpc_id,
                    move || {
                        runtime_check.inspect(|state| {
                            tekes_agent_contract::require(
                                state.connection == tekes_agent_session::ConnectionState::Ready
                                    && state.connection_epoch == expected_epoch,
                                "stale connection epoch at queue edit admission",
                            )
                        })
                    },
                )
                .await
        });
        match &res {
            Ok(_) => clear_session_error_if_not_newer(&self.ui, session_id, start_error_seq),
            Err(err) => record_session_error(&self.ui, session_id, Some(err.to_string())),
        }
        self.wake.wake();
        res.map(|_| ())
    }
}

fn normalize_cwd_key(cwd: &str) -> String {
    let trimmed = cwd.trim().trim_end_matches('/');
    if trimmed.is_empty() && cwd.trim().starts_with('/') {
        "/".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn extract_summary_cwd(summary: &Value) -> Option<String> {
    let candidates = [
        summary.get("cwd").and_then(Value::as_str),
        summary
            .get("workspace")
            .and_then(|w| w.get("cwd"))
            .and_then(Value::as_str),
        summary
            .get("execution")
            .and_then(|e| e.get("cwd"))
            .and_then(Value::as_str),
        summary.get("workspacePath").and_then(Value::as_str),
    ];
    candidates
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(str::to_owned)
}

fn apply_approval_value_to_controls(controls: &mut SessionControlState, mode: &str) {
    let label = controls
        .approval_options
        .iter()
        .find(|opt| opt.value == mode)
        .map(|opt| opt.label.clone())
        .unwrap_or_else(|| approval_label_for(mode, None));
    controls.selected_approval_value = Some(mode.to_owned());
    controls.selected_preset = label;
}

fn sync_default_cwd_from_active_summary(runtime: &SessionRuntime, ui: &Mutex<RunUiState>) {
    let sid = {
        let guard = ui.lock().expect("run ui lock");
        if guard.dropped || guard.active_draft_target.is_some() {
            return;
        }
        guard.desired_history_session.clone()
    };
    let Some(sid) = sid else {
        return;
    };
    let resolved_cwd = runtime.inspect(|store| {
        store
            .sessions
            .get(&sid)
            .and_then(|proj| proj.summary.as_ref())
            .and_then(extract_summary_cwd)
    });
    if let Some(cwd) = resolved_cwd {
        let mut guard = ui.lock().expect("run ui lock");
        if !guard.dropped
            && guard.active_draft_target.is_none()
            && guard.desired_history_session.as_deref() == Some(sid.as_str())
            && guard.default_cwd != cwd
        {
            guard.default_cwd = cwd;
            guard.revision = guard.revision.saturating_add(1);
        }
    }
}

fn parse_host_directory_entries(value: &Value) -> Vec<HostDirectoryEntry> {
    let arr = value
        .get("entries")
        .or_else(|| value.get("directories"))
        .or_else(|| value.get("items"))
        .and_then(Value::as_array)
        .or_else(|| value.as_array());
    let Some(arr) = arr else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|entry| {
            let path = entry
                .get("path")
                .or_else(|| entry.get("fullPath"))
                .and_then(Value::as_str)?
                .trim();
            if path.is_empty() {
                return None;
            }
            let name = entry
                .get("name")
                .or_else(|| entry.get("label"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path))
                .to_owned();
            let is_dir = entry
                .get("isDirectory")
                .or_else(|| entry.get("isDir"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            Some(HostDirectoryEntry {
                path: path.to_owned(),
                name,
                is_dir,
            })
        })
        .collect()
}

fn publish_latest_selection_locked(
    _pub_guard: &std::sync::MutexGuard<'_, ()>,
    ui: &Mutex<RunUiState>,
    controller: &RunController,
) -> Result<()> {
    loop {
        let (target_gen, dest) = {
            let guard = ui.lock().expect("run ui lock");
            if guard.dropped {
                return Err(tekes_agent_contract::Error::Disconnected);
            }
            if guard.published_lease_generation == guard.history_lease_generation {
                return Ok(());
            }
            let dest = guard.desired_history_session.as_ref().map(|sid| {
                ComposerDestination::run(RunScope::main(guard.endpoint_id.clone(), sid))
            });
            (guard.history_lease_generation, dest)
        };
        if let Some(dest) = dest {
            controller.select(dest)?;
        }
        let mut guard = ui.lock().expect("run ui lock");
        guard.published_lease_generation = guard.published_lease_generation.max(target_gen);
        if guard.dropped || guard.history_lease_generation == target_gen {
            return Ok(());
        }
    }
}

fn current_session_error_seq(ui: &Mutex<RunUiState>, session_id: &str) -> u64 {
    ui.lock()
        .expect("run ui lock")
        .session_errors
        .get(session_id)
        .map_or(0, |entry| entry.seq)
}

fn authoritative_title_info(projection: &SessionProjection) -> Option<(String, Option<i64>)> {
    let summary = projection.summary.as_ref()?;
    let projected = projection.projections.get("title");
    let title = canonical_session_title(summary, projected.map(|v| &v.value));
    let seq = projected.map(|v| v.sequence).or_else(|| {
        summary["projections"]["values"]
            .get("title")
            .and_then(|_| summary["projections"]["asOfSeq"].as_i64())
    });
    Some((title, seq))
}

fn authoritative_archived_info(store: &MemoryProjectionStore, session_id: &str) -> (bool, bool) {
    let summary = store
        .sessions
        .get(session_id)
        .and_then(|projection| projection.summary.as_ref());
    let present = summary.is_some();
    let archived = store.archived_session_ids.iter().any(|id| id == session_id)
        || summary.is_some_and(|s| s["status"].as_str() == Some("archived"));
    (present, archived)
}

fn pending_rename_is_retired_fields(
    pending: &PendingRename,
    connection_epoch: u64,
    authoritative: Option<(&str, Option<i64>)>,
) -> bool {
    if connection_epoch > pending.start_epoch {
        return true;
    }
    let Some((current_title, current_seq)) = authoritative else {
        return true;
    };
    if let Some(confirmed_seq) = pending.confirmed_seq
        && let Some(seq) = current_seq
    {
        return seq >= confirmed_seq;
    }
    if current_seq > pending.baseline_seq && current_title != pending.baseline_title {
        return true;
    }
    !pending.in_flight
        && (current_title != pending.baseline_title
            || (pending.confirmed_seq.is_none() && current_title == pending.title))
}

fn pending_archive_is_retired_fields(
    pending: &PendingArchiveOp,
    connection_epoch: u64,
    present: bool,
    archived: bool,
) -> bool {
    if connection_epoch > pending.start_epoch {
        return true;
    }
    match pending.target {
        ArchiveTargetState::Archived => !present || archived,
        ArchiveTargetState::Active => present && !archived,
    }
}

fn reconcile_sidebar_overrides(runtime: &SessionRuntime, ui: &Mutex<RunUiState>) {
    let (pending_renames, pending_archive_ops) = {
        let guard = ui.lock().expect("run ui lock");
        if guard.pending_renames.is_empty() && guard.pending_archive_ops.is_empty() {
            return;
        }
        (
            guard
                .pending_renames
                .iter()
                .map(|(sid, p)| (sid.clone(), p.clone()))
                .collect::<Vec<_>>(),
            guard
                .pending_archive_ops
                .iter()
                .map(|(sid, p)| (sid.clone(), p.clone()))
                .collect::<Vec<_>>(),
        )
    };
    let (retired_renames, retired_archives) = runtime.inspect(|store| {
        let retired_renames: Vec<(String, u64)> = pending_renames
            .iter()
            .filter_map(|(sid, pending)| {
                let auth = store.sessions.get(sid).and_then(authoritative_title_info);
                pending_rename_is_retired_fields(
                    pending,
                    store.connection_epoch,
                    auth.as_ref().map(|(t, s)| (t.as_str(), *s)),
                )
                .then_some((sid.clone(), pending.op_id))
            })
            .collect();
        let retired_archives: Vec<(String, u64)> = pending_archive_ops
            .iter()
            .filter_map(|(sid, pending)| {
                let (present, archived) = authoritative_archived_info(store, sid);
                pending_archive_is_retired_fields(
                    pending,
                    store.connection_epoch,
                    present,
                    archived,
                )
                .then_some((sid.clone(), pending.op_id))
            })
            .collect();
        (retired_renames, retired_archives)
    });
    if retired_renames.is_empty() && retired_archives.is_empty() {
        return;
    }
    let mut guard = ui.lock().expect("run ui lock");
    let mut changed = false;
    for (sid, op_id) in retired_renames {
        if guard
            .pending_renames
            .get(&sid)
            .is_some_and(|pending| pending.op_id == op_id)
        {
            guard.pending_renames.remove(&sid);
            changed = true;
        }
    }
    for (sid, op_id) in retired_archives {
        if guard
            .pending_archive_ops
            .get(&sid)
            .is_some_and(|pending| pending.op_id == op_id)
        {
            guard.pending_archive_ops.remove(&sid);
            changed = true;
        }
    }
    if changed {
        guard.revision = guard.revision.saturating_add(1);
    }
}

fn record_session_error_locked(guard: &mut RunUiState, session_id: &str, error: Option<String>) {
    match error {
        Some(message) => {
            guard.next_error_seq = guard.next_error_seq.saturating_add(1);
            let seq = guard.next_error_seq;
            guard.session_errors.insert(
                session_id.to_owned(),
                SessionErrorEntry {
                    seq,
                    kind: SessionErrorKind::Other,
                    cancel_op_id: None,
                    cancel_target: None,
                    message,
                    uncertain_cancel: None,
                    uncertain_archive: None,
                },
            );
        }
        None => {
            guard.session_errors.remove(session_id);
        }
    }
    guard.revision = guard.revision.saturating_add(1);
}

fn record_session_error(ui: &Mutex<RunUiState>, session_id: &str, error: Option<String>) {
    let mut guard = ui.lock().expect("run ui lock");
    record_session_error_locked(&mut guard, session_id, error);
}

fn clear_session_error_if_not_newer_locked(
    guard: &mut RunUiState,
    session_id: &str,
    start_error_seq: u64,
) {
    let can_clear = guard
        .session_errors
        .get(session_id)
        .is_some_and(|entry| entry.seq <= start_error_seq);
    if can_clear {
        guard.session_errors.remove(session_id);
        guard.revision = guard.revision.saturating_add(1);
    }
}

fn clear_session_error_if_not_newer(
    ui: &Mutex<RunUiState>,
    session_id: &str,
    start_error_seq: u64,
) {
    let mut guard = ui.lock().expect("run ui lock");
    clear_session_error_if_not_newer_locked(&mut guard, session_id, start_error_seq);
}

fn is_older_same_turn_cancel(
    entry: &SessionErrorEntry,
    op_id: u64,
    cancel_target: &Option<CancelTurnTarget>,
) -> bool {
    entry.kind == SessionErrorKind::Cancel
        && cancel_target.is_some()
        && entry.cancel_target == *cancel_target
        && entry
            .cancel_op_id
            .is_some_and(|existing_op_id| existing_op_id < op_id)
}

fn record_cancel_error_if_not_newer(
    ui: &Mutex<RunUiState>,
    session_id: &str,
    op_id: u64,
    start_error_seq: u64,
    cancel_target: Option<CancelTurnTarget>,
    message: String,
    uncertain_cancel: Option<UncertainCancel>,
) -> bool {
    let mut guard = ui.lock().expect("run ui lock");
    if guard.is_superseded_by_confirmed_cancel(session_id, op_id, &cancel_target) {
        return false;
    }
    if guard.session_errors.get(session_id).is_some_and(|entry| {
        entry.seq > start_error_seq && !is_older_same_turn_cancel(entry, op_id, &cancel_target)
    }) {
        return false;
    }
    guard.next_error_seq = guard.next_error_seq.saturating_add(1);
    let seq = guard.next_error_seq;
    let has_uncertain = uncertain_cancel.is_some();
    guard.session_errors.insert(
        session_id.to_owned(),
        SessionErrorEntry {
            seq,
            kind: SessionErrorKind::Cancel,
            cancel_op_id: Some(op_id),
            cancel_target,
            message,
            uncertain_cancel,
            uncertain_archive: None,
        },
    );
    guard.revision = guard.revision.saturating_add(1);
    has_uncertain
}

fn active_turn_target(
    store: &tekes_agent_session::MemoryProjectionStore,
    session_id: &str,
) -> Option<CancelTurnTarget> {
    let session = store.sessions.get(session_id)?;
    if !session.run_open {
        return None;
    }
    session
        .entries
        .values()
        .rev()
        .find_map(|entry| match entry.event.kind.as_str() {
            "turn/start" => Some(Some(CancelTurnTarget {
                turn_start_seq: entry.event.seq,
                turn_id: entry
                    .event
                    .data
                    .get("turn")
                    .filter(|v| !v.is_null())
                    .cloned(),
            })),
            "turn/end" => Some(None),
            _ => None,
        })
        .flatten()
}

fn clear_superseded_cancel_error(
    ui: &Mutex<RunUiState>,
    session_id: &str,
    op_id: u64,
    cancel_target: &Option<CancelTurnTarget>,
) -> bool {
    let mut guard = ui.lock().expect("run ui lock");
    let should_clear = guard.session_errors.get(session_id).is_some_and(|entry| {
        entry
            .uncertain_cancel
            .as_ref()
            .is_some_and(|uc| uc.op_id == op_id)
            || is_older_same_turn_cancel(entry, op_id, cancel_target)
    });
    if should_clear {
        guard.session_errors.remove(session_id);
        guard.revision = guard.revision.saturating_add(1);
    }
    guard.record_confirmed_cancel(session_id, op_id, cancel_target);
    should_clear
}

fn inspect_turn_terminal(
    store: &tekes_agent_session::MemoryProjectionStore,
    session_id: &str,
    target: &CancelTurnTarget,
) -> TurnTerminal {
    if store.connection != ConnectionState::Ready {
        return TurnTerminal::Pending;
    }
    let Some(session) = store.sessions.get(session_id) else {
        return TurnTerminal::Pending;
    };
    if !session.journal_ready || session.journal_error.is_some() {
        return TurnTerminal::Pending;
    }
    for (_, entry) in session.entries.range((target.turn_start_seq + 1)..) {
        match entry.event.kind.as_str() {
            "turn/end" => {
                if let Some(expected_turn) = &target.turn_id
                    && entry.event.data.get("turn") != Some(expected_turn)
                {
                    return TurnTerminal::ConfirmedOther;
                }
                let reason = entry.event.data["reason"]
                    .as_str()
                    .or_else(|| entry.event.data["reason"]["kind"].as_str());
                return if reason == Some("aborted") {
                    TurnTerminal::ConfirmedAborted
                } else {
                    TurnTerminal::ConfirmedOther
                };
            }
            "turn/start" => return TurnTerminal::ConfirmedOther,
            _ => {}
        }
    }
    TurnTerminal::Pending
}

fn reconcile_uncertain_cancels(runtime: &SessionRuntime, ui: &Mutex<RunUiState>) -> bool {
    let pending: Vec<(String, UncertainCancel)> = {
        let guard = ui.lock().expect("run ui lock");
        guard
            .session_errors
            .iter()
            .filter_map(|(sid, entry)| {
                entry
                    .uncertain_cancel
                    .as_ref()
                    .map(|uc| (sid.clone(), uc.clone()))
            })
            .collect()
    };
    if pending.is_empty() {
        return false;
    }
    let evaluated: Vec<(String, UncertainCancel, TurnTerminal)> = runtime.inspect(|store| {
        pending
            .into_iter()
            .map(|(sid, uc)| {
                let terminal = inspect_turn_terminal(store, &sid, &uc.target);
                (sid, uc, terminal)
            })
            .collect()
    });
    let mut guard = ui.lock().expect("run ui lock");
    let mut changed = false;
    for (sid, uc, terminal) in evaluated {
        if terminal == TurnTerminal::Pending {
            continue;
        }
        let matches = guard
            .session_errors
            .get(&sid)
            .is_some_and(|entry| entry.uncertain_cancel.as_ref() == Some(&uc));
        if !matches {
            continue;
        }
        match terminal {
            TurnTerminal::ConfirmedAborted => {
                guard.session_errors.remove(&sid);
                guard.record_confirmed_cancel(&sid, uc.op_id, &Some(uc.target));
                changed = true;
            }
            TurnTerminal::ConfirmedOther => {
                if let Some(entry) = guard.session_errors.get_mut(&sid) {
                    entry.uncertain_cancel = None;
                }
            }
            TurnTerminal::Pending => {}
        }
    }
    if changed {
        guard.revision = guard.revision.saturating_add(1);
    }
    changed
}

fn authoritative_archive_target_confirmed(
    store: &MemoryProjectionStore,
    session_id: &str,
    target: ArchiveTargetState,
    start_epoch: u64,
) -> bool {
    if store.connection != ConnectionState::Ready || !store.ready() {
        return false;
    }
    let _ = start_epoch;
    let (present, archived) = authoritative_archived_info(store, session_id);
    match target {
        ArchiveTargetState::Archived => archived || !present,
        ArchiveTargetState::Active => present && !archived,
    }
}

fn retire_session_history_lease_locked(
    guard: &mut RunUiState,
    session_id: &str,
) -> Option<SessionHistoryLease> {
    if guard.desired_history_session.as_deref() == Some(session_id) {
        guard.desired_history_session = None;
        guard.history_acquire_attempted = None;
    }
    if guard
        .history_lease
        .as_ref()
        .is_some_and(|lease| lease.session_id() == session_id)
    {
        guard.history_acquire_attempted = None;
        guard.history_lease.take()
    } else {
        None
    }
}

fn reconcile_uncertain_archives(runtime: &SessionRuntime, ui: &Mutex<RunUiState>) -> bool {
    let pending: Vec<(String, UncertainArchive)> = {
        let guard = ui.lock().expect("run ui lock");
        if guard.uncertain_archives.is_empty() {
            return false;
        }
        guard
            .uncertain_archives
            .iter()
            .map(|(sid, ua)| (sid.clone(), *ua))
            .collect()
    };
    let (ready, current_epoch, outcomes) = runtime.inspect(|store| {
        if store.connection != ConnectionState::Ready || !store.ready() {
            return (false, store.connection_epoch, Vec::new());
        }
        let outcomes: Vec<(String, UncertainArchive, bool, bool, bool)> = pending
            .into_iter()
            .map(|(sid, ua)| {
                let (present, auth_archived) = authoritative_archived_info(store, &sid);
                let confirmed =
                    authoritative_archive_target_confirmed(store, &sid, ua.target, ua.start_epoch);
                (sid, ua, confirmed, present, auth_archived)
            })
            .collect();
        (true, store.connection_epoch, outcomes)
    });
    if !ready {
        return false;
    }
    let mut retired_leases = Vec::new();
    let mut a2ui_revokes = Vec::new();
    let mut hints_to_save = Vec::new();
    let mut hint_to_remove: Option<(String, String)> = None;
    let mut changed = false;
    let hint_store = {
        let mut guard = ui.lock().expect("run ui lock");
        for (sid, ua, confirmed, present, auth_archived) in outcomes {
            if guard.uncertain_archives.get(&sid) != Some(&ua) {
                continue;
            }
            if confirmed {
                guard.uncertain_archives.remove(&sid);
                if guard.session_errors.get(&sid).is_some_and(|entry| {
                    entry.kind == SessionErrorKind::Archive && entry.uncertain_archive == Some(ua)
                }) {
                    guard.session_errors.remove(&sid);
                }
                match ua.target {
                    ArchiveTargetState::Archived => {
                        hints_to_save.extend(record_confirmed_archive_locked(
                            &mut guard,
                            &sid,
                            None,
                            current_epoch,
                            !present || auth_archived,
                        ));
                        if let Some(revoke) = guard.a2ui.revoke_if_session_matches_locked(&sid) {
                            a2ui_revokes.push(revoke);
                        }
                        if let Some(lease) = retire_session_history_lease_locked(&mut guard, &sid) {
                            retired_leases.push(lease);
                        }
                    }
                    ArchiveTargetState::Active => {
                        if present && !auth_archived {
                            guard.archived_records.remove(&sid);
                        }
                        let endpoint_id = guard.endpoint_id.clone();
                        hint_to_remove = Some((endpoint_id, sid));
                    }
                }
                changed = true;
            }
        }
        if changed {
            guard.revision = guard.revision.saturating_add(1);
        }
        changed.then(|| guard.archived_hint_store.clone()).flatten()
    };
    drop(retired_leases);
    for revoke in a2ui_revokes {
        a2ui::invoke_revoke(Some(revoke));
    }
    persist_archive_hints(hint_store.as_deref(), hints_to_save, hint_to_remove);
    changed
}

fn try_spawn_history_acquire(
    runtime: &Arc<SessionRuntime>,
    controller: &Arc<RunController>,
    ui: &Arc<Mutex<RunUiState>>,
    wake: &Arc<dyn UiWakeNotifier>,
    handle: &Handle,
) {
    let (is_ready, epoch) =
        runtime.inspect(|s| (s.connection == ConnectionState::Ready, s.connection_epoch));
    if !is_ready {
        return;
    }
    let (sid, lease_gen) = {
        let mut guard = ui.lock().expect("run ui lock");
        if guard.dropped {
            return;
        }
        let Some(sid) = guard.desired_history_session.clone() else {
            return;
        };
        let has_lease = guard
            .history_lease
            .as_ref()
            .is_some_and(|lease| lease.session_id() == sid);
        let lease_gen = guard.history_lease_generation;
        let key = (lease_gen, epoch, sid.clone());
        if has_lease
            || guard.published_lease_generation != lease_gen
            || guard.history_acquire_attempted.as_ref() == Some(&key)
        {
            return;
        }
        guard.history_acquire_attempted = Some(key);
        (sid, lease_gen)
    };
    let runtime = Arc::clone(runtime);
    let controller = Arc::clone(controller);
    let ui = Arc::clone(ui);
    let wake = Arc::clone(wake);
    handle.spawn(async move {
        if let Ok(lease) = runtime.acquire_history(&sid).await {
            let (installed, displaced) = {
                let mut guard = ui.lock().expect("run ui lock");
                if !guard.dropped
                    && guard.history_lease_generation == lease_gen
                    && guard.desired_history_session.as_deref() == Some(sid.as_str())
                {
                    let old = guard.history_lease.replace(lease);
                    guard.revision = guard.revision.saturating_add(1);
                    (true, old)
                } else {
                    (false, Some(lease))
                }
            };
            drop(displaced);
            reconcile_uncertain_cancels(&runtime, &ui);
            if installed {
                refresh_controls_async(runtime, controller, ui, Arc::clone(&wake), Some(sid)).await;
            }
        }
        wake.wake();
    });
}

fn current_selected_session_id(controller: &RunController) -> Option<String> {
    controller
        .snapshot()
        .selection
        .as_ref()
        .and_then(|token| match &token.destination {
            ComposerDestination::Run { scope } => Some(scope.session_id.clone()),
            _ => None,
        })
}

async fn refresh_controls_async(
    runtime: Arc<SessionRuntime>,
    controller: Arc<RunController>,
    ui: Arc<Mutex<RunUiState>>,
    wake: Arc<dyn UiWakeNotifier>,
    target_session: Option<String>,
) {
    let caps = runtime.inspect(|s| s.endpoint_capabilities.clone());
    let start_epoch = runtime.inspect(|s| s.connection_epoch);
    let session_id = target_session.or_else(|| current_selected_session_id(&controller));
    let (start_model_gen, start_approval_gen) = {
        let guard = ui.lock().expect("run ui lock");
        let controls = guard.controls_for_read(session_id.as_deref());
        (controls.model_generation, controls.approval_generation)
    };
    let mut should_wake = false;

    if caps.supports("session.models") || caps.supports("models.list") {
        let (method, payload) = if let Some(sid) = &session_id
            && caps.supports("session.models")
        {
            ("session.models", json!({ "sessionId": sid }))
        } else {
            ("models.list", json!({}))
        };
        let rpc_id = format!("models-list-{}", uuid::Uuid::new_v4());
        if let Ok(val) = runtime.call(method, payload, &rpc_id).await
            && (start_epoch == 0 || runtime.inspect(|s| s.connection_epoch == start_epoch))
        {
            if session_id.is_none() && method == "models.list" {
                let mut guard = ui.lock().expect("run ui lock");
                if !guard.dropped && (start_epoch == 0 || guard.draft_models.epoch <= start_epoch) {
                    if guard.draft_models.sync_epoch(start_epoch)
                        && clear_draft_models_catalog_locked(&mut guard)
                    {
                        should_wake = true;
                    }
                    if guard.draft_models.in_flight_epoch == Some(start_epoch) {
                        guard.draft_models.in_flight_epoch = None;
                    }
                    guard.draft_models.attempted_epoch = Some(start_epoch);
                    guard.draft_models.fetched_epoch = Some(start_epoch);
                    if apply_models_catalog_locked(
                        &mut guard,
                        None,
                        None,
                        start_model_gen,
                        &val,
                        true,
                    ) {
                        should_wake = true;
                    }
                }
            } else {
                let active_now = current_selected_session_id(&controller);
                let mut guard = ui.lock().expect("run ui lock");
                if apply_models_catalog_locked(
                    &mut guard,
                    session_id.as_deref(),
                    active_now.as_deref(),
                    start_model_gen,
                    &val,
                    false,
                ) {
                    should_wake = true;
                }
            }
        }
    }

    if caps.supports("approvals.policy") {
        let policy_payload = session_id
            .as_deref()
            .map_or_else(|| json!({}), |sid| json!({ "sessionId": sid }));
        let rpc_id = format!("approvals-policy-{}", uuid::Uuid::new_v4());
        if let Ok(policy) = runtime
            .call("approvals.policy", policy_payload, &rpc_id)
            .await
            && (start_epoch == 0 || runtime.inspect(|s| s.connection_epoch == start_epoch))
        {
            let mode_str = if let Some(sid) = &session_id
                && caps.supports("approvals.mode")
                && let Ok(mode_val) = runtime
                    .call(
                        "approvals.mode",
                        json!({ "sessionId": sid }),
                        &format!("approvals-mode-{}", uuid::Uuid::new_v4()),
                    )
                    .await
            {
                mode_val
                    .get("mode")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            } else {
                None
            };
            if start_epoch == 0 || runtime.inspect(|s| s.connection_epoch == start_epoch) {
                let fallback_selected = {
                    let guard = ui.lock().expect("run ui lock");
                    guard
                        .controls_for_read(session_id.as_deref())
                        .selected_approval_value
                        .clone()
                };
                let chosen_mode = if session_id.is_some() {
                    mode_str.as_deref().or(fallback_selected.as_deref())
                } else {
                    fallback_selected.as_deref()
                };
                let (options, sel_val, sel_label) = parse_approval_policy(&policy, chosen_mode);
                if !options.is_empty() {
                    let active_now = current_selected_session_id(&controller);
                    let mut guard = ui.lock().expect("run ui lock");
                    let current = guard.controls_for_read(session_id.as_deref());
                    if current.approval_generation == start_approval_gen
                        && current.pending_approval.is_none()
                    {
                        let controls = guard.controls_for_mut(session_id.as_deref());
                        controls.approval_options = options;
                        if session_id.is_none() {
                            guard.restore_draft_approval();
                        } else if let (Some(value), Some(label)) = (sel_val, sel_label) {
                            controls.selected_approval_value = Some(value);
                            controls.selected_preset = label;
                        }
                        if session_id.is_none() || active_now == session_id {
                            guard.revision = guard.revision.saturating_add(1);
                            should_wake = true;
                        }
                    }
                }
            }
        }
    }

    let needs_preset_refresh = {
        let guard = ui.lock().expect("run ui lock");
        match &guard.session_preset_catalog {
            SessionPresetCatalogStatus::Loading
            | SessionPresetCatalogStatus::Failed { .. }
            | SessionPresetCatalogStatus::Stale { .. } => true,
            SessionPresetCatalogStatus::Ready { fetched_epoch, .. } => {
                *fetched_epoch != start_epoch
            }
            SessionPresetCatalogStatus::Unavailable { .. } => session_id.is_none(),
        }
    };
    if needs_preset_refresh || session_id.is_none() {
        refresh_preset_catalog_async(&runtime, &ui).await;
        should_wake = true;
    }

    if should_wake || session_id.is_none() {
        wake.wake();
    }
}

fn build_session_preset_choices(
    description: &SessionPresetDescription,
    host_entries: &[SessionPresetEntry],
) -> Vec<SessionPresetChoice> {
    let mut choices = vec![SessionPresetChoice {
        id: "general".to_owned(),
        title: "General".to_owned(),
        description: None,
        preset: SessionPreset::default(),
    }];
    for layer in &description.kernel_layers {
        if layer.kind != "kernel" || choices.iter().any(|c| c.id == layer.id) {
            continue;
        }
        let title = layer
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&layer.id)
            .to_owned();
        choices.push(SessionPresetChoice {
            id: layer.id.clone(),
            title,
            description: None,
            preset: SessionPreset {
                layers: Some(vec![SessionPresetLayer::Kernel {
                    id: layer.id.clone(),
                }]),
                ..SessionPreset::default()
            },
        });
    }
    for entry in host_entries {
        if entry.id.trim().is_empty() {
            continue;
        }
        let id = format!("host:{}", entry.id.trim());
        if choices.iter().any(|c| c.id == id) {
            continue;
        }
        choices.push(SessionPresetChoice {
            id,
            title: entry.title.clone(),
            description: entry.description.clone(),
            preset: entry.preset.clone(),
        });
    }
    choices
}

fn resolve_draft_preset_for_submission(
    guard: &RunUiState,
) -> std::result::Result<SessionPresetSubmission, String> {
    let Some(selected_id) = guard.draft_selected_preset_id.as_deref() else {
        return Ok(SessionPresetSubmission::Auto);
    };
    match &guard.session_preset_catalog {
        SessionPresetCatalogStatus::Ready { choices, .. } => choices
            .iter()
            .find(|c| c.id == selected_id)
            .map(SessionPresetChoice::to_submission)
            .ok_or_else(|| {
                format!(
                    "Selected session preset `{selected_id}` is no longer available; refresh presets or choose Auto."
                )
            }),
        SessionPresetCatalogStatus::Stale { reason, .. } => Err(reason.clone()),
        SessionPresetCatalogStatus::Unavailable { reason } => Err(reason.clone()),
        SessionPresetCatalogStatus::Failed { reason } => Err(reason.clone()),
        SessionPresetCatalogStatus::Loading => {
            Err("Session preset catalog is still loading; try again in a moment.".to_owned())
        }
    }
}

fn preset_layer_pair(layer: &SessionPresetLayer) -> (&'static str, &str) {
    match layer {
        SessionPresetLayer::Kernel { id } => ("kernel", id.as_str()),
        SessionPresetLayer::Inline { id, .. } => ("inline", id.as_str()),
    }
}

fn locked_preset_title_for_summary(
    summary: &Value,
    catalog: &SessionPresetCatalogStatus,
    host_entries: &[SessionPresetEntry],
) -> Option<String> {
    if let Some(preset) = summary.get("preset").filter(|v| !v.is_null()) {
        let summary_layers: Vec<(&str, &str)> = preset
            .get("layers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|layer| {
                        let kind = layer.get("kind").and_then(Value::as_str)?;
                        let id = layer.get("id").and_then(Value::as_str)?;
                        if kind == "inline"
                            && id == tekes_agent_contract::a2ui::KERNEL_A2UI_LAYER_ID
                        {
                            return None;
                        }
                        Some((kind, id))
                    })
                    .collect()
            })
            .unwrap_or_default();

        if let Some(entry) = host_entries.iter().find(|entry| {
            let entry_layers: Vec<(&str, &str)> = entry
                .preset
                .layers
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(preset_layer_pair)
                .collect();
            !entry_layers.is_empty() && entry_layers == summary_layers
        }) {
            return Some(entry.title.clone());
        }

        if let Some(arr) = preset.get("layers").and_then(Value::as_array) {
            for layer in arr {
                if layer.get("kind").and_then(Value::as_str) == Some("inline") {
                    if layer.get("id").and_then(Value::as_str)
                        == Some(tekes_agent_contract::a2ui::KERNEL_A2UI_LAYER_ID)
                    {
                        continue;
                    }
                    if let Some(ident) = layer
                        .get("identity")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        return Some(ident.to_owned());
                    }
                    if let Some(id) = layer
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        return Some(id.to_owned());
                    }
                }
            }
            for layer in arr {
                if layer.get("kind").and_then(Value::as_str) == Some("kernel")
                    && let Some(id) = layer.get("id").and_then(Value::as_str)
                {
                    let catalog_title = match catalog {
                        SessionPresetCatalogStatus::Ready { choices, .. }
                        | SessionPresetCatalogStatus::Stale { choices, .. } => {
                            choices.iter().find(|c| c.id == id).map(|c| c.title.clone())
                        }
                        _ => None,
                    };
                    return Some(catalog_title.unwrap_or_else(|| match id {
                        "coding" => "Coding".to_owned(),
                        "general" => "General".to_owned(),
                        other => other.to_owned(),
                    }));
                }
            }
        }
        return Some("General".to_owned());
    }

    if let Some(profile) = summary
        .get("identityProfile")
        .or_else(|| summary.get("identity_profile"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(match profile {
            "coding" => "Coding".to_owned(),
            "general" => "General".to_owned(),
            other => other.to_owned(),
        });
    }
    None
}

#[derive(Default)]
struct DraftModelsTracker {
    epoch: u64,
    attempted_epoch: Option<u64>,
    fetched_epoch: Option<u64>,
    in_flight_epoch: Option<u64>,
}

impl DraftModelsTracker {
    fn sync_epoch(&mut self, epoch: u64) -> bool {
        if self.epoch == epoch {
            return false;
        }
        self.epoch = epoch;
        self.attempted_epoch = None;
        self.fetched_epoch = None;
        self.in_flight_epoch = None;
        true
    }
}

fn clear_draft_models_catalog_locked(guard: &mut RunUiState) -> bool {
    let controls = &mut guard.default_controls;
    if controls.models_catalog.is_empty() && controls.catalog_provider_labels.is_empty() {
        return false;
    }
    controls.models_catalog.clear();
    controls.catalog_provider_labels.clear();
    guard.revision = guard.revision.saturating_add(1);
    true
}

fn current_selected_draft_endpoint(controller: &RunController) -> Option<String> {
    controller
        .snapshot()
        .selection
        .as_ref()
        .and_then(|token| match &token.destination {
            ComposerDestination::NewThread { endpoint_id, .. } => Some(endpoint_id.clone()),
            _ => None,
        })
}

fn apply_models_catalog_locked(
    guard: &mut RunUiState,
    session_id: Option<&str>,
    active_now: Option<&str>,
    start_model_gen: u64,
    val: &Value,
    clear_on_empty: bool,
) -> bool {
    let (entries, group_labels, cur_provider, cur_model, cur_effort) =
        parse_models_catalog_with_labels(val);
    if entries.is_empty() {
        if clear_on_empty {
            let controls = guard.controls_for_mut(session_id);
            if !controls.models_catalog.is_empty() || !controls.catalog_provider_labels.is_empty() {
                controls.models_catalog.clear();
                controls.catalog_provider_labels.clear();
                if session_id.is_none() || active_now == session_id {
                    guard.revision = guard.revision.saturating_add(1);
                    return true;
                }
            }
        }
        return false;
    }
    let cur_controls = guard.controls_for_read(session_id).clone();
    if cur_controls.model_generation != start_model_gen {
        return false;
    }
    let find = |provider: Option<&str>, model: &str| {
        entries
            .iter()
            .find(|e| e.id == model && provider.is_none_or(|pid| e.provider == pid))
    };
    let selected = || {
        find(
            cur_controls.selected_provider.as_deref(),
            &cur_controls.selected_model,
        )
    };
    // The endpoint's global default can lag a host's edited connection.
    // A model the user picked in this draft still takes precedence.
    let draft = if session_id.is_some() {
        None
    } else if cur_controls.user_chose_model_controls {
        selected()
    } else {
        guard
            .draft_model_default
            .as_ref()
            .and_then(|(provider, model)| find(provider.as_deref(), model))
    };
    let current = cur_model
        .as_deref()
        .and_then(|model| find(cur_provider.as_deref(), model));
    let matched = draft
        .or(current)
        .or_else(selected)
        .or_else(|| entries.first());
    // Pi advertises the current model's effort even if the draft
    // targets a different provider with no reasoning support.
    let current_effort = cur_effort.as_deref().filter(|_| current == matched);
    let matched = matched.cloned();
    let controls = guard.controls_for_mut(session_id);
    controls.models_catalog = entries;
    controls.catalog_provider_labels = group_labels;
    if let Some(entry) = matched {
        controls.selected_provider = Some(entry.provider.clone());
        controls.selected_model = entry.id.clone();
        if !effort::has_selectable_efforts(&entry.efforts) {
            controls.selected_effort = "Default".to_owned();
        } else if let Some(eff) = current_effort.filter(|s| !s.trim().is_empty()).or_else(|| {
            entry
                .default_effort
                .as_deref()
                .filter(|def| entry.efforts.iter().any(|e| e == *def))
        }) {
            controls.selected_effort = effort_label(eff);
        } else {
            controls.selected_effort = "Default".to_owned();
        }
    }
    if session_id.is_none() || active_now == session_id {
        guard.revision = guard.revision.saturating_add(1);
        true
    } else {
        false
    }
}

fn maybe_refresh_draft_model_catalog(
    runtime: &Arc<SessionRuntime>,
    controller: &Arc<RunController>,
    ui: &Arc<Mutex<RunUiState>>,
    wake: &Arc<dyn UiWakeNotifier>,
    handle: &Handle,
    allow_retry: bool,
) {
    let selected_draft_ep = current_selected_draft_endpoint(controller);
    let (ready, epoch, supports_models_list) = runtime.inspect(|state| {
        (
            state.connection == ConnectionState::Ready,
            state.connection_epoch,
            state.endpoint_capabilities.supports("models.list"),
        )
    });
    let mut wake_needed = false;
    let start_model_gen = {
        let mut guard = ui.lock().expect("run ui lock");
        if guard.dropped {
            return;
        }
        if guard.draft_models.sync_epoch(epoch) && clear_draft_models_catalog_locked(&mut guard) {
            wake_needed = true;
        }
        if !ready
            || !supports_models_list
            || selected_draft_ep.as_deref() != Some(guard.endpoint_id.as_str())
            || guard.draft_models.in_flight_epoch == Some(epoch)
            || guard.draft_models.fetched_epoch == Some(epoch)
            || (!allow_retry && guard.draft_models.attempted_epoch == Some(epoch))
        {
            None
        } else {
            guard.draft_models.in_flight_epoch = Some(epoch);
            guard.draft_models.attempted_epoch = Some(epoch);
            Some(guard.default_controls.model_generation)
        }
    };
    if wake_needed {
        wake.wake();
    }
    let Some(start_model_gen) = start_model_gen else {
        return;
    };
    let runtime_c = Arc::clone(runtime);
    let ui_c = Arc::clone(ui);
    let wake_c = Arc::clone(wake);
    handle.spawn(async move {
        let rpc_id = format!("draft-models-list-{}", uuid::Uuid::new_v4());
        let fetched = runtime_c
            .call_optional_at_epoch_with_validation(
                epoch,
                "models.list",
                json!({}),
                &rpc_id,
                || Ok(()),
            )
            .await;
        let still_ready = runtime_c.inspect(|state| {
            state.connection == ConnectionState::Ready
                && state.connection_epoch == epoch
                && state.endpoint_capabilities.supports("models.list")
        });
        let changed = {
            let mut guard = ui_c.lock().expect("run ui lock");
            if guard.dropped || guard.draft_models.epoch != epoch {
                return;
            }
            if guard.draft_models.in_flight_epoch == Some(epoch) {
                guard.draft_models.in_flight_epoch = None;
            }
            if !still_ready {
                false
            } else if let Ok(val) = fetched {
                guard.draft_models.fetched_epoch = Some(epoch);
                apply_models_catalog_locked(&mut guard, None, None, start_model_gen, &val, true)
            } else {
                false
            }
        };
        if changed {
            wake_c.wake();
        }
    });
}

struct PendingModelSync {
    scope: RunScope,
    expected_epoch: u64,
    provider: String,
    model: String,
    effort_id: Option<String>,
    previous: PreviousModelSelection,
    cmd_gen: u64,
    start_error_seq: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PiContextObserved {
    journal_ready: bool,
    running: bool,
    conversation_generation: Option<String>,
    leaf_id: Option<String>,
    last_entry_id: Option<String>,
    native_session_id: Option<String>,
    model_provider: Option<String>,
    model_id: Option<String>,
    model_context_window: Option<u64>,
    message_count: Option<u64>,
    is_compacting: Option<bool>,
}

impl PiContextObserved {
    fn from_projection(session: &SessionProjection) -> Self {
        let conv = session.native_conversation.as_ref();
        let state = conv.map(|c| &c.state);
        let running = if let Some(conv) = conv {
            conv.is_streaming
        } else {
            session.run_open
                || session
                    .summary
                    .as_ref()
                    .and_then(|s| s.get("running").and_then(Value::as_bool))
                    .unwrap_or(false)
        };
        Self {
            journal_ready: session.journal_ready,
            running,
            conversation_generation: conv.map(|c| c.generation.clone()),
            leaf_id: conv.and_then(|c| c.leaf_id.clone()),
            last_entry_id: conv
                .and_then(|c| c.entries.last())
                .and_then(|e| e.get("id").and_then(Value::as_str))
                .map(str::to_owned),
            native_session_id: state
                .and_then(|s| s.get("sessionId").and_then(Value::as_str))
                .map(str::to_owned),
            model_provider: state
                .and_then(|s| s.pointer("/model/provider").and_then(Value::as_str))
                .map(str::to_owned),
            model_id: state
                .and_then(|s| s.pointer("/model/id").and_then(Value::as_str))
                .map(str::to_owned),
            model_context_window: state
                .and_then(|s| s.pointer("/model/contextWindow").and_then(Value::as_u64)),
            message_count: state.and_then(|s| s.get("messageCount").and_then(Value::as_u64)),
            is_compacting: state.and_then(|s| s.get("isCompacting").and_then(Value::as_bool)),
        }
    }

    fn should_refresh_for(&self, next: &Self) -> bool {
        (!self.journal_ready && next.journal_ready)
            || (self.running && !next.running)
            || (self.is_compacting == Some(true) && next.is_compacting != Some(true))
            || (self.conversation_generation != next.conversation_generation
                && next.conversation_generation.is_some())
            || self.leaf_id != next.leaf_id
            || self.last_entry_id != next.last_entry_id
            || self.native_session_id != next.native_session_id
            || self.model_provider != next.model_provider
            || self.model_id != next.model_id
            || self.model_context_window != next.model_context_window
            || self.message_count != next.message_count
    }

    fn should_clear_cached_usage_for(&self, next: &Self) -> bool {
        fn changed_known<T: PartialEq>(prev: &Option<T>, next: &Option<T>) -> bool {
            matches!((prev, next), (Some(a), Some(b)) if a != b)
        }
        (self.is_compacting == Some(true) && next.is_compacting != Some(true))
            || changed_known(&self.native_session_id, &next.native_session_id)
            || changed_known(&self.model_provider, &next.model_provider)
            || changed_known(&self.model_id, &next.model_id)
            || changed_known(&self.model_context_window, &next.model_context_window)
    }
}

#[derive(Default)]
struct PiContextSessionState {
    usage: Option<SessionContextUsage>,
    last_observed: Option<PiContextObserved>,
    desired_version: u64,
    in_flight_version: Option<u64>,
    completed_version: u64,
}

#[derive(Default)]
struct PiContextTracker {
    epoch: u64,
    active_session: Option<String>,
    sessions: BTreeMap<String, PiContextSessionState>,
}

impl PiContextTracker {
    fn sync_epoch(&mut self, epoch: u64) -> bool {
        if self.epoch == epoch {
            return false;
        }
        let had_usage = self.sessions.values().any(|entry| entry.usage.is_some());
        self.epoch = epoch;
        self.active_session = None;
        self.sessions.clear();
        had_usage
    }
}

fn maybe_refresh_pi_context_usage(
    runtime: &Arc<SessionRuntime>,
    controller: &Arc<RunController>,
    ui: &Arc<Mutex<RunUiState>>,
    wake: &Arc<dyn UiWakeNotifier>,
    handle: &Handle,
) {
    let active_sid = current_selected_session_id(controller);
    let (ready, epoch, supports_pi_stats, observed) = runtime.inspect(|state| {
        let ready = state.connection == ConnectionState::Ready;
        let supports_pi_stats = state.endpoint_capabilities.supports("pi.getSessionStats");
        let observed = (ready && supports_pi_stats)
            .then_some(active_sid.as_deref())
            .flatten()
            .and_then(|sid| state.sessions.get(sid))
            .map(PiContextObserved::from_projection);
        (ready, state.connection_epoch, supports_pi_stats, observed)
    });
    let mut wake_needed = false;
    let spawn_req = {
        let mut guard = ui.lock().expect("run ui lock");
        if guard.dropped {
            return;
        }
        if guard.pi_context.sync_epoch(epoch) {
            guard.revision = guard.revision.saturating_add(1);
            wake_needed = true;
        }
        if !ready || !supports_pi_stats {
            if !ready {
                guard.pi_context.active_session = None;
            }
            None
        } else if let Some(sid) = active_sid {
            let activated = guard.pi_context.active_session.as_deref() != Some(sid.as_str());
            guard.pi_context.active_session = Some(sid.clone());
            if let Some(obs) = observed {
                let mut cleared = false;
                let request_version = {
                    let entry = guard.pi_context.sessions.entry(sid.clone()).or_default();
                    let should_clear = entry
                        .last_observed
                        .as_ref()
                        .is_some_and(|prev| prev.should_clear_cached_usage_for(&obs));
                    let should_refresh = activated
                        || entry
                            .last_observed
                            .as_ref()
                            .is_none_or(|prev| prev.should_refresh_for(&obs));
                    entry.last_observed = Some(obs);
                    if should_clear && entry.usage.take().is_some() {
                        cleared = true;
                    }
                    if should_refresh {
                        entry.desired_version = entry.desired_version.saturating_add(1);
                    }
                    if entry.in_flight_version.is_none()
                        && entry.desired_version > entry.completed_version
                    {
                        let version = entry.desired_version;
                        entry.in_flight_version = Some(version);
                        Some(version)
                    } else {
                        None
                    }
                };
                if cleared {
                    guard.revision = guard.revision.saturating_add(1);
                    wake_needed = true;
                }
                request_version.map(|version| (sid, version))
            } else {
                let mut cleared = false;
                if let Some(entry) = guard.pi_context.sessions.get_mut(&sid) {
                    cleared = entry.usage.take().is_some();
                    entry.last_observed = None;
                    entry.desired_version = entry.desired_version.saturating_add(1);
                }
                if cleared {
                    guard.revision = guard.revision.saturating_add(1);
                    wake_needed = true;
                }
                None
            }
        } else {
            guard.pi_context.active_session = None;
            None
        }
    };
    if wake_needed {
        wake.wake();
    }
    if let Some((sid, version)) = spawn_req {
        spawn_pi_context_usage_worker(runtime, ui, wake, handle, epoch, sid, version);
    }
}

fn notify_pi_context_session_invalidated(
    runtime: &Arc<SessionRuntime>,
    controller: &Arc<RunController>,
    ui: &Arc<Mutex<RunUiState>>,
    wake: &Arc<dyn UiWakeNotifier>,
    handle: &Handle,
    target_sid: &str,
) {
    let active_sid = current_selected_session_id(controller);
    let (ready, epoch, supports_pi_stats, session_exists) = runtime.inspect(|state| {
        (
            state.connection == ConnectionState::Ready,
            state.connection_epoch,
            state.endpoint_capabilities.supports("pi.getSessionStats"),
            state.sessions.contains_key(target_sid),
        )
    });
    let mut wake_needed = false;
    let spawn_req = {
        let mut guard = ui.lock().expect("run ui lock");
        if guard.dropped {
            return;
        }
        let is_active = active_sid.as_deref() == Some(target_sid);
        if guard.pi_context.sync_epoch(epoch) {
            guard.revision = guard.revision.saturating_add(1);
            wake_needed = true;
        }
        if !ready || !supports_pi_stats {
            None
        } else {
            let mut cleared = false;
            let request_version = {
                let entry = guard
                    .pi_context
                    .sessions
                    .entry(target_sid.to_owned())
                    .or_default();
                if entry.usage.take().is_some() {
                    cleared = true;
                }
                entry.desired_version = entry.desired_version.saturating_add(1);
                if is_active && session_exists && entry.in_flight_version.is_none() {
                    let version = entry.desired_version;
                    entry.in_flight_version = Some(version);
                    Some(version)
                } else {
                    None
                }
            };
            if cleared {
                guard.revision = guard.revision.saturating_add(1);
                if is_active {
                    wake_needed = true;
                }
            }
            request_version.map(|version| (target_sid.to_owned(), version))
        }
    };
    if wake_needed {
        wake.wake();
    }
    if let Some((sid, version)) = spawn_req {
        spawn_pi_context_usage_worker(runtime, ui, wake, handle, epoch, sid, version);
    }
}

fn spawn_pi_context_usage_worker(
    runtime: &Arc<SessionRuntime>,
    ui: &Arc<Mutex<RunUiState>>,
    wake: &Arc<dyn UiWakeNotifier>,
    handle: &Handle,
    epoch: u64,
    sid: String,
    initial_version: u64,
) {
    let runtime_c = Arc::clone(runtime);
    let ui_c = Arc::clone(ui);
    let wake_c = Arc::clone(wake);
    handle.spawn(async move {
        let mut req_version = initial_version;
        loop {
            let rpc = format!("context-stats-{}", uuid::Uuid::new_v4());
            let fetched = runtime_c
                .call_optional_at_epoch_with_validation(
                    epoch,
                    "pi.getSessionStats",
                    json!({ "sessionId": sid }),
                    &rpc,
                    || Ok(()),
                )
                .await;
            let parsed = fetched
                .ok()
                .and_then(|val| context_usage::parse_pi_session_stats_usage(&val));
            let current_epoch_ready = runtime_c.inspect(|state| {
                state.connection == ConnectionState::Ready
                    && state.connection_epoch == epoch
                    && state.endpoint_capabilities.supports("pi.getSessionStats")
                    && state.sessions.contains_key(&sid)
            });
            let mut wake_needed = false;
            let next_version = {
                let mut guard = ui_c.lock().expect("run ui lock");
                if guard.dropped || guard.pi_context.epoch != epoch {
                    return;
                }
                let still_active = guard.pi_context.active_session.as_deref() == Some(sid.as_str());
                let Some(entry) = guard.pi_context.sessions.get_mut(&sid) else {
                    return;
                };
                if entry.in_flight_version != Some(req_version) {
                    return;
                }
                entry.in_flight_version = None;
                let mut bumped = false;
                let follow_up = if !current_epoch_ready {
                    if entry.usage.take().is_some() {
                        bumped = true;
                        wake_needed = still_active;
                    }
                    None
                } else if entry.desired_version == req_version {
                    entry.completed_version = req_version;
                    if entry.usage != parsed {
                        entry.usage = parsed;
                        bumped = true;
                        wake_needed = still_active;
                    }
                    None
                } else if still_active {
                    let next_v = entry.desired_version;
                    entry.in_flight_version = Some(next_v);
                    Some(next_v)
                } else {
                    entry.usage = None;
                    None
                };
                if bumped {
                    guard.revision = guard.revision.saturating_add(1);
                }
                follow_up
            };
            if wake_needed {
                wake_c.wake();
            }
            match next_version {
                Some(next_v) => req_version = next_v,
                None => break,
            }
        }
    });
}

fn reconcile_preset_catalog_epoch(runtime: &SessionRuntime, ui: &Mutex<RunUiState>) {
    let epoch = runtime.inspect(|s| s.connection_epoch);
    if epoch == 0 {
        return;
    }
    let mut guard = ui.lock().expect("run ui lock");
    let next = match &guard.session_preset_catalog {
        SessionPresetCatalogStatus::Ready {
            fetched_epoch,
            choices,
            ..
        } if *fetched_epoch != epoch => Some(SessionPresetCatalogStatus::Stale {
            reason: "Session preset catalog expired after reconnect; refresh presets before use."
                .to_owned(),
            choices: choices.clone(),
        }),
        _ => None,
    };
    if let Some(status) = next {
        guard.session_preset_catalog = status;
        guard.revision = guard.revision.saturating_add(1);
    }
}

async fn refresh_preset_catalog_async(runtime: &SessionRuntime, ui: &Mutex<RunUiState>) {
    let caps = runtime.inspect(|s| s.endpoint_capabilities.clone());
    if !caps.supports("session.presets.describe") {
        let mut guard = ui.lock().expect("run ui lock");
        let prev_selected = guard.draft_selected_preset_id.take();
        if let Some(prev) = prev_selected {
            guard.draft_preset_stale_notice = Some(format!(
                "Session preset `{prev}` was cleared because this endpoint does not support structured presets."
            ));
        }
        guard.session_preset_catalog = SessionPresetCatalogStatus::Unavailable {
            reason: "Structured session presets are unavailable on this Harness.".to_owned(),
        };
        guard.revision = guard.revision.saturating_add(1);
        return;
    }

    let (start_epoch, start_gen, host_entries) = {
        let mut guard = ui.lock().expect("run ui lock");
        guard.preset_catalog_generation = guard.preset_catalog_generation.saturating_add(1);
        let catalog_gen = guard.preset_catalog_generation;
        let epoch = runtime.inspect(|s| s.connection_epoch);
        (
            epoch,
            catalog_gen,
            guard.host_session_preset_entries.clone(),
        )
    };

    let rpc_id = format!("presets-describe-{}", uuid::Uuid::new_v4());
    let outcome = runtime
        .call("session.presets.describe", json!({}), &rpc_id)
        .await;

    let current_epoch = runtime.inspect(|s| s.connection_epoch);
    let mut guard = ui.lock().expect("run ui lock");
    if guard.dropped || guard.preset_catalog_generation != start_gen {
        return;
    }
    if start_epoch != 0 && current_epoch != start_epoch {
        return;
    }

    match outcome {
        Ok(raw) => match serde_json::from_value::<SessionPresetDescription>(raw) {
            Ok(desc) if desc.format == 1 => {
                let choices = build_session_preset_choices(&desc, &host_entries);
                let disappeared = guard
                    .draft_selected_preset_id
                    .as_deref()
                    .filter(|id| !choices.iter().any(|c| c.id == *id))
                    .map(str::to_owned);
                if let Some(old_id) = disappeared {
                    guard.draft_selected_preset_id = None;
                    guard.draft_preset_stale_notice = Some(format!(
                        "Session preset `{old_id}` is unavailable after refresh; reset to Auto."
                    ));
                }
                guard.session_preset_catalog = SessionPresetCatalogStatus::Ready {
                    fetched_epoch: current_epoch,
                    description: desc,
                    choices,
                };
            }
            Ok(desc) => {
                guard.session_preset_catalog = SessionPresetCatalogStatus::Failed {
                    reason: format!("Unsupported session preset format `{}`.", desc.format),
                };
            }
            Err(err) => {
                guard.session_preset_catalog = SessionPresetCatalogStatus::Failed {
                    reason: format!("Invalid session preset catalog: {err}"),
                };
            }
        },
        Err(err) => {
            guard.session_preset_catalog = SessionPresetCatalogStatus::Failed {
                reason: err.user_facing_message(),
            };
        }
    }
    guard.revision = guard.revision.saturating_add(1);
}

async fn create_session_async(
    runtime: Arc<SessionRuntime>,
    controller: Arc<RunController>,
    ui: Arc<Mutex<RunUiState>>,
    selection_publish: Arc<Mutex<()>>,
    wake: Arc<dyn UiWakeNotifier>,
    harness_kind: String,
    cwd: String,
) -> Result<String> {
    let a2ui_start_epoch = runtime.inspect(|s| s.connection_epoch);
    let (endpoint_id, live_tools, default_controls_snap, prep, a2ui_config, preset_resolution) = {
        let guard = ui.lock().expect("run ui lock");
        let resolved_preset = if guard.draft_selected_preset_id.is_some() {
            Some(resolve_draft_preset_for_submission(&guard))
        } else {
            None
        };
        (
            guard.endpoint_id.clone(),
            guard.live_kernel_tools,
            guard.default_controls.clone(),
            guard.default_controls.to_preparation(),
            guard.a2ui.snapshot_config(),
            resolved_preset,
        )
    };
    let submission = match preset_resolution {
        Some(std::result::Result::Ok(sub)) => sub,
        Some(std::result::Result::Err(msg)) => {
            return Err(tekes_agent_contract::Error::Protocol(msg));
        }
        None => SessionPresetSubmission::Auto,
    };
    let (identity_profile, preset, preset_has_defaults) = match &submission {
        SessionPresetSubmission::Auto => (None, None, false),
        SessionPresetSubmission::IdentityProfile(profile) => (Some(profile.clone()), None, false),
        SessionPresetSubmission::Structured(p) => (None, Some(p.clone()), p.has_defaults()),
    };
    let skip_initial_model_select =
        preset_has_defaults && !default_controls_snap.user_chose_model_controls;
    let execution = if live_tools {
        Some(json!({
            "cwd": cwd,
            "read_roots": [cwd],
            "writable_roots": [cwd],
            "toolchain_roots": ["/bin", "/usr/bin", "/opt/homebrew/bin", "/usr/local/bin"],
            "network": false,
            "allowed_tools": ["read", "write", "edit", "shell"],
            "mcp": []
        }))
    } else {
        None
    };
    let base_req = tekes_agent_contract::CreateSessionRequest {
        project_folders: Vec::new(),
        cwd: Some(cwd.clone()),
        workspace_id: None,
        session_id: None,
        agent_preset: None,
        identity_profile,
        preset,
        execution,
    };
    let (effective_req, a2ui_prompt_applied) = a2ui::prepare_create_request_for_a2ui(
        &runtime,
        &ui,
        &harness_kind,
        a2ui_start_epoch,
        &a2ui_config,
        base_req,
    )
    .await;
    let rpc_id = format!("create-{}", uuid::Uuid::new_v4());
    let session_id = if live_tools
        || a2ui_prompt_applied
        || effective_req.identity_profile.is_some()
        || effective_req.preset.is_some()
    {
        let payload = serde_json::to_value(&effective_req)?;
        let res = runtime.call("session.create", payload, &rpc_id).await?;
        tekes_agent_contract::string(&res, "sessionId")?.to_owned()
    } else {
        runtime.create_session(&cwd, &rpc_id).await?
    };
    {
        let mut guard = ui.lock().expect("run ui lock");
        guard
            .session_controls
            .entry(session_id.clone())
            .or_insert(default_controls_snap);
    }
    let diag = std::env::var("TEKES_SUBMIT_DIAG").as_deref() == Ok("1");
    if !skip_initial_model_select {
        let _ = prep
            .apply_model_if_needed(&runtime, &session_id, diag)
            .await;
    }
    let _ = prep
        .apply_approval_if_needed(&runtime, &session_id, diag)
        .await;
    let epoch = runtime.inspect(|s| s.connection_epoch);
    let created_scope = RunScope::main(endpoint_id.clone(), session_id.clone());
    let (lease_gen, old_lease, prev_a2ui_revoke) = {
        let mut guard = ui.lock().expect("run ui lock");
        if guard.dropped {
            return Err(tekes_agent_contract::Error::Disconnected);
        }
        created_scope.validate()?;
        guard.history_lease_generation = guard.history_lease_generation.saturating_add(1);
        let lease_gen = guard.history_lease_generation;
        guard.desired_history_session = Some(session_id.clone());
        guard.history_acquire_attempted = Some((lease_gen, epoch, session_id.clone()));
        guard.revision = guard.revision.saturating_add(1);
        let old = if guard
            .history_lease
            .as_ref()
            .is_some_and(|l| l.session_id() == session_id)
        {
            None
        } else {
            guard.history_lease.take()
        };
        let prev_a2ui_revoke = guard.a2ui.revoke_if_session_differs_locked(&session_id);
        (lease_gen, old, prev_a2ui_revoke)
    };
    drop(old_lease);
    a2ui::invoke_revoke(prev_a2ui_revoke);
    {
        let pub_guard = selection_publish.lock().expect("selection publish lock");
        let _ = publish_latest_selection_locked(&pub_guard, &ui, &controller);
    }
    a2ui::authorize_created_foreground_session(
        &runtime,
        &controller,
        &ui,
        wake.as_ref(),
        &created_scope,
        a2ui_start_epoch,
        &a2ui_config,
        a2ui_prompt_applied,
    );
    if let Ok(lease) = runtime.acquire_history(&session_id).await {
        let displaced = {
            let mut guard = ui.lock().expect("run ui lock");
            if !guard.dropped
                && guard.history_lease_generation == lease_gen
                && guard.desired_history_session.as_deref() == Some(session_id.as_str())
            {
                guard.history_lease.replace(lease)
            } else {
                Some(lease)
            }
        };
        drop(displaced);
    }
    refresh_controls_async(
        runtime,
        controller,
        Arc::clone(&ui),
        Arc::clone(&wake),
        Some(session_id.clone()),
    )
    .await;
    Ok(session_id)
}

fn truncated_search_query(title: &str) -> &str {
    const MAX_BYTES: usize = 256;
    if title.len() <= MAX_BYTES {
        return title;
    }
    let mut end = MAX_BYTES;
    while end > 0 && !title.is_char_boundary(end) {
        end -= 1;
    }
    &title[..end]
}

fn extract_explicit_title(projection: &SessionProjection, summary: &Value) -> Option<String> {
    let projected = projection
        .projections
        .get("title")
        .map(|v| &v.value)
        .or_else(|| {
            summary
                .get("projections")
                .and_then(|p| p.get("values"))
                .and_then(|values| {
                    values
                        .get("title")
                        .or_else(|| values.get("sessionTitle").and_then(|st| st.get("title")))
                })
        });
    match projected {
        Some(val) => val
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        None => summary
            .get("title")
            .or_else(|| summary.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    }
}

fn build_archived_summary(
    session_id: &str,
    title: Option<&str>,
    cwd: Option<&str>,
    folder: Option<&str>,
    updated_at_ms: i64,
    base: Option<&Value>,
) -> (Value, bool) {
    let mut summary = base
        .and_then(|v| v.as_object().cloned())
        .map(Value::Object)
        .unwrap_or_else(|| json!({}));
    summary["sessionId"] = Value::String(session_id.to_owned());
    summary["status"] = Value::String("archived".to_owned());
    summary["running"] = Value::Bool(false);
    if updated_at_ms > 0 {
        summary["updatedAt"] = json!(updated_at_ms);
    } else if summary.get("updatedAt").is_none() {
        summary["updatedAt"] = json!(0);
    }
    if let Some(cwd) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        summary["cwd"] = Value::String(cwd.to_owned());
    }
    if let Some(folder) = folder.map(str::trim).filter(|s| !s.is_empty()) {
        summary["folder"] = Value::String(folder.to_owned());
    }
    if let Some(values) = summary
        .get_mut("projections")
        .and_then(|p| p.get_mut("values"))
        .and_then(Value::as_object_mut)
    {
        values.remove("title");
        values.remove("sessionTitle");
    }
    let clean_title = title.map(str::trim).filter(|s| !s.is_empty());
    if let Some(title) = clean_title {
        summary["title"] = Value::String(title.to_owned());
    } else if let Some(obj) = summary.as_object_mut() {
        obj.remove("title");
        obj.remove("name");
    }
    (summary, clean_title.is_some())
}

fn pre_archive_summary_from_snapshot(
    store: &MemoryProjectionStore,
    pending_renames: &BTreeMap<String, PendingRename>,
    session_id: &str,
) -> Option<(Value, bool)> {
    let projection = store.sessions.get(session_id)?;
    let summary = projection.summary.as_ref()?;
    let auth_title = authoritative_title_info(projection);
    let pending_title = pending_renames
        .get(session_id)
        .filter(|pending| {
            !pending_rename_is_retired_fields(
                pending,
                store.connection_epoch,
                auth_title.as_ref().map(|(t, s)| (t.as_str(), *s)),
            )
        })
        .map(|pending| pending.title.clone());
    let title = pending_title.or_else(|| extract_explicit_title(projection, summary));
    let cwd = summary.get("cwd").and_then(Value::as_str);
    let folder = summary.get("folder").and_then(Value::as_str);
    let updated_at_ms = normalize_timestamp_ms(summary["updatedAt"].as_f64().unwrap_or(0.0));
    Some(build_archived_summary(
        session_id,
        title.as_deref(),
        cwd,
        folder,
        updated_at_ms,
        Some(summary),
    ))
}

fn hint_from_archived_summary(
    endpoint_id: &str,
    session_id: &str,
    summary: &Value,
) -> HarnessArchivedHint {
    HarnessArchivedHint {
        endpoint_id: endpoint_id.to_owned(),
        session_id: session_id.to_owned(),
        title: summary
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        cwd: summary
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        folder: summary
            .get("folder")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        updated_at_ms: normalize_timestamp_ms(summary["updatedAt"].as_f64().unwrap_or(0.0)),
    }
}

fn record_confirmed_archive_locked(
    guard: &mut RunUiState,
    primary_sid: &str,
    response: Option<&Value>,
    epoch: u64,
    primary_absent_or_archived: bool,
) -> Vec<HarnessArchivedHint> {
    let mut archived_ids: Vec<String> = response
        .and_then(|v| v.get("archivedSessionIds"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if archived_ids.is_empty() || !archived_ids.iter().any(|id| id == primary_sid) {
        archived_ids.push(primary_sid.to_owned());
    }
    let pre_summary = guard.pending_archive_summaries.remove(primary_sid);
    let endpoint_id = guard.endpoint_id.clone();
    let mut hints = Vec::with_capacity(archived_ids.len());
    for id in archived_ids {
        let absent_or_archived = if id == primary_sid {
            primary_absent_or_archived
        } else {
            true
        };
        let (summary, has_queryable_title) = if id == primary_sid {
            if let Some(captured) = pre_summary.clone() {
                captured
            } else if let Some(existing) = guard.archived_records.get(&id) {
                (existing.summary.clone(), existing.has_queryable_title)
            } else {
                build_archived_summary(&id, None, None, None, 0, None)
            }
        } else if let Some(existing) = guard.archived_records.get(&id) {
            (existing.summary.clone(), existing.has_queryable_title)
        } else {
            build_archived_summary(&id, None, None, None, 0, None)
        };
        hints.push(hint_from_archived_summary(&endpoint_id, &id, &summary));
        guard.archived_records.insert(
            id,
            ArchivedSessionRecord {
                summary,
                has_queryable_title,
                verified_epoch: Some(epoch),
                verifying_epoch: None,
                confirmed_in_process: true,
                confirmed_absent_or_archived_in_runtime: absent_or_archived,
                persisted_hint: false,
            },
        );
    }
    hints
}

fn is_cursor_stale_error(err: &tekes_agent_contract::Error) -> bool {
    let msg = err.to_string().to_lowercase();
    msg.contains("cursor-stale") || (msg.contains("cursor") && msg.contains("stale"))
}

fn persist_archive_hints(
    store: Option<&ThreadPreferences>,
    to_save: Vec<HarnessArchivedHint>,
    to_remove: Option<(String, String)>,
) {
    let Some(store) = store else {
        return;
    };
    if let Some((endpoint_id, session_id)) = to_remove {
        let _ = store.remove_harness_archived_hint(&endpoint_id, &session_id);
    }
    if !to_save.is_empty() {
        let _ = store.record_harness_archived_hints(to_save);
    }
}

fn parse_rfc3339_ms(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    let (date_part, rest) = trimmed.split_once(['T', 't'])?;
    let mut date_it = date_part.split('-');
    let year: i64 = date_it.next()?.parse().ok()?;
    let month: i64 = date_it.next()?.parse().ok()?;
    let day: i64 = date_it.next()?.parse().ok()?;
    if date_it.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let (time_part, offset_secs) = if let Some(stripped) = rest.strip_suffix(['Z', 'z']) {
        (stripped, 0i64)
    } else if let Some(idx) = rest.rfind(['+', '-']) {
        let (t, off) = rest.split_at(idx);
        let sign = if off.starts_with('+') { 1i64 } else { -1i64 };
        let (hh, mm) = off[1..].split_once(':')?;
        let oh: i64 = hh.parse().ok()?;
        let om: i64 = mm.parse().ok()?;
        if !(0..=23).contains(&oh) || !(0..=59).contains(&om) {
            return None;
        }
        (t, sign * (oh * 3600 + om * 60))
    } else {
        return None;
    };

    let (hms, frac_ms) = match time_part.split_once('.') {
        Some((hms, frac)) => {
            if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let mut ms = 0i64;
            let bytes = frac.as_bytes();
            for i in 0..3 {
                let digit = bytes.get(i).map(|b| i64::from(b - b'0')).unwrap_or(0);
                ms = ms * 10 + digit;
            }
            (hms, ms)
        }
        None => (time_part, 0i64),
    };
    let mut hms_it = hms.split(':');
    let hour: i64 = hms_it.next()?.parse().ok()?;
    let minute: i64 = hms_it.next()?.parse().ok()?;
    let second: i64 = hms_it.next()?.parse().ok()?;
    if hms_it.next().is_some()
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }

    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second - offset_secs;
    Some(secs * 1000 + frac_ms)
}

fn reconcile_archived_records(
    runtime: &Arc<SessionRuntime>,
    ui: &Arc<Mutex<RunUiState>>,
    wake: &Arc<dyn UiWakeNotifier>,
    handle: &Handle,
) {
    let candidate_ids: Vec<String> = {
        let guard = ui.lock().expect("run ui lock");
        if guard.dropped || guard.archived_records.is_empty() {
            return;
        }
        guard.archived_records.keys().cloned().collect()
    };
    let (is_ready, epoch, supports_search, runtime_states) = runtime.inspect(|store| {
        let states: Vec<(String, bool, bool)> = candidate_ids
            .iter()
            .map(|sid| {
                let (present, archived) = authoritative_archived_info(store, sid);
                (sid.clone(), present, archived)
            })
            .collect();
        (
            store.connection == ConnectionState::Ready && store.ready(),
            store.connection_epoch,
            store.endpoint_capabilities.supports("thread.search"),
            states,
        )
    });

    let mut to_remove_hints = Vec::new();
    let mut to_verify = Vec::new();
    let (hint_store, changed) = {
        let mut guard = ui.lock().expect("run ui lock");
        if guard.dropped {
            return;
        }
        let mut changed = false;
        let endpoint_id = guard.endpoint_id.clone();
        for (sid, present, auth_archived) in runtime_states {
            if !present || auth_archived {
                if let Some(record) = guard.archived_records.get_mut(&sid) {
                    record.confirmed_absent_or_archived_in_runtime = true;
                }
            } else {
                let should_prune = !guard.pending_archive_ops.contains_key(&sid)
                    && !guard.uncertain_archives.contains_key(&sid)
                    && guard.archived_records.get(&sid).is_some_and(|record| {
                        record.confirmed_absent_or_archived_in_runtime
                            || record.verified_epoch != Some(epoch)
                    });
                if should_prune && guard.archived_records.remove(&sid).is_some() {
                    to_remove_hints.push((endpoint_id.clone(), sid));
                    changed = true;
                }
            }
        }
        if is_ready && supports_search {
            for (sid, record) in &mut guard.archived_records {
                if record.verified_epoch == Some(epoch) || record.verifying_epoch == Some(epoch) {
                    continue;
                }
                if record.has_queryable_title {
                    if let Some(title) = record.summary.get("title").and_then(Value::as_str) {
                        let query = truncated_search_query(title.trim());
                        if !query.is_empty() {
                            record.verifying_epoch = Some(epoch);
                            to_verify.push((sid.clone(), query.to_owned(), true));
                        }
                    }
                } else if record.persisted_hint
                    || !record.confirmed_in_process
                    || record.verified_epoch.is_some()
                {
                    record.verifying_epoch = Some(epoch);
                    to_verify.push((sid.clone(), UNTITLED_ARCHIVE_VERIFY_QUERY.to_owned(), false));
                } else if record.confirmed_in_process {
                    record.verified_epoch = Some(epoch);
                }
            }
        }
        if changed {
            guard.revision = guard.revision.saturating_add(1);
        }
        (guard.archived_hint_store.clone(), changed)
    };

    if let Some(store) = hint_store.as_deref() {
        for (endpoint_id, sid) in to_remove_hints {
            let _ = store.remove_harness_archived_hint(&endpoint_id, &sid);
        }
    }
    if changed {
        wake.wake();
    }
    if to_verify.is_empty() {
        return;
    }

    let runtime = Arc::clone(runtime);
    let ui = Arc::clone(ui);
    let wake = Arc::clone(wake);
    handle.spawn(async move {
        let mut any_changed = false;
        for (sid, query, had_title) in to_verify {
            let still_same_epoch = runtime.inspect(|store| {
                store.connection == ConnectionState::Ready
                    && store.ready()
                    && store.connection_epoch == epoch
            });
            if !still_same_epoch {
                break;
            }
            let rpc_id = format!("verify-archived-{}", uuid::Uuid::new_v4());
            let payload = json!({
                "query": query,
                "sessionId": sid,
                "visibility": "archived",
                "limit": 10,
            });
            let result = runtime
                .call_at_epoch(epoch, "thread.search", payload, &rpc_id)
                .await;
            let (same_epoch, (present, auth_archived)) = runtime.inspect(|store| {
                (
                    store.connection_epoch == epoch,
                    authoritative_archived_info(store, &sid),
                )
            });
            if !same_epoch {
                break;
            }
            let became_active_in_runtime = present && !auth_archived;
            match result {
                Ok(value) => {
                    let matched = value
                        .get("results")
                        .and_then(Value::as_array)
                        .and_then(|arr| {
                            arr.iter().find(|item| {
                                item.get("session_id").and_then(Value::as_str) == Some(sid.as_str())
                                    && item.get("archived").and_then(Value::as_bool) == Some(true)
                            })
                        });
                    let digest = value.get("catalogDigest").and_then(Value::as_str);
                    let confirmed_archived_by_digest = digest
                        .is_some_and(|d| d != EMPTY_THREAD_SEARCH_CATALOG_DIGEST)
                        || (digest.is_none() && !had_title);
                    let mut hint_to_save = None;
                    let mut hint_to_remove = None;
                    let hint_store = {
                        let mut guard = ui.lock().expect("run ui lock");
                        let endpoint_id = guard.endpoint_id.clone();
                        if became_active_in_runtime {
                            if !guard.pending_archive_ops.contains_key(&sid)
                                && !guard.uncertain_archives.contains_key(&sid)
                                && guard.archived_records.remove(&sid).is_some()
                            {
                                hint_to_remove = Some((endpoint_id, sid.clone()));
                                guard.revision = guard.revision.saturating_add(1);
                                any_changed = true;
                            } else if let Some(record) = guard.archived_records.get_mut(&sid)
                                && record.verifying_epoch == Some(epoch)
                            {
                                record.verifying_epoch = None;
                            }
                        } else if let Some(item) = matched {
                            if let Some(existing) = guard.archived_records.get(&sid) {
                                let existing_summary = existing.summary.clone();
                                let existing_persisted = existing.persisted_hint;
                                let title = item.get("title").and_then(Value::as_str);
                                let updated_ms = item
                                    .get("updated_at")
                                    .and_then(Value::as_str)
                                    .and_then(parse_rfc3339_ms)
                                    .unwrap_or(0);
                                let (summary, has_queryable_title) = build_archived_summary(
                                    &sid,
                                    title,
                                    None,
                                    None,
                                    updated_ms,
                                    Some(&existing_summary),
                                );
                                hint_to_save =
                                    Some(hint_from_archived_summary(&endpoint_id, &sid, &summary));
                                let existing_absent =
                                    existing.confirmed_absent_or_archived_in_runtime;
                                guard.archived_records.insert(
                                    sid.clone(),
                                    ArchivedSessionRecord {
                                        summary,
                                        has_queryable_title,
                                        verified_epoch: Some(epoch),
                                        verifying_epoch: None,
                                        confirmed_in_process: true,
                                        confirmed_absent_or_archived_in_runtime: existing_absent,
                                        persisted_hint: existing_persisted,
                                    },
                                );
                                guard.revision = guard.revision.saturating_add(1);
                                any_changed = true;
                            }
                        } else if confirmed_archived_by_digest {
                            if let Some(record) = guard.archived_records.get_mut(&sid) {
                                record.verified_epoch = Some(epoch);
                                record.verifying_epoch = None;
                                record.confirmed_in_process = true;
                                record.confirmed_absent_or_archived_in_runtime = true;
                                guard.revision = guard.revision.saturating_add(1);
                                any_changed = true;
                            }
                        } else if !guard.pending_archive_ops.contains_key(&sid)
                            && !guard.uncertain_archives.contains_key(&sid)
                            && guard.archived_records.get(&sid).is_some_and(|r| {
                                r.verifying_epoch == Some(epoch) && r.verified_epoch != Some(epoch)
                            })
                        {
                            guard.archived_records.remove(&sid);
                            hint_to_remove = Some((endpoint_id, sid.clone()));
                            guard.revision = guard.revision.saturating_add(1);
                            any_changed = true;
                        } else if let Some(record) = guard.archived_records.get_mut(&sid)
                            && record.verifying_epoch == Some(epoch)
                        {
                            record.verifying_epoch = None;
                        }
                        guard.archived_hint_store.clone()
                    };
                    persist_archive_hints(
                        hint_store.as_deref(),
                        hint_to_save.into_iter().collect(),
                        hint_to_remove,
                    );
                }
                Err(_) => {
                    let mut guard = ui.lock().expect("run ui lock");
                    if let Some(record) = guard.archived_records.get_mut(&sid)
                        && record.verifying_epoch == Some(epoch)
                    {
                        record.verifying_epoch = None;
                    }
                }
            }
        }
        if any_changed {
            wake.wake();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use futures_util::{StreamExt, stream};
    use std::time::Duration;
    use tekes_agent_contract::{
        EndpointCapabilities, EndpointConnector, FrameStream, HistoryPage, HistoryRequest,
        HostDescription, SessionEndpoint, StreamTarget, unsupported,
    };

    struct IdleTestConnector;

    #[async_trait]
    impl EndpointConnector for IdleTestConnector {
        async fn connect(&self) -> Result<Arc<dyn SessionEndpoint>> {
            Ok(Arc::new(IdleTestEndpoint {
                host: serde_json::from_value(json!({
                    "protocolVersion": 4,
                    "product": {"name": "Kernel", "version": "0.9.24"},
                    "capabilities": ["session-journal", "actionable-sync", "session-control-sync", "session-inventory-sync"],
                    "cwd": "/fixture",
                    "home": "/fixture",
                    "attachedSessions": 0,
                    "canOpenPath": false
                }))
                .unwrap(),
            }))
        }
    }

    struct IdleTestEndpoint {
        host: HostDescription,
    }

    #[async_trait]
    impl SessionEndpoint for IdleTestEndpoint {
        fn identity(&self) -> &str {
            "idle-test"
        }
        fn host(&self) -> &HostDescription {
            &self.host
        }
        fn capabilities(&self) -> EndpointCapabilities {
            EndpointCapabilities::default()
        }
        async fn follow(&self, target: StreamTarget) -> Result<FrameStream> {
            match target {
                StreamTarget::SessionInventory => Ok(Box::pin(
                    stream::once(async {
                        Ok(json!({
                            "type": "baseline",
                            "generation": "g",
                            "snapshot": {
                                "items": [
                                    {"sessionId": "a", "running": false, "blank": false, "updatedAt": 10},
                                    {"sessionId": "b", "running": false, "blank": false, "updatedAt": 20},
                                    {"sessionId": "c", "running": false, "blank": false, "updatedAt": 30}
                                ]
                            }
                        }))
                    })
                    .chain(stream::pending()),
                )),
                StreamTarget::SessionControl => Ok(Box::pin(
                    stream::once(async {
                        Ok(json!({"type": "baseline", "generation": "g", "snapshot": {"queues": [], "jobs": [], "projections": []}}))
                    })
                    .chain(stream::pending()),
                )),
                StreamTarget::Actionables => Ok(Box::pin(
                    stream::once(async { Ok(json!({"type": "reset", "generation": "g"})) })
                        .chain(stream::pending()),
                )),
                StreamTarget::SessionJournal { address, .. } => {
                    let entries: Vec<Value> = (0..128)
                        .map(|i| {
                            json!({"event": {"type": "user/message", "seq": i, "time": i + 1, "data": {"text": "payload"}}})
                        })
                        .collect();
                    Ok(Box::pin(
                        stream::once(async move {
                            Ok(json!({
                                "type": "snapshot",
                                "snapshot": {
                                    "sessionId": address.session_id,
                                    "generation": "g",
                                    "throughSequence": 127,
                                    "windowLimit": 200,
                                    "entries": entries,
                                    "hasMoreBefore": false
                                }
                            }))
                        })
                        .chain(stream::pending()),
                    ))
                }
                _ => Err(unsupported("unsupported stream")),
            }
        }
        async fn history_page(&self, _: HistoryRequest) -> Result<HistoryPage> {
            Err(unsupported("unsupported"))
        }
        async fn respond(&self, _: &str, _: i64, _: Value) -> Result<()> {
            Ok(())
        }
        async fn call(&self, _: &str, _: Value, _: &str) -> Result<Value> {
            Ok(json!({}))
        }
        async fn close(&self) {}
    }

    #[test]
    fn reconcile_sidebar_overrides_is_noop_without_revision_bump_when_idle() {
        // ui_revision also includes background controller and runtime publications.
        // Drive those tasks only inside block_on so the two idle reads are isolated.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (runtime, lease) = rt.block_on(async {
            let runtime = Arc::new(SessionRuntime::spawn(
                "idle-test",
                Arc::new(IdleTestConnector),
            ));
            runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
            let lease = runtime.acquire_history("a").await.unwrap();
            (runtime, lease)
        });
        let controller =
            rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
        let binding = {
            let _guard = rt.enter();
            RunWorkbenchBinding::new(
                "idle-test",
                Arc::clone(&runtime),
                controller,
                rt.handle().clone(),
                Arc::new(crate::NoopWakeNotifier),
            )
        };
        let rev_before = binding.ui_revision();
        reconcile_sidebar_overrides(&runtime, &binding.ui);
        assert_eq!(binding.ui_revision(), rev_before);
        drop(lease);
        rt.block_on(runtime.stop()).unwrap();
    }

    #[test]
    fn parse_rfc3339_and_query_truncation_preserve_utc_and_utf8_boundaries() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_ms("2026-12-01T01:49:39.572Z"),
            parse_rfc3339_ms("2026-12-01T09:49:39.572+08:00")
        );
        let chinese = "中文测试".repeat(40);
        let truncated = truncated_search_query(&chinese);
        assert!(truncated.len() <= 256);
        assert!(std::str::from_utf8(truncated.as_bytes()).is_ok());
    }

    #[test]
    fn pending_rename_survives_unrelated_as_of_seq_bumps_until_confirmed_seq() {
        let mut pending = PendingRename {
            op_id: 1,
            title: "Beta Manual Rename".to_owned(),
            start_epoch: 1,
            baseline_seq: Some(3),
            baseline_title: "UI_B_MANUAL".to_owned(),
            confirmed_seq: None,
            in_flight: true,
        };
        assert!(!pending_rename_is_retired_fields(
            &pending,
            1,
            Some(("UI_B_MANUAL", Some(11))),
        ));
        pending.confirmed_seq = Some(12);
        pending.in_flight = false;
        assert!(!pending_rename_is_retired_fields(
            &pending,
            1,
            Some(("Auto Title Before Confirmed Seq", Some(11))),
        ));
        assert!(pending_rename_is_retired_fields(
            &pending,
            1,
            Some(("Beta Manual Rename", Some(12))),
        ));
        let external = PendingRename {
            op_id: 2,
            title: "Local Draft".to_owned(),
            start_epoch: 1,
            baseline_seq: Some(3),
            baseline_title: "UI_B_MANUAL".to_owned(),
            confirmed_seq: None,
            in_flight: true,
        };
        assert!(pending_rename_is_retired_fields(
            &external,
            1,
            Some(("External Authoritative Title", Some(11))),
        ));
    }

    #[test]
    fn live_verified_submission_preparation_protects_external_changes_and_errors() {
        use std::sync::{Arc, Mutex};
        use tekes_agent_contract::{Error, HostDescription, SessionEndpoint, StreamTarget};

        #[derive(Default)]
        struct ServerState {
            provider: String,
            model: String,
            effort: Option<String>,
            mode: String,
            fail_method: Option<String>,
            calls: Vec<String>,
        }

        struct LivePrepEndpoint {
            state: Arc<Mutex<ServerState>>,
        }

        #[async_trait]
        impl SessionEndpoint for LivePrepEndpoint {
            fn identity(&self) -> &str {
                "live-prep"
            }
            fn host(&self) -> &HostDescription {
                static HOST: std::sync::OnceLock<HostDescription> = std::sync::OnceLock::new();
                HOST.get_or_init(|| {
                    serde_json::from_value(json!({
                        "protocolVersion": 4,
                        "product": {"name": "Kernel", "version": "0.9.24"},
                        "capabilities": ["session-journal", "actionable-sync", "session-control-sync", "session-inventory-sync"],
                        "cwd": "/fixture",
                        "home": "/fixture",
                        "attachedSessions": 0,
                        "canOpenPath": false
                    }))
                    .unwrap()
                })
            }
            fn capabilities(&self) -> EndpointCapabilities {
                EndpointCapabilities::methods(&[
                    "session.models",
                    "session.selectModel",
                    "approvals.mode",
                    "approvals.select",
                    "session.prompt",
                ])
            }
            async fn follow(&self, target: StreamTarget) -> Result<FrameStream> {
                match target {
                    StreamTarget::SessionInventory => Ok(Box::pin(
                        stream::once(async {
                            Ok(json!({
                                "type": "baseline",
                                "generation": "g",
                                "snapshot": { "items": [{"sessionId": "s1", "running": false, "blank": false, "updatedAt": 10}] }
                            }))
                        })
                        .chain(stream::pending()),
                    )),
                    StreamTarget::SessionControl => Ok(Box::pin(
                        stream::once(async {
                            Ok(json!({"type": "baseline", "generation": "g", "snapshot": {"queues": [], "jobs": [], "projections": []}}))
                        })
                        .chain(stream::pending()),
                    )),
                    StreamTarget::Actionables => Ok(Box::pin(
                        stream::once(async { Ok(json!({"type": "reset", "generation": "g"})) })
                            .chain(stream::pending()),
                    )),
                    _ => Ok(Box::pin(stream::pending())),
                }
            }
            async fn history_page(&self, _: HistoryRequest) -> Result<HistoryPage> {
                Err(unsupported("unsupported"))
            }
            async fn respond(&self, _: &str, _: i64, _: Value) -> Result<()> {
                Ok(())
            }
            async fn call(&self, method: &str, payload: Value, _: &str) -> Result<Value> {
                let mut s = self.state.lock().unwrap();
                s.calls.push(method.to_owned());
                if s.fail_method.as_deref() == Some(method) {
                    return Err(Error::Transport(format!("injected failure in {method}")));
                }
                match method {
                    "session.models" => Ok(json!({
                        "current": {
                            "provider": s.provider,
                            "model": s.model,
                            "reasoningEffort": s.effort,
                        },
                        "providers": [{
                            "id": s.provider,
                            "models": [{
                                "id": s.model,
                                "reasoning": {
                                    "efforts": ["low", "medium", "high"]
                                }
                            }, {"id": "plain-chat"}]
                        }]
                    })),
                    "session.selectModel" => {
                        s.provider = payload["provider"].as_str().unwrap().to_owned();
                        s.model = payload["model"].as_str().unwrap().to_owned();
                        s.effort = payload
                            .get("reasoningEffort")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        Ok(json!({"ok": true}))
                    }
                    "approvals.mode" => Ok(json!({"mode": s.mode})),
                    "approvals.select" => {
                        s.mode = payload["mode"].as_str().unwrap().to_owned();
                        Ok(json!({"mode": s.mode}))
                    }
                    other => Err(unsupported(other)),
                }
            }
            async fn close(&self) {}
        }

        struct StaticConnector(Arc<dyn SessionEndpoint>);
        #[async_trait]
        impl EndpointConnector for StaticConnector {
            async fn connect(&self) -> Result<Arc<dyn SessionEndpoint>> {
                Ok(Arc::clone(&self.0))
            }
        }

        let rt = tokio::runtime::Runtime::new().unwrap();
        let state = Arc::new(Mutex::new(ServerState {
            provider: "openai-main".into(),
            model: "gpt-5".into(),
            effort: Some("medium".into()),
            mode: "workspace-write".into(),
            fail_method: None,
            calls: Vec::new(),
        }));
        let ep: Arc<dyn SessionEndpoint> = Arc::new(LivePrepEndpoint {
            state: Arc::clone(&state),
        });
        let session = {
            let _g = rt.enter();
            Arc::new(SessionRuntime::spawn(
                "live-prep",
                Arc::new(StaticConnector(ep)),
            ))
        };
        rt.block_on(session.wait_ready(Duration::from_secs(2)))
            .unwrap();
        let scope = RunScope::main("live-prep", "s1");
        let prep = RunSubmissionPreparation {
            provider: Some("openai-main".into()),
            model: "gpt-5".into(),
            effort_id: Some("medium".into()),
            approval_mode: Some("workspace-write".into()),
        };

        // 1. Matching live state: read-only checks run, write RPCs are skipped.
        rt.block_on(async {
            let dummy = tekes_agent_presentation::RunController::new(Arc::clone(&session))
                .unwrap()
                .prepare_inputs(
                    &ComposerDestination::run(scope.clone()),
                    PromptMode::Queue,
                    false,
                );
            let _ = dummy;
            assert!(
                !prep
                    .apply_model_if_needed(&session, "s1", false)
                    .await
                    .unwrap()
            );
            assert!(
                !prep
                    .apply_approval_if_needed(&session, "s1", false)
                    .await
                    .unwrap()
            );
        });
        assert_eq!(
            state.lock().unwrap().calls,
            vec!["session.models", "approvals.mode"]
        );

        // A new non-reasoning draft must not inherit the prior model's effort.
        let plain = RunSubmissionPreparation {
            model: "plain-chat".to_owned(),
            provider: prep.provider.clone(),
            effort_id: prep.effort_id.clone(),
            approval_mode: None,
        };
        assert!(
            rt.block_on(plain.apply_model_if_needed(&session, "s1", false))
                .unwrap()
        );
        {
            let mut s = state.lock().unwrap();
            assert_eq!(s.model, "plain-chat");
            assert_eq!(s.effort, None);
            s.model = prep.model.clone();
        }

        // 2. External mutation of approval mode & effort on SAME epoch triggers writes.
        {
            let mut s = state.lock().unwrap();
            s.calls.clear();
            s.mode = "read-only".into();
            s.effort = Some("low".into());
        }
        rt.block_on(async {
            assert!(
                prep.apply_model_if_needed(&session, "s1", false)
                    .await
                    .unwrap()
            );
            assert!(
                prep.apply_approval_if_needed(&session, "s1", false)
                    .await
                    .unwrap()
            );
        });
        assert_eq!(
            state.lock().unwrap().calls,
            vec![
                "session.models",
                "session.selectModel",
                "approvals.mode",
                "approvals.select",
            ]
        );
        assert_eq!(state.lock().unwrap().mode, "workspace-write");
        assert_eq!(state.lock().unwrap().effort.as_deref(), Some("medium"));

        // 3. Any preparation error fails loudly with zero prompt calls; retry succeeds.
        for bad in [
            "session.models",
            "session.selectModel",
            "approvals.mode",
            "approvals.select",
        ] {
            {
                let mut s = state.lock().unwrap();
                s.calls.clear();
                s.fail_method = Some(bad.to_owned());
                if bad == "session.selectModel" {
                    s.model = "other-model".into();
                }
                if bad == "approvals.select" {
                    s.mode = "read-only".into();
                }
            }
            let res = rt.block_on(async {
                prep.apply_model_if_needed(&session, "s1", false).await?;
                prep.apply_approval_if_needed(&session, "s1", false).await?;
                Ok::<(), Error>(())
            });
            assert!(res.is_err(), "expected error for injected {bad}");
            assert!(
                !state
                    .lock()
                    .unwrap()
                    .calls
                    .iter()
                    .any(|c| c == "session.prompt")
            );
        }
        {
            let mut s = state.lock().unwrap();
            s.fail_method = None;
            s.calls.clear();
        }
        rt.block_on(async {
            prep.apply_model_if_needed(&session, "s1", false)
                .await
                .unwrap();
            prep.apply_approval_if_needed(&session, "s1", false)
                .await
                .unwrap();
        });
        assert_eq!(state.lock().unwrap().model, "gpt-5");
        assert_eq!(state.lock().unwrap().mode, "workspace-write");
    }

    #[test]
    fn pi_context_observed_filters_streaming_noise_and_tracks_occupancy_transitions() {
        let base = PiContextObserved {
            journal_ready: false,
            running: false,
            conversation_generation: Some("g-1".to_owned()),
            leaf_id: Some("e-1".to_owned()),
            last_entry_id: Some("e-1".to_owned()),
            native_session_id: None,
            model_provider: None,
            model_id: None,
            model_context_window: None,
            message_count: Some(2),
            is_compacting: Some(false),
        };
        assert!(!base.should_refresh_for(&base));
        assert!(!base.should_clear_cached_usage_for(&base));

        let mut running = base.clone();
        running.running = true;
        assert!(!base.should_refresh_for(&running));
        assert!(running.should_refresh_for(&base));
        assert!(!running.should_clear_cached_usage_for(&base));

        let mut ready = base.clone();
        ready.journal_ready = true;
        assert!(base.should_refresh_for(&ready));
        assert!(!base.should_clear_cached_usage_for(&ready));

        let mut leaf = ready.clone();
        leaf.leaf_id = Some("e-2".to_owned());
        assert!(ready.should_refresh_for(&leaf));

        let mut last = ready.clone();
        last.last_entry_id = Some("e-2".to_owned());
        assert!(ready.should_refresh_for(&last));

        let mut compacting = ready.clone();
        compacting.is_compacting = Some(true);
        assert!(!ready.should_refresh_for(&compacting));
        assert!(!ready.should_clear_cached_usage_for(&compacting));
        assert!(compacting.should_refresh_for(&ready));
        assert!(compacting.should_clear_cached_usage_for(&ready));

        let mut known_model = ready.clone();
        known_model.model_provider = Some("openai".to_owned());
        known_model.model_id = Some("gpt-5".to_owned());
        known_model.model_context_window = Some(200_000);
        assert!(ready.should_refresh_for(&known_model));
        assert!(!ready.should_clear_cached_usage_for(&known_model));

        let mut switched_model = known_model.clone();
        switched_model.model_id = Some("gpt-5-mini".to_owned());
        assert!(known_model.should_refresh_for(&switched_model));
        assert!(known_model.should_clear_cached_usage_for(&switched_model));

        let mut switched_window = known_model.clone();
        switched_window.model_context_window = Some(1_000_000);
        assert!(known_model.should_refresh_for(&switched_window));
        assert!(known_model.should_clear_cached_usage_for(&switched_window));
    }

    #[test]
    fn pi_context_usage_skips_streaming_spam_fences_stale_same_epoch_and_coalesces_final() {
        use std::collections::VecDeque;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tekes_agent_contract::SessionContentKind;
        use tokio::sync::{Notify, broadcast};

        struct StatsGate {
            started: Option<Arc<Notify>>,
            release: Option<Arc<Notify>>,
            response: Value,
        }

        struct ScriptedPiState {
            attempts: AtomicUsize,
            stats_calls: AtomicUsize,
            stats_responses: Mutex<VecDeque<StatsGate>>,
            default_stats: Mutex<BTreeMap<String, Value>>,
            inv_tx: broadcast::Sender<Value>,
            conv_tx: broadcast::Sender<(String, Value)>,
        }

        struct ScriptedPiConnector(Arc<ScriptedPiState>);
        struct ScriptedPiEndpoint {
            state: Arc<ScriptedPiState>,
            generation: String,
            host: HostDescription,
        }

        fn make_conv_frame(
            kind: &str,
            session_id: &str,
            generation: &str,
            leaf_id: &str,
            is_streaming: bool,
            event: Option<Value>,
        ) -> Value {
            let mut frame = json!({
                "type": kind,
                "generation": generation,
                "snapshot": {
                    "sessionId": session_id,
                    "generation": generation,
                    "leafId": leaf_id,
                    "entries": [
                        {
                            "id": leaf_id,
                            "type": "message",
                            "message": { "role": "assistant", "content": [] }
                        }
                    ],
                    "hasMoreBefore": false,
                    "isStreaming": is_streaming,
                    "state": {
                        "sessionId": session_id,
                        "model": {
                            "provider": "openai",
                            "id": "gpt-5",
                            "contextWindow": 200_000
                        },
                        "isCompacting": false
                    }
                }
            });
            if let Some(ev) = event {
                frame["event"] = ev;
            }
            frame
        }

        #[async_trait]
        impl EndpointConnector for ScriptedPiConnector {
            async fn connect(&self) -> Result<Arc<dyn SessionEndpoint>> {
                let state = Arc::clone(&self.0);
                let attempt = state.attempts.fetch_add(1, Ordering::SeqCst) + 1;
                let host = serde_json::from_value(json!({
                    "protocolVersion": 4,
                    "product": { "name": "Pi", "version": "1.3.0" },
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
                .unwrap();
                Ok(Arc::new(ScriptedPiEndpoint {
                    state,
                    generation: format!("g-{attempt}"),
                    host,
                }))
            }
        }

        #[async_trait]
        impl SessionEndpoint for ScriptedPiEndpoint {
            fn identity(&self) -> &str {
                "pi-local"
            }
            fn host(&self) -> &HostDescription {
                &self.host
            }
            fn capabilities(&self) -> EndpointCapabilities {
                EndpointCapabilities::methods(&["pi.getSessionStats", "session.selectModel"])
            }
            fn content_kind(&self) -> SessionContentKind {
                SessionContentKind::NativeConversation
            }
            async fn follow(&self, target: StreamTarget) -> Result<FrameStream> {
                let generation = self.generation.clone();
                match target {
                    StreamTarget::SessionInventory => {
                        let rx = self.state.inv_tx.subscribe();
                        let baseline = json!({
                            "type": "baseline",
                            "generation": generation,
                            "snapshot": {
                                "items": [
                                    {"sessionId": "pi-a", "running": false, "blank": false, "updatedAt": 10},
                                    {"sessionId": "pi-b", "running": false, "blank": false, "updatedAt": 20}
                                ]
                            }
                        });
                        let updates =
                            stream::unfold((rx, generation), |(mut rx, generation)| async move {
                                rx.recv().await.ok().map(|mut frame| {
                                    frame["generation"] = json!(generation);
                                    (Ok(frame), (rx, generation))
                                })
                            });
                        Ok(Box::pin(
                            stream::once(async { Ok(baseline) }).chain(updates),
                        ))
                    }
                    StreamTarget::SessionControl => Ok(Box::pin(
                        stream::once(async move {
                            Ok(json!({
                                "type": "baseline",
                                "generation": generation,
                                "snapshot": { "queues": [], "jobs": [], "projections": [] }
                            }))
                        })
                        .chain(stream::pending()),
                    )),
                    StreamTarget::Actionables => Ok(Box::pin(
                        stream::once(async move {
                            Ok(json!({ "type": "reset", "generation": generation }))
                        })
                        .chain(stream::pending()),
                    )),
                    StreamTarget::SessionConversation { address, .. } => {
                        let sid = address.session_id;
                        let rx = self.state.conv_tx.subscribe();
                        let baseline =
                            make_conv_frame("conversation", &sid, &generation, "e-0", false, None);
                        let updates = stream::unfold(
                            (rx, sid, generation),
                            |(mut rx, sid, generation)| async move {
                                loop {
                                    match rx.recv().await {
                                        Ok((target_sid, mut frame)) if target_sid == sid => {
                                            if matches!(
                                                frame["type"].as_str(),
                                                Some(
                                                    "conversation-update"
                                                        | "conversation"
                                                        | "native-event"
                                                )
                                            ) {
                                                frame["generation"] = json!(generation);
                                                if frame["type"] != "native-event" {
                                                    frame["snapshot"]["generation"] =
                                                        json!(generation);
                                                }
                                            }
                                            return Some((Ok(frame), (rx, sid, generation)));
                                        }
                                        Ok(_) => continue,
                                        Err(_) => return None,
                                    }
                                }
                            },
                        );
                        Ok(Box::pin(
                            stream::once(async { Ok(baseline) }).chain(updates),
                        ))
                    }
                    _ => Err(unsupported("unsupported stream")),
                }
            }
            async fn history_page(&self, _: HistoryRequest) -> Result<HistoryPage> {
                Err(unsupported("unsupported"))
            }
            async fn respond(&self, _: &str, _: i64, _: Value) -> Result<()> {
                Ok(())
            }
            async fn call(&self, method: &str, payload: Value, _: &str) -> Result<Value> {
                match method {
                    "pi.getSessionStats" => {
                        self.state.stats_calls.fetch_add(1, Ordering::SeqCst);
                        let sid = payload["sessionId"].as_str().unwrap_or_default().to_owned();
                        let scripted = self.state.stats_responses.lock().unwrap().pop_front();
                        if let Some(gate) = scripted {
                            if let Some(started) = gate.started {
                                started.notify_one();
                            }
                            if let Some(release) = gate.release {
                                release.notified().await;
                            }
                            Ok(gate.response)
                        } else {
                            let response = self
                                .state
                                .default_stats
                                .lock()
                                .unwrap()
                                .get(&sid)
                                .cloned()
                                .unwrap_or_else(|| json!({ "tokens": { "input": 100 } }));
                            Ok(response)
                        }
                    }
                    "session.selectModel" => Ok(json!({
                        "selected": {
                            "provider": payload["provider"],
                            "model": payload["model"]
                        }
                    })),
                    _ => Ok(json!({})),
                }
            }
            async fn close(&self) {}
        }

        fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
            let deadline = std::time::Instant::now() + timeout;
            while std::time::Instant::now() < deadline {
                if pred() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            pred()
        }

        let rt = tokio::runtime::Runtime::new().unwrap();
        let (inv_tx, _) = broadcast::channel(64);
        let (conv_tx, _) = broadcast::channel(256);
        let mut defaults = BTreeMap::new();
        defaults.insert(
            "pi-a".to_owned(),
            json!({
                "tokens": { "input": 999_999 },
                "contextUsage": { "tokens": 40_000, "contextWindow": 200_000 }
            }),
        );
        defaults.insert(
            "pi-b".to_owned(),
            json!({
                "tokens": { "input": 888_888 },
                "contextUsage": null
            }),
        );
        let state = Arc::new(ScriptedPiState {
            attempts: AtomicUsize::new(0),
            stats_calls: AtomicUsize::new(0),
            stats_responses: Mutex::new(VecDeque::new()),
            default_stats: Mutex::new(defaults),
            inv_tx,
            conv_tx,
        });
        let runtime = {
            let _g = rt.enter();
            Arc::new(SessionRuntime::spawn(
                "pi-local",
                Arc::new(ScriptedPiConnector(Arc::clone(&state))),
            ))
        };
        rt.block_on(runtime.wait_ready(Duration::from_secs(2)))
            .unwrap();
        let controller = {
            let _g = rt.enter();
            Arc::new(RunController::new(Arc::clone(&runtime)).unwrap())
        };
        let binding = RunWorkbenchBinding::new(
            "pi-local",
            Arc::clone(&runtime),
            Arc::clone(&controller),
            rt.handle().clone(),
            Arc::new(crate::NoopWakeNotifier),
        );

        // 1. Initial session activation loads 40k / 200k (20%) with 1 RPC.
        binding.open_initial_session("pi-a").unwrap();
        assert!(wait_until(Duration::from_secs(2), || {
            binding.active_context_usage().is_some_and(|u| {
                u.used_tokens == 40_000 && u.context_window == 200_000 && u.percent() == 20
            })
        }));
        assert_eq!(state.stats_calls.load(Ordering::SeqCst), 1);

        // 2. agent_start + 50 streaming message_update events + unrelated pi-b status -> 0 extra RPCs.
        state
            .conv_tx
            .send((
                "pi-a".to_owned(),
                make_conv_frame(
                    "conversation-update",
                    "pi-a",
                    "placeholder",
                    "e-0",
                    true,
                    Some(json!({ "type": "agent_start" })),
                ),
            ))
            .unwrap();
        assert!(wait_until(Duration::from_secs(2), || {
            runtime.inspect(|s| {
                s.sessions
                    .get("pi-a")
                    .and_then(|p| p.native_conversation.as_ref())
                    .is_some_and(|c| c.is_streaming)
            })
        }));
        for i in 0..50 {
            let chunk = format!("chunk-{i}");
            state
                .conv_tx
                .send((
                    "pi-a".to_owned(),
                    json!({
                        "type": "native-event",
                        "sessionId": "pi-a",
                        "event": {
                            "type": "message_update",
                            "message": {
                                "role": "assistant",
                                "content": [{ "type": "text", "text": chunk }]
                            },
                            "assistantMessageEvent": {
                                "type": "text_delta",
                                "delta": chunk
                            }
                        }
                    }),
                ))
                .unwrap();
        }
        state
            .inv_tx
            .send(json!({ "type": "status", "sessionId": "pi-b", "running": true }))
            .unwrap();
        state
            .inv_tx
            .send(json!({ "type": "status", "sessionId": "pi-b", "running": false }))
            .unwrap();
        assert!(wait_until(Duration::from_secs(2), || {
            runtime.inspect(|s| {
                s.sessions.get("pi-a").is_some_and(|p| {
                    p.native_events.len() == 51
                        && p.native_events
                            .iter()
                            .filter(|e| e["type"] == "message_update")
                            .count()
                            == 50
                        && p.native_assistant.is_some()
                }) && s
                    .sessions
                    .get("pi-b")
                    .and_then(|p| p.summary.as_ref())
                    .and_then(|v| v["running"].as_bool())
                    == Some(false)
            })
        }));
        rt.block_on(async {
            tokio::time::sleep(Duration::from_millis(50)).await;
        });
        assert_eq!(state.stats_calls.load(Ordering::SeqCst), 1);

        // 3. Same-epoch fencing + coalescing: stale R1 cannot overwrite or bump revision; R2 fetches final.
        let r1_started = Arc::new(Notify::new());
        let r1_release = Arc::new(Notify::new());
        let r2_started = Arc::new(Notify::new());
        let r2_release = Arc::new(Notify::new());
        state.stats_responses.lock().unwrap().push_back(StatsGate {
            started: Some(Arc::clone(&r1_started)),
            release: Some(Arc::clone(&r1_release)),
            response: json!({
                "contextUsage": { "tokens": 50_000, "contextWindow": 200_000 }
            }),
        });
        state
            .conv_tx
            .send((
                "pi-a".to_owned(),
                make_conv_frame(
                    "conversation-update",
                    "pi-a",
                    "placeholder",
                    "a1",
                    true,
                    Some(json!({ "type": "message_end" })),
                ),
            ))
            .unwrap();
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(2), r1_started.notified())
                .await
                .unwrap();
        });
        state
            .conv_tx
            .send((
                "pi-a".to_owned(),
                make_conv_frame(
                    "conversation-update",
                    "pi-a",
                    "placeholder",
                    "a1",
                    false,
                    Some(json!({ "type": "agent_settled" })),
                ),
            ))
            .unwrap();
        state
            .conv_tx
            .send((
                "pi-a".to_owned(),
                make_conv_frame(
                    "conversation-update",
                    "pi-a",
                    "placeholder",
                    "a2",
                    false,
                    Some(json!({ "type": "auto_compaction_end" })),
                ),
            ))
            .unwrap();
        assert!(wait_until(Duration::from_secs(2), || {
            binding
                .ui
                .lock()
                .unwrap()
                .pi_context
                .sessions
                .get("pi-a")
                .is_some_and(|entry| {
                    entry.desired_version >= 3
                        && entry
                            .last_observed
                            .as_ref()
                            .is_some_and(|obs| obs.leaf_id.as_deref() == Some("a2"))
                })
        }));
        assert_eq!(state.stats_calls.load(Ordering::SeqCst), 2);

        state.stats_responses.lock().unwrap().push_back(StatsGate {
            started: Some(Arc::clone(&r2_started)),
            release: Some(Arc::clone(&r2_release)),
            response: json!({
                "contextUsage": { "tokens": 120_000, "contextWindow": 200_000 }
            }),
        });
        let rev_before_release = binding.ui.lock().unwrap().revision;
        r1_release.notify_one();
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(2), r2_started.notified())
                .await
                .unwrap();
        });
        assert_eq!(
            binding.active_context_usage().map(|u| u.used_tokens),
            Some(40_000)
        );
        assert_eq!(binding.ui.lock().unwrap().revision, rev_before_release);
        r2_release.notify_one();
        assert!(wait_until(Duration::from_secs(2), || {
            binding.active_context_usage().is_some_and(|u| {
                u.used_tokens == 120_000 && u.context_window == 200_000 && u.percent() == 60
            })
        }));
        assert_eq!(state.stats_calls.load(Ordering::SeqCst), 3);

        // 4. Switch to pi-b (cumulative tokens only) hides ring; switch back fetches fresh pi-a usage.
        state.default_stats.lock().unwrap().insert(
            "pi-a".to_owned(),
            json!({
                "contextUsage": { "tokens": 150_000, "contextWindow": 200_000 }
            }),
        );
        binding.select_session("pi-b");
        assert!(binding.active_context_usage().is_none());
        assert!(wait_until(Duration::from_secs(2), || {
            state.stats_calls.load(Ordering::SeqCst) >= 4
        }));
        assert!(binding.active_context_usage().is_none());
        binding.select_session("pi-a");
        assert!(wait_until(Duration::from_secs(2), || {
            binding.active_context_usage().is_some_and(|u| {
                u.used_tokens == 150_000 && u.context_window == 200_000 && u.percent() == 75
            })
        }));

        // 5. Explicit model switch refreshes Pi context usage against the new context window.
        state.default_stats.lock().unwrap().insert(
            "pi-a".to_owned(),
            json!({
                "contextUsage": { "tokens": 150_000, "contextWindow": 1_000_000 }
            }),
        );
        binding.select_model_explicit("anthropic", "claude-1m", None);
        assert!(wait_until(Duration::from_secs(2), || {
            binding.active_context_usage().is_some_and(|u| {
                u.used_tokens == 150_000 && u.context_window == 1_000_000 && u.percent() == 15
            })
        }));

        // 6. Reconnect rotates connection epoch and refreshes Pi context usage cleanly.
        state.default_stats.lock().unwrap().insert(
            "pi-a".to_owned(),
            json!({
                "contextUsage": { "tokens": 30_000, "contextWindow": 200_000 }
            }),
        );
        rt.block_on(runtime.reconnect()).unwrap();
        assert!(wait_until(Duration::from_secs(2), || {
            binding.active_context_usage().is_some_and(|u| {
                u.used_tokens == 30_000 && u.context_window == 200_000 && u.percent() == 15
            })
        }));
    }
}
