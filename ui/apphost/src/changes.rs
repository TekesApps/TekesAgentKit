//! `WorkspaceChangesContainer` backed by real repository / turn-change state from
//! `WorkspaceBinding::snapshot_git_review()`, supporting multi-repository switching, all
//! comparison scopes (`LastTurn`, `Uncommitted`, `Unstaged`, `Staged`, `Committed`, `Branch`),
//! `Unified` / `SideBySide` / `Stacked` diff layouts, branch switch/create, selective commit,
//! and diff quote fencing.

use crate::{AgentContainerAdapter, ManagedAgentContainer, SharedAgentWorkbench};
use anyhow::Result;
use tekes_agent_components_ui::{
    CHANGES_SHELL_ID, ChangesReviewDiffLayout, ChangesReviewFileRow, ChangesReviewIntent,
    ChangesReviewMenuOption, ChangesReviewScopeKind, ChangesReviewStatusKind,
    ChangesReviewViewModel, ResponsiveWidthMode, WorkspaceChangesSurface,
};
use tekes_agent_contract::{ArtifactSelectionReference, Utf16SelectionRange};
use tekes_agent_ui_bindings::{
    ChangesScope, ComposerQuoteRequest, DiffLayoutMode, SessionTurnOption, WorkbenchCommand,
    WorkspaceBinding, WorkspaceGitFileChange, WorkspaceGitStatusState, sha256_prefixed,
};
use tekes_ui_app_host::LocalContainer;
use tekes_ui_controls::composition::{ContentActionRecord, ContentHost};

struct WorkspaceChangesAdapter {
    surface: WorkspaceChangesSurface,
    last_width_mode: ResponsiveWidthMode,
}

impl WorkspaceChangesAdapter {
    fn new(locale: crate::AgentLocale) -> Self {
        Self {
            surface: WorkspaceChangesSurface::with_locale(locale),
            last_width_mode: ResponsiveWidthMode::Expanded,
        }
    }

    fn map_scope_to_view(scope: ChangesScope) -> ChangesReviewScopeKind {
        match scope {
            ChangesScope::LastTurn => ChangesReviewScopeKind::LastTurn,
            ChangesScope::Uncommitted => ChangesReviewScopeKind::Uncommitted,
            ChangesScope::Unstaged => ChangesReviewScopeKind::Unstaged,
            ChangesScope::Staged => ChangesReviewScopeKind::Staged,
            ChangesScope::Committed => ChangesReviewScopeKind::Committed,
            ChangesScope::Branch => ChangesReviewScopeKind::Branch,
        }
    }

    fn map_scope_from_view(scope: ChangesReviewScopeKind) -> ChangesScope {
        match scope {
            ChangesReviewScopeKind::LastTurn => ChangesScope::LastTurn,
            ChangesReviewScopeKind::Uncommitted => ChangesScope::Uncommitted,
            ChangesReviewScopeKind::Unstaged => ChangesScope::Unstaged,
            ChangesReviewScopeKind::Staged => ChangesScope::Staged,
            ChangesReviewScopeKind::Committed => ChangesScope::Committed,
            ChangesReviewScopeKind::Branch => ChangesScope::Branch,
        }
    }

    fn map_layout_to_view(layout: DiffLayoutMode) -> ChangesReviewDiffLayout {
        match layout {
            DiffLayoutMode::Unified => ChangesReviewDiffLayout::Unified,
            DiffLayoutMode::SideBySide => ChangesReviewDiffLayout::SideBySide,
            DiffLayoutMode::Stacked => ChangesReviewDiffLayout::Stacked,
        }
    }

    fn map_layout_from_view(layout: ChangesReviewDiffLayout) -> DiffLayoutMode {
        match layout {
            ChangesReviewDiffLayout::Unified => DiffLayoutMode::Unified,
            ChangesReviewDiffLayout::SideBySide => DiffLayoutMode::SideBySide,
            ChangesReviewDiffLayout::Stacked => DiffLayoutMode::Stacked,
        }
    }

