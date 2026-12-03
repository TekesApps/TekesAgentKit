//! Workspace Files browser & search surface aligned with Tekes: search box, parent
//! directory navigation, hidden-file toggle, refresh action, honest status panes
//! (Loading / Empty / PermissionDenied / Disconnected / Error / Truncated),
//! direct directory descend / file open, and right-click context menu.

use crate::ResponsiveWidthMode;
use crate::ids::*;
use crate::replace_stack_children;
use crate::ui_helpers::{card_panel, icon_button, icon_row, label_text, secondary_text};
use std::collections::BTreeMap;
use tekes_ui_controls::{
    ButtonVariant, ScrollArea,
    composition::{
        Button, ComponentId, Content, ContentActionKind, ContentActionPayload, ContentActionRecord,
        ContentHost, MenuContent, MenuEntry, ScrollContent, SearchCommandKind, SearchFieldContent,
        StackContent, TextContent, TreeContent, TreeContentNode, TreeDisplayUpdate, TreeIntentKind,
    },
    extended::{KeyedTreeNode, TreeDatasetKey, TreeNodeKey},
    layout::Insets,
};
use tekes_ui_tokens::{Spacing, proposal::layout::MainAxisDistribution};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileTreeRowModel {
    pub path: String,
    pub parent_path: Option<String>,
    pub name: String,
    pub is_dir: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilesStatusKind {
    Loading,
    Ready {
        truncated: bool,
        is_search: bool,
        total_entries: usize,
    },
    Empty {
        is_search: bool,
    },
    PermissionDenied(String),
    Disconnected(String),
    Error(String),
}

pub struct FilesViewModel<'a> {
    pub connection_id: &'a str,
    pub workspace_id: &'a str,
    pub current_dir: &'a str,
    pub show_hidden: bool,
    pub is_searching: bool,
    pub status: &'a FilesStatusKind,
    pub items: &'a [FileTreeRowModel],
    pub selected_path: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilesIntent {
    SelectFile(String),
    OpenFile(String),
    NavigateDir(String),
    GoToParentDir,
    ToggleHidden,
    AttachFile(String),
    DownloadFile(String),
    SearchChanged(String),
    Refresh,
}

#[derive(Debug)]
pub struct WorkspaceFilesSurface {
    next_key: u64,
    dataset_gen: u64,
    last_workspace_key: String,
    path_to_key: BTreeMap<String, TreeNodeKey>,
    key_to_path: BTreeMap<TreeNodeKey, String>,
    key_is_dir: BTreeMap<TreeNodeKey, bool>,
    last_sig: String,
    last_status_sig: String,
    search_query: String,
    last_mode: ResponsiveWidthMode,
}

impl Default for WorkspaceFilesSurface {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceFilesSurface {
    pub fn new() -> Self {
        Self {
            next_key: 1,
            dataset_gen: 1,
            last_workspace_key: String::new(),
            path_to_key: BTreeMap::new(),
            key_to_path: BTreeMap::new(),
            key_is_dir: BTreeMap::new(),
            last_sig: String::new(),
            last_status_sig: String::new(),
            search_query: String::new(),
            last_mode: ResponsiveWidthMode::Expanded,
        }
    }

    pub fn build_content() -> Content {
        let mut search = SearchFieldContent::new("Search workspace", "");
        search.set_placeholder(Some("Search workspace paths".to_owned()));

        let mut parent_btn = Button::new("Up").with_accessible_name("Parent directory");
        parent_btn.set_variant(ButtonVariant::Quiet);
        parent_btn.set_transparent_chrome(true);
        parent_btn.set_disabled(true);

        let mut hidden_btn = Button::new("Hidden").with_accessible_name("Show hidden files");
        hidden_btn.set_variant(ButtonVariant::Quiet);
        hidden_btn.set_transparent_chrome(true);

        let refresh_btn = icon_button(FILES_REFRESH_ICON_ID, "tekes-refresh", "Refresh files");
        let header_row = StackContent::horizontal(
            Spacing::Tight.value(),
            vec![
                Content::new(FILES_PARENT_BTN_ID, parent_btn),
                Content::new(FILES_HEADER_ID, label_text("Workspace")),
                Content::new(FILES_HIDDEN_BTN_ID, hidden_btn),
                Content::new(FILES_REFRESH_BTN_ID, refresh_btn),
            ],
        )
        .with_flexible_child(FILES_HEADER_ID)
        .into_content_with_distribution(FILES_HEADER_ROW_ID, MainAxisDistribution::SpaceBetween);

        let mut tree = TreeContent::new("Workspace tree", TreeDatasetKey(1), Vec::new())
            .expect("empty TreeContent valid");
        tree.set_activate_on_click(true);
        let tree_scroll =
            ScrollContent::new(ScrollArea::default(), Content::new(FILES_TREE_ID, tree))
                .scrollbar(true);

        let body_slot = Content::new(
            FILES_BODY_SLOT_ID,
            StackContent::vertical(
                Spacing::Tight.value(),
                vec![Content::new(FILES_TREE_SCROLL_ID, tree_scroll)],
            )
            .with_flexible_child(FILES_TREE_SCROLL_ID),
        );

        let context_menu = Content::new(
            FILES_CONTEXT_MENU_ID,
            MenuContent::context_menu(
                "File actions",
                vec![
                    MenuEntry::item("open", "Open in Viewer"),
                    MenuEntry::item("attach", "Attach to Conversation"),
                    MenuEntry::item("download", "Download Full File"),
                ],
            )
            .expect("valid files context menu"),
        );

        Content::new(
            FILES_ROOT_ID,
            StackContent::vertical(
                Spacing::Regular.value(),
                vec![
                    Content::new(FILES_SEARCH_ID, search),
                    header_row,
                    body_slot,
                    context_menu,
                ],
            )
            .with_flexible_child(FILES_BODY_SLOT_ID),
        )
    }

    pub fn bind_context_menu(host: &mut ContentHost) {
        let _ = host.bind_context_menu(FILES_TREE_ID, FILES_CONTEXT_MENU_ID);
    }

    fn key_for(&mut self, path: &str) -> TreeNodeKey {
        if let Some(k) = self.path_to_key.get(path) {
            return *k;
        }
        let k = TreeNodeKey(self.next_key);
        self.next_key += 1;
        self.path_to_key.insert(path.to_owned(), k);
        self.key_to_path.insert(k, path.to_owned());
        k
    }

    fn file_icon(item: &FileTreeRowModel) -> &'static str {
        if item.is_dir {
            return "tekes-folder";
        }
        if item.name.ends_with(".rs")
            || item.name.ends_with(".ts")
            || item.name.ends_with(".tsx")
            || item.name.ends_with(".cadspec")
            || item.name.ends_with(".py")
        {
            "tekes-file-code"
        } else if item.name.ends_with(".md")
            || item.name.ends_with(".toml")
            || item.name.ends_with(".json")
            || item.name.ends_with(".txt")
        {
            "tekes-file-text"
        } else if item.name.ends_with(".png")
            || item.name.ends_with(".jpg")
            || item.name.ends_with(".gif")
        {
            "tekes-image"
        } else {
            "tekes-file-generic"
        }
    }

    pub fn sync(
        &mut self,
        host: &mut ContentHost,
        workspace_id: &str,
        items: &[FileTreeRowModel],
        selected_path: Option<&str>,
        width_mode: ResponsiveWidthMode,
    ) {
        let status = if items.is_empty() {
            FilesStatusKind::Empty {
                is_search: !self.search_query.trim().is_empty(),
            }
        } else {
            FilesStatusKind::Ready {
                truncated: false,
                is_search: !self.search_query.trim().is_empty(),
                total_entries: items.len(),
            }
        };
        let vm = FilesViewModel {
            connection_id: "",
            workspace_id,
            current_dir: "",
            show_hidden: false,
            is_searching: !self.search_query.trim().is_empty(),
            status: &status,
            items,
            selected_path,
        };
        self.sync_view(host, &vm, width_mode);
    }

    pub fn sync_view(
        &mut self,
        host: &mut ContentHost,
        vm: &FilesViewModel<'_>,
        width_mode: ResponsiveWidthMode,
    ) {
        self.last_mode = width_mode;

        let ws_key = format!("{}|{}", vm.connection_id, vm.workspace_id);
        if self.last_workspace_key != ws_key {
            self.last_workspace_key = ws_key;
            self.dataset_gen = self.dataset_gen.saturating_add(1);
            self.path_to_key.clear();
            self.key_to_path.clear();
            self.key_is_dir.clear();
            self.last_sig.clear();
            self.last_status_sig.clear();
        }

        if let Some(btn) = host
            .get_mut(FILES_PARENT_BTN_ID)
            .and_then(|c| c.component_mut::<Button>())
        {
            btn.set_disabled(vm.current_dir.is_empty() || vm.is_searching);
        }

        if let Some(btn) = host
            .get_mut(FILES_HIDDEN_BTN_ID)
            .and_then(|c| c.component_mut::<Button>())
        {
            btn.set_label(if vm.show_hidden {
                "Hidden ✓"
            } else {
                "Hidden"
            });
        }

        if let Some(header) = host
            .get_mut(FILES_HEADER_ID)
            .and_then(|c| c.component_mut::<TextContent>())
        {
            let next_title = if !vm.current_dir.is_empty() {
                vm.current_dir.to_owned()
            } else if vm.workspace_id.is_empty() {
                "Workspace".to_owned()
            } else {
                vm.workspace_id.to_owned()
            };
            if header.text() != next_title {
                header.set_text(next_title);
            }
        }

        let status_sig = format!(
            "{:?}|vis={}|hidden={}",
            vm.status,
            vm.items.len(),
            vm.show_hidden
        );

        let show_tree = matches!(vm.status, FilesStatusKind::Ready { .. }) && !vm.items.is_empty();
        if status_sig != self.last_status_sig {
            self.last_status_sig = status_sig;
            if show_tree {
                let mut tree = TreeContent::new(
                    "Workspace tree",
                    TreeDatasetKey(self.dataset_gen),
                    Vec::new(),
                )
                .expect("empty TreeContent valid");
                tree.set_activate_on_click(true);
                let tree_scroll =
                    ScrollContent::new(ScrollArea::default(), Content::new(FILES_TREE_ID, tree))
                        .scrollbar(true);
                let mut children = vec![Content::new(FILES_TREE_SCROLL_ID, tree_scroll)];
                if let FilesStatusKind::Ready {
                    truncated: true,
                    is_search,
                    ..
                } = vm.status
                {
                    let note = if *is_search {
                        "Search limit reached; refine your query"
                    } else {
                        "Only part of this directory is shown"
                    };
                    children.push(Content::new(FILES_FOOTER_TEXT_ID, secondary_text(note)));
                }
                replace_stack_children(host, FILES_BODY_SLOT_ID, children);
                Self::bind_context_menu(host);
                self.last_sig.clear();
            } else {
                let (message, can_retry) = match vm.status {
                    FilesStatusKind::Loading => ("Loading workspace files…".to_owned(), false),
                    FilesStatusKind::Ready { total_entries, .. } => {
                        if *total_entries > 0 && !vm.show_hidden {
                            (
                                "Only hidden files in this folder. Click Show hidden files to inspect.".to_owned(),
                                false,
                            )
                        } else {
                            ("No files to display".to_owned(), false)
                        }
                    }
                    FilesStatusKind::Empty { is_search: true } => {
                        ("No matching files".to_owned(), false)
                    }
                    FilesStatusKind::Empty { is_search: false } => {
                        ("No files to display".to_owned(), false)
                    }
                    FilesStatusKind::PermissionDenied(msg) => {
                        (format!("Permission denied: {msg}"), true)
                    }
                    FilesStatusKind::Disconnected(msg) => (format!("Disconnected: {msg}"), true),
                    FilesStatusKind::Error(msg) => (format!("Unable to load files: {msg}"), true),
                };
                let mut panel_children =
                    vec![Content::new(FILES_STATUS_TEXT_ID, secondary_text(message))];
                if can_retry {
                    let mut retry_btn = Button::new("Retry");
                    retry_btn.set_variant(ButtonVariant::Panel);
                    panel_children.push(Content::new(FILES_STATUS_RETRY_BTN_ID, retry_btn));
                }
                let panel = card_panel(
                    FILES_STATUS_PANEL_ID,
                    Content::new(
                        FILES_STATUS_STACK_ID,
                        StackContent::vertical(Spacing::Tight.value(), panel_children),
                    ),
                    Insets::new(8.0, 10.0, 8.0, 10.0),
                );
                replace_stack_children(host, FILES_BODY_SLOT_ID, vec![panel]);
            }
        }

        if show_tree {
            let mut sig = format!(
                "ws:{}|dir:{}|search:{}|",
                vm.workspace_id, vm.current_dir, vm.is_searching
            );
            let mut tree_nodes = Vec::with_capacity(vm.items.len());
            self.key_is_dir.clear();

            for item in vm.items {
                let key = self.key_for(&item.path);
                let parent = if vm.is_searching {
                    None
                } else {
                    item.parent_path
                        .as_deref()
                        .filter(|p| !p.is_empty() && *p != vm.current_dir)
                        .map(|p| self.key_for(p))
                };
                self.key_is_dir.insert(key, item.is_dir);
                let icon_name = Self::file_icon(item);
                let display_label = if vm.is_searching {
                    item.path.clone()
                } else {
                    item.name.clone()
                };
                sig.push_str(&format!(
                    "{}:{:?}:{icon_name}:{display_label}|",
                    key.0, parent
                ));
                let decor = FILES_ROW_DECOR_BASE + key.0 * 4;
                tree_nodes.push(TreeContentNode {
                    row_id: ComponentId(FILES_ROW_BASE + key.0),
                    node: KeyedTreeNode {
                        key,
                        parent,
                        label: display_label.clone(),
                        disabled: false,
                        initially_expanded: true,
                    },
                    display: TreeDisplayUpdate::Replace(icon_row(
                        ComponentId(decor),
                        ComponentId(decor + 1),
                        ComponentId(decor + 2),
                        icon_name,
                        display_label,
                    )),
                });
            }

            if sig != self.last_sig
                && host
                    .replace_tree_nodes(FILES_TREE_ID, TreeDatasetKey(self.dataset_gen), tree_nodes)
                    .is_ok()
            {
                self.last_sig = sig;
            }

            if let Some(sel) = vm.selected_path
                && let Some(key) = self.path_to_key.get(sel).copied()
                && let Some(tree) = host
                    .get_mut(FILES_TREE_ID)
                    .and_then(|c| c.component_mut::<TreeContent>())
            {
                tree.select_key(key);
            }
        }
    }

    pub fn handle_actions(
        &mut self,
        host: &mut ContentHost,
        selected_path: Option<&str>,
        records: &[ContentActionRecord],
    ) -> Vec<FilesIntent> {
        let mut out = Vec::new();
        if let Some(search) = host
            .get(FILES_SEARCH_ID)
            .and_then(|c| c.component::<SearchFieldContent>())
        {
            let q = search.query().to_owned();
            if q != self.search_query {
                self.search_query = q.clone();
                out.push(FilesIntent::SearchChanged(q));
            }
        }

        for record in records {
            if let Some(ContentActionPayload::Search(search)) = &record.payload
                && record.action.target == FILES_SEARCH_ID
            {
                let q = match search.kind {
                    SearchCommandKind::Submit => search.query.clone(),
                    SearchCommandKind::Clear => String::new(),
                };
                self.search_query = q.clone();
                out.push(FilesIntent::SearchChanged(q));
                continue;
            }
            if let Some(ContentActionPayload::TreeIntent(intent)) = &record.payload
                && record.action.target == FILES_TREE_ID
            {
                if let TreeIntentKind::ExpansionChanged { expanded } = intent.kind {
                    if let Some(tree) = host
                        .get_mut(FILES_TREE_ID)
                        .and_then(|c| c.component_mut::<TreeContent>())
                    {
                        tree.set_expanded_key(intent.key, expanded);
                    }
                    continue;
                }
                if let Some(path) = self.key_to_path.get(&intent.key).cloned() {
                    let is_dir = self.key_is_dir.get(&intent.key).copied().unwrap_or(false);
                    match intent.kind {
                        TreeIntentKind::SelectionChanged => {
                            out.push(FilesIntent::SelectFile(path));
                        }
                        TreeIntentKind::Activated => {
                            if is_dir {
                                out.push(FilesIntent::NavigateDir(path));
                            } else {
                                out.push(FilesIntent::OpenFile(path));
                            }
                        }
                        _ => {}
                    }
                }
                continue;
            }
            if let Some(ContentActionPayload::MenuSelection(sel)) = &record.payload
                && record.action.target == FILES_CONTEXT_MENU_ID
            {
                if let Some(path) = selected_path
                    && !self
                        .path_to_key
                        .get(path)
                        .and_then(|k| self.key_is_dir.get(k))
                        .copied()
                        .unwrap_or(false)
                {
                    match sel.index() {
                        0 => out.push(FilesIntent::OpenFile(path.to_owned())),
                        1 => out.push(FilesIntent::AttachFile(path.to_owned())),
                        2 => out.push(FilesIntent::DownloadFile(path.to_owned())),
                        _ => {}
                    }
                }
                continue;
            }
            if matches!(record.action.kind, ContentActionKind::Activate) {
                match record.action.target {
                    id if id == FILES_PARENT_BTN_ID => out.push(FilesIntent::GoToParentDir),
                    id if id == FILES_HIDDEN_BTN_ID => out.push(FilesIntent::ToggleHidden),
                    id if id == FILES_REFRESH_BTN_ID || id == FILES_STATUS_RETRY_BTN_ID => {
                        out.push(FilesIntent::Refresh);
                    }
                    _ => {}
                }
            }
        }
        out
    }
}
