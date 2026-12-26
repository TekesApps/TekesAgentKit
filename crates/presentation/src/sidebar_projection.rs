//! Multi-endpoint, multi-mode Sidebar session projection and grouping.
//! Normalizes Kernel, Pi, DSH, and fixture summaries into one renderer-neutral view model.

use crate::{
    SidebarActivityBucket, SidebarFolderIdentity, SidebarFolderKey, SidebarGroupBy,
    SidebarGroupKey, SidebarPreferences, SidebarSort, SidebarTimeBucket, canonical_session_title,
    compare_sidebar_identity, thread_activity,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use tekes_agent_contract::{SessionAddress, ThreadActivity};
use tekes_agent_session::{MemoryProjectionStore, SessionProjection};

const MS_PER_DAY: i64 = 86_400_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SidebarSessionKind {
    Main,
    DurableFork,
    Subagent,
    Ephemeral,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarSessionItem {
    pub address: SessionAddress,
    pub endpoint_label: String,
    pub harness_kind: String,
    pub title: String,
    pub kind: SidebarSessionKind,
    pub parent_session_id: Option<String>,
    pub folder_key: SidebarFolderKey,
    pub folder_label: Option<String>,
    pub cwd: Option<String>,
    pub activity: ThreadActivity,
    pub updated_at_ms: i64,
    pub pinned: bool,
    #[serde(default)]
    pub application_pinned: bool,
    #[serde(default)]
    pub harness_pinned: bool,
    #[serde(default)]
    pub can_unpin: bool,
    pub archived: bool,
    pub application_archived: bool,
    pub harness_archived: bool,
    #[serde(default)]
    pub can_unarchive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_snippet: Option<String>,
}

/// Optional server/endpoint body search hits and visible active page budget.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarSearchAugmentation {
    #[serde(default)]
    pub content_hits: BTreeMap<SessionAddress, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_limit: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
pub struct SidebarEndpointSource<'a> {
    pub endpoint_id: &'a str,
    pub endpoint_label: &'a str,
    pub harness_kind: &'a str,
    pub store: &'a MemoryProjectionStore,
    pub application_archived: &'a BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarWorkspaceEntry {
    pub workspace_id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub is_remote: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub historical_folders: Vec<String>,
    #[serde(default)]
    pub archived: bool,
}

impl SidebarWorkspaceEntry {
    /// All active folder paths belonging to this project (`folders` if populated, else `path`).
    pub fn active_folders(&self) -> Vec<&str> {
        if !self.folders.is_empty() {
            self.folders.iter().map(String::as_str).collect()
        } else {
            self.path.as_deref().into_iter().collect()
        }
    }

    /// Primary folder path (first active folder, else `path`).
    pub fn primary_path(&self) -> Option<&str> {
        self.path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.folders.first().map(String::as_str))
    }

    /// Whether `raw_cwd` matches any active or historical folder of this entry.
    pub fn owns_folder(&self, raw_cwd: &str) -> bool {
        let target = normalize_folder_cmp(raw_cwd);
        if target.is_empty() {
            return false;
        }
        self.path
            .as_deref()
            .is_some_and(|p| normalize_folder_cmp(p) == target)
            || self
                .folders
                .iter()
                .any(|p| normalize_folder_cmp(p) == target)
            || self
                .historical_folders
                .iter()
                .any(|p| normalize_folder_cmp(p) == target)
    }
}

fn normalize_folder_cmp(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed == "/" {
        return "/";
    }
    trimmed.trim_end_matches(['/', '\\'])
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarGroup {
    pub key: SidebarGroupKey,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    pub collapsed: bool,
    pub items: Vec<SidebarSessionItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarProjection {
    pub group_by: SidebarGroupBy,
    pub sort: SidebarSort,
    pub show_archived: bool,
    pub pinned: Option<SidebarGroup>,
    pub groups: Vec<SidebarGroup>,
    pub archived_count: usize,
    pub archived: Option<SidebarGroup>,
    #[serde(default)]
    pub total_active_count: usize,
    #[serde(default)]
    pub visible_active_count: usize,
    #[serde(default)]
    pub has_more_items: bool,
}

pub fn normalize_timestamp_ms(raw: f64) -> i64 {
    if !raw.is_finite() || raw <= 0.0 {
        return 0;
    }
    // Fixture or legacy callers occasionally emit Unix seconds (< 1e10, valid until year 2286).
    let ms = if raw < 10_000_000_000.0 {
        raw * 1000.0
    } else {
        raw
    };
    ms.round().clamp(0.0, i64::MAX as f64) as i64
}

pub fn classify_session_kind(summary: &Value) -> SidebarSessionKind {
    if summary.get("ephemeral").and_then(Value::as_bool) == Some(true) {
        return SidebarSessionKind::Ephemeral;
    }
    if summary.get("origin").and_then(Value::as_str) == Some("subagent") {
        return SidebarSessionKind::Subagent;
    }
    if summary
        .get("parentSessionId")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        return SidebarSessionKind::DurableFork;
    }
    SidebarSessionKind::Main
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Compute short, deterministic disambiguation hints for projects sharing `base_label`.
/// Each entry in `items` is `(primary_or_workspace_path, stable_id)`.
///
/// Prefers the rightmost single path segment that differs from `base_label` and uniquely
/// identifies the entry (so same-parent `/tmp/x/shared-one` & `/tmp/x/shared-two` named
/// `SharedName` yield `shared-one` / `shared-two`, while `/work/team-a/app` &
/// `/work/team-b/app` named `app` yield `team-a` / `team-b`). Falls back to the shortest
/// unique trailing path suffix, and finally deterministic `#1`, `#2`, ... for identical or
/// missing paths.
pub fn disambiguate_same_name_hints(
    base_label: &str,
    items: &[(Option<&str>, &str)],
) -> Vec<String> {
    let n = items.len();
    if n <= 1 {
        return vec![String::new(); n];
    }
    let segs: Vec<Vec<&str>> = items
        .iter()
        .map(|(path, _)| {
            path.unwrap_or("")
                .split(['/', '\\'])
                .filter(|s| !s.is_empty())
                .rev()
                .collect()
        })
        .collect();
    let base_lower = base_label.trim().to_ascii_lowercase();
    let max_depth = segs.iter().map(Vec::len).max().unwrap_or(0);
    let mut hints: Vec<Option<String>> = vec![None; n];

    // Pass 1: single rightmost segment that differs from `base_label` and is unique at depth `d`.
    for d in 0..max_depth {
        let mut counts = BTreeMap::<String, usize>::new();
        for s in &segs {
            if let Some(seg) = s.get(d) {
                *counts.entry(seg.to_ascii_lowercase()).or_insert(0) += 1;
            }
        }
        for i in 0..n {
            if hints[i].is_some() {
                continue;
            }
            if let Some(seg) = segs[i].get(d) {
                let low = seg.to_ascii_lowercase();
                if low != base_lower && counts.get(&low).copied().unwrap_or(0) == 1 {
                    hints[i] = Some((*seg).to_owned());
                }
            }
        }
    }

    // Pass 2: shortest unique trailing path suffix for any remaining items.
    for k in 1..=max_depth {
        if hints.iter().all(Option::is_some) {
            break;
        }
        let suffixes: Vec<Option<String>> = segs
            .iter()
            .map(|s| {
                (!s.is_empty()).then(|| {
                    let take = k.min(s.len());
                    s[..take]
                        .iter()
                        .rev()
                        .copied()
                        .collect::<Vec<_>>()
                        .join("/")
                })
            })
            .collect();
        let mut counts = BTreeMap::<String, usize>::new();
        for suf in suffixes.iter().flatten() {
            *counts.entry(suf.to_ascii_lowercase()).or_insert(0) += 1;
        }
        for i in 0..n {
            if hints[i].is_some() {
                continue;
            }
            if let Some(suf) = &suffixes[i]
                && counts.get(&suf.to_ascii_lowercase()).copied().unwrap_or(0) == 1
            {
                hints[i] = Some(suf.clone());
            }
        }
    }

    // Pass 3: deterministic 1-based `#k` fallback ordered by (path, stable_id).
    if hints.iter().any(Option::is_none) {
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&a, &b| {
            items[a]
                .0
                .unwrap_or("")
                .cmp(items[b].0.unwrap_or(""))
                .then_with(|| items[a].1.cmp(items[b].1))
        });
        for (pos, idx) in order.into_iter().enumerate() {
            if hints[idx].is_none() {
                hints[idx] = Some(format!("#{}", pos + 1));
            }
        }
    }

    hints.into_iter().map(|h| h.unwrap_or_default()).collect()
}

fn path_basename(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let trimmed_slashes = trimmed.trim_end_matches(['/', '\\']);
    if trimmed_slashes.is_empty() {
        return Some("/".to_owned());
    }
    trimmed_slashes
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub fn resolve_session_folder(
    store: &MemoryProjectionStore,
    session_id: &str,
    session: &SessionProjection,
    summary: &Value,
) -> (SidebarFolderKey, Option<String>, Option<String>) {
    let cwd = non_empty_str(summary.get("cwd"))
        .or_else(|| {
            session
                .projections
                .get("workingDirectory")
                .and_then(|v| non_empty_str(Some(&v.value)))
        })
        .or_else(|| {
            summary
                .get("projections")
                .and_then(|p| p.get("values"))
                .and_then(|v| non_empty_str(v.get("workingDirectory")))
        })
        .map(str::to_owned);

    let summary_ws_id = non_empty_str(summary.get("workspaceId"));
    let matched_ws = summary_ws_id
        .and_then(|ws_id| {
            store
                .workspaces
                .iter()
                .find(|w| non_empty_str(w.get("workspaceId")) == Some(ws_id))
        })
        .or_else(|| {
            store.workspaces.iter().find(|w| {
                w.get("sessionIds")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(session_id)))
            })
        })
        .or_else(|| {
            cwd.as_deref().and_then(|cwd_str| {
                store
                    .workspaces
                    .iter()
                    .find(|w| non_empty_str(w.get("path")) == Some(cwd_str))
            })
        });

    let (identity, label) = if let Some(ws) = matched_ws {
        let ws_id = non_empty_str(ws.get("workspaceId"))
            .or(summary_ws_id)
            .unwrap_or("workspace")
            .to_owned();
        let ws_path = non_empty_str(ws.get("path"));
        let label = non_empty_str(ws.get("title"))
            .or_else(|| non_empty_str(ws.get("name")))
            .map(str::to_owned)
            .or_else(|| ws_path.and_then(path_basename))
            .or_else(|| cwd.as_deref().and_then(path_basename))
            .unwrap_or_else(|| ws_id.clone());
        (SidebarFolderIdentity::Id(ws_id), Some(label))
    } else if let Some(ws_id) = summary_ws_id {
        let label = cwd
            .as_deref()
            .and_then(path_basename)
            .unwrap_or_else(|| ws_id.to_owned());
        (SidebarFolderIdentity::Id(ws_id.to_owned()), Some(label))
    } else if let Some(cwd_str) = cwd.as_deref() {
        let label = path_basename(cwd_str).unwrap_or_else(|| cwd_str.to_owned());
        (SidebarFolderIdentity::Path(cwd_str.to_owned()), Some(label))
    } else {
        (SidebarFolderIdentity::None, None)
    };

    let endpoint_id = if store.endpoint_id.trim().is_empty() {
        "default".to_owned()
    } else {
        store.endpoint_id.clone()
    };
    (
        SidebarFolderKey {
            endpoint_id,
            identity,
        },
        label,
        cwd,
    )
}