    fn format_file_row(
        locale: crate::AgentLocale,
        f: &WorkspaceGitFileChange,
        checked_for_commit: bool,
    ) -> ChangesReviewFileRow {
        let badge = if f.status_badge.trim().is_empty() {
            "•"
        } else {
            f.status_badge.trim()
        };
        let label = match (f.additions, f.deletions) {
            (Some(add), Some(del)) => format!("{badge} {} (+{add} -{del})", f.path),
            _ if f.is_binary => format!(
                "{badge} {} {}",
                f.path,
                locale.text("(binary)", "（二进制）")
            ),
            _ => format!("{badge} {}", f.path),
        };
        ChangesReviewFileRow {
            path: f.path.clone(),
            label,
            is_binary: f.is_binary,
            checked_for_commit,
            is_conflict: f.is_conflict,
        }
    }

    fn normalize_turn_id(raw: &str) -> String {
        if let Ok(parts) = serde_json::from_str::<Vec<String>>(raw)
            && let Some(last) = parts.last()
        {
            return last.strip_prefix("turn:").unwrap_or(last).to_owned();
        }
        if let Some((_, tail)) = raw.rsplit_once(":turn:") {
            return tail.to_owned();
        }
        raw.strip_prefix("turn:").unwrap_or(raw).to_owned()
    }

    fn sync_session_turns(workbench: &SharedAgentWorkbench, ws: &WorkspaceBinding) {
        let Some(run) = workbench.run_binding() else {
            ws.set_session_turns_async(None, Vec::new());
            return;
        };
        let session_id = run.current_scope().map(|s| s.session_id);
        let run_snap = run.run_snapshot();
        let turns = run_snap
            .transcript
            .turns
            .iter()
            .enumerate()
            .map(|(idx, turn)| {
                let normalized_id = Self::normalize_turn_id(&turn.id);
                let preview: String = turn.input.split_whitespace().collect::<Vec<_>>().join(" ");
                let short: String = preview.chars().take(28).collect();
                let label = if short.is_empty() {
                    format!("Turn #{}", idx + 1)
                } else {
                    format!("Turn #{} · {short}", idx + 1)
                };
                SessionTurnOption {
                    turn_id: normalized_id,
                    label,
                }
            })
            .collect();
        ws.set_session_turns_async(session_id, turns);
    }

