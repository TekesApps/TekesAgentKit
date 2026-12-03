//! Workspace Changes surface aligned with Tekes Review: `Working Tree` vs `Turn Changes`,
//! native `DiffView` unified diff rendering via `RichDocument::from_diff`, Diff citation,
//! and capability-gated Git commit controls.

use crate::ResponsiveWidthMode;
use crate::ids::*;
use crate::ui_helpers::{icon_button, icon_row, label_text};
use std::collections::BTreeMap;
use tekes_ui_controls::{
    ButtonVariant, ScrollArea,
    composition::{
        Button, ComponentId, Content, ContentActionKind, ContentActionPayload, ContentActionRecord,
        ContentHost, ListDisplayUpdate, ListIntentKind, ListRowDisplay, RichContent, RichDocument,
        ScrollContent, SegmentedControlContent, SelectableListContent, StackContent, TextContent,
        TextFieldContent,
    },
    extended::{
        DiffKind, DiffLine, DiffView, KeyedListItem, KeyedListSnapshot, ListBudget, ListDatasetKey,
        ListItemKey,
    },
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

#[derive(Debug)]
pub struct WorkspaceChangesSurface {
    next_key: u64,
    dataset_gen: u64,
    last_workspace_id: String,
    path_to_key: BTreeMap<String, ListItemKey>,
    key_to_path: BTreeMap<ListItemKey, String>,
    last_list_sig: String,
    last_diff_sig: String,
    diff_revision_counter: u64,
    diff_context_lines: usize,
}

impl Default for WorkspaceChangesSurface {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceChangesSurface {
    pub fn new() -> Self {
        Self {
            next_key: 1,
            dataset_gen: 3,
            last_workspace_id: String::new(),
            path_to_key: BTreeMap::new(),
            key_to_path: BTreeMap::new(),
            last_list_sig: String::new(),
            last_diff_sig: String::new(),
            diff_revision_counter: 1,
            diff_context_lines: 3,
        }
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

    pub fn build_content() -> Content {
        let quote_btn = icon_button(
            CHANGES_QUOTE_ICON_ID,
            "tekes-quote",
            "Quote diff to conversation",
        );
        let header_row = StackContent::horizontal(
            Spacing::Tight.value(),
            vec![
                Content::new(CHANGES_HEADER_ID, label_text("Changes")),
                Content::new(CHANGES_QUOTE_BTN_ID, quote_btn),
            ],
        )
        .with_flexible_child(CHANGES_HEADER_ID)
        .into_content_with_distribution(CHANGES_HEADER_ROW_ID, MainAxisDistribution::SpaceBetween);

        let mode_seg = SegmentedControlContent::new(
            "Changes view",
            vec!["Working Tree".into(), "Turn Changes".into()],
        );

        let initial_snap = KeyedListSnapshot {
            dataset: ListDatasetKey(3),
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
        let list_scroll = ScrollContent::new(
            ScrollArea::default(),
            Content::new(CHANGES_FILES_LIST_ID, list),
        )
        .scrollbar(true)
        .with_viewport_height(Some(112.0));

        let diff_doc = RichDocument::from_diff(&DiffView::default());
        let diff_rich =
            RichContent::new("workspace-diff", 1, diff_doc).expect("valid diff RichContent");
        let diff_scroll = ScrollContent::new(
            ScrollArea::default(),
            Content::new(CHANGES_DIFF_RICH_ID, diff_rich),
        )
        .scrollbar(true);

        let mut commit_input = TextFieldContent::new("Commit message", "");
        commit_input.show_metadata = false;
        commit_input.set_placeholder(Some("Commit message…".to_owned()));
        let mut commit_btn = Button::new("Commit");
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
                Spacing::Regular.value(),
                vec![
                    header_row,
                    Content::new(CHANGES_MODE_SEG_ID, mode_seg),
                    Content::new(CHANGES_FILES_SCROLL_ID, list_scroll),
                    Content::new(CHANGES_DIFF_SCROLL_ID, diff_scroll),
                    commit_row,
                ],
            )
            .with_flexible_child(CHANGES_DIFF_SCROLL_ID),
        )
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

    pub fn sync(
        &mut self,
        host: &mut ContentHost,
        model: &ChangesViewModel,
        _width_mode: ResponsiveWidthMode,
    ) {
        if self.last_workspace_id != model.workspace_id {
            self.last_workspace_id = model.workspace_id.clone();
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
}