pub fn classify_time_bucket(updated_at_ms: i64, now_ms: i64) -> SidebarTimeBucket {
    if updated_at_ms <= 0 || now_ms <= 0 {
        return SidebarTimeBucket::Unknown;
    }
    let today_day = now_ms.div_euclid(MS_PER_DAY);
    let item_day = updated_at_ms.div_euclid(MS_PER_DAY);
    let delta_days = today_day.saturating_sub(item_day);
    if delta_days <= 0 {
        SidebarTimeBucket::Today
    } else if delta_days == 1 {
        SidebarTimeBucket::Yesterday
    } else if delta_days <= 7 {
        SidebarTimeBucket::Last7Days
    } else if delta_days <= 30 {
        SidebarTimeBucket::Last30Days
    } else {
        SidebarTimeBucket::Older
    }
}

pub fn classify_activity_bucket(activity: &ThreadActivity) -> SidebarActivityBucket {
    match activity.status.as_str() {
        "waitingForInput" => SidebarActivityBucket::WaitingForInput,
        "running" => SidebarActivityBucket::Running,
        "queued" => SidebarActivityBucket::Queued,
        "failed" | "cancelled" => SidebarActivityBucket::Failed,
        "completed" | "idle" => SidebarActivityBucket::Idle,
        "notStarted" => SidebarActivityBucket::NotStarted,
        _ => SidebarActivityBucket::Unknown,
    }
}

pub fn time_bucket_label(bucket: SidebarTimeBucket) -> &'static str {
    match bucket {
        SidebarTimeBucket::Today => "Today",
        SidebarTimeBucket::Yesterday => "Yesterday",
        SidebarTimeBucket::Last7Days => "Previous 7 Days",
        SidebarTimeBucket::Last30Days => "Previous 30 Days",
        SidebarTimeBucket::Older => "Older",
        SidebarTimeBucket::Unknown => "Unknown Time",
    }
}

pub fn activity_bucket_label(bucket: SidebarActivityBucket) -> &'static str {
    match bucket {
        SidebarActivityBucket::WaitingForInput => "Waiting for Input",
        SidebarActivityBucket::Running => "Running",
        SidebarActivityBucket::Queued => "Queued",
        SidebarActivityBucket::Failed => "Failed / Cancelled",
        SidebarActivityBucket::Idle => "Idle / Completed",
        SidebarActivityBucket::NotStarted => "Not Started",
        SidebarActivityBucket::Unknown => "Unknown",
    }
}

fn sort_items(items: &mut [SidebarSessionItem], sort: SidebarSort) {
    items.sort_by(|a, b| {
        let primary = match sort {
            SidebarSort::RecentActivity => b.updated_at_ms.cmp(&a.updated_at_ms),
            SidebarSort::TitleAscending => a
                .title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| a.title.cmp(&b.title)),
            SidebarSort::TitleDescending => b
                .title
                .to_lowercase()
                .cmp(&a.title.to_lowercase())
                .then_with(|| b.title.cmp(&a.title)),
        };
        primary.then_with(|| compare_sidebar_identity(&a.address, &b.address))
    });
}

fn sort_pinned_items(
    items: &mut [SidebarSessionItem],
    pin_order: &[SessionAddress],
    sort: SidebarSort,
) {
    let rank: BTreeMap<&SessionAddress, usize> = pin_order
        .iter()
        .enumerate()
        .map(|(idx, addr)| (addr, idx))
        .collect();
    items.sort_by(|a, b| {
        let ra = rank.get(&a.address).copied();
        let rb = rank.get(&b.address).copied();
        let by_pin_order = match (ra, rb) {
            (Some(ia), Some(ib)) => ia.cmp(&ib),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        };
        by_pin_order
            .then_with(|| match sort {
                SidebarSort::RecentActivity => b.updated_at_ms.cmp(&a.updated_at_ms),
                SidebarSort::TitleAscending => a
                    .title
                    .to_lowercase()
                    .cmp(&b.title.to_lowercase())
                    .then_with(|| a.title.cmp(&b.title)),
                SidebarSort::TitleDescending => b
                    .title
                    .to_lowercase()
                    .cmp(&a.title.to_lowercase())
                    .then_with(|| b.title.cmp(&a.title)),
            })
            .then_with(|| compare_sidebar_identity(&a.address, &b.address))
    });
}

fn matches_search(item: &SidebarSessionItem, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    item.title.to_lowercase().contains(query_lower)
        || item.address.session_id.to_lowercase().contains(query_lower)
        || item
            .address
            .endpoint_id
            .to_lowercase()
            .contains(query_lower)
        || item.endpoint_label.to_lowercase().contains(query_lower)
        || item
            .folder_label
            .as_deref()
            .is_some_and(|label| label.to_lowercase().contains(query_lower))
        || item
            .cwd
            .as_deref()
            .is_some_and(|cwd| cwd.to_lowercase().contains(query_lower))
}