    fn review_view_model(
        locale: crate::AgentLocale,
        ws: &WorkspaceBinding,
    ) -> ChangesReviewViewModel {
        let snap = ws.snapshot_git_review();
        let status = match &snap.status_state {
            WorkspaceGitStatusState::Loading => ChangesReviewStatusKind::Loading,
            WorkspaceGitStatusState::NotRepository(msg) => {
                ChangesReviewStatusKind::NotRepository(msg.clone())
            }
            WorkspaceGitStatusState::Unavailable(msg) => {
                ChangesReviewStatusKind::Unavailable(msg.clone())
            }
            WorkspaceGitStatusState::Error(msg) => ChangesReviewStatusKind::Error(msg.clone()),
            WorkspaceGitStatusState::Ready => {
                if snap.files.is_empty() {
                    let msg = snap
                        .scope_notice
                        .clone()
                        .unwrap_or_else(|| match snap.scope {
                            ChangesScope::LastTurn => locale
                                .text(
                                    "No recorded edits for the selected turn.",
                                    "所选轮次没有记录到文件修改。",
                                )
                                .to_owned(),
                            ChangesScope::Uncommitted => locale
                                .text("Working tree is clean.", "工作区干净。")
                                .to_owned(),
                            ChangesScope::Unstaged => locale
                                .text("No unstaged changes.", "没有未暂存的变更。")
                                .to_owned(),
                            ChangesScope::Staged => locale
                                .text("No staged changes.", "没有已暂存的变更。")
                                .to_owned(),
                            ChangesScope::Committed => locale
                                .text("No commit files to inspect.", "没有可查看的提交文件。")
                                .to_owned(),
                            ChangesScope::Branch => locale
                                .text(
                                    "No changes compared to base branch.",
                                    "与基准分支相比没有变更。",
                                )
                                .to_owned(),
                        });
                    ChangesReviewStatusKind::Empty(msg)
                } else {
                    ChangesReviewStatusKind::Ready
                }
            }
        };

        let repositories = snap
            .repositories
            .iter()
            .map(|repo| {
                let selected =
                    snap.selected_repository_path.as_deref() == Some(repo.repository_root.as_str());
                let branch_suffix = repo
                    .branch
                    .as_deref()
                    .map(|b| format!(" ({b})"))
                    .unwrap_or_default();
                let label = if repo.relative_path.is_empty() || repo.relative_path == "." {
                    format!("{}{branch_suffix}", repo.name)
                } else {
                    format!("{}{branch_suffix}", repo.relative_path)
                };
                ChangesReviewMenuOption {
                    value: repo.repository_root.clone(),
                    label,
                    selected,
                    disabled: false,
                }
            })
            .collect();

        let branches = snap
            .branches
            .iter()
            .map(|b| {
                let mut label = b.name.clone();
                if let (Some(ahead), Some(behind)) = (b.ahead_of_upstream, b.behind_upstream)
                    && (ahead > 0 || behind > 0)
                {
                    label.push_str(&format!(" ↑{ahead} ↓{behind}"));
                }
                ChangesReviewMenuOption {
                    value: b.name.clone(),
                    label,
                    selected: b.is_current || b.name == snap.branch,
                    disabled: false,
                }
            })
            .collect();

        let (target_label, targets) = match snap.scope {
            ChangesScope::Committed => {
                let mut opts: Vec<ChangesReviewMenuOption> = snap
                    .commits
                    .iter()
                    .map(|c| {
                        let subj: String = c.subject.chars().take(36).collect();
                        ChangesReviewMenuOption {
                            value: format!("commit:{}", c.id),
                            label: format!("{} · {subj}", c.short_id),
                            selected: snap.selected_commit_id.as_deref() == Some(c.id.as_str()),
                            disabled: false,
                        }
                    })
                    .collect();
                if snap.next_commit_offset.is_some() {
                    opts.push(ChangesReviewMenuOption {
                        value: "load_more".to_owned(),
                        label: locale
                            .text("Load more commits…", "加载更多提交…")
                            .to_owned(),
                        selected: false,
                        disabled: false,
                    });
                }
                let lbl = snap
                    .commits
                    .iter()
                    .find(|c| snap.selected_commit_id.as_deref() == Some(c.id.as_str()))
                    .map(|c| c.short_id.clone())
                    .unwrap_or_else(|| locale.text("Commit", "提交").to_owned());
                (lbl, opts)
            }
            ChangesScope::Branch => {
                let opts = snap
                    .branches
                    .iter()
                    .map(|b| ChangesReviewMenuOption {
                        value: format!("base:{}", b.name),
                        label: b.name.clone(),
                        selected: snap.base_branch.as_deref() == Some(b.name.as_str()),
                        disabled: false,
                    })
                    .collect();
                let lbl = snap
                    .base_branch
                    .clone()
                    .unwrap_or_else(|| locale.text("Base branch", "基准分支").to_owned());
                (lbl, opts)
            }
            ChangesScope::LastTurn => {
                let opts = snap
                    .session_turns
                    .iter()
                    .map(|t| ChangesReviewMenuOption {
                        value: format!("turn:{}", t.turn_id),
                        label: t.label.clone(),
                        selected: snap.selected_turn_id.as_deref() == Some(t.turn_id.as_str()),
                        disabled: false,
                    })
                    .collect();
                let lbl = snap
                    .session_turns
                    .iter()
                    .find(|t| snap.selected_turn_id.as_deref() == Some(t.turn_id.as_str()))
                    .map(|t| match locale {
                        crate::AgentLocale::En => format!("Turn {}", t.turn_id),
                        crate::AgentLocale::ZhHans => format!("第 {} 轮", t.turn_id),
                    })
                    .unwrap_or_else(|| locale.text("Turn", "轮次").to_owned());
                (lbl, opts)
            }
            ChangesScope::Uncommitted | ChangesScope::Unstaged | ChangesScope::Staged => {
                ("—".to_owned(), Vec::new())
            }
        };

        let files: Vec<ChangesReviewFileRow> = snap
            .files
            .iter()
            .map(|f| Self::format_file_row(locale, f, snap.checked_commit_paths.contains(&f.path)))
            .collect();
        let commit_candidates: Vec<ChangesReviewFileRow> = snap
            .uncommitted_files
            .iter()
            .map(|f| Self::format_file_row(locale, f, snap.checked_commit_paths.contains(&f.path)))
            .collect();

        let counts_label = if matches!(status, ChangesReviewStatusKind::Ready) {
            match locale {
                crate::AgentLocale::En => format!(
                    "{} {} (+{} -{})",
                    files.len(),
                    if files.len() == 1 { "file" } else { "files" },
                    snap.total_additions,
                    snap.total_deletions
                ),
                crate::AgentLocale::ZhHans => format!(
                    "{} 个文件 (+{} -{})",
                    files.len(),
                    snap.total_additions,
                    snap.total_deletions
                ),
            }
        } else {
            locale.text("Changes", "变更").to_owned()
        };

        let banner_notice = snap.mutation_notice.clone().or_else(|| {
            if !matches!(status, ChangesReviewStatusKind::Empty(_)) {
                snap.scope_notice.clone()
            } else {
                None
            }
        });

        ChangesReviewViewModel {
            connection_id: snap.connection_id,
            workspace_id: snap.workspace_id,
            status,
            repository_label: snap.selected_repository_name,
            repositories,
            branch_label: snap.branch,
            branches,
            scope: Self::map_scope_to_view(snap.scope),
            scope_label: snap.scope.title().to_owned(),
            target_label,
            targets,
            comparison_label: snap.comparison_label,
            counts_label,
            layout: Self::map_layout_to_view(snap.diff_layout),
            files,
            commit_candidates,
            selected_path: snap.selected_file_path,
            diff_revision: snap.diff_revision,
            diff_text: snap.selected_file_diff,
            selected_is_binary: snap.selected_file_is_binary,
            can_change_branch: snap.can_change_branch,
            can_commit: snap.can_commit,
            banner_notice,
            banner_error: snap.mutation_error,
        }
    }
}

