//! Workspace Changes surface aligned with Tekes Review: multi-repository selector,
//! comparison scopes (`Last Turn`, `Uncommitted`, `Unstaged`, `Staged`, `Committed`, `Branch`),
//! `Unified` / `Split` / `Stacked` diff layouts, branch switch/create, and selective file commit.

use crate::AgentLocale;
use crate::ResponsiveWidthMode;
use crate::ids::*;
use crate::ui_helpers::{card_panel, icon_button, icon_row, label_text, secondary_text};
use std::collections::BTreeMap;
use tekes_ui_controls::{
    ButtonVariant, CheckState, ScrollArea,
    composition::{
        Button, CheckboxContent, ComponentId, Content, ContentActionKind, ContentActionPayload,
        ContentActionRecord, ContentHost, ListDisplayUpdate, ListIntentKind, ListRowDisplay,
        MenuContent, MenuEntry, RichContent, RichDocument, ScrollContent, SegmentedControlContent,
        SelectableListContent, SplitViewConfig, SplitViewConstruction, SplitViewContent,
        SplitViewSlotIds, StackContent, TextContent, TextFieldContent,
    },
    extended::{
        Axis, DiffKind, DiffLine, DiffView, KeyedListItem, KeyedListSnapshot, ListBudget,
        ListDatasetKey, ListItemKey,
    },
    layout::Insets,
};
use tekes_ui_tokens::{Spacing, proposal::layout::MainAxisDistribution};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeRowModel {
    pub path: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangesViewModel {
    pub workspace_id: String,
    pub branch: String,
    pub git_revision: String,
    pub mode_index: usize,
    pub files: Vec<ChangeRowModel>,
    pub selected_path: Option<String>,
    pub diff_revision: String,
    pub diff_text: String,
    pub can_commit: bool,
    pub commit_status: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangesIntent {
    SelectMode(usize),
    SelectFile(String),
    QuoteDiff {
        path: String,
        revision: String,
        excerpt: String,
    },
    Commit {
        message: String,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChangesReviewScopeKind {
    LastTurn,
    #[default]
    Uncommitted,
    Unstaged,
    Staged,
    Committed,
    Branch,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChangesReviewDiffLayout {
    #[default]
    Unified,
    SideBySide,
    Stacked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangesReviewStatusKind {
    Loading,
    NotRepository(String),
    Ready,
    Empty(String),
    Unavailable(String),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangesReviewMenuOption {
    pub value: String,
    pub label: String,
    pub selected: bool,
    pub disabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangesReviewFileRow {
    pub path: String,
    pub label: String,
    pub is_binary: bool,
    pub checked_for_commit: bool,
    pub is_conflict: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangesReviewViewModel {
    pub connection_id: String,
    pub workspace_id: String,
    pub status: ChangesReviewStatusKind,
    pub repository_label: String,
    pub repositories: Vec<ChangesReviewMenuOption>,
    pub branch_label: String,
    pub branches: Vec<ChangesReviewMenuOption>,
    pub scope: ChangesReviewScopeKind,
    pub scope_label: String,
    pub target_label: String,
    pub targets: Vec<ChangesReviewMenuOption>,
    pub comparison_label: String,
    pub counts_label: String,
    pub layout: ChangesReviewDiffLayout,
    pub files: Vec<ChangesReviewFileRow>,
    pub commit_candidates: Vec<ChangesReviewFileRow>,
    pub selected_path: Option<String>,
    pub diff_revision: String,
    pub diff_text: String,
    pub selected_is_binary: bool,
    pub can_change_branch: bool,
    pub can_commit: bool,
    pub banner_notice: Option<String>,
    pub banner_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangesReviewIntent {
    SelectRepository(String),
    SwitchBranch(String),
    CreateBranch(String),
    SelectScope(ChangesReviewScopeKind),
    SelectCommit(String),
    LoadMoreCommits,
    SelectBaseBranch(String),
    SelectTurn(String),
    SelectLayout(ChangesReviewDiffLayout),
    SelectFile(String),
    SetCommitPathChecked {
        path: String,
        checked: bool,
    },
    CommitChecked {
        message: String,
    },
    QuoteDiff {
        path: String,
        revision: String,
        excerpt: String,
    },
    Refresh,
}

#[derive(Debug)]
pub struct WorkspaceChangesSurface {
    locale: AgentLocale,
    next_key: u64,
    dataset_gen: u64,
    last_workspace_key: String,
    path_to_key: BTreeMap<String, ListItemKey>,
    key_to_path: BTreeMap<ListItemKey, String>,
    last_list_sig: String,
    last_diff_sig: String,
    last_controls_sig: String,
    last_banner_sig: String,
    last_drawer_sig: String,
    last_body_mode_sig: String,
    diff_revision_counter: u64,
    diff_context_lines: usize,
    branch_form_open: bool,
    branch_form_repo: Option<(String, String)>,
    commit_drawer_open: bool,
    checkbox_paths: Vec<String>,
    last_cleared_notice: Option<String>,
}

impl Default for WorkspaceChangesSurface {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceChangesSurface {
    pub fn new() -> Self {
        Self::with_locale(AgentLocale::En)
    }

    pub fn with_locale(locale: AgentLocale) -> Self {
        Self {
            locale,
            next_key: 1,
            dataset_gen: 3,
            last_workspace_key: String::new(),
            path_to_key: BTreeMap::new(),
            key_to_path: BTreeMap::new(),
            last_list_sig: String::new(),
            last_diff_sig: String::new(),
            last_controls_sig: String::new(),
            last_banner_sig: String::new(),
            last_drawer_sig: String::new(),
            last_body_mode_sig: String::new(),
            diff_revision_counter: 1,
            diff_context_lines: 3,
            branch_form_open: false,
            branch_form_repo: None,
            commit_drawer_open: false,
            checkbox_paths: Vec::new(),
            last_cleared_notice: None,
        }
    }

    pub fn set_locale(&mut self, locale: AgentLocale) {
        self.locale = locale;
    }

    pub fn diff_context_lines(&self) -> usize {
        self.diff_context_lines
    }

    pub fn set_diff_context_lines(&mut self, lines: usize) {
        self.diff_context_lines = lines;
    }

    fn budget() -> ListBudget {
        ListBudget {
            max_items: 256,
            max_display_items: 256,
            max_utf8_bytes: 256_000,
            max_staging_units: 32_000,
        }
    }

    fn build_files_list_scroll(dataset: ListDatasetKey) -> Content {
        let initial_snap = KeyedListSnapshot {
            dataset,
            items: Vec::new(),
            display_items: Vec::new(),
        };
        let mut initial_rows = Vec::new();
        let mut list = SelectableListContent::keyed(
            "Changed files",
            &initial_snap,
            &mut initial_rows,
            Self::budget(),
        )
        .expect("empty changes list");
        list.set_navigation_layout(true);
        list.set_navigation_selection_fill_only(true);
        let scroll = ScrollContent::new(
            ScrollArea::default(),
            Content::new(CHANGES_FILES_LIST_ID, list),
        )
        .scrollbar(true)
        .with_viewport_height(Some(104.0));
        Content::new(CHANGES_FILES_SCROLL_ID, scroll)
    }

    fn build_unified_diff_scroll(doc: RichDocument) -> Content {
        let diff_rich = RichContent::new("workspace-diff", 1, doc).expect("valid diff RichContent");
        let diff_scroll = ScrollContent::new(
            ScrollArea::default(),
            Content::new(CHANGES_DIFF_RICH_ID, diff_rich),
        )
        .scrollbar(true);
        Content::new(CHANGES_DIFF_SCROLL_ID, diff_scroll)
    }

    fn build_split_diff_view(
        axis: Axis,
        left_doc: RichDocument,
        right_doc: RichDocument,
    ) -> Content {
        let left_rich =
            RichContent::new("workspace-diff-left", 1, left_doc).expect("valid left RichContent");
        let right_rich = RichContent::new("workspace-diff-right", 1, right_doc)
            .expect("valid right RichContent");
        let left_scroll = Content::new(
            CHANGES_DIFF_LEFT_SCROLL_ID,
            ScrollContent::new(
                ScrollArea::default(),
                Content::new(CHANGES_DIFF_LEFT_RICH_ID, left_rich),
            )
            .scrollbar(true),
        );
        let right_scroll = Content::new(
            CHANGES_DIFF_RIGHT_SCROLL_ID,
            ScrollContent::new(
                ScrollArea::default(),
                Content::new(CHANGES_DIFF_RIGHT_RICH_ID, right_rich),
            )
            .scrollbar(true),
        );
        let split = SplitViewContent::try_new(SplitViewConstruction {
            config: SplitViewConfig {
                axis,
                ratio: 0.5,
                divider: 1.0,
                min_pane: 0.0,
                collapsed: None,
            },
            slots: SplitViewSlotIds {
                leading: CHANGES_SPLIT_LEAD_ID,
                trailing: CHANGES_SPLIT_TRAIL_ID,
                divider: CHANGES_SPLIT_DIVIDER_ID,
            },
            leading: left_scroll,
            trailing: right_scroll,
            budget: 256 * 1024,
        })
        .expect("valid SplitViewContent for diff");
        Content::new(CHANGES_DIFF_SPLIT_ID, split)
    }

    pub fn build_content() -> Content {
        Self::build_content_with_locale(AgentLocale::En)
    }

    pub fn build_content_with_locale(locale: AgentLocale) -> Content {
        let mut repo_menu =
            MenuContent::new(locale.text("Repository ▾", "仓库 ▾"), Vec::<String>::new());
        repo_menu.set_trigger_variant(ButtonVariant::Quiet);
        repo_menu.set_trigger_accessible_name(Some(locale.text("Repository", "仓库").to_owned()));

        let mut branch_menu =
            MenuContent::new(locale.text("Branch ▾", "分支 ▾"), Vec::<String>::new());
        branch_menu.set_trigger_variant(ButtonVariant::Quiet);
        branch_menu.set_trigger_accessible_name(Some(locale.text("Branch", "分支").to_owned()));

        let refresh_btn = icon_button(
            CHANGES_REFRESH_ICON_ID,
            "tekes-refresh",
            locale.text("Refresh review", "刷新审阅"),
        );
        let quote_btn = icon_button(
            CHANGES_QUOTE_ICON_ID,
            "tekes-quote",
            locale.text("Quote diff to conversation", "引用差异到对话"),
        );

        let header_row = StackContent::horizontal(
            Spacing::Tight.value(),
            vec![
                Content::new(CHANGES_REPO_MENU_ID, repo_menu),
                Content::new(CHANGES_BRANCH_MENU_ID, branch_menu),
                Content::new(
                    CHANGES_HEADER_ID,
                    label_text(locale.text("Changes", "变更")),
                ),
                Content::new(CHANGES_REFRESH_BTN_ID, refresh_btn),
                Content::new(CHANGES_QUOTE_BTN_ID, quote_btn),
            ],
        )
        .with_flexible_child(CHANGES_HEADER_ID)
        .into_content_with_distribution(CHANGES_HEADER_ROW_ID, MainAxisDistribution::SpaceBetween);

        let mut scope_menu = MenuContent::new(
            locale.text("Uncommitted ▾", "未提交 ▾"),
            Vec::<String>::new(),
        );
        scope_menu.set_trigger_variant(ButtonVariant::Quiet);
        scope_menu
            .set_trigger_accessible_name(Some(locale.text("Review scope", "审阅范围").to_owned()));

        let mut target_menu =
            MenuContent::new(locale.text("Target ▾", "目标 ▾"), Vec::<String>::new());
        target_menu.set_trigger_variant(ButtonVariant::Quiet);
        target_menu.set_trigger_accessible_name(Some(
            locale.text("Comparison target", "对比目标").to_owned(),
        ));

        let scope_row = Content::new(
            CHANGES_SCOPE_ROW_ID,
            StackContent::horizontal(
                Spacing::Tight.value(),
                vec![
                    Content::new(CHANGES_SCOPE_MENU_ID, scope_menu),
                    Content::new(CHANGES_TARGET_MENU_ID, target_menu),
                    Content::new(CHANGES_COMPARISON_TEXT_ID, secondary_text("")),
                ],
            )
            .with_flexible_child(CHANGES_COMPARISON_TEXT_ID),
        );

        let layout_seg = SegmentedControlContent::new(
            locale.text("Diff layout", "差异视图"),
            match locale {
                AgentLocale::En => vec!["Unified".into(), "Split".into(), "Stacked".into()],
                AgentLocale::ZhHans => {
                    vec!["统一视图".into(), "双栏对比".into(), "上下堆叠".into()]
                }
            },
        );
        let mut new_branch_btn = Button::new(locale.text("New Branch", "新建分支"));
        new_branch_btn.set_variant(ButtonVariant::Quiet);
        let mut commit_toggle_btn = Button::new(locale.text("Commit files", "提交文件"));
        commit_toggle_btn.set_variant(ButtonVariant::Quiet);

        let meta_row = StackContent::horizontal(
            Spacing::Tight.value(),
            vec![
                Content::new(CHANGES_LAYOUT_SEG_ID, layout_seg),
                Content::new(CHANGES_NEW_BRANCH_BTN_ID, new_branch_btn),
                Content::new(CHANGES_COMMIT_TOGGLE_BTN_ID, commit_toggle_btn),
            ],
        )
        .into_content_with_distribution(CHANGES_META_ROW_ID, MainAxisDistribution::SpaceBetween);

        let banner_slot = Content::new(
            CHANGES_BANNER_SLOT_ID,
            StackContent::vertical(0.0, Vec::new()),
        );
        let branch_slot = Content::new(
            CHANGES_BRANCH_SLOT_ID,
            StackContent::vertical(0.0, Vec::new()),
        );
        let controls_slot = Content::new(
            CHANGES_CONTROLS_SLOT_ID,
            StackContent::vertical(0.0, vec![banner_slot, branch_slot]),
        );
        let drawer_slot = Content::new(
            CHANGES_COMMIT_DRAWER_SLOT_ID,
            StackContent::vertical(Spacing::Tight.value(), Vec::new()),
        );

        let diff_slot = Content::new(
            CHANGES_DIFF_SLOT_ID,
            StackContent::vertical(
                Spacing::Tight.value(),
                vec![Self::build_unified_diff_scroll(RichDocument::from_diff(
                    &DiffView::default(),
                ))],
            )
            .with_flexible_child(CHANGES_DIFF_SCROLL_ID),
        );

        let body_slot = Content::new(
            CHANGES_BODY_SLOT_ID,
            StackContent::vertical(
                Spacing::Tight.value(),
                vec![Self::build_files_list_scroll(ListDatasetKey(3)), diff_slot],
            )
            .with_flexible_child(CHANGES_DIFF_SLOT_ID),
        );

        let mut commit_input = TextFieldContent::new(locale.text("Commit message", "提交说明"), "");
        commit_input.show_metadata = false;
        commit_input.set_placeholder(Some(
            locale.text("Commit message…", "输入提交说明…").to_owned(),
        ));
        let mut commit_btn = Button::new(locale.text("Commit", "提交"));
        commit_btn.set_variant(ButtonVariant::Primary);

        let commit_row = Content::new(
            CHANGES_COMMIT_ROW_ID,
            StackContent::horizontal(
                Spacing::Tight.value(),
                vec![
                    Content::new(CHANGES_COMMIT_INPUT_ID, commit_input),
                    Content::new(CHANGES_COMMIT_BTN_ID, commit_btn),
                ],
            )
            .with_flexible_child(CHANGES_COMMIT_INPUT_ID),
        );

        Content::new(
            CHANGES_ROOT_ID,
            StackContent::vertical(
                Spacing::Tight.value(),
                vec![
                    header_row,
                    scope_row,
                    meta_row,
                    controls_slot,
                    drawer_slot,
                    body_slot,
                    commit_row,
                ],
            )
            .with_flexible_child(CHANGES_BODY_SLOT_ID),
        )
        .with_surface("canvas")
        .expect("valid canvas surface")
    }

    fn key_for(&mut self, path: &str) -> ListItemKey {
        if let Some(k) = self.path_to_key.get(path) {
            return *k;
        }
        let k = ListItemKey(self.next_key);
        self.next_key += 1;
        self.path_to_key.insert(path.to_owned(), k);
        self.key_to_path.insert(k, path.to_owned());
        k
    }

    pub fn parse_unified_diff(diff_text: &str, context_lines: usize) -> DiffView {
        if diff_text.trim().is_empty() {
            return DiffView {
                lines: vec![DiffLine {
                    kind: DiffKind::Equal,
                    text: "No changes selected.".to_owned(),
                }],
            };
        }
        let mut lines = Vec::new();
        let mut hunk_lines: Vec<(DiffKind, String)> = Vec::new();
        let flush_hunk = |out: &mut Vec<DiffLine>, hunk: &mut Vec<(DiffKind, String)>| {
            if hunk.is_empty() {
                return;
            }
            let changed_indices: Vec<usize> = hunk
                .iter()
                .enumerate()
                .filter_map(|(i, (k, _))| (!matches!(k, DiffKind::Equal)).then_some(i))
                .collect();
            if changed_indices.is_empty() {
                for (kind, text) in hunk.drain(..) {
                    out.push(DiffLine { kind, text });
                }
                return;
            }
            let mut keep = vec![false; hunk.len()];
            for idx in changed_indices {
                let start = idx.saturating_sub(context_lines);
                let end = (idx + context_lines).min(hunk.len() - 1);
                for slot in &mut keep[start..=end] {
                    *slot = true;
                }
            }
            for ((kind, text), included) in hunk.drain(..).zip(keep) {
                if included {
                    out.push(DiffLine { kind, text });
                }
            }
        };

        for raw in diff_text.lines() {
            let is_header = raw.starts_with("diff ")
                || raw.starts_with("index ")
                || raw.starts_with("--- ")
                || raw.starts_with("+++ ")
                || raw.starts_with("@@");
            if is_header {
                flush_hunk(&mut lines, &mut hunk_lines);
                lines.push(DiffLine {
                    kind: DiffKind::Equal,
                    text: raw.to_owned(),
                });
                continue;
            }
            let kind = if raw.starts_with('+') {
                DiffKind::Added
            } else if raw.starts_with('-') {
                DiffKind::Removed
            } else {
                DiffKind::Equal
            };
            hunk_lines.push((kind, raw.to_owned()));
        }
        flush_hunk(&mut lines, &mut hunk_lines);
        DiffView { lines }
    }

    pub fn parse_split_diff(diff_text: &str, context_lines: usize) -> (DiffView, DiffView) {
        let unified = Self::parse_unified_diff(diff_text, context_lines);
        if diff_text.trim().is_empty() {
            return (
                DiffView {
                    lines: vec![DiffLine {
                        kind: DiffKind::Equal,
                        text: "No original diff.".to_owned(),
                    }],
                },
                DiffView {
                    lines: vec![DiffLine {
                        kind: DiffKind::Equal,
                        text: "No modified diff.".to_owned(),
                    }],
                },
            );
        }
        let mut left = Vec::new();
        let mut right = Vec::new();
        let mut removed_run: Vec<String> = Vec::new();
        let mut added_run: Vec<String> = Vec::new();

        let flush_runs = |l: &mut Vec<DiffLine>,
                          r: &mut Vec<DiffLine>,
                          rem: &mut Vec<String>,
                          add: &mut Vec<String>| {
            let max_len = rem.len().max(add.len());
            for i in 0..max_len {
                if let Some(s) = rem.get(i) {
                    l.push(DiffLine {
                        kind: DiffKind::Removed,
                        text: s.clone(),
                    });
                } else {
                    l.push(DiffLine {
                        kind: DiffKind::Equal,
                        text: String::new(),
                    });
                }
                if let Some(s) = add.get(i) {
                    r.push(DiffLine {
                        kind: DiffKind::Added,
                        text: s.clone(),
                    });
                } else {
                    r.push(DiffLine {
                        kind: DiffKind::Equal,
                        text: String::new(),
                    });
                }
            }
            rem.clear();
            add.clear();
        };

        for line in unified.lines {
            match line.kind {
                DiffKind::Removed => removed_run.push(line.text),
                DiffKind::Added => added_run.push(line.text),
                DiffKind::Equal => {
                    flush_runs(&mut left, &mut right, &mut removed_run, &mut added_run);
                    left.push(DiffLine {
                        kind: DiffKind::Equal,
                        text: line.text.clone(),
                    });
                    right.push(DiffLine {
                        kind: DiffKind::Equal,
                        text: line.text,
                    });
                }
            }
        }
        flush_runs(&mut left, &mut right, &mut removed_run, &mut added_run);
        (DiffView { lines: left }, DiffView { lines: right })
    }

    fn sync_menu(
        host: &mut ContentHost,
        id: ComponentId,
        trigger_label: &str,
        options: &[ChangesReviewMenuOption],
        force_disabled: bool,
    ) {
        let Some(menu) = host
            .get_mut(id)
            .and_then(|c| c.component_mut::<MenuContent>())
        else {
            return;
        };
        let entries: Vec<MenuEntry> = options
            .iter()
            .map(|opt| MenuEntry::Item {
                value: opt.value.clone(),
                label: opt.label.clone(),
                checked: Some(opt.selected),
                disabled: opt.disabled,
            })
            .collect();
        let _ = menu.set_entries(entries);
        menu.set_trigger_label(format!("{trigger_label} ▾"));
        menu.set_disabled(force_disabled || options.is_empty());
    }

    fn scope_menu_options(
        locale: AgentLocale,
        active: ChangesReviewScopeKind,
    ) -> Vec<ChangesReviewMenuOption> {
        let items = [
            (
                ChangesReviewScopeKind::LastTurn,
                "scope:last_turn",
                locale.text("Last Turn", "上一轮"),
            ),
            (
                ChangesReviewScopeKind::Uncommitted,
                "scope:uncommitted",
                locale.text("Uncommitted", "未提交"),
            ),
            (
                ChangesReviewScopeKind::Unstaged,
                "scope:unstaged",
                locale.text("Unstaged", "未暂存"),
            ),
            (
                ChangesReviewScopeKind::Staged,
                "scope:staged",
                locale.text("Staged", "已暂存"),
            ),
            (
                ChangesReviewScopeKind::Committed,
                "scope:committed",
                locale.text("Committed", "已提交"),
            ),
            (
                ChangesReviewScopeKind::Branch,
                "scope:branch",
                locale.text("Branch", "分支"),
            ),
        ];
        items
            .into_iter()
            .map(|(kind, value, label)| ChangesReviewMenuOption {
                value: value.to_owned(),
                label: label.to_owned(),
                selected: kind == active,
                disabled: false,
            })
            .collect()
    }

    fn sync_diff_slot(&mut self, host: &mut ContentHost, model: &ChangesReviewViewModel) {
        let layout_mode = if model.selected_is_binary {
            "binary"
        } else {
            match model.layout {
                ChangesReviewDiffLayout::Unified => "unified",
                ChangesReviewDiffLayout::SideBySide => "split",
                ChangesReviewDiffLayout::Stacked => "stacked",
            }
        };
        let diff_sig = format!(
            "{}|{}|{}|{}|{}|{}|{}",
            model.connection_id,
            model.workspace_id,
            model.selected_path.as_deref().unwrap_or(""),
            model.diff_revision,
            self.diff_context_lines,
            layout_mode,
            model.diff_text
        );
        if diff_sig == self.last_diff_sig {
            return;
        }

        if model.selected_is_binary {
            let binary_card = card_panel(
                CHANGES_BINARY_PANEL_ID,
                Content::new(
                    CHANGES_BINARY_TEXT_ID,
                    secondary_text(self.locale.text(
                        "Binary file changed — text diff unavailable.",
                        "二进制文件已变更，无法显示文本差异。",
                    )),
                ),
                Insets::new(10.0, 12.0, 10.0, 12.0),
            );
            replace_stack_children(host, CHANGES_DIFF_SLOT_ID, vec![binary_card]);
            if let Some(stack) = host
                .get_mut(CHANGES_DIFF_SLOT_ID)
                .and_then(|c| c.component_mut::<StackContent>())
            {
                stack.set_flexible_child(Some(CHANGES_BINARY_PANEL_ID));
            }
            self.last_diff_sig = diff_sig;
            return;
        }

        match model.layout {
            ChangesReviewDiffLayout::Unified => {
                let diff_view = Self::parse_unified_diff(&model.diff_text, self.diff_context_lines);
                let doc = RichDocument::from_diff(&diff_view);
                let next_rev = self.diff_revision_counter.saturating_add(1);
                let updated_in_place = host
                    .get_mut(CHANGES_DIFF_RICH_ID)
                    .and_then(|c| c.component_mut::<RichContent>())
                    .is_some_and(|rich| {
                        let expected = rich.version();
                        rich.update(&expected, next_rev, doc.clone()).is_ok()
                    });
                if !updated_in_place {
                    replace_stack_children(
                        host,
                        CHANGES_DIFF_SLOT_ID,
                        vec![Self::build_unified_diff_scroll(doc)],
                    );
                    if let Some(stack) = host
                        .get_mut(CHANGES_DIFF_SLOT_ID)
                        .and_then(|c| c.component_mut::<StackContent>())
                    {
                        stack.set_flexible_child(Some(CHANGES_DIFF_SCROLL_ID));
                    }
                }
                self.diff_revision_counter = next_rev;
                self.last_diff_sig = diff_sig;
            }
            ChangesReviewDiffLayout::SideBySide | ChangesReviewDiffLayout::Stacked => {
                let axis = match model.layout {
                    ChangesReviewDiffLayout::SideBySide => Axis::Horizontal,
                    ChangesReviewDiffLayout::Stacked => Axis::Vertical,
                    ChangesReviewDiffLayout::Unified => Axis::Horizontal,
                };
                let (left_view, right_view) =
                    Self::parse_split_diff(&model.diff_text, self.diff_context_lines);
                let left_doc = RichDocument::from_diff(&left_view);
                let right_doc = RichDocument::from_diff(&right_view);
                let next_rev = self.diff_revision_counter.saturating_add(1);
                let same_axis = host
                    .get(CHANGES_DIFF_SPLIT_ID)
                    .and_then(|c| c.component::<SplitViewContent>())
                    .and_then(|sv| sv.config())
                    .is_some_and(|cfg| cfg.axis == axis);
                let updated_in_place = if same_axis {
                    let left_ok = host
                        .get_mut(CHANGES_DIFF_LEFT_RICH_ID)
                        .and_then(|c| c.component_mut::<RichContent>())
                        .is_some_and(|rich| {
                            let expected = rich.version();
                            rich.update(&expected, next_rev, left_doc.clone()).is_ok()
                        });
                    let right_ok = host
                        .get_mut(CHANGES_DIFF_RIGHT_RICH_ID)
                        .and_then(|c| c.component_mut::<RichContent>())
                        .is_some_and(|rich| {
                            let expected = rich.version();
                            rich.update(&expected, next_rev, right_doc.clone()).is_ok()
                        });
                    left_ok && right_ok
                } else {
                    false
                };
                if !updated_in_place {
                    replace_stack_children(
                        host,
                        CHANGES_DIFF_SLOT_ID,
                        vec![Self::build_split_diff_view(axis, left_doc, right_doc)],
                    );
                    if let Some(stack) = host
                        .get_mut(CHANGES_DIFF_SLOT_ID)
                        .and_then(|c| c.component_mut::<StackContent>())
                    {
                        stack.set_flexible_child(Some(CHANGES_DIFF_SPLIT_ID));
                    }
                }
                self.diff_revision_counter = next_rev;
                self.last_diff_sig = diff_sig;
            }
        }
    }

    pub fn sync_review(
        &mut self,
        host: &mut ContentHost,
        model: &ChangesReviewViewModel,
        _width_mode: ResponsiveWidthMode,
    ) {
        let workspace_key = format!(
            "{}|{}|{}",
            model.connection_id, model.workspace_id, model.repository_label
        );
        let repo_key = (
            model.workspace_id.clone(),
            model
                .repositories
                .iter()
                .find(|r| r.selected)
                .map(|r| r.value.clone())
                .unwrap_or_else(|| model.repository_label.clone()),
        );
        if self.last_workspace_key != workspace_key {
            self.last_workspace_key = workspace_key;
            self.dataset_gen = self.dataset_gen.saturating_add(1);
            self.path_to_key.clear();
            self.key_to_path.clear();
            self.last_list_sig.clear();
            self.last_diff_sig.clear();
            self.last_controls_sig.clear();
            self.last_banner_sig.clear();
            self.last_drawer_sig.clear();
            self.last_body_mode_sig.clear();
            self.branch_form_open = false;
            self.branch_form_repo = None;
            self.commit_drawer_open = false;
        }
        if self.branch_form_open && self.branch_form_repo.as_ref() != Some(&repo_key) {
            self.branch_form_open = false;
            self.branch_form_repo = None;
            self.last_controls_sig.clear();
        }

        if let Some(header) = host
            .get_mut(CHANGES_HEADER_ID)
            .and_then(|c| c.component_mut::<TextContent>())
        {
            let text = if model.counts_label.trim().is_empty() {
                self.locale.text("Changes", "变更").to_owned()
            } else {
                model.counts_label.clone()
            };
            header.set_text(text);
        }

        if let Some(comp) = host
            .get_mut(CHANGES_COMPARISON_TEXT_ID)
            .and_then(|c| c.component_mut::<TextContent>())
        {
            comp.set_text(model.comparison_label.clone());
        }

        let non_repo_or_unavail = matches!(
            model.status,
            ChangesReviewStatusKind::NotRepository(_) | ChangesReviewStatusKind::Unavailable(_)
        );
        Self::sync_menu(
            host,
            CHANGES_REPO_MENU_ID,
            &model.repository_label,
            &model.repositories,
            model.repositories.is_empty(),
        );
        Self::sync_menu(
            host,
            CHANGES_BRANCH_MENU_ID,
            &model.branch_label,
            &model.branches,
            non_repo_or_unavail || model.branches.is_empty(),
        );
        let scope_options = Self::scope_menu_options(self.locale, model.scope);
        Self::sync_menu(
            host,
            CHANGES_SCOPE_MENU_ID,
            &model.scope_label,
            &scope_options,
            matches!(model.status, ChangesReviewStatusKind::NotRepository(_)),
        );
        Self::sync_menu(
            host,
            CHANGES_TARGET_MENU_ID,
            &model.target_label,
            &model.targets,
            model.targets.is_empty(),
        );

        if let Some(seg) = host
            .get_mut(CHANGES_LAYOUT_SEG_ID)
            .and_then(|c| c.component_mut::<SegmentedControlContent>())
        {
            let idx = match model.layout {
                ChangesReviewDiffLayout::Unified => 0,
                ChangesReviewDiffLayout::SideBySide => 1,
                ChangesReviewDiffLayout::Stacked => 2,
            };
            let _ = seg.set_selected(idx);
        }

        if let Some(btn) = host
            .get_mut(CHANGES_NEW_BRANCH_BTN_ID)
            .and_then(|c| c.component_mut::<Button>())
        {
            btn.set_disabled(!model.can_change_branch);
        }

        let checked_count = model
            .commit_candidates
            .iter()
            .filter(|f| f.checked_for_commit)
            .count();
        let next_toggle_label = match self.locale {
            AgentLocale::En => format!("Files ({checked_count}/{})", model.commit_candidates.len()),
            AgentLocale::ZhHans => {
                format!("文件 ({checked_count}/{})", model.commit_candidates.len())
            }
        };
        if let Some(btn) = host
            .get_mut(CHANGES_COMMIT_TOGGLE_BTN_ID)
            .and_then(|c| c.component_mut::<Button>())
        {
            if btn.label() != next_toggle_label {
                btn.set_label(next_toggle_label);
            }
            btn.set_disabled(model.commit_candidates.is_empty());
        }

        if !model.can_change_branch {
            self.branch_form_open = false;
            self.branch_form_repo = None;
        }
        if model.commit_candidates.is_empty() {
            self.commit_drawer_open = false;
        }

        let banner_text = model
            .banner_error
            .as_deref()
            .map(|e| format!("{}{e}", self.locale.text("Error: ", "错误：")))
            .or_else(|| model.banner_notice.clone());

        // Update the permanent banner slot independently so CHANGES_BRANCH_ROW_ID
        // is never removed or re-inserted when banners appear, change, or clear.
        let banner_sig = format!("{banner_text:?}|locale={:?}", self.locale);
        if banner_sig != self.last_banner_sig {
            self.last_banner_sig = banner_sig;
            if let Some(msg) = banner_text {
                if let Some(text) = host
                    .get_mut(CHANGES_BANNER_TEXT_ID)
                    .and_then(|c| c.component_mut::<TextContent>())
                {
                    text.set_text(msg);
                } else {
                    let banner_panel = card_panel(
                        CHANGES_BANNER_PANEL_ID,
                        Content::new(
                            CHANGES_BANNER_STACK_ID,
                            StackContent::vertical(
                                Spacing::Tight.value(),
                                vec![Content::new(CHANGES_BANNER_TEXT_ID, secondary_text(msg))],
                            ),
                        ),
                        Insets::new(6.0, 8.0, 6.0, 8.0),
                    );
                    let padded = StackContent::vertical(0.0, vec![banner_panel])
                        .into_content_with_padding(
                            CHANGES_BANNER_PAD_ID,
                            Insets::new(0.0, 0.0, Spacing::Tight.value(), 0.0),
                        );
                    replace_stack_children(host, CHANGES_BANNER_SLOT_ID, vec![padded]);
                }
            } else {
                replace_stack_children(host, CHANGES_BANNER_SLOT_ID, Vec::new());
            }
        }

        let controls_sig = format!(
            "branch_open={}|can_branch={}|repo={repo_key:?}|locale={:?}",
            self.branch_form_open, model.can_change_branch, self.locale
        );
        if controls_sig != self.last_controls_sig {
            self.last_controls_sig = controls_sig;
            let same_repo = self.branch_form_repo.as_ref() == Some(&repo_key);
            let keep_existing_branch_row = self.branch_form_open
                && model.can_change_branch
                && same_repo
                && host.get(CHANGES_BRANCH_ROW_ID).is_some();
            if !keep_existing_branch_row {
                let mut branch_children = Vec::new();
                if self.branch_form_open && model.can_change_branch {
                    let mut branch_input =
                        TextFieldContent::new(self.locale.text("Branch name", "分支名称"), "");
                    branch_input.show_metadata = false;
                    branch_input.set_placeholder(Some("feature/branch-name".to_owned()));
                    let mut create_btn = Button::new(self.locale.text("Create", "创建"));
                    create_btn.set_variant(ButtonVariant::Primary);
                    let mut cancel_btn = Button::new(self.locale.text("Cancel", "取消"));
                    cancel_btn.set_variant(ButtonVariant::Secondary);
                    branch_children.push(Content::new(
                        CHANGES_BRANCH_ROW_ID,
                        StackContent::horizontal(
                            Spacing::Tight.value(),
                            vec![
                                Content::new(CHANGES_BRANCH_INPUT_ID, branch_input),
                                Content::new(CHANGES_BRANCH_CREATE_BTN_ID, create_btn),
                                Content::new(CHANGES_BRANCH_CANCEL_BTN_ID, cancel_btn),
                            ],
                        )
                        .with_flexible_child(CHANGES_BRANCH_INPUT_ID),
                    ));
                }
                replace_stack_children(host, CHANGES_BRANCH_SLOT_ID, branch_children);
            }
        }

        let mut drawer_sig = format!("open={}|locale={:?}|", self.commit_drawer_open, self.locale);
        for c in &model.commit_candidates {
            drawer_sig.push_str(&format!(
                "{}:{}:{}|",
                c.path, c.checked_for_commit, c.is_conflict
            ));
        }
        if drawer_sig != self.last_drawer_sig {
            self.last_drawer_sig = drawer_sig;
            if self.commit_drawer_open && !model.commit_candidates.is_empty() {
                self.checkbox_paths = model
                    .commit_candidates
                    .iter()
                    .map(|c| c.path.clone())
                    .collect();
                let mut checkboxes = Vec::with_capacity(model.commit_candidates.len());
                for (idx, row) in model.commit_candidates.iter().enumerate() {
                    let state = if row.checked_for_commit {
                        CheckState::Checked
                    } else {
                        CheckState::Unchecked
                    };
                    let mut label = row.label.clone();
                    if row.is_conflict {
                        label.push_str(self.locale.text(" [conflict]", " [冲突]"));
                    }
                    let mut cb = CheckboxContent::new(label, state);
                    cb.set_availability(row.is_conflict, false);
                    checkboxes.push(Content::new(
                        ComponentId(CHANGES_COMMIT_CHECKBOX_BASE + idx as u64),
                        cb,
                    ));
                }
                let drawer_scroll = Content::new(
                    CHANGES_COMMIT_DRAWER_SCROLL_ID,
                    ScrollContent::new(
                        ScrollArea::default(),
                        Content::new(
                            CHANGES_COMMIT_DRAWER_STACK_ID,
                            StackContent::vertical(Spacing::Tight.value(), checkboxes),
                        ),
                    )
                    .scrollbar(true)
                    .with_viewport_height(Some(88.0)),
                );
                replace_stack_children(host, CHANGES_COMMIT_DRAWER_SLOT_ID, vec![drawer_scroll]);
            } else {
                self.checkbox_paths.clear();
                replace_stack_children(host, CHANGES_COMMIT_DRAWER_SLOT_ID, Vec::new());
            }
        }

        let body_mode_sig = match &model.status {
            ChangesReviewStatusKind::Ready => "ready".to_owned(),
            ChangesReviewStatusKind::Loading => "loading".to_owned(),
            ChangesReviewStatusKind::NotRepository(m) => format!("notrepo:{m}"),
            ChangesReviewStatusKind::Empty(m) => format!("empty:{m}"),
            ChangesReviewStatusKind::Unavailable(m) => format!("unavail:{m}"),
            ChangesReviewStatusKind::Error(m) => format!("error:{m}"),
        };
        let is_ready = matches!(model.status, ChangesReviewStatusKind::Ready);
        if body_mode_sig != self.last_body_mode_sig {
            self.last_body_mode_sig = body_mode_sig;
            if is_ready {
                let files_scroll = Self::build_files_list_scroll(ListDatasetKey(self.dataset_gen));
                let diff_slot = Content::new(
                    CHANGES_DIFF_SLOT_ID,
                    StackContent::vertical(
                        Spacing::Tight.value(),
                        vec![Self::build_unified_diff_scroll(RichDocument::from_diff(
                            &DiffView::default(),
                        ))],
                    )
                    .with_flexible_child(CHANGES_DIFF_SCROLL_ID),
                );
                replace_stack_children(host, CHANGES_BODY_SLOT_ID, vec![files_scroll, diff_slot]);
                if let Some(stack) = host
                    .get_mut(CHANGES_BODY_SLOT_ID)
                    .and_then(|c| c.component_mut::<StackContent>())
                {
                    stack.set_flexible_child(Some(CHANGES_DIFF_SLOT_ID));
                }
                self.last_list_sig.clear();
                self.last_diff_sig.clear();
            } else {
                let (message, show_retry) = match &model.status {
                    ChangesReviewStatusKind::Loading => (
                        self.locale
                            .text("Loading Git review…", "正在加载 Git 审阅…")
                            .to_owned(),
                        false,
                    ),
                    ChangesReviewStatusKind::NotRepository(msg)
                    | ChangesReviewStatusKind::Empty(msg) => (msg.clone(), false),
                    ChangesReviewStatusKind::Unavailable(msg)
                    | ChangesReviewStatusKind::Error(msg) => (msg.clone(), true),
                    ChangesReviewStatusKind::Ready => (String::new(), false),
                };
                let mut stack_children = vec![Content::new(
                    CHANGES_STATUS_TEXT_ID,
                    secondary_text(message),
                )];
                if show_retry {
                    let mut retry_btn = Button::new(self.locale.text("Retry", "重试"));
                    retry_btn.set_variant(ButtonVariant::Secondary);
                    stack_children.push(Content::new(CHANGES_STATUS_RETRY_BTN_ID, retry_btn));
                }
                let panel = card_panel(
                    CHANGES_STATUS_PANEL_ID,
                    Content::new(
                        CHANGES_STATUS_STACK_ID,
                        StackContent::vertical(Spacing::Tight.value(), stack_children),
                    ),
                    Insets::new(10.0, 12.0, 10.0, 12.0),
                );
                replace_stack_children(host, CHANGES_BODY_SLOT_ID, vec![panel]);
                if let Some(stack) = host
                    .get_mut(CHANGES_BODY_SLOT_ID)
                    .and_then(|c| c.component_mut::<StackContent>())
                {
                    stack.set_flexible_child(Some(CHANGES_STATUS_PANEL_ID));
                }
            }
        }

        if is_ready {
            let mut list_sig = format!("ws:{}|", self.last_workspace_key);
            let mut list_items = Vec::with_capacity(model.files.len());
            let mut display_items = Vec::with_capacity(model.files.len());
            let mut rows = Vec::with_capacity(model.files.len());
            for item in &model.files {
                let key = self.key_for(&item.path);
                let icon_name = if item.is_conflict {
                    "tekes-warning"
                } else {
                    "tekes-file-code"
                };
                list_sig.push_str(&format!("{}:{}:{icon_name}|", key.0, item.label));
                list_items.push(KeyedListItem {
                    key,
                    name: item.label.clone(),
                });
                display_items.push(key);
                let decor = CHANGES_ROW_DECOR_BASE + key.0 * 4;
                rows.push(ListRowDisplay {
                    key,
                    row_id: ComponentId(CHANGES_ROW_BASE + key.0),
                    display: ListDisplayUpdate::Replace(icon_row(
                        ComponentId(decor),
                        ComponentId(decor + 1),
                        ComponentId(decor + 2),
                        icon_name,
                        item.label.clone(),
                    )),
                });
            }
            if list_sig != self.last_list_sig {
                let snap = KeyedListSnapshot {
                    dataset: ListDatasetKey(self.dataset_gen),
                    items: list_items,
                    display_items,
                };
                if host
                    .replace_keyed_list(CHANGES_FILES_LIST_ID, &snap, &mut rows, None)
                    .is_ok()
                {
                    self.last_list_sig = list_sig;
                }
            }

            let sel_key = model
                .selected_path
                .as_deref()
                .and_then(|p| self.path_to_key.get(p).copied());
            let _ = host.set_keyed_list_selection(CHANGES_FILES_LIST_ID, sel_key);

            self.sync_diff_slot(host, model);
        }

        if let Some(notice) = &model.banner_notice
            && (notice.starts_with("Committed ") || notice.starts_with("已提交 "))
            && self.last_cleared_notice.as_deref() != Some(notice.as_str())
        {
            self.last_cleared_notice = Some(notice.clone());
            if let Some(input) = host
                .get_mut(CHANGES_COMMIT_INPUT_ID)
                .and_then(|c| c.component_mut::<TextFieldContent>())
            {
                input.select_all();
                let _ = input.insert_text("", None);
            }
        }

        if let Some(quote_btn) = host
            .get_mut(CHANGES_QUOTE_BTN_ID)
            .and_then(|c| c.component_mut::<Button>())
        {
            let disabled = !is_ready
                || model.selected_path.is_none()
                || model.selected_is_binary
                || model.diff_text.trim().is_empty();
            quote_btn.set_disabled(disabled);
        }
        if let Some(commit_btn) = host
            .get_mut(CHANGES_COMMIT_BTN_ID)
            .and_then(|c| c.component_mut::<Button>())
        {
            commit_btn.set_disabled(!model.can_commit || checked_count == 0);
        }
    }

    pub fn handle_review_actions(
        &mut self,
        host: &ContentHost,
        model: &ChangesReviewViewModel,
        records: &[ContentActionRecord],
    ) -> Vec<ChangesReviewIntent> {
        let mut out = Vec::new();
        for record in records {
            if let Some(ContentActionPayload::MenuSelection(sel)) = &record.payload {
                let value = sel.value_path().and_then(|p| p.last()).map(String::as_str);
                match record.action.target {
                    id if id == CHANGES_REPO_MENU_ID => {
                        if let Some(v) = value {
                            out.push(ChangesReviewIntent::SelectRepository(v.to_owned()));
                        } else if let Some(opt) = model.repositories.get(sel.index()) {
                            out.push(ChangesReviewIntent::SelectRepository(opt.value.clone()));
                        }
                    }
                    id if id == CHANGES_BRANCH_MENU_ID => {
                        if let Some(v) = value {
                            out.push(ChangesReviewIntent::SwitchBranch(v.to_owned()));
                        } else if let Some(opt) = model.branches.get(sel.index()) {
                            out.push(ChangesReviewIntent::SwitchBranch(opt.value.clone()));
                        }
                    }
                    id if id == CHANGES_SCOPE_MENU_ID => {
                        let scope_val = value.unwrap_or(match sel.index() {
                            0 => "scope:last_turn",
                            1 => "scope:uncommitted",
                            2 => "scope:unstaged",
                            3 => "scope:staged",
                            4 => "scope:committed",
                            _ => "scope:branch",
                        });
                        let scope = match scope_val {
                            "scope:last_turn" => Some(ChangesReviewScopeKind::LastTurn),
                            "scope:uncommitted" => Some(ChangesReviewScopeKind::Uncommitted),
                            "scope:unstaged" => Some(ChangesReviewScopeKind::Unstaged),
                            "scope:staged" => Some(ChangesReviewScopeKind::Staged),
                            "scope:committed" => Some(ChangesReviewScopeKind::Committed),
                            "scope:branch" => Some(ChangesReviewScopeKind::Branch),
                            _ => None,
                        };
                        if let Some(s) = scope {
                            out.push(ChangesReviewIntent::SelectScope(s));
                        }
                    }
                    id if id == CHANGES_TARGET_MENU_ID => {
                        let target_val = value
                            .map(str::to_owned)
                            .or_else(|| model.targets.get(sel.index()).map(|o| o.value.clone()));
                        if let Some(v) = target_val {
                            if v == "load_more" {
                                out.push(ChangesReviewIntent::LoadMoreCommits);
                            } else if let Some(rest) = v.strip_prefix("commit:") {
                                out.push(ChangesReviewIntent::SelectCommit(rest.to_owned()));
                            } else if let Some(rest) = v.strip_prefix("base:") {
                                out.push(ChangesReviewIntent::SelectBaseBranch(rest.to_owned()));
                            } else if let Some(rest) = v.strip_prefix("turn:") {
                                out.push(ChangesReviewIntent::SelectTurn(rest.to_owned()));
                            }
                        }
                    }
                    _ => {}
                }
                continue;
            }

            if let Some(ContentActionPayload::SegmentSelection(seg)) = &record.payload
                && record.action.target == CHANGES_LAYOUT_SEG_ID
            {
                let layout = match seg.index() {
                    1 => ChangesReviewDiffLayout::SideBySide,
                    2 => ChangesReviewDiffLayout::Stacked,
                    _ => ChangesReviewDiffLayout::Unified,
                };
                out.push(ChangesReviewIntent::SelectLayout(layout));
                continue;
            }

            if let Some(ContentActionPayload::ListIntent(list)) = &record.payload
                && record.action.target == CHANGES_FILES_LIST_ID
                && matches!(
                    list.kind,
                    ListIntentKind::SelectionChanged | ListIntentKind::Activated
                )
            {
                if let Some(path) = self.key_to_path.get(&list.key) {
                    out.push(ChangesReviewIntent::SelectFile(path.clone()));
                }
                continue;
            }

            if let Some(ContentActionPayload::CheckboxState(cb)) = &record.payload
                && record.action.target.0 >= CHANGES_COMMIT_CHECKBOX_BASE
            {
                let idx = (record.action.target.0 - CHANGES_COMMIT_CHECKBOX_BASE) as usize;
                if let Some(path) = self.checkbox_paths.get(idx) {
                    out.push(ChangesReviewIntent::SetCommitPathChecked {
                        path: path.clone(),
                        checked: matches!(cb.checked(), CheckState::Checked),
                    });
                }
                continue;
            }

            if matches!(record.action.kind, ContentActionKind::Activate) {
                match record.action.target {
                    id if id == CHANGES_REFRESH_BTN_ID || id == CHANGES_STATUS_RETRY_BTN_ID => {
                        out.push(ChangesReviewIntent::Refresh);
                    }
                    id if id == CHANGES_NEW_BRANCH_BTN_ID && model.can_change_branch => {
                        self.branch_form_open = !self.branch_form_open;
                        self.branch_form_repo = self.branch_form_open.then(|| {
                            (
                                model.workspace_id.clone(),
                                model
                                    .repositories
                                    .iter()
                                    .find(|r| r.selected)
                                    .map(|r| r.value.clone())
                                    .unwrap_or_else(|| model.repository_label.clone()),
                            )
                        });
                        self.last_controls_sig.clear();
                    }
                    id if id == CHANGES_BRANCH_CANCEL_BTN_ID => {
                        self.branch_form_open = false;
                        self.branch_form_repo = None;
                        self.last_controls_sig.clear();
                    }
                    id if id == CHANGES_BRANCH_CREATE_BTN_ID && model.can_change_branch => {
                        let name = host
                            .get(CHANGES_BRANCH_INPUT_ID)
                            .and_then(|c| c.component::<TextFieldContent>())
                            .map(|f| f.text().trim().to_owned())
                            .unwrap_or_default();
                        if !name.is_empty() {
                            self.branch_form_open = false;
                            self.branch_form_repo = None;
                            self.last_controls_sig.clear();
                            out.push(ChangesReviewIntent::CreateBranch(name));
                        }
                    }
                    id if id == CHANGES_COMMIT_TOGGLE_BTN_ID
                        && !model.commit_candidates.is_empty() =>
                    {
                        self.commit_drawer_open = !self.commit_drawer_open;
                        self.last_drawer_sig.clear();
                    }
                    id if id == CHANGES_QUOTE_BTN_ID => {
                        if let Some(path) = &model.selected_path
                            && !model.selected_is_binary
                            && !model.diff_text.trim().is_empty()
                        {
                            out.push(ChangesReviewIntent::QuoteDiff {
                                path: path.clone(),
                                revision: model.diff_revision.clone(),
                                excerpt: model.diff_text.clone(),
                            });
                        }
                    }
                    id if id == CHANGES_COMMIT_BTN_ID && model.can_commit => {
                        let msg = host
                            .get(CHANGES_COMMIT_INPUT_ID)
                            .and_then(|c| c.component::<TextFieldContent>())
                            .map(|f| f.text().trim().to_owned())
                            .unwrap_or_default();
                        if !msg.is_empty() {
                            out.push(ChangesReviewIntent::CommitChecked { message: msg });
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }

    pub fn sync(
        &mut self,
        host: &mut ContentHost,
        model: &ChangesViewModel,
        _width_mode: ResponsiveWidthMode,
    ) {
        if self.last_workspace_key != model.workspace_id {
            self.last_workspace_key = model.workspace_id.clone();
            self.dataset_gen = self.dataset_gen.saturating_add(1);
            self.path_to_key.clear();
            self.key_to_path.clear();
            self.last_list_sig.clear();
            self.last_diff_sig.clear();
        }
        if let Some(header) = host
            .get_mut(CHANGES_HEADER_ID)
            .and_then(|c| c.component_mut::<TextContent>())
        {
            let status_note = model
                .commit_status
                .as_deref()
                .map(|s| format!(" · {s}"))
                .unwrap_or_default();
            header.set_text(format!(
                "{} · {} {}{status_note}",
                model.branch,
                model.files.len(),
                if model.files.len() == 1 {
                    "file"
                } else {
                    "files"
                }
            ));
        }

        if let Some(seg) = host
            .get_mut(CHANGES_MODE_SEG_ID)
            .and_then(|c| c.component_mut::<SegmentedControlContent>())
        {
            let _ = seg.set_selected(model.mode_index.min(1));
        }

        let mut sig = format!("ws:{}|", model.workspace_id);
        let mut list_items = Vec::with_capacity(model.files.len());
        let mut display_items = Vec::with_capacity(model.files.len());
        let mut rows = Vec::with_capacity(model.files.len());

        for item in &model.files {
            let key = self.key_for(&item.path);
            sig.push_str(&format!("{}:{}|", key.0, item.label));
            list_items.push(KeyedListItem {
                key,
                name: item.label.clone(),
            });
            display_items.push(key);
            let decor = CHANGES_ROW_DECOR_BASE + key.0 * 4;
            rows.push(ListRowDisplay {
                key,
                row_id: ComponentId(CHANGES_ROW_BASE + key.0),
                display: ListDisplayUpdate::Replace(icon_row(
                    ComponentId(decor),
                    ComponentId(decor + 1),
                    ComponentId(decor + 2),
                    "tekes-file-code",
                    item.label.clone(),
                )),
            });
        }

        if sig != self.last_list_sig {
            let snap = KeyedListSnapshot {
                dataset: ListDatasetKey(self.dataset_gen),
                items: list_items,
                display_items,
            };
            if host
                .replace_keyed_list(CHANGES_FILES_LIST_ID, &snap, &mut rows, None)
                .is_ok()
            {
                self.last_list_sig = sig;
            }
        }

        let sel_key = model
            .selected_path
            .as_deref()
            .and_then(|p| self.path_to_key.get(p).copied());
        let _ = host.set_keyed_list_selection(CHANGES_FILES_LIST_ID, sel_key);

        let diff_sig = format!(
            "{}:{}:{}:{}:{}",
            model.workspace_id,
            model.selected_path.as_deref().unwrap_or(""),
            model.diff_revision,
            self.diff_context_lines,
            model.diff_text
        );
        if diff_sig != self.last_diff_sig {
            let diff_view = Self::parse_unified_diff(&model.diff_text, self.diff_context_lines);
            let next_rev = self.diff_revision_counter.saturating_add(1);
            let doc = RichDocument::from_diff(&diff_view);
            if let Some(rich) = host
                .get_mut(CHANGES_DIFF_RICH_ID)
                .and_then(|c| c.component_mut::<RichContent>())
            {
                let expected = rich.version();
                if rich.update(&expected, next_rev, doc).is_ok() {
                    self.diff_revision_counter = next_rev;
                    self.last_diff_sig = diff_sig;
                }
            }
        }

        if let Some(quote_btn) = host
            .get_mut(CHANGES_QUOTE_BTN_ID)
            .and_then(|c| c.component_mut::<Button>())
        {
            quote_btn.set_disabled(model.diff_text.trim().is_empty());
        }
        if let Some(commit_btn) = host
            .get_mut(CHANGES_COMMIT_BTN_ID)
            .and_then(|c| c.component_mut::<Button>())
        {
            commit_btn.set_disabled(!model.can_commit);
        }
    }

    pub fn handle_actions(
        &mut self,
        host: &ContentHost,
        model: &ChangesViewModel,
        records: &[ContentActionRecord],
    ) -> Vec<ChangesIntent> {
        let mut out = Vec::new();
        for record in records {
            if let Some(ContentActionPayload::SegmentSelection(seg)) = &record.payload
                && record.action.target == CHANGES_MODE_SEG_ID
            {
                out.push(ChangesIntent::SelectMode(seg.index()));
                continue;
            }
            if let Some(ContentActionPayload::ListIntent(list)) = &record.payload
                && record.action.target == CHANGES_FILES_LIST_ID
                && matches!(
                    list.kind,
                    ListIntentKind::SelectionChanged | ListIntentKind::Activated
                )
            {
                if let Some(path) = self.key_to_path.get(&list.key) {
                    out.push(ChangesIntent::SelectFile(path.clone()));
                }
                continue;
            }
            if matches!(record.action.kind, ContentActionKind::Activate) {
                match record.action.target {
                    id if id == CHANGES_QUOTE_BTN_ID => {
                        if let Some(path) = &model.selected_path
                            && !model.diff_text.trim().is_empty()
                        {
                            out.push(ChangesIntent::QuoteDiff {
                                path: path.clone(),
                                revision: model.diff_revision.clone(),
                                excerpt: model.diff_text.clone(),
                            });
                        }
                    }
                    id if id == CHANGES_COMMIT_BTN_ID && model.can_commit => {
                        let msg = host
                            .get(CHANGES_COMMIT_INPUT_ID)
                            .and_then(|c| c.component::<TextFieldContent>())
                            .map(|f| f.text().trim().to_owned())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "chore: commit workspace changes".to_owned());
                        out.push(ChangesIntent::Commit { message: msg });
                    }
                    _ => {}
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_unified_diff_respects_context_lines() {
        let diff = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,9 +1,9 @@
 ctx1
 ctx2
 ctx3
-old
+new
 ctx4
 ctx5
 ctx6
";
        let zero = WorkspaceChangesSurface::parse_unified_diff(diff, 0);
        assert_eq!(zero.lines.len(), 6);
        assert!(zero.lines.iter().any(|l| l.text == "-old"));
        assert!(zero.lines.iter().any(|l| l.text == "+new"));
        assert!(!zero.lines.iter().any(|l| l.text.starts_with(" ctx")));

        let three = WorkspaceChangesSurface::parse_unified_diff(diff, 3);
        assert_eq!(three.lines.len(), 12);
    }

    fn sample_review_model() -> ChangesReviewViewModel {
        ChangesReviewViewModel {
            connection_id: "local-wse".to_owned(),
            workspace_id: "ws-main".to_owned(),
            status: ChangesReviewStatusKind::Ready,
            repository_label: "app".to_owned(),
            repositories: vec![ChangesReviewMenuOption {
                value: "/tmp/app".to_owned(),
                label: "app (main)".to_owned(),
                selected: true,
                disabled: false,
            }],
            branch_label: "main".to_owned(),
            branches: vec![ChangesReviewMenuOption {
                value: "main".to_owned(),
                label: "main".to_owned(),
                selected: true,
                disabled: false,
            }],
            scope: ChangesReviewScopeKind::Uncommitted,
            scope_label: "Uncommitted".to_owned(),
            target_label: "—".to_owned(),
            targets: Vec::new(),
            comparison_label: "Working tree · main".to_owned(),
            counts_label: "2 files (+3 -1)".to_owned(),
            layout: ChangesReviewDiffLayout::Unified,
            files: vec![
                ChangesReviewFileRow {
                    path: "src/lib.rs".to_owned(),
                    label: "M src/lib.rs (+2 -1)".to_owned(),
                    is_binary: false,
                    checked_for_commit: true,
                    is_conflict: false,
                },
                ChangesReviewFileRow {
                    path: "notes.txt".to_owned(),
                    label: "? notes.txt (+1 -0)".to_owned(),
                    is_binary: false,
                    checked_for_commit: false,
                    is_conflict: false,
                },
            ],
            commit_candidates: vec![
                ChangesReviewFileRow {
                    path: "src/lib.rs".to_owned(),
                    label: "M src/lib.rs (+2 -1)".to_owned(),
                    is_binary: false,
                    checked_for_commit: true,
                    is_conflict: false,
                },
                ChangesReviewFileRow {
                    path: "notes.txt".to_owned(),
                    label: "? notes.txt (+1 -0)".to_owned(),
                    is_binary: false,
                    checked_for_commit: false,
                    is_conflict: false,
                },
            ],
            selected_path: Some("src/lib.rs".to_owned()),
            diff_revision: "rev-1".to_owned(),
            diff_text: "@@ -1,2 +1,2 @@\n-old\n+new\n ctx\n".to_owned(),
            selected_is_binary: false,
            can_change_branch: true,
            can_commit: true,
            banner_notice: None,
            banner_error: None,
        }
    }

    #[test]
    fn parse_split_diff_aligns_removed_and_added_runs() {
        let diff = "\
@@ -1,3 +1,4 @@
 keep
-old1
-old2
+new1
";
        let (left, right) = WorkspaceChangesSurface::parse_split_diff(diff, 3);
        assert_eq!(left.lines.len(), right.lines.len());
        assert_eq!(left.lines[2].kind, DiffKind::Removed);
        assert_eq!(left.lines[2].text, "-old1");
        assert_eq!(right.lines[2].kind, DiffKind::Added);
        assert_eq!(right.lines[2].text, "+new1");
        assert_eq!(left.lines[3].kind, DiffKind::Removed);
        assert_eq!(left.lines[3].text, "-old2");
        assert_eq!(right.lines[3].kind, DiffKind::Equal);
        assert_eq!(right.lines[3].text, "");
    }

    #[test]
    fn sync_review_switches_layouts_and_checkbox_drawer() {
        let mut host = ContentHost::new(WorkspaceChangesSurface::build_content()).unwrap();
        let mut surface = WorkspaceChangesSurface::new();
        let mut model = sample_review_model();

        surface.sync_review(&mut host, &model, ResponsiveWidthMode::Expanded);
        assert!(host.get(CHANGES_DIFF_RICH_ID).is_some());
        assert!(host.get(CHANGES_DIFF_SPLIT_ID).is_none());

        model.layout = ChangesReviewDiffLayout::SideBySide;
        surface.sync_review(&mut host, &model, ResponsiveWidthMode::Expanded);
        let split = host
            .get(CHANGES_DIFF_SPLIT_ID)
            .and_then(|c| c.component::<SplitViewContent>())
            .and_then(|s| s.config())
            .expect("split view mounted");
        assert_eq!(split.axis, Axis::Horizontal);

        model.layout = ChangesReviewDiffLayout::Stacked;
        surface.sync_review(&mut host, &model, ResponsiveWidthMode::Expanded);
        let stacked = host
            .get(CHANGES_DIFF_SPLIT_ID)
            .and_then(|c| c.component::<SplitViewContent>())
            .and_then(|s| s.config())
            .expect("stacked view mounted");
        assert_eq!(stacked.axis, Axis::Vertical);

        surface.commit_drawer_open = true;
        surface.last_drawer_sig.clear();
        surface.sync_review(&mut host, &model, ResponsiveWidthMode::Expanded);
        let cb0 = host
            .get(ComponentId(CHANGES_COMMIT_CHECKBOX_BASE))
            .and_then(|c| c.component::<CheckboxContent>())
            .expect("first commit checkbox");
        assert_eq!(cb0.model().checked, CheckState::Checked);
        let cb1 = host
            .get(ComponentId(CHANGES_COMMIT_CHECKBOX_BASE + 1))
            .and_then(|c| c.component::<CheckboxContent>())
            .expect("second commit checkbox");
        assert_eq!(cb1.model().checked, CheckState::Unchecked);
    }

    #[test]
    fn sync_review_not_repository_and_error_states() {
        let mut host = ContentHost::new(WorkspaceChangesSurface::build_content()).unwrap();
        let mut surface = WorkspaceChangesSurface::new();
        let mut model = sample_review_model();
        model.status = ChangesReviewStatusKind::NotRepository("Not a Git repository.".to_owned());
        model.files.clear();
        model.commit_candidates.clear();
        model.can_change_branch = false;
        model.can_commit = false;

        surface.sync_review(&mut host, &model, ResponsiveWidthMode::Expanded);
        let text = host
            .get(CHANGES_STATUS_TEXT_ID)
            .and_then(|c| c.component::<TextContent>())
            .map(|t| t.text().to_owned())
            .unwrap_or_default();
        assert!(text.contains("Not a Git repository"));
        assert!(host.get(CHANGES_STATUS_RETRY_BTN_ID).is_none());

        model.status = ChangesReviewStatusKind::Error("helper failed".to_owned());
        surface.sync_review(&mut host, &model, ResponsiveWidthMode::Expanded);
        assert!(host.get(CHANGES_STATUS_RETRY_BTN_ID).is_some());
    }

    #[test]
    fn issue_154_changes_zh_localizes_actions_while_preserving_branch_and_code() {
        let mut host = ContentHost::new(WorkspaceChangesSurface::build_content_with_locale(
            AgentLocale::ZhHans,
        ))
        .unwrap();
        let mut surface = WorkspaceChangesSurface::with_locale(AgentLocale::ZhHans);
        let model = sample_review_model();
        surface.sync_review(&mut host, &model, ResponsiveWidthMode::Expanded);
        assert_eq!(
            host.get(CHANGES_NEW_BRANCH_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .label(),
            "新建分支"
        );
        assert_eq!(
            host.get(CHANGES_COMMIT_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .label(),
            "提交"
        );
        assert!(
            host.get(CHANGES_COMMIT_TOGGLE_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .label()
                .starts_with("文件 (")
        );
    }

    #[test]
    fn branch_draft_and_focus_survive_same_repo_banner_rebuild_but_clear_on_repo_switch() {
        let mut host = ContentHost::with_actions(WorkspaceChangesSurface::build_content()).unwrap();
        let mut surface = WorkspaceChangesSurface::new();
        let mut model = sample_review_model();
        model.repositories = vec![
            ChangesReviewMenuOption {
                value: "alpha".into(),
                label: "alpha".into(),
                selected: true,
                disabled: false,
            },
            ChangesReviewMenuOption {
                value: "beta".into(),
                label: "beta".into(),
                selected: false,
                disabled: false,
            },
        ];
        model.banner_notice = Some("Loading changes…".into());
        surface.sync_review(&mut host, &model, ResponsiveWidthMode::Expanded);

        let activate = |target: ComponentId| ContentActionRecord {
            action: tekes_ui_controls::composition::ContentAction {
                target,
                kind: ContentActionKind::Activate,
                source: tekes_ui_controls::composition::ContentActionSource::Pointer,
            },
            mount: 0,
            payload: None,
        };
        // Open New Branch while loading banner is visible.
        let _ =
            surface.handle_review_actions(&host, &model, &[activate(CHANGES_NEW_BRANCH_BTN_ID)]);
        surface.sync_review(&mut host, &model, ResponsiveWidthMode::Expanded);

        let vp = tekes_ui_scene::Rect::new(0.0, 0.0, 960.0, 720.0);
        let mut text = crate::test_support::StubTextRenderer::default();
        host.render(
            &mut tekes_ui_scene::Scene::new(),
            &mut text,
            vp,
            vp,
            tekes_ui_tokens::Theme::LIGHT.into(),
        )
        .unwrap();

        // Focus Branch name input and type a branch name.
        assert!(host.focus(Some(CHANGES_BRANCH_INPUT_ID), true));
        {
            let field = host
                .get_mut(CHANGES_BRANCH_INPUT_ID)
                .unwrap()
                .component_mut::<TextFieldContent>()
                .unwrap();
            let baseline = field.input().external_baseline();
            let _ = field.apply_external_value(
                &baseline,
                &tekes_ui_controls::DraftRevision {
                    identity: "branch-test".into(),
                    version: 1,
                    payload: "feat/review-ui-branch".into(),
                },
                tekes_ui_controls::ExternalSelection::Preserve,
                tekes_ui_controls::ExternalUndo::Reset,
            );
        }

        // Banner clears on same repo -> rebuild must preserve draft and focus.
        let initial_mount = host.get(CHANGES_BRANCH_INPUT_ID).unwrap().mount_identity();
        model.banner_notice = None;
        surface.sync_review(&mut host, &model, ResponsiveWidthMode::Expanded);
        assert_eq!(
            host.get(CHANGES_BRANCH_INPUT_ID).unwrap().mount_identity(),
            initial_mount,
            "clearing banner must not remount branch input"
        );
        assert_eq!(
            host.get(CHANGES_BRANCH_INPUT_ID)
                .unwrap()
                .component::<TextFieldContent>()
                .unwrap()
                .text(),
            "feat/review-ui-branch"
        );
        assert_eq!(host.focused(), Some(CHANGES_BRANCH_INPUT_ID));

        // Banner transitions None -> Some(error) on same repo -> must keep exact mount identity,
        // focus, and draft without removing/re-inserting CHANGES_BRANCH_ROW_ID.
        model.banner_error = Some("git busy".into());
        surface.sync_review(&mut host, &model, ResponsiveWidthMode::Expanded);
        assert_eq!(
            host.get(CHANGES_BRANCH_INPUT_ID).unwrap().mount_identity(),
            initial_mount,
            "appearing banner must not remount branch input"
        );
        assert_eq!(
            host.get(CHANGES_BRANCH_INPUT_ID)
                .unwrap()
                .component::<TextFieldContent>()
                .unwrap()
                .text(),
            "feat/review-ui-branch"
        );
        assert_eq!(host.focused(), Some(CHANGES_BRANCH_INPUT_ID));
        assert!(
            host.get(CHANGES_BANNER_TEXT_ID)
                .unwrap()
                .component::<TextContent>()
                .unwrap()
                .text()
                .contains("git busy")
        );
        model.banner_error = None;
        surface.sync_review(&mut host, &model, ResponsiveWidthMode::Expanded);

        // Create emits CreateBranch with the preserved draft.
        let intents =
            surface.handle_review_actions(&host, &model, &[activate(CHANGES_BRANCH_CREATE_BTN_ID)]);
        assert!(
            intents
                .iter()
                .any(|i| matches!(i, ChangesReviewIntent::CreateBranch(name) if name == "feat/review-ui-branch")),
            "expected CreateBranch intent, got {intents:?}"
        );

        // Re-open branch form, type a draft, then switch repository -> must close and drop draft.
        let _ =
            surface.handle_review_actions(&host, &model, &[activate(CHANGES_NEW_BRANCH_BTN_ID)]);
        surface.sync_review(&mut host, &model, ResponsiveWidthMode::Expanded);
        {
            let field = host
                .get_mut(CHANGES_BRANCH_INPUT_ID)
                .unwrap()
                .component_mut::<TextFieldContent>()
                .unwrap();
            let baseline = field.input().external_baseline();
            let _ = field.apply_external_value(
                &baseline,
                &tekes_ui_controls::DraftRevision {
                    identity: "branch-test-2".into(),
                    version: 2,
                    payload: "alpha-only".into(),
                },
                tekes_ui_controls::ExternalSelection::Preserve,
                tekes_ui_controls::ExternalUndo::Reset,
            );
        }
        model.repositories[0].selected = false;
        model.repositories[1].selected = true;
        model.repository_label = "beta".into();
        surface.sync_review(&mut host, &model, ResponsiveWidthMode::Expanded);
        assert!(
            host.get(CHANGES_BRANCH_INPUT_ID).is_none(),
            "branch form must close on repository switch so drafts cannot leak across repos"
        );
    }
}
