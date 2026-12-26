//! Workspace Files browser & search surface aligned with Tekes: search box, parent
//! directory navigation, hidden-file toggle, refresh action, honest status panes
//! (Loading / Empty / PermissionDenied / Disconnected / Error / Truncated),
//! direct directory descend / file open, and right-click context menu.

use crate::ids::*;
use crate::replace_stack_children;
use crate::ui_helpers::{icon_button, icon_row, label_text, secondary_text};
use crate::{AgentLocale, ResponsiveWidthMode};
use std::collections::BTreeMap;
use tekes_ui_controls::{
    ButtonVariant, ScrollArea,
    composition::{
        Button, ComponentId, Content, ContentActionKind, ContentActionPayload, ContentActionRecord,
        ContentHost, EmptyStateContent, IconContent, MenuContent, MenuEntry, NavigationMetrics,
        ScrollContent, SearchCommandKind, SearchFieldContent, StackContent, TextContent,
        TreeContent, TreeContentNode, TreeDisplayUpdate, TreeIntentKind,
    },
    extended::{EmptyState, KeyedTreeNode, TreeDatasetKey, TreeNodeKey},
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
    locale: AgentLocale,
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
        Self::localized(AgentLocale::default())
    }

    pub fn localized(locale: AgentLocale) -> Self {
        Self {
            locale,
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
        Self::new().content()
    }

    fn search_field(&self, query: &str) -> SearchFieldContent {
        let locale = self.locale;
        let mut search =
            SearchFieldContent::new(locale.text("Search workspace", "搜索工作区"), query)
                .with_navigation_layout(true);
        search.set_placeholder(Some(
            locale
                .text("Search workspace paths", "搜索工作区路径")
                .to_owned(),
        ));
        search
            .set_clear_label(locale.text("Clear search", "清除搜索"))
            .expect("nonempty search action");
        search
    }

    pub fn content(&self) -> Content {
        let m = NavigationMetrics::current();
        let locale = self.locale;
        let search = self.search_field("");
        let mut parent_btn = icon_button(
            FILES_PARENT_ICON_ID,
            "tekes-back",
            locale.text("Parent directory", "返回上一级目录"),
        )
        .with_navigation_trailing_slot(m.row_height);
        parent_btn.set_disabled(true);

        let hidden_btn = icon_button(
            FILES_HIDDEN_ICON_ID,
            "tekes-hide",
            locale.text("Show hidden files", "显示隐藏文件"),
        )
        .with_navigation_trailing_slot(m.row_height);

        let refresh_btn = icon_button(
            FILES_REFRESH_ICON_ID,
            "tekes-refresh",
            locale.text("Refresh files", "刷新文件"),
        )
        .with_navigation_trailing_slot(m.row_height);
        let header_row = StackContent::horizontal(
            m.action_gap,
            vec![
                Content::new(FILES_PARENT_BTN_ID, parent_btn),
                Content::new(
                    FILES_HEADER_ID,
                    label_text(locale.text("Workspace", "工作区")),
                ),
                Content::new(FILES_HIDDEN_BTN_ID, hidden_btn),
                Content::new(FILES_REFRESH_BTN_ID, refresh_btn),
            ],
        )
        .with_flexible_child(FILES_HEADER_ID)
        .into_content_with_distribution(FILES_HEADER_ROW_ID, MainAxisDistribution::Start);

        let top_bar = StackContent::vertical(
            m.zone_gap,
            vec![Content::new(FILES_SEARCH_ID, search), header_row],
        )
        .into_content_with_padding(
            FILES_TOP_BAR_ID,
            Insets::new(m.pane_inset, m.pane_inset, m.action_gap, m.pane_inset),
        );

        let mut tree = TreeContent::new(
            locale.text("Workspace tree", "工作区文件树"),
            TreeDatasetKey(1),
            Vec::new(),
        )
        .expect("empty TreeContent valid");
        tree.set_activate_on_click(true);
        tree.set_navigation_layout(true);
        tree.set_navigation_selection_fill_only(true);
        let tree_scroll =
            ScrollContent::new(ScrollArea::default(), Content::new(FILES_TREE_ID, tree))
                .scrollbar(true)
                .navigation_gutter(m.pane_inset);

        let body_slot = Content::new(
            FILES_BODY_SLOT_ID,
            StackContent::vertical(0.0, vec![Content::new(FILES_TREE_SCROLL_ID, tree_scroll)])
                .with_flexible_child(FILES_TREE_SCROLL_ID),
        );

        let context_menu = Content::new(
            FILES_CONTEXT_MENU_ID,
            MenuContent::context_menu(
                locale.text("File actions", "文件操作"),
                vec![
                    MenuEntry::item("open", locale.text("Open in Viewer", "在查看器中打开")),
                    MenuEntry::item(
                        "attach",
                        locale.text("Attach to Conversation", "附加到对话"),
                    ),
                    MenuEntry::item(
                        "download",
                        locale.text("Download Full File", "下载完整文件"),
                    ),
                ],
            )
            .expect("valid files context menu"),
        );

        StackContent::vertical(0.0, vec![top_bar, body_slot, context_menu])
            .with_flexible_child(FILES_BODY_SLOT_ID)
            .into_content_with_padding(FILES_ROOT_ID, Insets::ZERO)
            .with_surface("canvas")
            .expect("valid canvas surface")
    }

    pub fn bind_context_menu(host: &mut ContentHost) {
        let _ = host.bind_context_menu(FILES_TREE_ID, FILES_CONTEXT_MENU_ID);
    }

    fn ellipsize_header_path(raw: &str) -> String {
        const MAX_CHARS: usize = 28;
        let trimmed = raw.trim();
        if trimmed.chars().count() <= MAX_CHARS {
            return trimmed.to_owned();
        }
        let segments: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
        if let Some(&last) = segments.last() {
            if last.chars().count() + 2 <= MAX_CHARS {
                if segments.len() >= 2 {
                    let prev = segments[segments.len() - 2];
                    let two = format!("…/{prev}/{last}");
                    if two.chars().count() <= MAX_CHARS {
                        return two;
                    }
                }
                return format!("…/{last}");
            }
            let tail: String = last
                .chars()
                .rev()
                .take(MAX_CHARS - 2)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            return format!("…/{tail}");
        }
        let tail: String = trimmed
            .chars()
            .rev()
            .take(MAX_CHARS - 1)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!("…{tail}")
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
        self.sync_content(host, vm, width_mode, None, None, true);
    }

    /// Keep workspace identity separate from the host's display label. A missing
    /// binding must clear the last project's tree and search field.
    pub fn sync_project(
        &mut self,
        host: &mut ContentHost,
        project_label: Option<&str>,
        binding: Option<(&FilesViewModel<'_>, &str)>,
        width_mode: ResponsiveWidthMode,
    ) {
        if let Some((vm, query)) = binding {
            self.sync_content(host, vm, width_mode, project_label, Some(query), true);
        } else {
            let vm = FilesViewModel {
                connection_id: "",
                workspace_id: "",
                current_dir: "",
                show_hidden: false,
                is_searching: false,
                status: &FilesStatusKind::Disconnected(String::new()),
                items: &[],
                selected_path: None,
            };
            self.sync_content(host, &vm, width_mode, None, Some(""), false);
        }
    }

    fn sync_content(
        &mut self,
        host: &mut ContentHost,
        vm: &FilesViewModel<'_>,
        width_mode: ResponsiveWidthMode,
        project_label: Option<&str>,
        query: Option<&str>,
        available: bool,
    ) {
        let locale = self.locale;
        self.last_mode = width_mode;

        let ws_key = format!("{}|{}", vm.connection_id, vm.workspace_id);
        let changed = self.last_workspace_key != ws_key;
        if changed {
            self.last_workspace_key = ws_key;
            self.dataset_gen = self.dataset_gen.saturating_add(1);
            self.path_to_key.clear();
            self.key_to_path.clear();
            self.key_is_dir.clear();
            self.last_sig.clear();
            self.last_status_sig.clear();
        }

        if let Some(query) = query
            && let Some(field) = host
                .get_mut(FILES_SEARCH_ID)
                .and_then(|c| c.component_mut::<SearchFieldContent>())
        {
            // A new workspace owns its own editor, including undo history and IME state.
            if changed || self.search_query != query {
                *field = self.search_field(query);
                self.search_query = query.to_owned();
            }
            field.set_disabled(!available);
        }

        if let Some(btn) = host
            .get_mut(FILES_REFRESH_BTN_ID)
            .and_then(|c| c.component_mut::<Button>())
        {
            btn.set_disabled(!available);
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
            btn.set_disabled(!available);
            btn.set_selected(vm.show_hidden);
            let action = if vm.show_hidden {
                locale.text("Hide hidden files", "不显示隐藏文件")
            } else {
                locale.text("Show hidden files", "显示隐藏文件")
            };
            btn.set_accessible_name(Some(action.to_owned()));
            btn.set_help(Some(action.to_owned()));
        }
        if let Some(icon) = host
            .get_mut(FILES_HIDDEN_ICON_ID)
            .and_then(|c| c.component_mut::<IconContent>())
        {
            let _ = icon.set_glyph(if vm.show_hidden {
                "tekes-show"
            } else {
                "tekes-hide"
            });
        }

        if let Some(header) = host
            .get_mut(FILES_HEADER_ID)
            .and_then(|c| c.component_mut::<TextContent>())
        {
            let raw_title = if vm.current_dir.is_empty() || vm.is_searching {
                project_label
                    .map(str::trim)
                    .filter(|label| !label.is_empty())
                    .unwrap_or(locale.text("Workspace", "工作区"))
            } else {
                vm.current_dir
            };
            let next_title = Self::ellipsize_header_path(raw_title);
            if header.text() != next_title {
                header.set_text(next_title);
            }
        }

        let show_tree = matches!(vm.status, FilesStatusKind::Ready { .. }) && !vm.items.is_empty();
        // Keep `FILES_TREE_SCROLL_ID` / `FILES_TREE_ID` mounted across directory changes,
        // hidden-file toggles, and item-count updates; only rebuild the slot when the
        // structural presentation (tree vs truncated footer vs empty/status panel) changes.
        let status_sig = if show_tree {
            match vm.status {
                FilesStatusKind::Ready {
                    truncated,
                    is_search,
                    ..
                } => format!("tree|truncated={truncated}|is_search={is_search}"),
                _ => unreachable!("show_tree requires Ready status"),
            }
        } else {
            format!(
                "panel|{:?}|vis={}|hidden={}|search={}|available={available}",
                vm.status,
                vm.items.len(),
                vm.show_hidden,
                vm.is_searching
            )
        };
        let needs_rebuild =
            status_sig != self.last_status_sig || (show_tree && host.get(FILES_TREE_ID).is_none());
        if needs_rebuild {
            self.last_status_sig = status_sig;
            if show_tree {
                let mut tree = TreeContent::new(
                    locale.text("Workspace tree", "工作区文件树"),
                    TreeDatasetKey(self.dataset_gen),
                    Vec::new(),
                )
                .expect("empty TreeContent valid");
                tree.set_activate_on_click(true);
                tree.set_navigation_layout(true);
                tree.set_navigation_selection_fill_only(true);
                let m = NavigationMetrics::current();
                let tree_scroll =
                    ScrollContent::new(ScrollArea::default(), Content::new(FILES_TREE_ID, tree))
                        .scrollbar(true)
                        .navigation_gutter(m.pane_inset);
                let mut children = vec![Content::new(FILES_TREE_SCROLL_ID, tree_scroll)];
                if let FilesStatusKind::Ready {
                    truncated: true,
                    is_search,
                    ..
                } = vm.status
                {
                    let note = if *is_search {
                        locale.text(
                            "Search limit reached; refine your query",
                            "搜索结果已达上限，请缩小搜索范围",
                        )
                    } else {
                        locale.text(
                            "Only part of this directory is shown",
                            "仅显示此目录中的部分文件",
                        )
                    };
                    children.push(
                        StackContent::vertical(
                            0.0,
                            vec![Content::new(FILES_FOOTER_TEXT_ID, secondary_text(note))],
                        )
                        .into_content_with_padding(
                            FILES_FOOTER_WRAP_ID,
                            Insets::new(m.action_gap, m.pane_inset, m.pane_inset, m.pane_inset),
                        ),
                    );
                }
                replace_stack_children(host, FILES_BODY_SLOT_ID, children);
                Self::bind_context_menu(host);
                self.last_sig.clear();
            } else {
                let (message, can_retry) = match vm.status {
                    FilesStatusKind::Loading => (
                        if vm.is_searching {
                            locale.text("Searching workspace…", "正在搜索工作区…")
                        } else {
                            locale.text("Loading workspace files…", "正在加载工作区文件…")
                        }
                        .to_owned(),
                        false,
                    ),
                    FilesStatusKind::Ready {
                        total_entries,
                        is_search,
                        ..
                    } if *total_entries > 0 && !vm.show_hidden => {
                        let message = if *is_search {
                            locale.text(
                                "Only hidden files match. Turn on Hidden to see them.",
                                "仅匹配到隐藏文件，请开启“隐藏文件”查看。",
                            )
                        } else {
                            locale.text("This folder contains only hidden files. Turn on Hidden to see them.", "此目录中只有隐藏文件，请开启“隐藏文件”查看。")
                        };
                        (message.to_owned(), false)
                    }
                    FilesStatusKind::Empty { is_search }
                    | FilesStatusKind::Ready { is_search, .. } => {
                        let (title, detail, action, action_id) = if *is_search {
                            (
                                locale.text("No matching files", "没有匹配的文件"),
                                locale.text(
                                    "Try another filename or clear the search filter.",
                                    "尝试其他文件名或清除搜索过滤条件。",
                                ),
                                None,
                                FILES_EMPTY_ACTION_ID,
                            )
                        } else {
                            (
                                locale.text("No files to display", "没有可显示的文件"),
                                locale.text(
                                    "This folder is empty or has no visible entries.",
                                    "此目录为空或没有可显示的文件。",
                                ),
                                Some(locale.text("Refresh", "刷新").to_owned()),
                                FILES_STATUS_RETRY_BTN_ID,
                            )
                        };
                        let empty = EmptyStateContent::new(
                            locale.text("Empty workspace files", "工作区文件为空"),
                            EmptyState {
                                title: title.to_owned(),
                                detail: detail.to_owned(),
                                action,
                            },
                            action_id,
                        )
                        .expect("valid files EmptyState");
                        let m = NavigationMetrics::current();
                        replace_stack_children(
                            host,
                            FILES_BODY_SLOT_ID,
                            vec![
                                StackContent::vertical(
                                    0.0,
                                    vec![Content::new(FILES_EMPTY_STATE_ID, empty)],
                                )
                                .into_content_with_padding(
                                    FILES_EMPTY_WRAP_ID,
                                    Insets::new(
                                        m.pane_inset,
                                        m.pane_inset,
                                        m.pane_inset,
                                        m.pane_inset,
                                    ),
                                ),
                            ],
                        );
                        return;
                    }
                    FilesStatusKind::Disconnected(_) if !available => (
                        locale
                            .text("Workspace unavailable", "工作区不可用")
                            .to_owned(),
                        false,
                    ),
                    FilesStatusKind::PermissionDenied(msg) => (
                        format!("{}{msg}", locale.text("Permission denied: ", "无权访问：")),
                        true,
                    ),
                    FilesStatusKind::Disconnected(msg) => (
                        format!("{}{msg}", locale.text("Disconnected: ", "连接已断开：")),
                        true,
                    ),
                    FilesStatusKind::Error(msg) => (
                        format!(
                            "{}{msg}",
                            locale.text("Unable to load files: ", "无法加载文件：")
                        ),
                        true,
                    ),
                };
                let mut panel_children =
                    vec![Content::new(FILES_STATUS_TEXT_ID, secondary_text(message))];
                if can_retry {
                    let mut retry_btn = Button::new(locale.text("Retry", "重试"));
                    retry_btn.set_variant(ButtonVariant::Secondary);
                    panel_children.push(Content::new(FILES_STATUS_RETRY_BTN_ID, retry_btn));
                }
                let m = NavigationMetrics::current();
                let panel = StackContent::vertical(Spacing::Tight.value(), panel_children)
                    .into_content_with_padding(
                        FILES_STATUS_STACK_ID,
                        Insets::new(m.pane_inset, m.pane_inset, m.pane_inset, m.pane_inset),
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
            {
                let needs_select = host
                    .get(FILES_TREE_ID)
                    .and_then(|c| c.component::<TreeContent>())
                    .is_some_and(|tree| tree.selected_key() != Some(key));
                if needs_select
                    && let Some(tree) = host
                        .get_mut(FILES_TREE_ID)
                        .and_then(|c| c.component_mut::<TreeContent>())
                {
                    tree.select_key(key);
                }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::render_host;

    fn view_model<'a>(
        current_dir: &'a str,
        status: &'a FilesStatusKind,
        items: &'a [FileTreeRowModel],
    ) -> FilesViewModel<'a> {
        FilesViewModel {
            connection_id: "local",
            workspace_id: "ws-1",
            current_dir,
            show_hidden: false,
            is_searching: false,
            status,
            items,
            selected_path: None,
        }
    }

    #[test]
    fn files_header_uses_quiet_icon_buttons_and_navigation_tree_layout() {
        let mut surface = WorkspaceFilesSurface::new();
        let mut host = ContentHost::with_actions(surface.content()).expect("files host");
        let long_path = "/Users/frankqin/workspace/very/deeply/nested/project/directory/src/components/surface/view.rs";
        let status = FilesStatusKind::Ready {
            truncated: false,
            is_search: false,
            total_entries: 1,
        };
        let items = vec![FileTreeRowModel {
            path: "src/lib.rs".to_owned(),
            parent_path: None,
            name: "lib.rs".to_owned(),
            is_dir: false,
        }];
        let mut model = view_model(long_path, &status, &items);

        surface.sync_view(&mut host, &model, ResponsiveWidthMode::Expanded);
        render_host(&mut host, 420.0, 600.0);

        let path_frame = host
            .get(FILES_HEADER_ID)
            .expect("path label mounted")
            .frame();
        let parent_frame = host
            .get(FILES_PARENT_BTN_ID)
            .expect("parent button mounted")
            .frame();
        assert!(
            parent_frame.max_x() <= path_frame.min_x() + 12.0,
            "leading back icon button should sit before path (parent={parent_frame:?}, path={path_frame:?})"
        );

        let path_text = host
            .get(FILES_HEADER_ID)
            .and_then(|c| c.component::<TextContent>())
            .expect("path label")
            .text()
            .to_owned();
        assert!(path_text.chars().count() < long_path.chars().count());
        assert!(path_text.starts_with('…'));

        for id in [
            FILES_PARENT_BTN_ID,
            FILES_HIDDEN_BTN_ID,
            FILES_REFRESH_BTN_ID,
        ] {
            let btn = host
                .get(id)
                .and_then(|c| c.component::<Button>())
                .expect("header action button");
            assert_eq!(btn.variant(), ButtonVariant::Quiet);
        }
        let hidden_icon = host
            .get(FILES_HIDDEN_ICON_ID)
            .and_then(|c| c.component::<IconContent>())
            .expect("hidden icon");
        assert_eq!(hidden_icon.glyph().name, "tekes-hide");

        model.show_hidden = true;
        surface.sync_view(&mut host, &model, ResponsiveWidthMode::Expanded);
        let hidden_icon = host
            .get(FILES_HIDDEN_ICON_ID)
            .and_then(|c| c.component::<IconContent>())
            .expect("hidden icon toggled");
        assert_eq!(hidden_icon.glyph().name, "tekes-show");
        let hidden_btn = host
            .get(FILES_HIDDEN_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .expect("hidden button");
        assert!(hidden_btn.is_selected());

        // Second-consumer geometry contract at 240pt and 224pt widths.
        let m = NavigationMetrics::current();
        for pane_w in [240.0_f32, 224.0_f32] {
            render_host(&mut host, pane_w, 480.0);
            let search_f = host.get(FILES_SEARCH_ID).unwrap().frame();
            let refresh_f = host.get(FILES_REFRESH_BTN_ID).unwrap().frame();
            let tree_f = host.get(FILES_TREE_ID).unwrap().frame();
            assert_eq!(search_f.min_x(), m.pane_inset);
            assert_eq!(search_f.max_x(), pane_w - m.pane_inset);
            assert_eq!(search_f.size.height, m.search_height);
            assert!((refresh_f.center().x - m.trailing_center(pane_w)).abs() < 0.01);
            assert_eq!(tree_f.min_x(), m.pane_inset);
            assert_eq!(tree_f.max_x(), pane_w - m.pane_inset);
        }
    }

    #[test]
    fn files_empty_and_error_states_use_empty_state_and_secondary_retry() {
        let mut surface = WorkspaceFilesSurface::new();
        let mut host = ContentHost::with_actions(surface.content()).expect("files host");

        let empty_status = FilesStatusKind::Empty { is_search: false };
        let empty_model = view_model("/workspace", &empty_status, &[]);
        surface.sync_view(&mut host, &empty_model, ResponsiveWidthMode::Expanded);
        let empty = host
            .get(FILES_EMPTY_STATE_ID)
            .and_then(|c| c.component::<EmptyStateContent>())
            .expect("empty files uses EmptyStateContent");
        assert!(!empty.model().title.is_empty());

        let err_status = FilesStatusKind::Error("network error".to_owned());
        let err_model = view_model("/workspace", &err_status, &[]);
        surface.sync_view(&mut host, &err_model, ResponsiveWidthMode::Expanded);
        let retry = host
            .get(FILES_STATUS_RETRY_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .expect("retry button");
        assert_eq!(retry.variant(), ButtonVariant::Secondary);
    }
}