impl AgentContainerAdapter for WorkspaceChangesAdapter {
    fn sync_from_workbench(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        width_mode: ResponsiveWidthMode,
    ) {
        self.last_width_mode = width_mode;
        let Some(ws) = workbench.workspace_binding() else {
            return;
        };
        let locale = workbench.locale();
        self.surface.set_locale(locale);
        Self::sync_session_turns(workbench, &ws);
        let model = Self::review_view_model(locale, &ws);
        self.surface
            .set_diff_context_lines(workbench.diff_context_lines());
        self.surface.sync_review(host, &model, width_mode);
    }

    fn handle_actions(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        records: Vec<ContentActionRecord>,
    ) {
        if records.is_empty() {
            return;
        }
        let Some(ws) = workbench.workspace_binding() else {
            return;
        };
        let model = Self::review_view_model(workbench.locale(), &ws);

        for intent in self.surface.handle_review_actions(host, &model, &records) {
            match intent {
                ChangesReviewIntent::SelectRepository(root) => {
                    ws.select_repository_async(&root);
                }
                ChangesReviewIntent::SwitchBranch(name) => {
                    ws.switch_branch_async(&name);
                }
                ChangesReviewIntent::CreateBranch(name) => {
                    ws.create_branch_async(&name);
                }
                ChangesReviewIntent::SelectScope(scope) => {
                    ws.set_review_scope_async(Self::map_scope_from_view(scope));
                }
                ChangesReviewIntent::SelectCommit(id) => {
                    ws.select_commit_async(&id);
                }
                ChangesReviewIntent::LoadMoreCommits => {
                    ws.load_more_commits_async();
                }
                ChangesReviewIntent::SelectBaseBranch(branch) => {
                    ws.select_base_branch_async(&branch);
                }
                ChangesReviewIntent::SelectTurn(turn_id) => {
                    ws.select_turn_async(&turn_id);
                }
                ChangesReviewIntent::SelectLayout(layout) => {
                    ws.set_diff_layout(Self::map_layout_from_view(layout));
                }
                ChangesReviewIntent::SelectFile(path) => {
                    ws.select_change_and_load_diff_async(path);
                }
                ChangesReviewIntent::SetCommitPathChecked { path, checked } => {
                    ws.set_commit_path_checked(&path, checked);
                }
                ChangesReviewIntent::CommitChecked { message } => {
                    ws.commit_checked_paths_async(&message);
                }
                ChangesReviewIntent::QuoteDiff {
                    path,
                    revision,
                    excerpt,
                } => {
                    let digest = sha256_prefixed(excerpt.as_bytes());
                    let utf16_len = excerpt.encode_utf16().count().min(120) as u64;
                    if let Ok(reference) = ArtifactSelectionReference::capture(
                        format!("{}:{path}", ws.workspace_id()),
                        path.clone(),
                        "git-diff".to_owned(),
                        vec!["diff".into()],
                        revision,
                        digest,
                        &excerpt,
                        Utf16SelectionRange {
                            location: 0,
                            length: utf16_len,
                        },
                        32,
                        32,
                    ) {
                        let req = ComposerQuoteRequest {
                            destination: workbench
                                .run_binding()
                                .and_then(|r| r.current_destination()),
                            reference,
                            comment: format!("引用 {path} 变更 Diff"),
                        };
                        if let Some(run) = workbench.run_binding() {
                            workbench.set_latest_quote(req.reference.clone());
                            run.apply_quote(req);
                        } else {
                            workbench.enqueue_command(WorkbenchCommand::QuoteToComposer(req));
                        }
                    }
                }
                ChangesReviewIntent::Refresh => {
                    ws.refresh_git_review_async();
                }
            }
        }

        // Re-sync immediately so local panel toggles (inline New Branch form, commit file
        // drawer, checkbox state) take effect in ContentHost even without a revision bump.
        let locale = workbench.locale();
        self.surface.set_locale(locale);
        let updated = Self::review_view_model(locale, &ws);
        self.surface
            .sync_review(host, &updated, self.last_width_mode);
    }
}