/// Project sessions from one or more endpoints into standalone `Pinned`, grouped active sections,
/// and optional `Archived` section according to `preferences`.
pub fn project_sidebar(
    sources: &[SidebarEndpointSource<'_>],
    pinned_addresses: &BTreeSet<SessionAddress>,
    preferences: &SidebarPreferences,
    search_query: &str,
    now_ms: i64,
) -> SidebarProjection {
    project_sidebar_with_workspaces(
        sources,
        &BTreeMap::new(),
        pinned_addresses,
        preferences,
        search_query,
        now_ms,
    )
}

/// Project sessions and registered workspaces (including empty projects with zero active threads)
/// into standalone `Pinned`, grouped active sections, and optional `Archived` section.
pub fn project_sidebar_with_workspaces(
    sources: &[SidebarEndpointSource<'_>],
    registered_workspaces: &BTreeMap<String, Vec<SidebarWorkspaceEntry>>,
    pinned_addresses: &BTreeSet<SessionAddress>,
    preferences: &SidebarPreferences,
    search_query: &str,
    now_ms: i64,
) -> SidebarProjection {
    project_sidebar_with_search(
        sources,
        registered_workspaces,
        pinned_addresses,
        preferences,
        search_query,
        &SidebarSearchAugmentation::default(),
        now_ms,
    )
}

/// Project sessions, registered workspaces, body search hits/snippets, and bounded active pagination.
pub fn project_sidebar_with_search(
    sources: &[SidebarEndpointSource<'_>],
    registered_workspaces: &BTreeMap<String, Vec<SidebarWorkspaceEntry>>,
    pinned_addresses: &BTreeSet<SessionAddress>,
    preferences: &SidebarPreferences,
    search_query: &str,
    augmentation: &SidebarSearchAugmentation,
    now_ms: i64,
) -> SidebarProjection {
    let query_lower = search_query.trim().to_lowercase();
    let has_query = !query_lower.is_empty();
    let mut source_order = BTreeMap::<String, usize>::new();
    let mut endpoint_labels = BTreeMap::<String, String>::new();

    let mut active_pinned = Vec::new();
    let mut active_unpinned = Vec::new();
    let mut archived_items = Vec::new();

    for (idx, source) in sources.iter().enumerate() {
        let endpoint_id = if source.endpoint_id.is_empty() {
            source.store.endpoint_id.as_str()
        } else {
            source.endpoint_id
        };
        source_order.entry(endpoint_id.to_owned()).or_insert(idx);
        endpoint_labels
            .entry(endpoint_id.to_owned())
            .or_insert_with(|| {
                if source.endpoint_label.trim().is_empty() {
                    endpoint_id.to_owned()
                } else {
                    source.endpoint_label.to_owned()
                }
            });

        for (session_id, projection) in &source.store.sessions {
            let Some(summary) = projection.summary.as_ref() else {
                continue;
            };
            let kind = classify_session_kind(summary);
            if matches!(
                kind,
                SidebarSessionKind::Subagent | SidebarSessionKind::Ephemeral
            ) {
                continue;
            }
            let address = SessionAddress {
                endpoint_id: endpoint_id.to_owned(),
                session_id: session_id.clone(),
            };
            let title = canonical_session_title(
                summary,
                projection.projections.get("title").map(|v| &v.value),
            );
            let title = crate::session_display_title(projection, title);
            let (mut folder_key, mut folder_label, cwd) =
                resolve_session_folder(source.store, session_id, projection, summary);
            folder_key.endpoint_id = endpoint_id.to_owned();
            let matched_reg = registered_workspaces.get(endpoint_id).and_then(|entries| {
                entries.iter().find(|entry| {
                    non_empty_str(summary.get("workspaceId")).is_some_and(|id| {
                        entry.workspace_id == id || entry.project_id.as_deref() == Some(id)
                    }) || cwd.as_deref().is_some_and(|c| entry.owns_folder(c))
                })
            });
            // Archived projects withdraw their sessions from active groups AND active Pinned
            // across every group_by mode without altering the session's own pinned/archived flags.
            if matched_reg.is_some_and(|reg| reg.archived) {
                continue;
            }
            if let Some(reg) = matched_reg {
                if !reg.label.trim().is_empty() {
                    folder_label = Some(reg.label.clone());
                }
                if let Some(pid) = reg.project_id.as_deref().filter(|s| !s.trim().is_empty()) {
                    folder_key = SidebarFolderKey {
                        endpoint_id: endpoint_id.to_owned(),
                        identity: SidebarFolderIdentity::Id(pid.to_owned()),
                    };
                }
            }
            let activity = thread_activity(source.store, session_id);
            let updated_at_ms =
                normalize_timestamp_ms(summary["updatedAt"].as_f64().unwrap_or(0.0));
            let application_pinned = pinned_addresses.contains(&address);
            let harness_pinned = source
                .store
                .pinned_session_ids
                .iter()
                .any(|id| id == session_id);
            let pinned = application_pinned || harness_pinned;
            let can_unpin = !harness_pinned;
            let application_archived = source.application_archived.contains(session_id);
            let harness_archived = source
                .store
                .archived_session_ids
                .iter()
                .any(|id| id == session_id)
                || summary.get("status").and_then(Value::as_str) == Some("archived");
            let archived = application_archived || harness_archived;
            let can_unarchive = if harness_archived {
                source
                    .store
                    .endpoint_capabilities
                    .supports("session.unarchive")
            } else {
                application_archived
            };
            let parent_session_id =
                non_empty_str(summary.get("parentSessionId")).map(str::to_owned);
            let body_snippet = if has_query {
                augmentation
                    .content_hits
                    .get(&address)
                    .map(|s| s.trim().to_owned())
            } else {
                None
            };

            let item = SidebarSessionItem {
                address,
                endpoint_label: endpoint_labels
                    .get(endpoint_id)
                    .cloned()
                    .unwrap_or_else(|| endpoint_id.to_owned()),
                harness_kind: source.harness_kind.to_owned(),
                title,
                kind,
                parent_session_id,
                folder_key,
                folder_label,
                cwd,
                activity,
                updated_at_ms,
                pinned,
                application_pinned,
                harness_pinned,
                can_unpin,
                archived,
                application_archived,
                harness_archived,
                can_unarchive,
                search_snippet: body_snippet.as_ref().filter(|s| !s.is_empty()).cloned(),
            };

            if has_query && !matches_search(&item, &query_lower) && body_snippet.is_none() {
                continue;
            }
            if item.archived {
                archived_items.push(item);
            } else if item.pinned {
                active_pinned.push(item);
            } else {
                active_unpinned.push(item);
            }
        }
    }

    let pinned = if active_pinned.is_empty() {
        None
    } else {
        sort_pinned_items(&mut active_pinned, &preferences.pin_order, preferences.sort);
        let key = SidebarGroupKey::Pinned;
        Some(SidebarGroup {
            collapsed: if has_query {
                false
            } else {
                preferences.is_group_collapsed(&key)
            },
            key,
            label: "Pinned".to_owned(),
            workspace_path: None,
            workspace_id: None,
            project_id: None,
            folders: Vec::new(),
            items: active_pinned,
        })
    };

    let total_active_count = active_unpinned.len();
    if let Some(limit) = augmentation.page_limit
        && active_unpinned.len() > limit
    {
        sort_items(&mut active_unpinned, preferences.sort);
        active_unpinned.truncate(limit);
    }
    let visible_active_count = active_unpinned.len();
    let has_more_items = total_active_count > visible_active_count;

    let has_pinned = pinned.is_some();
    let mut groups = build_active_groups(
        active_unpinned,
        sources,
        registered_workspaces,
        &query_lower,
        preferences,
        has_pinned,
        &source_order,
        &endpoint_labels,
        sources.len() > 1,
        now_ms,
    );
    if has_query {
        for group in &mut groups {
            if !group.items.is_empty() {
                group.collapsed = false;
            }
        }
    }

    let archived_count = archived_items.len();
    let archived = if preferences.show_archived && !archived_items.is_empty() {
        sort_items(&mut archived_items, preferences.sort);
        let key = SidebarGroupKey::Archived;
        Some(SidebarGroup {
            collapsed: if has_query {
                false
            } else {
                preferences.is_group_collapsed(&key)
            },
            key,
            label: "Archived".to_owned(),
            workspace_path: None,
            workspace_id: None,
            project_id: None,
            folders: Vec::new(),
            items: archived_items,
        })
    } else {
        None
    };

    SidebarProjection {
        group_by: preferences.group_by,
        sort: preferences.sort,
        show_archived: preferences.show_archived,
        pinned,
        groups,
        archived_count,
        archived,
        total_active_count,
        visible_active_count,
        has_more_items,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_active_groups(
    mut items: Vec<SidebarSessionItem>,
    sources: &[SidebarEndpointSource<'_>],
    registered_workspaces: &BTreeMap<String, Vec<SidebarWorkspaceEntry>>,
    query_lower: &str,
    preferences: &SidebarPreferences,
    has_pinned: bool,
    source_order: &BTreeMap<String, usize>,
    endpoint_labels: &BTreeMap<String, String>,
    multi_endpoint: bool,
    now_ms: i64,
) -> Vec<SidebarGroup> {
    if items.is_empty()
        && !(preferences.group_by == SidebarGroupBy::Folder
            && (sources.iter().any(|s| !s.store.workspaces.is_empty())
                || registered_workspaces
                    .values()
                    .any(|entries| entries.iter().any(|e| !e.archived))))
    {
        return Vec::new();
    }

    match preferences.group_by {
        SidebarGroupBy::None => {
            sort_items(&mut items, preferences.sort);
            let key = SidebarGroupKey::All;
            // Without pinned items, ungrouped mode renders as a flat headerless list;
            // never let a stale persisted collapse preference hide all threads.
            vec![SidebarGroup {
                collapsed: if has_pinned {
                    preferences.is_group_collapsed(&key)
                } else {
                    false
                },
                key,
                label: if has_pinned {
                    "Other threads".to_owned()
                } else {
                    "Threads".to_owned()
                },
                workspace_path: None,
                workspace_id: None,
                project_id: None,
                folders: Vec::new(),
                items,
            }]
        }
        SidebarGroupBy::Folder => {
            struct FolderBucket {
                label: Option<String>,
                workspace_path: Option<String>,
                workspace_id: Option<String>,
                project_id: Option<String>,
                folders: Vec<String>,
                workspace_matched_query: bool,
                items: Vec<SidebarSessionItem>,
            }
            let mut buckets = BTreeMap::<SidebarFolderKey, FolderBucket>::new();
            let mut path_to_key = BTreeMap::<(String, String), SidebarFolderKey>::new();
            let mut archived_paths = BTreeSet::<(String, String)>::new();
            for (ep, entries) in registered_workspaces {
                for entry in entries.iter().filter(|e| e.archived) {
                    if let Some(p) = &entry.path {
                        archived_paths.insert((ep.clone(), normalize_folder_cmp(p).to_owned()));
                    }
                    for p in &entry.folders {
                        archived_paths.insert((ep.clone(), normalize_folder_cmp(p).to_owned()));
                    }
                    for p in &entry.historical_folders {
                        archived_paths.insert((ep.clone(), normalize_folder_cmp(p).to_owned()));
                    }
                }
            }

            // Seed buckets from authoritative store workspaces and host-managed active projects
            // so empty projects still render cleanly and multi-folder sessions aggregate under
            // one persistent project identity. Archived projects are never seeded or revived.
            for source in sources {
                let endpoint_id = if source.endpoint_id.is_empty() {
                    source.store.endpoint_id.as_str()
                } else {
                    source.endpoint_id
                };
                for ws in &source.store.workspaces {
                    let Some(ws_id) = non_empty_str(ws.get("workspaceId")) else {
                        continue;
                    };
                    let ws_path = non_empty_str(ws.get("path")).map(str::to_owned);
                    if ws_path.as_deref().is_some_and(|p| {
                        archived_paths
                            .contains(&(endpoint_id.to_owned(), normalize_folder_cmp(p).to_owned()))
                    }) {
                        continue;
                    }
                    let managed_owner =
                        registered_workspaces.get(endpoint_id).and_then(|entries| {
                            entries.iter().find(|entry| {
                                !entry.archived
                                    && ws_path.as_deref().is_some_and(|p| entry.owns_folder(p))
                            })
                        });
                    if managed_owner.is_some() {
                        continue;
                    }
                    let label = non_empty_str(ws.get("title"))
                        .or_else(|| non_empty_str(ws.get("name")))
                        .map(str::to_owned)
                        .or_else(|| ws_path.as_deref().and_then(path_basename))
                        .unwrap_or_else(|| ws_id.to_owned());
                    let matched = query_lower.is_empty()
                        || label.to_lowercase().contains(query_lower)
                        || ws_path
                            .as_deref()
                            .is_some_and(|p| p.to_lowercase().contains(query_lower));
                    let fk = SidebarFolderKey {
                        endpoint_id: endpoint_id.to_owned(),
                        identity: SidebarFolderIdentity::Id(ws_id.to_owned()),
                    };
                    if let Some(p) = &ws_path {
                        path_to_key.insert(
                            (endpoint_id.to_owned(), normalize_folder_cmp(p).to_owned()),
                            fk.clone(),
                        );
                    }
                    let bucket = buckets.entry(fk).or_insert_with(|| FolderBucket {
                        label: Some(label),
                        workspace_path: ws_path,
                        workspace_id: Some(ws_id.to_owned()),
                        project_id: None,
                        folders: Vec::new(),
                        workspace_matched_query: matched,
                        items: Vec::new(),
                    });
                    bucket.workspace_matched_query |= matched;
                }
            }
            for (endpoint_id, entries) in registered_workspaces {
                for entry in entries.iter().filter(|e| !e.archived) {
                    let primary_path = entry.primary_path().map(str::to_owned);
                    let active_folders: Vec<String> = entry
                        .active_folders()
                        .into_iter()
                        .map(str::to_owned)
                        .collect();
                    let matched = query_lower.is_empty()
                        || entry.label.to_lowercase().contains(query_lower)
                        || active_folders
                            .iter()
                            .any(|p| p.to_lowercase().contains(query_lower));
                    let fk = if let Some(pid) =
                        entry.project_id.as_deref().filter(|s| !s.trim().is_empty())
                    {
                        SidebarFolderKey {
                            endpoint_id: endpoint_id.to_owned(),
                            identity: SidebarFolderIdentity::Id(pid.to_owned()),
                        }
                    } else {
                        let existing_key = primary_path.as_deref().and_then(|p| {
                            path_to_key
                                .get(&(endpoint_id.to_owned(), normalize_folder_cmp(p).to_owned()))
                                .cloned()
                        });
                        existing_key.unwrap_or_else(|| SidebarFolderKey {
                            endpoint_id: endpoint_id.to_owned(),
                            identity: primary_path
                                .as_ref()
                                .map(|p| SidebarFolderIdentity::Path(p.clone()))
                                .unwrap_or_else(|| {
                                    SidebarFolderIdentity::Id(entry.workspace_id.clone())
                                }),
                        })
                    };
                    for p in &active_folders {
                        path_to_key.insert(
                            (endpoint_id.to_owned(), normalize_folder_cmp(p).to_owned()),
                            fk.clone(),
                        );
                    }
                    for p in &entry.historical_folders {
                        path_to_key
                            .entry((endpoint_id.to_owned(), normalize_folder_cmp(p).to_owned()))
                            .or_insert_with(|| fk.clone());
                    }
                    let bucket = buckets.entry(fk).or_insert_with(|| FolderBucket {
                        label: Some(entry.label.clone()),
                        workspace_path: primary_path.clone(),
                        workspace_id: Some(entry.workspace_id.clone()),
                        project_id: entry.project_id.clone(),
                        folders: active_folders.clone(),
                        workspace_matched_query: matched,
                        items: Vec::new(),
                    });
                    bucket.workspace_matched_query |= matched;
                    bucket.label = Some(entry.label.clone());
                    if primary_path.is_some() {
                        bucket.workspace_path = primary_path;
                    }
                    if bucket.workspace_id.is_none() {
                        bucket.workspace_id = Some(entry.workspace_id.clone());
                    }
                    if entry.project_id.is_some() {
                        bucket.project_id = entry.project_id.clone();
                    }
                    if !active_folders.is_empty() {
                        bucket.folders = active_folders;
                    }
                }
            }
            for item in items {
                let target_key = item
                    .cwd
                    .as_deref()
                    .and_then(|p| {
                        path_to_key
                            .get(&(
                                item.address.endpoint_id.clone(),
                                normalize_folder_cmp(p).to_owned(),
                            ))
                            .cloned()
                    })
                    .unwrap_or_else(|| item.folder_key.clone());
                let item_ws_id = match &target_key.identity {
                    SidebarFolderIdentity::Id(id) => Some(id.clone()),
                    _ => None,
                };
                let bucket = buckets.entry(target_key).or_insert_with(|| FolderBucket {
                    label: item.folder_label.clone(),
                    workspace_path: item.cwd.clone(),
                    workspace_id: item_ws_id,
                    project_id: None,
                    folders: Vec::new(),
                    workspace_matched_query: true,
                    items: Vec::new(),
                });
                if bucket.label.is_none() && item.folder_label.is_some() {
                    bucket.label = item.folder_label.clone();
                }
                if bucket.workspace_path.is_none() && item.cwd.is_some() {
                    bucket.workspace_path = item.cwd.clone();
                }
                bucket.items.push(item);
            }

            if !query_lower.is_empty() {
                buckets
                    .retain(|_, bucket| !bucket.items.is_empty() || bucket.workspace_matched_query);
            }

            if buckets.is_empty() {
                return Vec::new();
            }

            // Count distinct folder keys sharing the same display label across endpoints or paths,
            // and pre-compute short disambiguation hints for same-endpoint collisions.
            let mut label_counts = BTreeMap::<String, usize>::new();
            let mut same_ep_members =
                BTreeMap::<(String, String), Vec<(SidebarFolderKey, Option<String>, String)>>::new(
                );
            for (folder_key, bucket) in &buckets {
                if !matches!(folder_key.identity, SidebarFolderIdentity::None) {
                    let display = bucket
                        .label
                        .clone()
                        .unwrap_or_else(|| "Unassigned".to_owned());
                    *label_counts.entry(display.clone()).or_insert(0) += 1;
                    let stable_id = bucket
                        .project_id
                        .clone()
                        .or_else(|| bucket.workspace_id.clone())
                        .or_else(|| bucket.workspace_path.clone())
                        .unwrap_or_else(|| format!("{:?}", folder_key.identity));
                    same_ep_members
                        .entry((folder_key.endpoint_id.clone(), display))
                        .or_default()
                        .push((folder_key.clone(), bucket.workspace_path.clone(), stable_id));
                }
            }
            let mut same_ep_hints = BTreeMap::<SidebarFolderKey, (usize, String)>::new();
            for ((_ep, base_label), members) in &same_ep_members {
                if members.len() <= 1 {
                    continue;
                }
                let inputs: Vec<(Option<&str>, &str)> = members
                    .iter()
                    .map(|(_, path, sid)| (path.as_deref(), sid.as_str()))
                    .collect();
                let mut order: Vec<usize> = (0..members.len()).collect();
                order.sort_by(|&a, &b| {
                    members[a]
                        .1
                        .as_deref()
                        .unwrap_or("")
                        .cmp(members[b].1.as_deref().unwrap_or(""))
                        .then_with(|| members[a].2.cmp(&members[b].2))
                });
                let mut ranks = vec![0usize; members.len()];
                for (pos, idx) in order.into_iter().enumerate() {
                    ranks[idx] = pos + 1;
                }
                for (((key, _, _), rank), hint) in members
                    .iter()
                    .zip(ranks)
                    .zip(disambiguate_same_name_hints(base_label, &inputs))
                {
                    if !hint.is_empty() {
                        same_ep_hints.insert(key.clone(), (rank, hint));
                    }
                }
            }

            struct ProjectedFolderGroup {
                key: SidebarFolderKey,
                label: String,
                workspace_path: Option<String>,
                workspace_id: Option<String>,
                project_id: Option<String>,
                folders: Vec<String>,
                max_updated: i64,
                items: Vec<SidebarSessionItem>,
            }
            let mut groups: Vec<ProjectedFolderGroup> = buckets
                .into_iter()
                .map(|(folder_key, mut bucket)| {
                    sort_items(&mut bucket.items, preferences.sort);
                    let max_updated = bucket
                        .items
                        .iter()
                        .map(|i| i.updated_at_ms)
                        .max()
                        .unwrap_or(0);
                    let base_label = match &folder_key.identity {
                        SidebarFolderIdentity::None => "Unassigned".to_owned(),
                        _ => bucket.label.unwrap_or_else(|| "Unassigned".to_owned()),
                    };
                    let cross_ep_dup =
                        multi_endpoint && label_counts.get(&base_label).copied().unwrap_or(0) > 1;
                    let display_label =
                        if matches!(folder_key.identity, SidebarFolderIdentity::None) {
                            base_label
                        } else if let Some((rank, hint)) = same_ep_hints.get(&folder_key) {
                            if hint.starts_with('#') {
                                format!("{hint} · {base_label}")
                            } else {
                                format!("#{rank} {hint} · {base_label}")
                            }
                        } else if cross_ep_dup {
                            let ep = endpoint_labels
                                .get(&folder_key.endpoint_id)
                                .map(String::as_str)
                                .unwrap_or(&folder_key.endpoint_id);
                            format!("{base_label} · {ep}")
                        } else {
                            base_label
                        };
                    ProjectedFolderGroup {
                        key: folder_key,
                        label: display_label,
                        workspace_path: bucket.workspace_path,
                        workspace_id: bucket.workspace_id,
                        project_id: bucket.project_id,
                        folders: bucket.folders,
                        max_updated,
                        items: bucket.items,
                    }
                })
                .collect();

            groups.sort_by(|a, b| {
                let a_unassigned = matches!(a.key.identity, SidebarFolderIdentity::None);
                let b_unassigned = matches!(b.key.identity, SidebarFolderIdentity::None);
                a_unassigned
                    .cmp(&b_unassigned)
                    .then_with(|| match preferences.sort {
                        SidebarSort::RecentActivity => b
                            .max_updated
                            .cmp(&a.max_updated)
                            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase())),
                        SidebarSort::TitleAscending => a
                            .label
                            .to_lowercase()
                            .cmp(&b.label.to_lowercase())
                            .then_with(|| a.label.cmp(&b.label)),
                        SidebarSort::TitleDescending => b
                            .label
                            .to_lowercase()
                            .cmp(&a.label.to_lowercase())
                            .then_with(|| b.label.cmp(&a.label)),
                    })
                    .then_with(|| a.key.cmp(&b.key))
            });

            groups
                .into_iter()
                .map(|g| {
                    let key = SidebarGroupKey::Folder(g.key);
                    SidebarGroup {
                        collapsed: preferences.is_group_collapsed(&key),
                        key,
                        label: g.label,
                        workspace_path: g.workspace_path,
                        workspace_id: g.workspace_id,
                        project_id: g.project_id,
                        folders: g.folders,
                        items: g.items,
                    }
                })
                .collect()
        }
        SidebarGroupBy::Time => {
            let order = [
                SidebarTimeBucket::Today,
                SidebarTimeBucket::Yesterday,
                SidebarTimeBucket::Last7Days,
                SidebarTimeBucket::Last30Days,
                SidebarTimeBucket::Older,
                SidebarTimeBucket::Unknown,
            ];
            let mut buckets = BTreeMap::<SidebarTimeBucket, Vec<SidebarSessionItem>>::new();
            for item in items {
                buckets
                    .entry(classify_time_bucket(item.updated_at_ms, now_ms))
                    .or_default()
                    .push(item);
            }
            let mut out = Vec::new();
            for bucket in order {
                if let Some(mut group_items) = buckets.remove(&bucket) {
                    sort_items(&mut group_items, preferences.sort);
                    let key = SidebarGroupKey::Time(bucket);
                    out.push(SidebarGroup {
                        collapsed: preferences.is_group_collapsed(&key),
                        key,
                        label: time_bucket_label(bucket).to_owned(),
                        workspace_path: None,
                        workspace_id: None,
                        project_id: None,
                        folders: Vec::new(),
                        items: group_items,
                    });
                }
            }
            out
        }
        SidebarGroupBy::Activity => {
            let order = [
                SidebarActivityBucket::WaitingForInput,
                SidebarActivityBucket::Running,
                SidebarActivityBucket::Queued,
                SidebarActivityBucket::Failed,
                SidebarActivityBucket::Idle,
                SidebarActivityBucket::NotStarted,
                SidebarActivityBucket::Unknown,
            ];
            let mut buckets = BTreeMap::<SidebarActivityBucket, Vec<SidebarSessionItem>>::new();
            for item in items {
                buckets
                    .entry(classify_activity_bucket(&item.activity))
                    .or_default()
                    .push(item);
            }
            let mut out = Vec::new();
            for bucket in order {
                if let Some(mut group_items) = buckets.remove(&bucket) {
                    sort_items(&mut group_items, preferences.sort);
                    let key = SidebarGroupKey::Activity(bucket);
                    out.push(SidebarGroup {
                        collapsed: preferences.is_group_collapsed(&key),
                        key,
                        label: activity_bucket_label(bucket).to_owned(),
                        workspace_path: None,
                        workspace_id: None,
                        project_id: None,
                        folders: Vec::new(),
                        items: group_items,
                    });
                }
            }
            out
        }
        SidebarGroupBy::Endpoint => {
            let mut buckets = BTreeMap::<String, Vec<SidebarSessionItem>>::new();
            for item in items {
                buckets
                    .entry(item.address.endpoint_id.clone())
                    .or_default()
                    .push(item);
            }
            let mut entries: Vec<(usize, String, Vec<SidebarSessionItem>)> = buckets
                .into_iter()
                .map(|(endpoint_id, mut group_items)| {
                    sort_items(&mut group_items, preferences.sort);
                    let idx = source_order
                        .get(&endpoint_id)
                        .copied()
                        .unwrap_or(usize::MAX);
                    (idx, endpoint_id, group_items)
                })
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            entries
                .into_iter()
                .map(|(_, endpoint_id, items)| {
                    let label = endpoint_labels
                        .get(&endpoint_id)
                        .cloned()
                        .unwrap_or_else(|| endpoint_id.clone());
                    let key = SidebarGroupKey::Endpoint(endpoint_id);
                    SidebarGroup {
                        collapsed: preferences.is_group_collapsed(&key),
                        key,
                        label,
                        workspace_path: None,
                        workspace_id: None,
                        project_id: None,
                        folders: Vec::new(),
                        items,
                    }
                })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn make_store(endpoint_id: &str) -> MemoryProjectionStore {
        let mut store = MemoryProjectionStore::new(endpoint_id);
        store.connection = tekes_agent_session::ConnectionState::Ready;
        store.inventory_ready = true;
        store.control_ready = true;
        store.actionables_ready = true;
        store
    }

    fn insert_session(store: &mut MemoryProjectionStore, id: &str, summary: Value) {
        store.sessions.insert(
            id.into(),
            SessionProjection {
                summary: Some(summary),
                ..Default::default()
            },
        );
    }

    #[test]
    fn projects_real_folders_keeps_durable_forks_and_excludes_subagents_and_ephemeral() {
        let mut store = make_store("native");
        store.workspaces = vec![json!({
            "workspaceId": "ws-1",
            "path": "/work/alpha",
            "title": "Alpha Workspace"
        })];
        insert_session(
            &mut store,
            "main",
            json!({
                "sessionId": "main",
                "title": "Main thread",
                "workspaceId": "ws-1",
                "cwd": "/work/alpha",
                "updatedAt": 1_760_000_200_000.0,
                "running": false,
                "blank": false
            }),
        );
        insert_session(
            &mut store,
            "fork",
            json!({
                "sessionId": "fork",
                "title": "Durable fork",
                "parentSessionId": "main",
                "origin": "fork",
                "cwd": "/work/beta",
                "updatedAt": 1_760_000_100.0, // seconds should normalize to ms
                "running": false,
                "blank": false
            }),
        );
        insert_session(
            &mut store,
            "subagent",
            json!({
                "sessionId": "subagent",
                "title": "Subagent run",
                "parentSessionId": "main",
                "origin": "subagent",
                "cwd": "/work/alpha",
                "updatedAt": 1_760_000_300_000.0,
                "running": true,
                "blank": false
            }),
        );
        insert_session(
            &mut store,
            "sidechat",
            json!({
                "sessionId": "sidechat",
                "title": "Ephemeral sidechat",
                "parentSessionId": "main",
                "origin": "fork",
                "ephemeral": true,
                "cwd": "/work/alpha",
                "updatedAt": 1_760_000_400_000.0,
                "running": false,
                "blank": false
            }),
        );
        insert_session(
            &mut store,
            "unassigned",
            json!({
                "sessionId": "unassigned",
                "updatedAt": 1_760_000_050_000.0,
                "running": false,
                "blank": true
            }),
        );
        // Title projection clears or overrides summary title.
        store
            .sessions
            .get_mut("unassigned")
            .unwrap()
            .projections
            .insert(
                "title".into(),
                tekes_agent_session::VersionedValue {
                    sequence: 3,
                    value: json!("Projected Title"),
                },
            );

        let app_archived = BTreeSet::new();
        let pinned = BTreeSet::new();
        let prefs = SidebarPreferences::default();
        assert_eq!(prefs.group_by, SidebarGroupBy::Folder);

        let proj = project_sidebar(
            &[SidebarEndpointSource {
                endpoint_id: "native",
                endpoint_label: "Tekes Kernel",
                harness_kind: "native",
                store: &store,
                application_archived: &app_archived,
            }],
            &pinned,
            &prefs,
            "",
            1_760_000_500_000,
        );

        assert!(proj.pinned.is_none());
        assert_eq!(proj.groups.len(), 3);
        assert_eq!(proj.groups[0].label, "Alpha Workspace");
        assert_eq!(proj.groups[0].items[0].address.session_id, "main");
        assert_eq!(proj.groups[1].label, "beta");
        assert_eq!(proj.groups[1].items[0].address.session_id, "fork");
        assert_eq!(
            proj.groups[1].items[0].kind,
            SidebarSessionKind::DurableFork
        );
        assert_eq!(proj.groups[1].items[0].updated_at_ms, 1_760_000_100_000);
        assert_eq!(proj.groups[2].label, "Unassigned");
        assert_eq!(proj.groups[2].items[0].title, "Projected Title");
    }

    #[test]
    fn supports_standalone_pinned_and_all_five_grouping_modes_across_endpoints() {
        let now_ms: i64 = 1_760_050_000_000;
        let mut kernel = make_store("kernel");
        insert_session(
            &mut kernel,
            "s-today-run",
            json!({
                "sessionId": "s-today-run",
                "title": "Running Today",
                "cwd": "/repo/app",
                "updatedAt": now_ms - 3_600_000,
                "running": true,
                "blank": false
            }),
        );
        insert_session(
            &mut kernel,
            "s-yesterday-wait",
            json!({
                "sessionId": "s-yesterday-wait",
                "title": "Needs Approval",
                "cwd": "/repo/app",
                "updatedAt": now_ms - MS_PER_DAY,
                "running": false,
                "blank": false
            }),
        );
        kernel
            .actionables
            .insert("act-1".into(), json!({ "sessionId": "s-yesterday-wait" }));

        let mut pi = make_store("pi");
        insert_session(
            &mut pi,
            "s-today-run", // same sessionId on different endpoint must stay distinct
            json!({
                "sessionId": "s-today-run",
                "title": "Pi Week Old",
                "cwd": "/repo/app",
                "updatedAt": now_ms - 4 * MS_PER_DAY,
                "running": false,
                "blank": false,
                "status": "failed"
            }),
        );
        insert_session(
            &mut pi,
            "s-archived",
            json!({
                "sessionId": "s-archived",
                "title": "Archived Thread",
                "cwd": "/repo/docs",
                "updatedAt": now_ms - 40 * MS_PER_DAY,
                "running": false,
                "blank": false
            }),
        );

        let sources = [
            SidebarEndpointSource {
                endpoint_id: "kernel",
                endpoint_label: "Tekes Kernel",
                harness_kind: "native",
                store: &kernel,
                application_archived: &BTreeSet::new(),
            },
            SidebarEndpointSource {
                endpoint_id: "pi",
                endpoint_label: "Pi",
                harness_kind: "pi",
                store: &pi,
                application_archived: &BTreeSet::from(["s-archived".to_owned()]),
            },
        ];

        let pinned_addr = SessionAddress {
            endpoint_id: "kernel".into(),
            session_id: "s-today-run".into(),
        };
        let pinned = BTreeSet::from([pinned_addr.clone()]);

        // 1. Folder mode disambiguates colliding folder labels across endpoints + isolates Pinned & Archived.
        let mut prefs = SidebarPreferences {
            show_archived: true,
            ..Default::default()
        };
        let folder_proj = project_sidebar(&sources, &pinned, &prefs, "", now_ms);
        assert_eq!(folder_proj.pinned.as_ref().unwrap().items.len(), 1);
        assert_eq!(
            folder_proj.pinned.as_ref().unwrap().items[0].address,
            pinned_addr
        );
        assert_eq!(folder_proj.archived_count, 1);
        assert_eq!(folder_proj.archived.as_ref().unwrap().items.len(), 1);
        assert_eq!(folder_proj.groups.len(), 2);
        let labels: Vec<&str> = folder_proj
            .groups
            .iter()
            .map(|g| g.label.as_str())
            .collect();
        assert!(labels.contains(&"app · Tekes Kernel"));
        assert!(labels.contains(&"app · Pi"));

        // 2. Time mode.
        prefs.set_group_by(SidebarGroupBy::Time);
        let time_proj = project_sidebar(&sources, &pinned, &prefs, "", now_ms);
        assert_eq!(time_proj.pinned.as_ref().unwrap().items.len(), 1);
        assert_eq!(
            time_proj
                .groups
                .iter()
                .map(|g| g.key.clone())
                .collect::<Vec<_>>(),
            vec![
                SidebarGroupKey::Time(SidebarTimeBucket::Yesterday),
                SidebarGroupKey::Time(SidebarTimeBucket::Last7Days),
            ]
        );

        // 3. Activity mode.
        prefs.set_group_by(SidebarGroupBy::Activity);
        let act_proj = project_sidebar(&sources, &pinned, &prefs, "", now_ms);
        assert_eq!(
            act_proj
                .groups
                .iter()
                .map(|g| g.key.clone())
                .collect::<Vec<_>>(),
            vec![
                SidebarGroupKey::Activity(SidebarActivityBucket::WaitingForInput),
                SidebarGroupKey::Activity(SidebarActivityBucket::Failed),
            ]
        );

        // 4. Endpoint mode.
        prefs.set_group_by(SidebarGroupBy::Endpoint);
        let ep_proj = project_sidebar(&sources, &pinned, &prefs, "", now_ms);
        assert_eq!(
            ep_proj
                .groups
                .iter()
                .map(|g| (g.label.as_str(), g.items.len()))
                .collect::<Vec<_>>(),
            vec![("Tekes Kernel", 1), ("Pi", 1)]
        );

        // 5. None (flat) mode still keeps standalone Pinned above Threads.
        prefs.set_group_by(SidebarGroupBy::None);
        let flat_proj = project_sidebar(&sources, &pinned, &prefs, "", now_ms);
        assert_eq!(flat_proj.pinned.as_ref().unwrap().items.len(), 1);
        assert_eq!(flat_proj.groups.len(), 1);
        assert_eq!(flat_proj.groups[0].key, SidebarGroupKey::All);
        assert_eq!(flat_proj.groups[0].items.len(), 2);
    }

    #[test]
    fn projects_registered_empty_workspaces_in_folder_mode_and_filters_on_search() {
        let store = make_store("kernel");
        let sources = [SidebarEndpointSource {
            endpoint_id: "kernel",
            endpoint_label: "Native Kernel",
            harness_kind: "native",
            store: &store,
            application_archived: &BTreeSet::new(),
        }];
        let mut registered = BTreeMap::new();
        registered.insert(
            "kernel".to_owned(),
            vec![
                SidebarWorkspaceEntry {
                    workspace_id: "ws-empty".to_owned(),
                    label: "Empty Alpha".to_owned(),
                    path: Some("/tmp/empty-alpha".to_owned()),
                    is_remote: false,
                    ..Default::default()
                },
                SidebarWorkspaceEntry {
                    workspace_id: "ws-other".to_owned(),
                    label: "Empty Beta".to_owned(),
                    path: Some("/tmp/empty-beta".to_owned()),
                    is_remote: false,
                    ..Default::default()
                },
            ],
        );
        let prefs = SidebarPreferences::default();
        let all_proj = project_sidebar_with_workspaces(
            &sources,
            &registered,
            &BTreeSet::new(),
            &prefs,
            "",
            1_760_000_000_000,
        );
        assert_eq!(all_proj.groups.len(), 2);
        assert!(all_proj.groups.iter().all(|g| g.items.is_empty()));
        assert_eq!(all_proj.groups[0].workspace_id.as_deref(), Some("ws-empty"));
        assert_eq!(
            all_proj.groups[0].workspace_path.as_deref(),
            Some("/tmp/empty-alpha")
        );

        let filtered = project_sidebar_with_workspaces(
            &sources,
            &registered,
            &BTreeSet::new(),
            &prefs,
            "beta",
            1_760_000_000_000,
        );
        assert_eq!(filtered.groups.len(), 1);
        assert_eq!(filtered.groups[0].label, "Empty Beta");
    }

    #[test]
    fn projects_body_search_snippets_auto_expands_and_paginates_active_items() {
        let now_ms: i64 = 1_760_100_000_000;
        let mut store = make_store("kernel");
        store.workspaces = vec![
            json!({ "workspaceId": "ws-a", "path": "/repo/alpha", "title": "Project Alpha" }),
            json!({ "workspaceId": "ws-b", "path": "/repo/beta", "title": "Project Beta" }),
        ];
        for (sid, ws_id, cwd, updated) in [
            ("s1", "ws-a", "/repo/alpha", now_ms - 10_000),
            ("s2", "ws-b", "/repo/beta", now_ms - 20_000),
            ("s3", "ws-a", "/repo/alpha", now_ms - 30_000),
        ] {
            insert_session(
                &mut store,
                sid,
                json!({
                    "sessionId": sid,
                    "title": "Shared Incident Review",
                    "workspaceId": ws_id,
                    "cwd": cwd,
                    "updatedAt": updated,
                    "running": false,
                    "blank": false,
                }),
            );
        }
        insert_session(
            &mut store,
            "s-arch",
            json!({
                "sessionId": "s-arch",
                "title": "Archived Hit",
                "workspaceId": "ws-a",
                "cwd": "/repo/alpha",
                "updatedAt": now_ms - 5_000,
                "running": false,
                "blank": false,
            }),
        );

        let app_archived = BTreeSet::from(["s-arch".to_owned()]);
        let sources = [SidebarEndpointSource {
            endpoint_id: "kernel",
            endpoint_label: "Native Kernel",
            harness_kind: "native",
            store: &store,
            application_archived: &app_archived,
        }];
        let mut prefs = SidebarPreferences::default();
        let beta_key = SidebarGroupKey::Folder(SidebarFolderKey {
            endpoint_id: "kernel".into(),
            identity: SidebarFolderIdentity::Id("ws-b".into()),
        });
        prefs.set_group_collapsed(beta_key.clone(), true);

        let mut content_hits = BTreeMap::new();
        content_hits.insert(
            SessionAddress {
                endpoint_id: "kernel".into(),
                session_id: "s2".into(),
            },
            "…found amber-zephyr-719 in stacktrace…".into(),
        );
        content_hits.insert(
            SessionAddress {
                endpoint_id: "kernel".into(),
                session_id: "s-arch".into(),
            },
            "…archived amber-zephyr-719…".into(),
        );

        let hit_proj = project_sidebar_with_search(
            &sources,
            &BTreeMap::new(),
            &BTreeSet::new(),
            &prefs,
            "amber-zephyr-719",
            &SidebarSearchAugmentation {
                content_hits,
                page_limit: Some(25),
            },
            now_ms,
        );
        assert_eq!(hit_proj.groups.len(), 1);
        assert_eq!(hit_proj.groups[0].label, "Project Beta");
        assert!(!hit_proj.groups[0].collapsed);
        assert_eq!(hit_proj.groups[0].items.len(), 1);
        assert_eq!(hit_proj.groups[0].items[0].address.session_id, "s2");
        assert_eq!(
            hit_proj.groups[0].items[0].search_snippet.as_deref(),
            Some("…found amber-zephyr-719 in stacktrace…")
        );
        // Archived item stays excluded from active groups and hidden when show_archived == false.
        assert_eq!(hit_proj.archived_count, 1);
        assert!(hit_proj.archived.is_none());

        // Pagination slices active items deterministically without affecting archived.
        let paged = project_sidebar_with_search(
            &sources,
            &BTreeMap::new(),
            &BTreeSet::new(),
            &prefs,
            "",
            &SidebarSearchAugmentation {
                content_hits: BTreeMap::new(),
                page_limit: Some(2),
            },
            now_ms,
        );
        assert_eq!(paged.total_active_count, 3);
        assert_eq!(paged.visible_active_count, 2);
        assert!(paged.has_more_items);
        let beta_group = paged
            .groups
            .iter()
            .find(|g| g.key == beta_key)
            .expect("collapsed group preserved when query is empty");
        assert!(beta_group.collapsed);
    }

    #[test]
    fn ungrouped_without_pinned_cannot_be_hidden_by_stale_collapse_pref() {
        let mut store = make_store("kernel");
        insert_session(
            &mut store,
            "s1",
            json!({
                "sessionId": "s1",
                "title": "One",
                "cwd": "/work/a",
                "updatedAt": 100,
                "running": false,
                "blank": false,
            }),
        );
        insert_session(
            &mut store,
            "s2",
            json!({
                "sessionId": "s2",
                "title": "Two",
                "cwd": "/work/a",
                "updatedAt": 200,
                "running": false,
                "blank": false,
            }),
        );
        let sources = [SidebarEndpointSource {
            endpoint_id: "kernel",
            endpoint_label: "Local",
            harness_kind: "tekes-kernel",
            store: &store,
            application_archived: &BTreeSet::new(),
        }];
        let mut prefs = SidebarPreferences {
            group_by: SidebarGroupBy::None,
            ..Default::default()
        };
        prefs.set_group_collapsed(SidebarGroupKey::All, true);

        // No pinned items -> stale `All` collapse must be ignored so threads stay visible.
        let flat = project_sidebar_with_workspaces(
            &sources,
            &BTreeMap::new(),
            &BTreeSet::new(),
            &prefs,
            "",
            300,
        );
        assert!(flat.pinned.is_none());
        assert_eq!(flat.groups.len(), 1);
        assert_eq!(flat.groups[0].key, SidebarGroupKey::All);
        assert!(!flat.groups[0].collapsed);
        assert_eq!(flat.groups[0].items.len(), 2);

        // With a pinned item -> `Other threads` header is visible, so collapse pref applies.
        let mut pinned = BTreeSet::new();
        pinned.insert(SessionAddress {
            endpoint_id: "kernel".into(),
            session_id: "s1".into(),
        });
        let with_pin =
            project_sidebar_with_workspaces(&sources, &BTreeMap::new(), &pinned, &prefs, "", 300);
        assert!(with_pin.pinned.is_some());
        assert_eq!(with_pin.groups.len(), 1);
        assert_eq!(with_pin.groups[0].key, SidebarGroupKey::All);
        assert_eq!(with_pin.groups[0].label, "Other threads");
        assert!(with_pin.groups[0].collapsed);

        // Pinned-only -> zero empty `Other threads` group.
        pinned.insert(SessionAddress {
            endpoint_id: "kernel".into(),
            session_id: "s2".into(),
        });
        let pinned_only =
            project_sidebar_with_workspaces(&sources, &BTreeMap::new(), &pinned, &prefs, "", 300);
        assert!(pinned_only.pinned.is_some());
        assert_eq!(pinned_only.pinned.as_ref().unwrap().items.len(), 2);
        assert!(pinned_only.groups.is_empty());
    }

    #[test]
    fn managed_projects_aggregate_folders_disambiguate_names_and_archive_without_reviving() {
        let mut store = make_store("kernel");
        insert_session(
            &mut store,
            "s-api",
            json!({"title":"API task","cwd":"/work/platform-api","updatedAt":2000.0}),
        );
        insert_session(
            &mut store,
            "s-web",
            json!({"title":"Web task","cwd":"/work/platform-web","updatedAt":3000.0}),
        );
        insert_session(
            &mut store,
            "s-hist",
            json!({"title":"Legacy docs","cwd":"/work/platform-old","updatedAt":1000.0}),
        );
        insert_session(
            &mut store,
            "s-other",
            json!({"title":"Other task","cwd":"/team-b/app","updatedAt":1500.0}),
        );
        let sources = [SidebarEndpointSource {
            endpoint_id: "kernel",
            endpoint_label: "Kernel",
            harness_kind: "native",
            store: &store,
            application_archived: &BTreeSet::new(),
        }];
        let mut pinned = BTreeSet::new();
        pinned.insert(SessionAddress {
            endpoint_id: "kernel".into(),
            session_id: "s-api".into(),
        });
        let mut registered = BTreeMap::new();
        registered.insert(
            "kernel".to_owned(),
            vec![
                SidebarWorkspaceEntry {
                    workspace_id: "proj-platform".into(),
                    label: "Platform".into(),
                    path: Some("/work/platform-api".into()),
                    is_remote: false,
                    project_id: Some("proj-platform".into()),
                    folders: vec!["/work/platform-api".into(), "/work/platform-web".into()],
                    historical_folders: vec!["/work/platform-old".into()],
                    archived: false,
                },
                SidebarWorkspaceEntry {
                    workspace_id: "proj-docs".into(),
                    label: "Platform".into(),
                    path: Some("/team-b/app".into()),
                    is_remote: false,
                    project_id: Some("proj-docs".into()),
                    folders: vec!["/team-b/app".into()],
                    historical_folders: Vec::new(),
                    archived: false,
                },
                SidebarWorkspaceEntry {
                    workspace_id: "proj-empty".into(),
                    label: "Empty Hub".into(),
                    path: Some("/work/empty-hub".into()),
                    is_remote: false,
                    project_id: Some("proj-empty".into()),
                    folders: vec!["/work/empty-hub".into()],
                    historical_folders: Vec::new(),
                    archived: false,
                },
            ],
        );

        let proj = project_sidebar_with_workspaces(
            &sources,
            &registered,
            &pinned,
            &SidebarPreferences::default(),
            "",
            5000,
        );
        assert_eq!(proj.pinned.as_ref().unwrap().items.len(), 1);
        assert_eq!(proj.groups.len(), 3);
        let plat = proj
            .groups
            .iter()
            .find(|g| g.project_id.as_deref() == Some("proj-platform"))
            .expect("platform group");
        assert_eq!(
            plat.items.len(),
            2,
            "web + historical_folders aggregate into Platform"
        );
        assert_eq!(plat.workspace_path.as_deref(), Some("/work/platform-api"));
        let other = proj
            .groups
            .iter()
            .find(|g| g.project_id.as_deref() == Some("proj-docs"))
            .expect("same-name project");
        assert_ne!(
            plat.label, other.label,
            "same-name projects on same endpoint must disambiguate"
        );
        assert!(
            proj.groups
                .iter()
                .any(|g| g.project_id.as_deref() == Some("proj-empty") && g.items.is_empty())
        );

        // Archiving Platform hides it AND its pinned session across ALL group_by modes without mutating pin.
        registered.get_mut("kernel").unwrap()[0].archived = true;
        for group_by in [
            SidebarGroupBy::Folder,
            SidebarGroupBy::Activity,
            SidebarGroupBy::Time,
            SidebarGroupBy::None,
        ] {
            let mut prefs = SidebarPreferences::default();
            prefs.set_group_by(group_by);
            let archived_proj =
                project_sidebar_with_workspaces(&sources, &registered, &pinned, &prefs, "", 5000);
            assert!(
                archived_proj.pinned.is_none(),
                "archived project's pinned session must leave active Pinned in {group_by:?}"
            );
            assert!(
                archived_proj
                    .groups
                    .iter()
                    .flat_map(|g| &g.items)
                    .all(|i| !matches!(
                        i.address.session_id.as_str(),
                        "s-api" | "s-web" | "s-hist"
                    )),
                "archived project must not revive from sessions in {group_by:?}"
            );
        }

        // Restoring Platform brings back both its project group AND original pinned session.
        registered.get_mut("kernel").unwrap()[0].archived = false;
        let restored = project_sidebar_with_workspaces(
            &sources,
            &registered,
            &pinned,
            &SidebarPreferences::default(),
            "",
            5000,
        );
        assert_eq!(
            restored.pinned.as_ref().unwrap().items[0]
                .address
                .session_id,
            "s-api"
        );
    }

    #[test]
    fn same_parent_same_name_projects_and_fallbacks_disambiguate_compactly() {
        let store = MemoryProjectionStore::new("kernel");
        let sources = [SidebarEndpointSource {
            endpoint_id: "kernel",
            endpoint_label: "Local",
            harness_kind: "native",
            store: &store,
            application_archived: &BTreeSet::new(),
        }];
        let mut registered = BTreeMap::new();
        registered.insert(
            "kernel".to_owned(),
            vec![
                SidebarWorkspaceEntry {
                    workspace_id: "proj-s1".into(),
                    project_id: Some("proj-s1".into()),
                    label: "SharedName".into(),
                    path: Some("/tmp/tekes-p12-verify-zh-long-uuid/shared-one".into()),
                    folders: vec!["/tmp/tekes-p12-verify-zh-long-uuid/shared-one".into()],
                    ..Default::default()
                },
                SidebarWorkspaceEntry {
                    workspace_id: "proj-s2".into(),
                    project_id: Some("proj-s2".into()),
                    label: "SharedName".into(),
                    path: Some("/tmp/tekes-p12-verify-zh-long-uuid/shared-two".into()),
                    folders: vec!["/tmp/tekes-p12-verify-zh-long-uuid/shared-two".into()],
                    ..Default::default()
                },
            ],
        );
        let proj = project_sidebar_with_workspaces(
            &sources,
            &registered,
            &BTreeSet::new(),
            &SidebarPreferences::default(),
            "",
            5000,
        );
        let labels: Vec<&str> = proj.groups.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(
            labels,
            vec!["#1 shared-one · SharedName", "#2 shared-two · SharedName"]
        );

        // Different-parent same-basename projects pick parent segment.
        assert_eq!(
            disambiguate_same_name_hints(
                "app",
                &[
                    (Some("/work/team-a/app"), "p1"),
                    (Some("/work/team-b/app"), "p2"),
                ]
            ),
            vec!["team-a", "team-b"]
        );

        // Identical or missing paths fall back to stable deterministic #1 / #2.
        assert_eq!(
            disambiguate_same_name_hints("Dup", &[(None, "p-b"), (None, "p-a")]),
            vec!["#2", "#1"]
        );
    }
}