pub struct WorkspaceChangesContainer;

impl WorkspaceChangesContainer {
    pub fn build(id: impl Into<String>, workbench: SharedAgentWorkbench) -> Result<LocalContainer> {
        let locale = workbench.locale();
        let title = locale.text("Review", "审阅");
        let container = ManagedAgentContainer::build_local(
            id,
            CHANGES_SHELL_ID,
            WorkspaceChangesSurface::build_content_with_locale(locale),
            workbench,
            WorkspaceChangesAdapter::new(locale),
            false,
        )?;
        Ok(container.title(title).switcher_icon("tekes-tab-diffs"))
    }
}

#[cfg(test)]
mod tests {
    use super::WorkspaceChangesAdapter;

    #[test]
    fn normalize_turn_id_extracts_numeric_turn_from_scoped_json_and_plain_formats() {
        assert_eq!(
            WorkspaceChangesAdapter::normalize_turn_id(
                r#"["kernel-kernel-local","sess-123","turn:1"]"#
            ),
            "1"
        );
        assert_eq!(
            WorkspaceChangesAdapter::normalize_turn_id("sess:turn:2"),
            "2"
        );
        assert_eq!(WorkspaceChangesAdapter::normalize_turn_id("turn:3"), "3");
        assert_eq!(WorkspaceChangesAdapter::normalize_turn_id("4"), "4");
    }
}
