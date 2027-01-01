//! Grouped Session Sidebar surface aligned with Tekes: collapsible sections via
//! `DisclosureContent` + `KeyedSelectableListContent`, view-options menu (`Group by` /
//! `Sort by` / `Show Archived`), minimal icon header actions, per-row and per-list
//! context menus (`Pin`, `Rename`, `Archive` / `Unarchive`) keyed by full `SessionAddress`,
//! and bottom `Settings` action.

use crate::ResponsiveWidthMode;
use crate::ids::*;
use crate::ui_helpers::{
    caption_text, card_panel, heading_text, label_text, plain_icon, secondary_text,
};
use std::collections::{BTreeMap, BTreeSet};
use tekes_agent_contract::SessionAddress;
use tekes_agent_presentation::{
    SidebarGroup, SidebarGroupBy, SidebarGroupKey, SidebarProjection, SidebarSearchKey,
    SidebarSessionItem, SidebarSessionKind, SidebarSort, disambiguate_same_name_hints,
};
use tekes_ui_controls::{
    ButtonVariant, DraftRevision, ExternalSelection, ExternalUndo, ScrollArea,
    composition::{
        Button, Component, ComponentId, Content, ContentActionKind, ContentActionPayload,
        ContentActionRecord, ContentActionSource, ContentHost, ContentRole, DisclosureContent,
        HoverRevealContent, IconContent, KeyedSelectableListContent, ListDisplayUpdate,
        ListIntentKind, ListRowAction, ListRowDisplay, ListRowLevel, ListTrailingAction,
        MaxWidthContent, MenuContent, MenuEntry, MenuSelection, NavigationListRow,
        NavigationMetrics, ScrollContent, SearchCommandKind, SearchFieldContent,
        SelectableListContent, SeparatorContent, StackContent, TextContent, TextFieldContent,
        TextSubmitPolicy,
    },
    extended::{KeyedListItem, KeyedListSnapshot, ListBudget, ListDatasetKey, ListItemKey},
    layout::Insets,
};
use tekes_ui_tokens::{Spacing, proposal::layout::MainAxisDistribution};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarConnectionStatus {
    pub endpoint_id: String,
    pub message: String,
    pub can_reconnect: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarSearchRetryTargetModel {
    pub endpoint_id: String,
    pub endpoint_label: String,
    pub message: String,
    pub key: SidebarSearchKey,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SidebarSearchStatusModel {
    pub query: String,
    pub searching: bool,
    pub has_more_remote: bool,
    pub retryable_failures: Vec<SidebarSearchRetryTargetModel>,
    pub local_only_endpoints: Vec<String>,
    pub body_search_endpoints: Vec<String>,
    pub body_hit_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarViewModel {
    pub projection: SidebarProjection,
    pub selected_session: Option<SessionAddress>,
    pub show_endpoint_badges: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarArchivedProjectItem {
    pub project_id: String,
    pub endpoint_id: String,
    pub name: String,
    pub primary_folder: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarProjectFormModel {
    pub project_id: Option<String>,
    pub endpoint_id: String,
    pub name: String,
    pub folders: Vec<String>,
    pub primary_folder: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarIntent {
    SelectSession(SessionAddress),
    CreateSession,
    OpenProject,
    CreateManagedProject {
        endpoint_id: String,
        name: String,
        folders: Vec<String>,
        primary_folder: String,
    },
    UpdateManagedProject {
        project_id: String,
        name: String,
        folders: Vec<String>,
        primary_folder: String,
    },
    ArchiveManagedProject {
        project_id: Option<String>,
        endpoint_id: String,
        path: String,
    },
    RestoreManagedProject {
        project_id: String,
    },
    PickFolderForProjectForm,
    RequestEditProject {
        endpoint_id: String,
        project_id: Option<String>,
        path: String,
    },
    OpenArchivedProjects,
    CopyText(String),
    SelectWorkspace {
        endpoint_id: String,
        workspace_id: String,
        path: String,
    },
    CreateThreadInWorkspace {
        endpoint_id: String,
        workspace_id: String,
        path: String,
    },
    SearchChanged(String),
    SetGroupBy(SidebarGroupBy),
    SetSort(SidebarSort),
    SetGroupCollapsed {
        group: SidebarGroupKey,
        collapsed: bool,
    },
    ToggleShowArchived,
    TogglePin(SessionAddress),
    RenameSession {
        address: SessionAddress,
        title: String,
    },
    ArchiveSession(SessionAddress),
    UnarchiveSession(SessionAddress),
    ReconnectEndpoint(String),
    RetrySearch(Vec<(String, SidebarSearchKey)>),
    LoadMore,
    OpenSettings,
}

#[derive(Clone, Debug)]
struct MountedGroup {
    key: SidebarGroupKey,
    label: String,
    workspace_path: Option<String>,
    workspace_id: Option<String>,
    project_id: Option<String>,
    folders: Vec<String>,
    group_stack_id: ComponentId,
    disc_id: ComponentId,
    trigger_id: ComponentId,
    title_id: ComponentId,
    count_id: ComponentId,
    folder_icon_id: ComponentId,
    is_folder: bool,
    has_header: bool,
    header_row_id: ComponentId,
    more_btn_id: ComponentId,
    project_menu_id: ComponentId,
    project_menu_bound_mount: Option<u64>,
    create_btn_id: ComponentId,
    #[allow(dead_code)]
    empty_hint_base: u64,
    list_id: ComponentId,
    empty_hint_id: ComponentId,
    list_menu_id: ComponentId,
    list_menu_bound_mount: Option<u64>,
    item_keys: Vec<ListItemKey>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SessionMenuState {
    pinned: bool,
    harness_pinned: bool,
    can_unpin: bool,
    archived: bool,
    application_archived: bool,
    harness_archived: bool,
    can_unarchive: bool,
}

impl SessionMenuState {
    fn from_item(item: &SidebarSessionItem) -> Self {
        Self {
            pinned: item.pinned,
            harness_pinned: item.harness_pinned,
            can_unpin: item.can_unpin,
            archived: item.archived,
            application_archived: item.application_archived,
            harness_archived: item.harness_archived,
            can_unarchive: item.can_unarchive,
        }
    }
    fn harness_only_pinned(self) -> bool {
        self.pinned && self.harness_pinned && !self.can_unpin
    }
    fn harness_only_archived(self) -> bool {
        self.archived && self.harness_archived && !self.can_unarchive
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RowContextMenuState {
    address: SessionAddress,
    row_id: ComponentId,
    row_mount: u64,
    menu_id: ComponentId,
    state: SessionMenuState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OpenListMenu {
    open_id: Option<usize>,
    list_id: ComponentId,
    target: SessionAddress,
    state: SessionMenuState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ItemMeta {
    title: String,
    display_title: String,
    pinned: bool,
    harness_pinned: bool,
    can_unpin: bool,
    archived: bool,
    application_archived: bool,
    harness_archived: bool,
    can_unarchive: bool,
}

impl ItemMeta {
    fn menu_state(&self) -> SessionMenuState {
        SessionMenuState {
            pinned: self.pinned,
            harness_pinned: self.harness_pinned,
            can_unpin: self.can_unpin,
            archived: self.archived,
            application_archived: self.application_archived,
            harness_archived: self.harness_archived,
            can_unarchive: self.can_unarchive,
        }
    }
}

/// Read-only snapshot of the currently hovered truncated sidebar title marquee.
#[derive(Clone, Debug, PartialEq)]
pub struct SidebarMarqueeDiagnostic {
    pub title_frame: [f32; 4],
    pub row_height: f32,
    pub offset_pt: f32,
    pub travel_pt: f32,
    pub truncated: bool,
    pub phase: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SidebarSelectionDiagnostics {
    pub selected_session: Option<SessionAddress>,
    pub selected_list_rows: Vec<(SidebarGroupKey, SessionAddress)>,
    pub expanded_groups: Vec<SidebarGroupKey>,
    pub target_row_frame: Option<[f32; 4]>,
    pub scroll_viewport: Option<[f32; 4]>,
    pub scroll_offset_y: f32,
    pub first_folder_header_frame: Option<[f32; 4]>,
    pub first_folder_plus_frame: Option<[f32; 4]>,
    pub first_folder_title_frame: Option<[f32; 4]>,
    pub first_section_header_title_frame: Option<[f32; 4]>,
    pub row_title_frames: BTreeMap<String, [f32; 4]>,
    pub hovered_title_marquee: Option<SidebarMarqueeDiagnostic>,
    pub max_non_search_row_height: f32,
}

#[derive(Debug)]
pub struct SidebarSurface {
    locale: crate::AgentLocale,
    brand_name: Option<String>,
    show_brand_header: bool,
    next_key: u64,
    id_to_key: BTreeMap<SessionAddress, ListItemKey>,
    key_to_id: BTreeMap<ListItemKey, SessionAddress>,
    item_meta: BTreeMap<SessionAddress, ItemMeta>,
    visible_expanded_items: BTreeSet<SessionAddress>,
    mounted_groups: Vec<MountedGroup>,
    last_structure_sig: Option<(SidebarGroupBy, bool, Vec<SidebarGroupKey>)>,
    last_empty_msg: Option<&'static str>,
    last_row_sigs: BTreeMap<ListItemKey, String>,
    last_list_sigs: BTreeMap<ComponentId, String>,
    last_menu_state: Option<(SidebarGroupBy, SidebarSort, bool)>,
    last_selected_session: Option<SessionAddress>,
    last_followed_session: Option<SessionAddress>,
    last_followed_group_key: Option<SidebarGroupKey>,
    last_follow_group_by: Option<SidebarGroupBy>,
    last_follow_search_active: bool,
    pending_auto_expand_group: Option<(SessionAddress, SidebarGroupKey)>,
    pending_expand_waiting_for_mount: Option<SessionAddress>,
    pending_reveal_session: Option<SessionAddress>,
    reopened_needs_reveal: bool,
    row_context_menus: BTreeMap<ComponentId, RowContextMenuState>,
    last_list_menu_state: BTreeMap<ComponentId, SessionMenuState>,
    open_list_menus: BTreeMap<ComponentId, OpenListMenu>,
    last_consumed_list_menu_anchors: BTreeMap<ComponentId, u64>,
    last_fallback_menu_targets: BTreeMap<ComponentId, SessionAddress>,
    project_menu_targets: BTreeMap<ComponentId, (String, Option<String>, String, ComponentId, u64)>,
    project_form: Option<SidebarProjectFormModel>,
    project_form_folder_actions: Vec<(ComponentId, ComponentId, String)>,
    archived_projects_open: bool,
    archived_projects: Vec<SidebarArchivedProjectItem>,
    archived_project_restore_btns: Vec<(ComponentId, String)>,
    last_mode: ResponsiveWidthMode,
    search_query: String,
    search_open: bool,
    renaming_session: Option<SessionAddress>,
    archived_notice_target: Option<(SessionAddress, String)>,
    last_connection_sig: Option<String>,
    connection_endpoint_id: Option<String>,
    last_search_status_sig: Option<String>,
    search_retry_targets: Vec<(String, SidebarSearchKey)>,
    last_pagination_sig: Option<String>,
    search_synced_rev: u64,
}

impl crate::AgentLocale {
    fn group_label(self, group: &SidebarGroup) -> &str {
        use tekes_agent_presentation::{
            SidebarActivityBucket as Activity, SidebarTimeBucket as Time,
        };
        if self == Self::En {
            return &group.label;
        }
        match &group.key {
            SidebarGroupKey::Pinned => "置顶",
            SidebarGroupKey::All => {
                if group.label == "Other threads" {
                    "其他对话"
                } else {
                    "全部对话"
                }
            }
            SidebarGroupKey::Archived => "已归档",
            SidebarGroupKey::Time(bucket) => match bucket {
                Time::Today => "今天",
                Time::Yesterday => "昨天",
                Time::Last7Days => "过去 7 天",
                Time::Last30Days => "过去 30 天",
                Time::Older => "更早",
                Time::Unknown => "时间未知",
            },
            SidebarGroupKey::Activity(bucket) => match bucket {
                Activity::WaitingForInput => "等待输入",
                Activity::Running => "进行中",
                Activity::Queued => "排队中",
                Activity::Failed => "失败或已取消",
                Activity::Idle => "空闲或已完成",
                Activity::NotStarted => "未开始",
                Activity::Unknown => "未知",
            },
            SidebarGroupKey::Folder(_) | SidebarGroupKey::Endpoint(_) => &group.label,
        }
    }

    fn new_thread_in(self, label: &str) -> String {
        match self {
            Self::En => format!("New thread in {label}"),
            Self::ZhHans => format!("在「{label}」中新建对话"),
        }
    }
}

impl Default for SidebarSurface {
    fn default() -> Self {
        Self::new()
    }
}

impl SidebarSurface {
    pub fn new() -> Self {
        Self::localized(crate::AgentLocale::default())
    }

    pub fn localized(locale: crate::AgentLocale) -> Self {
        Self {
            locale,
            brand_name: None,
            show_brand_header: true,
            next_key: 1,
            id_to_key: BTreeMap::new(),
            key_to_id: BTreeMap::new(),
            item_meta: BTreeMap::new(),
            visible_expanded_items: BTreeSet::new(),
            mounted_groups: Vec::new(),
            last_structure_sig: None,
            last_empty_msg: None,
            last_row_sigs: BTreeMap::new(),
            last_list_sigs: BTreeMap::new(),
            last_menu_state: None,
            last_selected_session: None,
            last_followed_session: None,
            last_followed_group_key: None,
            last_follow_group_by: None,
            last_follow_search_active: false,
            pending_auto_expand_group: None,
            pending_expand_waiting_for_mount: None,
            pending_reveal_session: None,
            reopened_needs_reveal: false,
            row_context_menus: BTreeMap::new(),
            last_list_menu_state: BTreeMap::new(),
            open_list_menus: BTreeMap::new(),
            last_consumed_list_menu_anchors: BTreeMap::new(),
            last_fallback_menu_targets: BTreeMap::new(),
            project_menu_targets: BTreeMap::new(),
            project_form: None,
            project_form_folder_actions: Vec::new(),
            archived_projects_open: false,
            archived_projects: Vec::new(),
            archived_project_restore_btns: Vec::new(),
            last_mode: ResponsiveWidthMode::Expanded,
            search_query: String::new(),
            search_open: false,
            renaming_session: None,
            archived_notice_target: None,
            last_connection_sig: None,
            connection_endpoint_id: None,
            last_search_status_sig: None,
            search_retry_targets: Vec::new(),
            last_pagination_sig: None,
            search_synced_rev: 0,
        }
    }

    pub fn with_brand_name(mut self, name: impl Into<String>) -> Self {
        self.set_brand_name(Some(name.into()));
        self
    }

    pub fn with_optional_brand_name(mut self, name: Option<String>) -> Self {
        self.set_brand_name(name);
        self
    }

    pub fn set_brand_name(&mut self, name: Option<String>) {
        self.brand_name = name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
    }

    pub fn brand_name(&self) -> Option<&str> {
        self.brand_name.as_deref()
    }

    pub fn with_show_brand_header(mut self, show: bool) -> Self {
        self.show_brand_header = show;
        self
    }

    pub fn set_show_brand_header(&mut self, show: bool) {
        self.show_brand_header = show;
    }

    pub fn show_brand_header(&self) -> bool {
        self.show_brand_header
    }

    fn budget() -> ListBudget {
        ListBudget {
            max_items: 512,
            max_display_items: 512,
            max_utf8_bytes: 512_000,
            max_staging_units: 64_000,
        }
    }

    fn session_menu_entries(locale: crate::AgentLocale, state: SessionMenuState) -> Vec<MenuEntry> {
        let pin_entry = if state.harness_only_pinned() {
            MenuEntry::Item {
                value: "pin".to_owned(),
                label: locale
                    .text("Pinned by harness (read-only)", "由后端置顶（无法取消）")
                    .to_owned(),
                checked: None,
                disabled: true,
            }
        } else {
            let pin_label = if state.pinned {
                locale.text("Unpin", "取消置顶")
            } else {
                locale.text("Pin", "置顶")
            };
            MenuEntry::item("pin", pin_label)
        };
        let archive_entry = if !state.archived {
            MenuEntry::item("archive", locale.text("Archive thread", "归档对话"))
        } else if state.harness_only_archived() {
            MenuEntry::Item {
                value: "unarchive".to_owned(),
                label: locale
                    .text("Archived by harness (read-only)", "由后端归档（无法取消）")
                    .to_owned(),
                checked: None,
                disabled: true,
            }
        } else {
            MenuEntry::item("unarchive", locale.text("Unarchive", "取消归档"))
        };
        vec![
            pin_entry,
            MenuEntry::item("rename", locale.text("Rename", "重命名")),
            MenuEntry::item("copy_title", locale.text("Copy title", "复制标题")),
            MenuEntry::item(
                "copy_session_id",
                locale.text("Copy session ID", "复制会话 ID"),
            ),
            MenuEntry::Separator,
            archive_entry,
        ]
    }

    fn apply_session_menu_icons(menu: &mut MenuContent, state: SessionMenuState) {
        menu.clear_icons();
        menu.set_icon(
            "pin",
            Some(if state.pinned {
                "tekes-pinned".to_owned()
            } else {
                "tekes-pin".to_owned()
            }),
        );
        menu.set_icon("rename", Some("tekes-edit".to_owned()));
        menu.set_icon("copy_title", Some("tekes-copy".to_owned()));
        menu.set_icon("copy_session_id", Some("tekes-copy".to_owned()));
        if !state.archived || state.harness_only_archived() {
            menu.set_icon("archive", Some("tekes-archive".to_owned()));
            menu.set_icon("unarchive", Some("tekes-archive".to_owned()));
        } else {
            menu.set_icon("unarchive", Some("tekes-undo".to_owned()));
        }
    }

    fn build_session_context_menu(
        locale: crate::AgentLocale,
        state: SessionMenuState,
    ) -> Result<MenuContent, tekes_ui_controls::composition::MenuEntriesError> {
        let mut menu = MenuContent::context_menu(
            locale.text("Thread actions", "对话操作"),
            Self::session_menu_entries(locale, state),
        )?;
        Self::apply_session_menu_icons(&mut menu, state);
        Ok(menu)
    }

    fn project_menu_entries(locale: crate::AgentLocale) -> Vec<MenuEntry> {
        vec![
            MenuEntry::item("new_thread", locale.text("New thread", "新建对话")),
            MenuEntry::item(
                "edit_project",
                locale.text("Edit project\u{2026}", "编辑项目…"),
            ),
            MenuEntry::Separator,
            MenuEntry::item(
                "archive_project",
                locale.text("Archive project", "归档项目"),
            ),
        ]
    }

    fn build_project_context_menu(
        locale: crate::AgentLocale,
    ) -> Result<MenuContent, tekes_ui_controls::composition::MenuEntriesError> {
        let mut menu = MenuContent::context_menu(
            locale.text("Project actions", "项目操作"),
            Self::project_menu_entries(locale),
        )?;
        menu.set_icon("new_thread", Some("tekes-new".to_owned()));
        menu.set_icon("edit_project", Some("tekes-folder-edit".to_owned()));
        menu.set_icon("archive_project", Some("tekes-archive".to_owned()));
        Ok(menu)
    }

    fn view_menu_entries(
        locale: crate::AgentLocale,
        group_by: SidebarGroupBy,
        sort: SidebarSort,
        show_archived: bool,
        archived_project_count: usize,
    ) -> Vec<MenuEntry> {
        let archived_projects_label = if archived_project_count > 0 {
            match locale {
                crate::AgentLocale::ZhHans => {
                    format!("已归档项目… ({archived_project_count})")
                }
                crate::AgentLocale::En => {
                    format!("Archived projects\u{2026} ({archived_project_count})")
                }
            }
        } else {
            locale
                .text("Archived projects\u{2026}", "已归档项目…")
                .to_owned()
        };
        vec![
            MenuEntry::Item {
                value: "header:group".to_owned(),
                label: locale.text("Group by", "分组方式").to_owned(),
                checked: None,
                disabled: true,
            },
            MenuEntry::Item {
                value: "group:folder".to_owned(),
                label: locale.text("Projects", "项目").to_owned(),
                checked: Some(group_by == SidebarGroupBy::Folder),
                disabled: false,
            },
            MenuEntry::Item {
                value: "group:time".to_owned(),
                label: locale.text("Time", "时间").to_owned(),
                checked: Some(group_by == SidebarGroupBy::Time),
                disabled: false,
            },
            MenuEntry::Item {
                value: "group:activity".to_owned(),
                label: locale.text("Status", "状态").to_owned(),
                checked: Some(group_by == SidebarGroupBy::Activity),
                disabled: false,
            },
            MenuEntry::Item {
                value: "group:endpoint".to_owned(),
                label: locale.text("Endpoint", "端点").to_owned(),
                checked: Some(group_by == SidebarGroupBy::Endpoint),
                disabled: false,
            },
            MenuEntry::Item {
                value: "group:none".to_owned(),
                label: locale
                    .text("None (All threads)", "不分组（全部对话）")
                    .to_owned(),
                checked: Some(group_by == SidebarGroupBy::None),
                disabled: false,
            },
            MenuEntry::Separator,
            MenuEntry::Item {
                value: "header:sort".to_owned(),
                label: locale.text("Sort by", "排序方式").to_owned(),
                checked: None,
                disabled: true,
            },
            MenuEntry::Item {
                value: "sort:recent".to_owned(),
                label: locale.text("Most Recent", "最近活动").to_owned(),
                checked: Some(sort == SidebarSort::RecentActivity),
                disabled: false,
            },
            MenuEntry::Item {
                value: "sort:titleAsc".to_owned(),
                label: locale.text("Title (A\u{2013}Z)", "标题升序").to_owned(),
                checked: Some(sort == SidebarSort::TitleAscending),
                disabled: false,
            },
            MenuEntry::Item {
                value: "sort:titleDesc".to_owned(),
                label: locale.text("Title (Z\u{2013}A)", "标题降序").to_owned(),
                checked: Some(sort == SidebarSort::TitleDescending),
                disabled: false,
            },
            MenuEntry::Separator,
            MenuEntry::Item {
                value: "toggle:archived".to_owned(),
                label: locale.text("Show Archived", "显示已归档对话").to_owned(),
                checked: Some(show_archived),
                disabled: false,
            },
            MenuEntry::Separator,
            MenuEntry::Item {
                value: "action:archived_projects".to_owned(),
                label: archived_projects_label,
                checked: None,
                disabled: false,
            },
        ]
    }

    pub fn search_open(&self) -> bool {
        self.search_open
    }

    pub fn search_query(&self) -> &str {
        &self.search_query
    }

    /// Open or collapse the sidebar search field (invoked from the window Toolbar toggle).
    pub fn set_search_open(
        &mut self,
        host: &mut ContentHost,
        open: bool,
        focus: bool,
    ) -> Vec<SidebarIntent> {
        let mut out = Vec::new();
        self.search_open = open;
        if !self.search_open && !self.search_query.is_empty() {
            self.search_query.clear();
            out.push(SidebarIntent::SearchChanged(String::new()));
        }
        self.set_search_visible(host, self.search_open);
        if self.search_open && focus {
            let _ = host.focus(Some(SIDEBAR_SEARCH_ID), true);
        }
        out
    }

    /// Build localized View Options entries for the window Toolbar menu.
    pub fn view_menu_entries_for(
        &self,
        group_by: SidebarGroupBy,
        sort: SidebarSort,
        show_archived: bool,
    ) -> Vec<MenuEntry> {
        self.view_menu_entries_with_archived_projects(group_by, sort, show_archived, 0)
    }

    pub fn view_menu_entries_with_archived_projects(
        &self,
        group_by: SidebarGroupBy,
        sort: SidebarSort,
        show_archived: bool,
        archived_project_count: usize,
    ) -> Vec<MenuEntry> {
        Self::view_menu_entries(
            self.locale,
            group_by,
            sort,
            show_archived,
            archived_project_count,
        )
    }

    /// Translate a View Options menu selection value (e.g. `"group:activity"`) into a `SidebarIntent`.
    pub fn handle_view_menu_value(&mut self, value: &str) -> Option<SidebarIntent> {
        match value {
            "group:folder" => Some(SidebarIntent::SetGroupBy(SidebarGroupBy::Folder)),
            "group:time" => Some(SidebarIntent::SetGroupBy(SidebarGroupBy::Time)),
            "group:activity" => Some(SidebarIntent::SetGroupBy(SidebarGroupBy::Activity)),
            "group:endpoint" => Some(SidebarIntent::SetGroupBy(SidebarGroupBy::Endpoint)),
            "group:none" => Some(SidebarIntent::SetGroupBy(SidebarGroupBy::None)),
            "sort:recent" => Some(SidebarIntent::SetSort(SidebarSort::RecentActivity)),
            "sort:titleAsc" => Some(SidebarIntent::SetSort(SidebarSort::TitleAscending)),
            "sort:titleDesc" => Some(SidebarIntent::SetSort(SidebarSort::TitleDescending)),
            "toggle:archived" => Some(SidebarIntent::ToggleShowArchived),
            "action:archived_projects" => Some(SidebarIntent::OpenArchivedProjects),
            _ => None,
        }
    }

    pub fn build_content() -> Content {
        Self::new().content()
    }

    fn nav_trailing_icon_button(
        icon_id: ComponentId,
        icon_name: &str,
        accessible_name: &str,
        height: f32,
    ) -> Button {
        let mut btn = Button::new(plain_icon(icon_id, icon_name))
            .with_accessible_name(accessible_name)
            .with_help(accessible_name)
            .with_navigation_trailing_slot(height);
        btn.set_variant(ButtonVariant::Quiet);
        btn
    }

    pub fn content(&self) -> Content {
        let m = NavigationMetrics::current();

        // Primary persistent CTA: NO ⌘N label or tooltip (⌘N remains native New Window).
        let new_label = self.locale.text("New thread", "新建对话");
        let new_row = Content::new(
            SIDEBAR_NEW_ROW_ID,
            StackContent::horizontal(
                m.icon_gap,
                vec![
                    plain_icon(SIDEBAR_NEW_ICON_ID, "tekes-new"),
                    Content::new(SIDEBAR_NEW_LABEL_ID, label_text(new_label)),
                ],
            ),
        );
        let new_btn = Button::new(new_row)
            .with_accessible_name(new_label)
            .with_help(new_label)
            .with_navigation_primary_action();

        // Single labeled project creation entry on the same L1/L2 axes (no parallel Open/Add concepts).
        let open_project_label = self.locale.text("New project", "新建项目");
        let open_project_row = Content::new(
            SIDEBAR_OPEN_PROJECT_ROW_ID,
            StackContent::horizontal(
                m.icon_gap,
                vec![
                    plain_icon(SIDEBAR_OPEN_PROJECT_ICON_ID, "tekes-new-project"),
                    Content::new(
                        SIDEBAR_OPEN_PROJECT_LABEL_ID,
                        label_text(open_project_label),
                    ),
                ],
            ),
        );
        let open_project_btn = Button::new(open_project_row)
            .with_accessible_name(open_project_label)
            .with_help(open_project_label)
            .with_navigation_row();

        let top_bar = self.build_top_bar(
            Content::new(SIDEBAR_NEW_BTN_ID, new_btn),
            Content::new(SIDEBAR_OPEN_PROJECT_BTN_ID, open_project_btn),
        );

        let groups_stack = Content::new(
            SIDEBAR_GROUPS_STACK_ID,
            StackContent::vertical(m.group_gap, Vec::new()),
        );

        // Full-width [0, W] scroll area with navigation_gutter(8) so fixed headers
        // and scrolling rows lock to exact L0=8 / R0=W-8 / R_center=W-22 with 0.0pt drift.
        let list_scroll = ScrollContent::new(ScrollArea::default(), groups_stack)
            .scrollbar(true)
            .navigation_gutter(m.pane_inset);

        let settings_label = self.locale.text("Settings", "设置");
        let settings_row = Content::new(
            SIDEBAR_SETTINGS_ROW_ID,
            StackContent::horizontal(
                m.icon_gap,
                vec![
                    plain_icon(SIDEBAR_SETTINGS_ICON_ID, "tekes-settings"),
                    Content::new(SIDEBAR_SETTINGS_LABEL_ID, label_text(settings_label)),
                ],
            ),
        );
        let settings_btn = Button::new(settings_row)
            .with_accessible_name(settings_label)
            .with_help(settings_label)
            .with_navigation_row();

        let footer = StackContent::vertical(
            m.action_gap,
            vec![
                Content::new(SIDEBAR_FOOTER_DIVIDER_ID, SeparatorContent::default()),
                Content::new(SIDEBAR_SETTINGS_BTN_ID, settings_btn),
            ],
        )
        .into_content_with_padding(
            SIDEBAR_FOOTER_ID,
            Insets::new(m.action_gap, m.pane_inset, m.pane_inset, m.pane_inset),
        );

        let default_menu_state = SessionMenuState {
            pinned: false,
            harness_pinned: false,
            can_unpin: true,
            archived: false,
            application_archived: false,
            harness_archived: false,
            can_unarchive: false,
        };
        let context_menu = Content::new(
            SIDEBAR_CONTEXT_MENU_ID,
            Self::build_session_context_menu(self.locale, default_menu_state)
                .expect("valid sidebar context menu entries"),
        );
        let row_context_menus = Content::new(
            SIDEBAR_CONTEXT_MENUS_ID,
            StackContent::vertical(0.0, Vec::new()),
        );

        StackContent::vertical(
            0.0,
            vec![
                top_bar,
                Content::new(SIDEBAR_LIST_SCROLL_ID, list_scroll),
                footer,
                context_menu,
                row_context_menus,
            ],
        )
        .with_flexible_child(SIDEBAR_LIST_SCROLL_ID)
        .into_content_with_padding(SIDEBAR_ROOT_ID, Insets::ZERO)
        .with_surface("sidebar")
        .expect("valid sidebar surface")
    }

    fn reorder_root_slots(host: &mut ContentHost) {
        const ORDER: &[ComponentId] = &[
            SIDEBAR_TOP_BAR_ID,
            SIDEBAR_SEARCH_SLOT_ID,
            SIDEBAR_SEARCH_STATUS_SLOT_ID,
            SIDEBAR_PROJECT_FORM_SLOT_ID,
            SIDEBAR_ARCHIVED_PROJECTS_SLOT_ID,
            SIDEBAR_LIST_SCROLL_ID,
            SIDEBAR_PAGINATION_SLOT_ID,
            SIDEBAR_ARCHIVED_NOTICE_ROW_ID,
            SIDEBAR_RENAME_ROW_ID,
            SIDEBAR_CONNECTION_SLOT_ID,
            SIDEBAR_FOOTER_ID,
            SIDEBAR_CONTEXT_MENU_ID,
            SIDEBAR_CONTEXT_MENUS_ID,
        ];
        let present: Vec<ComponentId> = ORDER
            .iter()
            .copied()
            .filter(|id| host.get(*id).is_some())
            .collect();
        let _ = host.reorder(SIDEBAR_ROOT_ID, &present);
    }

    fn sync_optional_slot(host: &mut ContentHost, slot_id: ComponentId, content: Option<Content>) {
        match content {
            Some(node) => {
                if host.get(slot_id).is_some() {
                    let _ = host.remove(slot_id);
                }
                if host.insert(SIDEBAR_ROOT_ID, node).is_ok() {
                    Self::reorder_root_slots(host);
                }
            }
            None => {
                if host.get(slot_id).is_some() {
                    let _ = host.remove(slot_id);
                }
            }
        }
    }

    fn build_top_bar(&self, new_btn: Content, open_project_btn: Content) -> Content {
        let m = NavigationMetrics::current();
        let mut action_children = Vec::with_capacity(3);
        if self.show_brand_header {
            let brand_label = self
                .brand_name
                .as_deref()
                .unwrap_or_else(|| self.locale.text("Threads", "对话"));
            action_children.push(
                StackContent::vertical(
                    0.0,
                    vec![Content::new(
                        SIDEBAR_BRAND_LABEL_ID,
                        heading_text(brand_label),
                    )],
                )
                .into_content_with_padding(
                    SIDEBAR_BRAND_WRAP_ID,
                    Insets::new(0.0, 0.0, 0.0, m.row_inset),
                ),
            );
        }
        action_children.push(new_btn);
        action_children.push(open_project_btn);
        StackContent::vertical(m.action_gap, action_children).into_content_with_padding(
            SIDEBAR_TOP_BAR_ID,
            Insets::new(m.pane_inset, m.pane_inset, m.zone_gap, m.pane_inset),
        )
    }

    fn sync_brand_header(&self, host: &mut ContentHost) {
        let m = NavigationMetrics::current();
        let desired_label = self
            .brand_name
            .as_deref()
            .unwrap_or_else(|| self.locale.text("Threads", "对话"));
        let mounted_brand = host.get(SIDEBAR_BRAND_LABEL_ID).is_some();
        if self.show_brand_header && mounted_brand {
            let needs_text = host
                .get(SIDEBAR_BRAND_LABEL_ID)
                .and_then(|c| c.component::<TextContent>())
                .is_some_and(|t| t.text() != desired_label);
            if needs_text
                && let Some(text) = host
                    .get_mut(SIDEBAR_BRAND_LABEL_ID)
                    .and_then(|c| c.component_mut::<TextContent>())
            {
                text.set_text(desired_label);
            }
            return;
        }
        if self.show_brand_header && !mounted_brand {
            let wrap = StackContent::vertical(
                0.0,
                vec![Content::new(
                    SIDEBAR_BRAND_LABEL_ID,
                    heading_text(desired_label),
                )],
            )
            .into_content_with_padding(
                SIDEBAR_BRAND_WRAP_ID,
                Insets::new(0.0, 0.0, 0.0, m.row_inset),
            );
            if host.insert(SIDEBAR_TOP_BAR_ID, wrap).is_ok() {
                let order: Vec<ComponentId> = [
                    SIDEBAR_BRAND_WRAP_ID,
                    SIDEBAR_NEW_BTN_ID,
                    SIDEBAR_OPEN_PROJECT_BTN_ID,
                ]
                .into_iter()
                .filter(|id| host.get(*id).is_some())
                .collect();
                let _ = host.reorder(SIDEBAR_TOP_BAR_ID, &order);
            }
        } else if !self.show_brand_header && mounted_brand {
            let _ = host.remove(SIDEBAR_BRAND_WRAP_ID);
        }
    }

    /// Context menus are bound per-row and per-group-list inside `sync()`.
    /// Kept as a public entry point for callers upgrading from flat list binding.
    pub fn bind_context_menu(_host: &mut ContentHost) {}

    /// Context menu `ComponentId` bound to `address`'s rendered row, if currently mounted.
    pub fn row_context_menu_id(&self, address: &SessionAddress) -> Option<ComponentId> {
        self.row_context_menus
            .values()
            .find(|state| &state.address == address)
            .map(|state| state.menu_id)
    }

    /// Mounted group `KeyedSelectableListContent` IDs in visual order.
    pub fn group_list_ids(&self) -> Vec<ComponentId> {
        self.mounted_groups.iter().map(|g| g.list_id).collect()
    }

    /// Context menu `ComponentId` bound to a group's `KeyedSelectableListContent` ID.
    pub fn list_context_menu_id(&self, list_id: ComponentId) -> Option<ComponentId> {
        self.mounted_groups
            .iter()
            .find(|g| g.list_id == list_id)
            .map(|g| g.list_menu_id)
    }

    /// Currently open context menu `ComponentId` (row-targeted, project-targeted, or group-list-level), if any.
    pub fn open_context_menu_id(&self, host: &ContentHost) -> Option<ComponentId> {
        self.row_context_menus
            .keys()
            .copied()
            .chain(self.project_menu_targets.keys().copied())
            .chain(self.mounted_groups.iter().map(|g| g.list_menu_id))
            .chain(std::iter::once(SIDEBAR_CONTEXT_MENU_ID))
            .find(|menu_id| {
                host.get(*menu_id)
                    .and_then(|node| node.component::<MenuContent>())
                    .is_some_and(MenuContent::is_open)
            })
    }

    pub fn is_project_form_open(&self) -> bool {
        self.project_form.is_some()
    }

    pub fn project_form_model(&self) -> Option<&SidebarProjectFormModel> {
        self.project_form.as_ref()
    }

    pub fn open_create_project_form(
        &mut self,
        host: &mut ContentHost,
        endpoint_id: String,
        initial_folder: String,
    ) {
        let trimmed = initial_folder.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        let default_name = std::path::Path::new(&trimmed)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(trimmed.as_str())
            .to_owned();
        self.archived_projects_open = false;
        self.sync_archived_projects_slot(host);
        self.project_form = Some(SidebarProjectFormModel {
            project_id: None,
            endpoint_id,
            name: default_name,
            folders: vec![trimmed.clone()],
            primary_folder: trimmed,
            error: None,
        });
        self.sync_project_form_slot(host);
        let _ = host.focus(Some(SIDEBAR_PROJECT_FORM_NAME_INPUT_ID), true);
    }

    pub fn open_edit_project_form(
        &mut self,
        host: &mut ContentHost,
        project_id: String,
        endpoint_id: String,
        name: String,
        folders: Vec<String>,
        primary_folder: String,
    ) {
        self.archived_projects_open = false;
        self.sync_archived_projects_slot(host);
        self.project_form = Some(SidebarProjectFormModel {
            project_id: Some(project_id),
            endpoint_id,
            name,
            folders,
            primary_folder,
            error: None,
        });
        self.sync_project_form_slot(host);
        let _ = host.focus(Some(SIDEBAR_PROJECT_FORM_NAME_INPUT_ID), true);
    }

    pub fn close_project_form(&mut self, host: &mut ContentHost) {
        self.project_form = None;
        self.project_form_folder_actions.clear();
        Self::sync_optional_slot(host, SIDEBAR_PROJECT_FORM_SLOT_ID, None);
    }

    pub fn set_project_form_error(&mut self, host: &mut ContentHost, error: Option<String>) {
        if self.project_form.is_some() {
            self.capture_project_form_name(host);
            if let Some(form) = &mut self.project_form {
                form.error = error;
            }
            self.sync_project_form_slot(host);
        }
    }

    pub fn add_folder_to_project_form(&mut self, host: &mut ContentHost, folder: String) {
        self.capture_project_form_name(host);
        let trimmed = folder.trim();
        if trimmed.is_empty() {
            return;
        }
        let canon = std::fs::canonicalize(trimmed)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| trimmed.trim_end_matches('/').to_owned());
        if let Some(form) = &mut self.project_form {
            let duplicate = form
                .folders
                .iter()
                .any(|f| f.trim_end_matches('/') == canon.trim_end_matches('/'));
            if duplicate {
                form.error = Some(
                    self.locale
                        .text("Folder is already in this project", "该文件夹已在此项目中")
                        .to_owned(),
                );
            } else {
                form.folders.push(canon);
                form.error = None;
            }
            self.sync_project_form_slot(host);
        }
    }

    fn capture_project_form_name(&mut self, host: &ContentHost) {
        if let Some(form) = &mut self.project_form
            && let Some(field) = host
                .get(SIDEBAR_PROJECT_FORM_NAME_INPUT_ID)
                .and_then(|c| c.component::<TextFieldContent>())
        {
            form.name = field.text().to_owned();
        }
    }

    fn sync_project_form_slot(&mut self, host: &mut ContentHost) {
        self.project_form_folder_actions.clear();
        let Some(form) = self.project_form.clone() else {
            Self::sync_optional_slot(host, SIDEBAR_PROJECT_FORM_SLOT_ID, None);
            return;
        };
        let m = NavigationMetrics::current();
        let is_edit = form.project_id.is_some();
        let title_str = if is_edit {
            self.locale.text("Edit project", "编辑项目")
        } else {
            self.locale.text("New project", "新建项目")
        };
        let mut name_input =
            TextFieldContent::new(self.locale.text("Project name", "项目名称"), &form.name);
        name_input.show_metadata = false;
        name_input.submit_policy = TextSubmitPolicy::Enter;
        name_input.set_placeholder(Some(
            self.locale.text("Project name", "项目名称").to_owned(),
        ));

        let mut add_folder_btn =
            Button::new(self.locale.text("+ Add folder\u{2026}", "+ 添加文件夹…"))
                .with_accessible_name(
                    self.locale
                        .text("Add folder to project", "为项目添加文件夹"),
                );
        add_folder_btn.set_variant(ButtonVariant::Secondary);

        let folders_header = Content::new(
            SIDEBAR_PROJECT_FORM_FOLDERS_HEADER_ID,
            StackContent::horizontal(
                Spacing::Tight.value(),
                vec![
                    Content::new(
                        SIDEBAR_PROJECT_FORM_FOLDERS_LABEL_ID,
                        caption_text(self.locale.text("Folders", "关联文件夹")),
                    ),
                    Content::new(SIDEBAR_PROJECT_FORM_ADD_FOLDER_BTN_ID, add_folder_btn),
                ],
            )
            .with_flexible_child(SIDEBAR_PROJECT_FORM_FOLDERS_LABEL_ID),
        );

        let can_remove = form.folders.len() > 1;
        let mut folder_rows = Vec::with_capacity(form.folders.len());
        for (idx, path) in form.folders.iter().enumerate() {
            let row_base = SIDEBAR_PROJECT_FORM_ROW_BASE + (idx as u64) * 8;
            let row_id = ComponentId(row_base);
            let label_id = ComponentId(row_base + 1);
            let primary_btn_id = ComponentId(row_base + 2);
            let remove_btn_id = ComponentId(row_base + 3);
            let is_primary = path == &form.primary_folder;
            let base_name = std::path::Path::new(path)
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(path.as_str());
            let mut row_items =
                vec![Content::new(label_id, caption_text(base_name)).with_single_line_ellipsis()];
            if is_primary {
                row_items.push(Content::new(
                    primary_btn_id,
                    caption_text(self.locale.text("Primary", "主目录")),
                ));
            } else {
                let mut set_primary = Button::new(self.locale.text("Default", "设默认"))
                    .with_accessible_name(format!(
                        "{}{base_name}",
                        self.locale.text("Set primary folder ", "设为主目录 ")
                    ));
                set_primary.set_variant(ButtonVariant::Quiet);
                row_items.push(Content::new(primary_btn_id, set_primary));
            }
            if can_remove {
                let mut remove_btn = Button::new("\u{00d7}").with_accessible_name(format!(
                    "{}{base_name}",
                    self.locale.text("Remove folder ", "移除文件夹 ")
                ));
                remove_btn.set_variant(ButtonVariant::Quiet);
                row_items.push(Content::new(remove_btn_id, remove_btn));
            }
            self.project_form_folder_actions
                .push((primary_btn_id, remove_btn_id, path.clone()));
            folder_rows.push(Content::new(
                row_id,
                StackContent::horizontal(Spacing::Tight.value(), row_items)
                    .with_flexible_child(label_id),
            ));
        }

        let mut cancel_btn = Button::new(self.locale.text("Cancel", "取消"));
        cancel_btn.set_variant(ButtonVariant::Secondary);
        let mut submit_btn = Button::new(if is_edit {
            self.locale.text("Save", "保存")
        } else {
            self.locale.text("Create", "创建")
        });
        submit_btn.set_variant(ButtonVariant::Primary);

        let mut stack_items = vec![
            Content::new(SIDEBAR_PROJECT_FORM_TITLE_ID, label_text(title_str)),
            Content::new(SIDEBAR_PROJECT_FORM_NAME_INPUT_ID, name_input),
            folders_header,
            Content::new(
                SIDEBAR_PROJECT_FORM_FOLDERS_STACK_ID,
                StackContent::vertical(Spacing::Micro.value(), folder_rows),
            ),
            Content::new(
                SIDEBAR_PROJECT_FORM_HINT_ID,
                caption_text(self.locale.text(
                    "New threads use primary folder by default.",
                    "新对话默认使用主目录，发送前可切换。",
                )),
            ),
        ];
        if let Some(err) = form.error.as_deref().filter(|s| !s.trim().is_empty()) {
            stack_items.push(Content::new(
                SIDEBAR_PROJECT_FORM_ERROR_ID,
                caption_text(err.to_owned()),
            ));
        }
        stack_items.push(Content::new(
            SIDEBAR_PROJECT_FORM_ACTIONS_ROW_ID,
            StackContent::horizontal(
                Spacing::Tight.value(),
                vec![
                    Content::new(SIDEBAR_PROJECT_FORM_CANCEL_BTN_ID, cancel_btn),
                    Content::new(SIDEBAR_PROJECT_FORM_SUBMIT_BTN_ID, submit_btn),
                ],
            ),
        ));

        let panel = card_panel(
            SIDEBAR_PROJECT_FORM_PANEL_ID,
            Content::new(
                SIDEBAR_PROJECT_FORM_STACK_ID,
                StackContent::vertical(Spacing::Snug.value(), stack_items),
            ),
            Insets::new(8.0, 8.0, 8.0, 8.0),
        );
        let slot = StackContent::vertical(0.0, vec![panel]).into_content_with_padding(
            SIDEBAR_PROJECT_FORM_SLOT_ID,
            Insets::new(0.0, m.pane_inset, m.action_gap, m.pane_inset),
        );
        Self::sync_optional_slot(host, SIDEBAR_PROJECT_FORM_SLOT_ID, Some(slot));
    }

    pub fn open_archived_projects_panel(
        &mut self,
        host: &mut ContentHost,
        projects: Vec<SidebarArchivedProjectItem>,
    ) {
        self.project_form = None;
        Self::sync_optional_slot(host, SIDEBAR_PROJECT_FORM_SLOT_ID, None);
        self.archived_projects = projects;
        self.archived_projects_open = true;
        self.sync_archived_projects_slot(host);
    }

    pub fn close_archived_projects_panel(&mut self, host: &mut ContentHost) {
        self.archived_projects_open = false;
        self.archived_project_restore_btns.clear();
        Self::sync_optional_slot(host, SIDEBAR_ARCHIVED_PROJECTS_SLOT_ID, None);
    }

    pub fn sync_archived_projects(
        &mut self,
        host: &mut ContentHost,
        projects: Vec<SidebarArchivedProjectItem>,
    ) {
        let changed = self.archived_projects != projects;
        self.archived_projects = projects;
        if self.archived_projects_open && changed {
            self.sync_archived_projects_slot(host);
        }
    }

    fn sync_archived_projects_slot(&mut self, host: &mut ContentHost) {
        self.archived_project_restore_btns.clear();
        if !self.archived_projects_open {
            Self::sync_optional_slot(host, SIDEBAR_ARCHIVED_PROJECTS_SLOT_ID, None);
            return;
        }
        let m = NavigationMetrics::current();
        let mut close_btn = Button::new("\u{00d7}").with_accessible_name(
            self.locale
                .text("Close archived projects", "关闭已归档项目"),
        );
        close_btn.set_variant(ButtonVariant::Quiet);
        let header = Content::new(
            SIDEBAR_ARCHIVED_PROJECTS_HEADER_ID,
            StackContent::horizontal(
                Spacing::Tight.value(),
                vec![
                    Content::new(
                        ComponentId(SIDEBAR_ARCHIVED_PROJECTS_HEADER_ID.0 + 100),
                        label_text(self.locale.text("Archived projects", "已归档项目")),
                    ),
                    Content::new(SIDEBAR_ARCHIVED_PROJECTS_CLOSE_BTN_ID, close_btn),
                ],
            )
            .with_flexible_child(ComponentId(SIDEBAR_ARCHIVED_PROJECTS_HEADER_ID.0 + 100)),
        );
        let mut stack_items = vec![header];
        if self.archived_projects.is_empty() {
            stack_items.push(Content::new(
                SIDEBAR_ARCHIVED_PROJECTS_EMPTY_ID,
                caption_text(self.locale.text("No archived projects", "暂无已归档项目")),
            ));
        } else {
            let mut name_groups = BTreeMap::<String, Vec<usize>>::new();
            for (idx, proj) in self.archived_projects.iter().enumerate() {
                name_groups.entry(proj.name.clone()).or_default().push(idx);
            }
            let mut display_names: Vec<String> = self
                .archived_projects
                .iter()
                .map(|p| p.name.clone())
                .collect();
            for (base_name, indices) in name_groups {
                if indices.len() <= 1 {
                    continue;
                }
                let inputs: Vec<(Option<&str>, &str)> = indices
                    .iter()
                    .map(|&i| {
                        let p = &self.archived_projects[i];
                        (Some(p.primary_folder.as_str()), p.project_id.as_str())
                    })
                    .collect();
                let mut order: Vec<usize> = (0..indices.len()).collect();
                order.sort_by(|&a, &b| {
                    let pa = &self.archived_projects[indices[a]];
                    let pb = &self.archived_projects[indices[b]];
                    pa.primary_folder
                        .cmp(&pb.primary_folder)
                        .then_with(|| pa.project_id.cmp(&pb.project_id))
                });
                let mut ranks = vec![0usize; indices.len()];
                for (pos, idx) in order.into_iter().enumerate() {
                    ranks[idx] = pos + 1;
                }
                for ((&i, rank), hint) in indices
                    .iter()
                    .zip(ranks)
                    .zip(disambiguate_same_name_hints(&base_name, &inputs))
                {
                    if !hint.is_empty() {
                        display_names[i] = if hint.starts_with('#') {
                            format!("{hint} · {base_name}")
                        } else {
                            format!("#{rank} {hint} · {base_name}")
                        };
                    }
                }
            }
            let mut rows = Vec::with_capacity(self.archived_projects.len());
            for (idx, proj) in self.archived_projects.iter().enumerate() {
                let row_base = SIDEBAR_ARCHIVED_PROJECT_ROW_BASE + (idx as u64) * 4;
                let row_id = ComponentId(row_base);
                let name_id = ComponentId(row_base + 1);
                let restore_id = ComponentId(row_base + 2);
                let display_name = &display_names[idx];
                let mut restore_btn = Button::new(self.locale.text("Restore", "恢复"))
                    .with_accessible_name(format!(
                        "{}{display_name}",
                        self.locale.text("Restore project ", "恢复项目 ")
                    ));
                if !proj.primary_folder.trim().is_empty() {
                    restore_btn.set_help(Some(proj.primary_folder.clone()));
                }
                restore_btn.set_variant(ButtonVariant::Secondary);
                self.archived_project_restore_btns
                    .push((restore_id, proj.project_id.clone()));
                rows.push(Content::new(
                    row_id,
                    StackContent::horizontal(
                        Spacing::Tight.value(),
                        vec![
                            Content::new(name_id, caption_text(display_name))
                                .with_single_line_ellipsis(),
                            Content::new(restore_id, restore_btn),
                        ],
                    )
                    .with_flexible_child(name_id),
                ));
            }
            stack_items.push(Content::new(
                SIDEBAR_ARCHIVED_PROJECTS_LIST_ID,
                StackContent::vertical(Spacing::Tight.value(), rows),
            ));
        }
        let panel = card_panel(
            SIDEBAR_ARCHIVED_PROJECTS_PANEL_ID,
            Content::new(
                SIDEBAR_ARCHIVED_PROJECTS_STACK_ID,
                StackContent::vertical(Spacing::Snug.value(), stack_items),
            ),
            Insets::new(8.0, 8.0, 8.0, 8.0),
        );
        let slot = StackContent::vertical(0.0, vec![panel]).into_content_with_padding(
            SIDEBAR_ARCHIVED_PROJECTS_SLOT_ID,
            Insets::new(0.0, m.pane_inset, m.action_gap, m.pane_inset),
        );
        Self::sync_optional_slot(host, SIDEBAR_ARCHIVED_PROJECTS_SLOT_ID, Some(slot));
    }

    fn key_for(&mut self, address: &SessionAddress) -> ListItemKey {
        if let Some(existing) = self.id_to_key.get(address) {
            return *existing;
        }
        let key = ListItemKey(self.next_key);
        self.next_key += 1;
        self.id_to_key.insert(address.clone(), key);
        self.key_to_id.insert(key, address.clone());
        key
    }

    fn leading_kind_icon_for(item: &SidebarSessionItem) -> Option<&'static str> {
        if item.kind == SidebarSessionKind::DurableFork {
            Some("tekes-fork")
        } else if item.archived {
            Some("tekes-archive")
        } else {
            None
        }
    }

    fn status_icon_for(item: &SidebarSessionItem) -> Option<&'static str> {
        match item.activity.status.as_str() {
            "waitingForInput" => Some("tekes-warning-fill"),
            "failed" | "error" => Some("tekes-error"),
            _ => None,
        }
    }

    fn row_progress_label(locale: crate::AgentLocale, item: &SidebarSessionItem) -> Option<String> {
        (item.activity.status == "running").then(|| locale.text("Running", "进行中").to_owned())
    }

    #[allow(dead_code)]
    fn build_empty_folder_hint(&self, base: u64) -> Content {
        let m = NavigationMetrics::current();
        let empty_hint_id = ComponentId(base + 9);
        let empty_hint_text_id = ComponentId(base + 15);
        let hint_text = self.locale.text("No threads yet", "暂无对话");
        StackContent::vertical(
            0.0,
            vec![Content::new(empty_hint_text_id, caption_text(hint_text))],
        )
        .into_content_with_padding(
            empty_hint_id,
            Insets::new(4.0, m.row_inset, 4.0, m.row_inset + m.child_indent),
        )
    }

    fn session_id_suffix(session_id: &str, len: usize) -> String {
        let chars: Vec<char> = session_id.chars().collect();
        if chars.len() <= len {
            session_id.to_owned()
        } else {
            chars[chars.len() - len..].iter().collect()
        }
    }

    fn disambiguator_for(
        item: &SidebarSessionItem,
        suffix_len: usize,
        include_endpoint: bool,
    ) -> String {
        let tail = Self::session_id_suffix(&item.address.session_id, suffix_len);
        if include_endpoint {
            format!("{}:{tail}", item.address.endpoint_id)
        } else {
            tail
        }
    }

    fn render_display_title(
        &self,
        item: &SidebarSessionItem,
        show_disambiguator: bool,
        suffix_len: usize,
        include_endpoint: bool,
    ) -> String {
        let base = if show_disambiguator {
            let disambig = Self::disambiguator_for(item, suffix_len, include_endpoint);
            format!("{} \u{00b7} {disambig}", item.title)
        } else {
            item.title.clone()
        };
        if item.archived {
            format!("{base}{}", self.locale.text(" (Archived)", "（已归档）"))
        } else {
            base
        }
    }

    fn build_group_display_titles(&self, items: &[SidebarSessionItem]) -> Vec<String> {
        let char_lens: Vec<usize> = items
            .iter()
            .map(|item| item.address.session_id.chars().count())
            .collect();
        let mut show_disambiguator = vec![false; items.len()];
        let mut suffix_lens = vec![6usize; items.len()];
        let mut include_endpoint = vec![false; items.len()];

        loop {
            let rendered: Vec<String> = items
                .iter()
                .enumerate()
                .map(|(idx, item)| {
                    self.render_display_title(
                        item,
                        show_disambiguator[idx],
                        suffix_lens[idx],
                        include_endpoint[idx],
                    )
                })
                .collect();

            let mut buckets: BTreeMap<String, Vec<usize>> = BTreeMap::new();
            for (idx, label) in rendered.iter().enumerate() {
                buckets.entry(label.clone()).or_default().push(idx);
            }

            if buckets.values().all(|bucket| bucket.len() <= 1) {
                return rendered;
            }

            let mut progressed = false;
            for bucket in buckets.into_values() {
                if bucket.len() <= 1 {
                    continue;
                }
                if bucket.iter().any(|&idx| !show_disambiguator[idx]) {
                    for idx in bucket {
                        if !show_disambiguator[idx] {
                            show_disambiguator[idx] = true;
                            progressed = true;
                        }
                    }
                    continue;
                }
                let distinct_endpoints = bucket
                    .iter()
                    .map(|&idx| items[idx].address.endpoint_id.as_str())
                    .collect::<BTreeSet<_>>()
                    .len()
                    > 1;
                if distinct_endpoints && bucket.iter().any(|&idx| !include_endpoint[idx]) {
                    for idx in bucket {
                        if !include_endpoint[idx] {
                            include_endpoint[idx] = true;
                            progressed = true;
                        }
                    }
                    continue;
                }
                if bucket.iter().any(|&idx| suffix_lens[idx] < char_lens[idx]) {
                    for idx in bucket {
                        if suffix_lens[idx] < char_lens[idx] {
                            suffix_lens[idx] += 1;
                            progressed = true;
                        }
                    }
                    continue;
                }
                for idx in bucket {
                    if !include_endpoint[idx] {
                        include_endpoint[idx] = true;
                        progressed = true;
                    }
                }
            }
            if !progressed {
                return rendered;
            }
        }
    }

    fn badge_for(item: &SidebarSessionItem, view_model: &SidebarViewModel) -> Option<String> {
        if !view_model.show_endpoint_badges
            || view_model.projection.group_by == SidebarGroupBy::Endpoint
        {
            return None;
        }
        let trimmed = item.endpoint_label.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(trimmed.to_owned())
    }

    fn compact_snippet(snippet: &str) -> String {
        let normalized: String = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
        let count = normalized.graphemes(true).count();
        if count > 88 {
            let truncated: String = normalized.graphemes(true).take(87).collect();
            format!("{truncated}\u{2026}")
        } else {
            normalized
        }
    }

    fn search_meta_line(locale: crate::AgentLocale, item: &SidebarSessionItem) -> String {
        let project = item
            .folder_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| locale.text("Unassigned", "未分配"));
        let endpoint = item.endpoint_label.trim();
        if endpoint.is_empty() {
            project.to_owned()
        } else {
            format!("{project} \u{00b7} {endpoint}")
        }
    }

    fn row_trailing_action(locale: crate::AgentLocale) -> ListTrailingAction {
        ListTrailingAction::new("tekes-more", locale.text("Thread actions", "对话操作"))
    }

    fn row_auxiliary_action(
        locale: crate::AgentLocale,
        item: &SidebarSessionItem,
    ) -> ListRowAction {
        if item.pinned && item.harness_pinned && !item.can_unpin {
            ListRowAction::new(
                "pin",
                "tekes-pinned",
                locale.text("Pinned by harness (read-only)", "由后端置顶（无法取消）"),
            )
            .with_always_visible(true)
            .with_disabled(true)
        } else if item.pinned {
            ListRowAction::new("pin", "tekes-pinned", locale.text("Unpin", "取消置顶"))
                .with_always_visible(true)
        } else {
            ListRowAction::new("pin", "tekes-pin", locale.text("Pin", "置顶"))
                .with_always_visible(false)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn row_content(
        key: ListItemKey,
        is_folder: bool,
        kind_icon: Option<&str>,
        status_icon: Option<&str>,
        title: String,
        endpoint_badge: Option<&str>,
        meta_line: Option<&str>,
        snippet: Option<&str>,
    ) -> Content {
        let decor_base = SIDEBAR_ROW_DECOR_BASE + key.0 * 12;
        let row_id = ComponentId(decor_base);
        let icon_id = ComponentId(decor_base + 1);
        let title_id = ComponentId(decor_base + 2);
        let badge_id = ComponentId(decor_base + 3);
        let top_row_id = ComponentId(decor_base + 4);
        let meta_id = ComponentId(decor_base + 5);
        let snippet_id = ComponentId(decor_base + 6);
        let status_icon_id = ComponentId(decor_base + 7);
        let badge_wrap_id = ComponentId(decor_base + 10);
        let sub_lines_wrap_id = ComponentId(decor_base + 11);

        let mut accessories = Vec::new();
        let kind = kind_icon.map(|name| plain_icon(icon_id, name));
        let marker = if let Some(status) = status_icon {
            accessories.extend(kind);
            Some(plain_icon(status_icon_id, status))
        } else {
            kind
        };
        if snippet.is_none()
            && let Some(badge) = endpoint_badge
        {
            const MAX_ENDPOINT_BADGE_WIDTH: f32 = 40.0;
            accessories.push(Content::new(
                badge_wrap_id,
                MaxWidthContent::new(
                    MAX_ENDPOINT_BADGE_WIDTH,
                    Content::new(badge_id, caption_text(badge)).with_single_line_ellipsis(),
                ),
            ));
        }

        let mut details = Vec::new();
        if let Some(snippet) = snippet {
            if let Some(meta) = meta_line.filter(|line| !line.trim().is_empty()) {
                details.push(Content::new(meta_id, caption_text(meta.to_owned())));
            }
            details.push(Content::new(snippet_id, caption_text(snippet.to_owned())));
        }
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        NavigationMetrics::current().list_row(
            row_id,
            top_row_id,
            sub_lines_wrap_id,
            NavigationListRow {
                level: if is_folder {
                    ListRowLevel::Child
                } else {
                    ListRowLevel::Root
                },
                title: Content::new(title_id, TextContent::new(title)).with_single_line_ellipsis(),
                marker,
                accessories,
                details,
            },
        )
    }

    fn set_search_visible(&self, host: &mut ContentHost, visible: bool) {
        let is_mounted = host.get(SIDEBAR_SEARCH_ID).is_some();
        if visible && !is_mounted {
            let m = NavigationMetrics::current();
            let mut search = SearchFieldContent::new(
                self.locale.text("Search threads", "搜索对话"),
                &self.search_query,
            )
            .with_navigation_layout(true)
            .with_dismiss_on_escape(true);
            search.set_placeholder(Some(
                self.locale
                    .text("Search threads\u{2026}", "搜索对话…")
                    .to_owned(),
            ));
            let slot = StackContent::vertical(0.0, vec![Content::new(SIDEBAR_SEARCH_ID, search)])
                .into_content_with_padding(
                    SIDEBAR_SEARCH_SLOT_ID,
                    Insets::new(0.0, m.pane_inset, m.action_gap, m.pane_inset),
                );
            Self::sync_optional_slot(host, SIDEBAR_SEARCH_SLOT_ID, Some(slot));
        } else if !visible && (is_mounted || host.get(SIDEBAR_SEARCH_SLOT_ID).is_some()) {
            Self::sync_optional_slot(host, SIDEBAR_SEARCH_SLOT_ID, None);
        }
    }

    fn poll_search_escape_dismiss(&mut self, host: &mut ContentHost, out: &mut Vec<SidebarIntent>) {
        // Check read-only first: calling `host.get_mut` unconditionally sets
        // `reveal_clock.pending = true`, which invalidates curve geometry and
        // drops subsequent PointerUp events whenever a rounded Panel (such as
        // the search status card) is mounted.
        let pending = host
            .get(SIDEBAR_SEARCH_ID)
            .and_then(|c| c.component::<SearchFieldContent>())
            .is_some_and(SearchFieldContent::escape_dismissed);
        if !pending {
            return;
        }
        let dismissed = host
            .get_mut(SIDEBAR_SEARCH_ID)
            .and_then(|c| c.component_mut::<SearchFieldContent>())
            .is_some_and(SearchFieldContent::take_escape_dismissed);
        if !dismissed {
            return;
        }
        if !self.search_query.is_empty() {
            self.search_query.clear();
            out.push(SidebarIntent::SearchChanged(String::new()));
        }
        self.search_open = false;
        self.set_search_visible(host, false);
    }

    /// Drain deferred widget-local work (context menu sync & Escape search dismissal)
    /// right before render without mutating `ContentHost` during pointer/key dispatch.
    pub fn drain_deferred_intents(
        &mut self,
        host: &mut ContentHost,
        selected_session: Option<&SessionAddress>,
    ) -> Vec<SidebarIntent> {
        let mut out = Vec::new();
        self.sync_list_context_menus(host, selected_session);
        self.sync_project_menu_reveal(host);
        self.poll_search_escape_dismiss(host, &mut out);
        out
    }

    fn set_rename_visible(&self, host: &mut ContentHost, visible: bool, initial_title: &str) {
        let is_mounted = host.get(SIDEBAR_RENAME_INPUT_ID).is_some();
        if visible && !is_mounted {
            let mut input =
                TextFieldContent::new(self.locale.text("Thread name", "对话名称"), initial_title);
            input.show_metadata = false;
            input.submit_policy = TextSubmitPolicy::Enter;
            input.set_placeholder(Some(
                self.locale
                    .text("Rename thread\u{2026}", "重命名对话…")
                    .to_owned(),
            ));
            let mut save_btn = Button::new(self.locale.text("Save", "保存"));
            save_btn.set_variant(ButtonVariant::Primary);
            let mut cancel_btn = Button::new("\u{00d7}")
                .with_accessible_name(self.locale.text("Cancel rename", "取消重命名"));
            cancel_btn.set_variant(ButtonVariant::Secondary);
            let m = NavigationMetrics::current();
            let slot = StackContent::horizontal(
                Spacing::Tight.value(),
                vec![
                    Content::new(SIDEBAR_RENAME_INPUT_ID, input),
                    Content::new(SIDEBAR_RENAME_BTN_ID, save_btn),
                    Content::new(SIDEBAR_RENAME_CANCEL_BTN_ID, cancel_btn),
                ],
            )
            .with_flexible_child(SIDEBAR_RENAME_INPUT_ID)
            .into_content_with_padding(
                SIDEBAR_RENAME_ROW_ID,
                Insets::new(m.action_gap, m.pane_inset, m.action_gap, m.pane_inset),
            );
            Self::sync_optional_slot(host, SIDEBAR_RENAME_ROW_ID, Some(slot));
            let _ = host.focus(Some(SIDEBAR_RENAME_INPUT_ID), true);
        } else if !visible && (is_mounted || host.get(SIDEBAR_RENAME_ROW_ID).is_some()) {
            Self::sync_optional_slot(host, SIDEBAR_RENAME_ROW_ID, None);
        }
    }

    fn set_archived_notice_visible(
        &self,
        host: &mut ContentHost,
        target: Option<&(SessionAddress, String)>,
    ) {
        if let Some((_, label)) = target {
            let mut restore_btn = Button::new(self.locale.text("Restore", "恢复"))
                .with_accessible_name(format!(
                    "{}{label}",
                    self.locale
                        .text("Restore archived thread ", "恢复已归档对话 ")
                ));
            restore_btn.set_variant(ButtonVariant::Primary);
            let mut dismiss_btn = Button::new("\u{00d7}")
                .with_accessible_name(self.locale.text("Dismiss archived notice", "关闭归档提示"));
            dismiss_btn.set_variant(ButtonVariant::Secondary);
            let m = NavigationMetrics::current();
            let slot = StackContent::horizontal(
                Spacing::Tight.value(),
                vec![
                    Content::new(
                        SIDEBAR_ARCHIVED_NOTICE_LABEL_ID,
                        caption_text(format!(
                            "{}{label}",
                            self.locale.text("Archived: ", "已归档：")
                        )),
                    ),
                    Content::new(SIDEBAR_ARCHIVED_RESTORE_BTN_ID, restore_btn),
                    Content::new(SIDEBAR_ARCHIVED_DISMISS_BTN_ID, dismiss_btn),
                ],
            )
            .with_flexible_child(SIDEBAR_ARCHIVED_NOTICE_LABEL_ID)
            .into_content_with_padding(
                SIDEBAR_ARCHIVED_NOTICE_ROW_ID,
                Insets::new(m.action_gap, m.pane_inset, m.action_gap, m.pane_inset),
            );
            Self::sync_optional_slot(host, SIDEBAR_ARCHIVED_NOTICE_ROW_ID, Some(slot));
        } else if host.get(SIDEBAR_ARCHIVED_NOTICE_ROW_ID).is_some() {
            Self::sync_optional_slot(host, SIDEBAR_ARCHIVED_NOTICE_ROW_ID, None);
        }
    }

    fn ordered_groups(projection: &SidebarProjection) -> Vec<&SidebarGroup> {
        projection
            .pinned
            .iter()
            .chain(projection.groups.iter())
            .chain(projection.archived.iter())
            .filter(|g| !g.items.is_empty() || matches!(g.key, SidebarGroupKey::Folder(_)))
            .collect()
    }

    fn item_allowed_to_follow(
        projection: &SidebarProjection,
        group: &SidebarGroup,
        item: &SidebarSessionItem,
    ) -> bool {
        if group.key == SidebarGroupKey::Archived || item.archived {
            projection.show_archived && !item.harness_archived
        } else {
            true
        }
    }

    fn followable_group_for<'a>(
        groups: &[&'a SidebarGroup],
        projection: &SidebarProjection,
        addr: &SessionAddress,
    ) -> Option<&'a SidebarGroup> {
        for group in groups {
            if let Some(item) = group.items.iter().find(|it| it.address == *addr) {
                return Self::item_allowed_to_follow(projection, group, item).then_some(*group);
            }
        }
        None
    }

    /// Notify that the sidebar container transitioned from hidden to visible so
    /// the currently displayed session is re-revealed once geometry is ready.
    pub fn note_reopened(&mut self) {
        self.reopened_needs_reveal = true;
    }

    /// Drain a one-shot auto-expand intent produced by Focus session changes,
    /// group-by switches, clearing search, or delayed mount of the target session.
    pub fn take_pending_auto_expand(&mut self) -> Option<SidebarIntent> {
        self.pending_auto_expand_group
            .take()
            .map(|(_, group)| SidebarIntent::SetGroupCollapsed {
                group,
                collapsed: false,
            })
    }

    /// Synchronize an external clear of the sidebar search query from the binding
    /// so `sync()` triggers `search_just_cleared` auto-expand/reveal cleanly.
    pub fn sync_external_search_query(&mut self, host: &mut ContentHost, query: &str) {
        if query.trim().is_empty() && (!self.search_query.is_empty() || self.search_open) {
            self.search_query.clear();
            self.search_open = false;
            self.set_search_visible(host, false);
        }
    }

    /// Whether a follow/reveal or one-shot auto-expand is still pending.
    pub fn has_pending_reveal(&self) -> bool {
        if self.pending_auto_expand_group.is_some() {
            return true;
        }
        let Some(addr) = self.pending_reveal_session.as_ref() else {
            return false;
        };
        if !self.search_query.trim().is_empty() {
            return false;
        }
        self.id_to_key.get(addr).is_some_and(|key| {
            self.mounted_groups
                .iter()
                .any(|g| g.item_keys.contains(key))
        })
    }

    /// Whether a follow/reveal operation is still waiting on layout or expand.
    pub fn needs_reveal_wake(&self, host: &ContentHost) -> bool {
        let Some(addr) = self.pending_reveal_session.as_ref() else {
            return false;
        };
        if !self.search_query.trim().is_empty() {
            return false;
        }
        let Some(&key) = self.id_to_key.get(addr) else {
            return false;
        };
        let Some(mounted) = self
            .mounted_groups
            .iter()
            .find(|g| g.item_keys.contains(&key))
        else {
            return false;
        };
        let row_id = ComponentId(SIDEBAR_ROW_BASE + key.0);
        host.get(mounted.list_id).is_some()
            && (host
                .get(row_id)
                .is_none_or(|n| n.frame().size.height <= 0.0)
                || host
                    .get(SIDEBAR_LIST_SCROLL_ID)
                    .is_none_or(|n| n.frame().size.height <= 0.0))
    }

    /// Minimally scroll `SIDEBAR_LIST_SCROLL_ID` so the pending target session
    /// row is visible with a 4pt vertical margin. Never alters keyboard focus.
    pub fn try_reveal_selected_row(&mut self, host: &mut ContentHost) -> bool {
        let Some(addr) = self.pending_reveal_session.clone() else {
            return true;
        };
        if !self.search_query.trim().is_empty() {
            return false;
        }
        if host.pointer_capture().is_some() {
            return false;
        }
        let Some(&key) = self.id_to_key.get(&addr) else {
            return false;
        };
        let Some(_mounted) = self
            .mounted_groups
            .iter()
            .find(|g| g.item_keys.contains(&key))
        else {
            return false;
        };
        let row_id = ComponentId(SIDEBAR_ROW_BASE + key.0);
        let (Some(row_node), Some(scroll_node)) =
            (host.get(row_id), host.get(SIDEBAR_LIST_SCROLL_ID))
        else {
            return false;
        };
        let row_frame = row_node.frame();
        let scroll_frame = scroll_node.frame();
        if row_frame.size.height <= 0.0 || scroll_frame.size.height <= 0.0 {
            return false;
        }
        let margin = 4.0_f32;
        let top_limit = scroll_frame.min_y() + margin;
        let bottom_limit = scroll_frame.max_y() - margin;
        let delta_y = if row_frame.min_y() < top_limit {
            row_frame.min_y() - top_limit
        } else if row_frame.max_y() > bottom_limit {
            row_frame.max_y() - bottom_limit
        } else {
            0.0
        };
        if delta_y.abs() > 0.5
            && let Some(scroll) = host
                .get_mut(SIDEBAR_LIST_SCROLL_ID)
                .and_then(|c| c.component_mut::<ScrollContent>())
        {
            let cur = scroll.offset();
            let _ = scroll.scroll_to(cur.x, cur.y + delta_y);
        }
        self.pending_reveal_session = None;
        true
    }

    /// Snapshot selection, expansion, and target-row scroll geometry for verification.
    pub fn selection_diagnostics(&self, host: &ContentHost) -> SidebarSelectionDiagnostics {
        let mut selected_list_rows = Vec::new();
        let mut expanded_groups = Vec::new();
        for mounted in &self.mounted_groups {
            let expanded = if mounted.has_header {
                host.get(mounted.disc_id)
                    .and_then(|c| c.component::<DisclosureContent>())
                    .is_some_and(DisclosureContent::expanded)
            } else {
                true
            };
            if expanded {
                expanded_groups.push(mounted.key.clone());
            }
            if let Some(list) = host
                .get(mounted.list_id)
                .and_then(|c| c.component::<KeyedSelectableListContent>())
                && let Some(sel_key) = list.selected_key()
                && let Some(addr) = self.key_to_id.get(&sel_key)
            {
                selected_list_rows.push((mounted.key.clone(), addr.clone()));
            }
        }
        let target_row_frame = self
            .last_selected_session
            .as_ref()
            .and_then(|addr| self.id_to_key.get(addr))
            .and_then(|key| host.get(ComponentId(SIDEBAR_ROW_BASE + key.0)))
            .map(|n| {
                let f = n.frame();
                [f.min_x(), f.min_y(), f.size.width, f.size.height]
            });
        let (scroll_viewport, scroll_offset_y) = host
            .get(SIDEBAR_LIST_SCROLL_ID)
            .map(|n| {
                let f = n.frame();
                let y = n
                    .component::<ScrollContent>()
                    .map(|s| s.offset().y)
                    .unwrap_or(0.0);
                (Some([f.min_x(), f.min_y(), f.size.width, f.size.height]), y)
            })
            .unwrap_or((None, 0.0));
        let first_folder = self.mounted_groups.iter().find(|g| g.is_folder);
        let first_folder_header_frame =
            first_folder
                .and_then(|g| host.get(g.header_row_id))
                .map(|n| {
                    let f = n.frame();
                    [f.min_x(), f.min_y(), f.size.width, f.size.height]
                });
        let first_folder_plus_frame =
            first_folder
                .and_then(|g| host.get(g.create_btn_id))
                .map(|n| {
                    let f = n.frame();
                    [f.min_x(), f.min_y(), f.size.width, f.size.height]
                });
        let first_folder_title_frame = first_folder.and_then(|g| host.get(g.title_id)).map(|n| {
            let f = n.frame();
            [f.min_x(), f.min_y(), f.size.width, f.size.height]
        });
        let first_section_header_title_frame = self
            .mounted_groups
            .iter()
            .find(|g| !g.is_folder && g.has_header)
            .and_then(|g| host.get(g.title_id))
            .map(|n| {
                let f = n.frame();
                [f.min_x(), f.min_y(), f.size.width, f.size.height]
            });
        let mut hovered_title_marquee = None;
        let mut max_non_search_row_height = 0.0_f32;
        let mut row_title_frames = BTreeMap::new();
        for (key, addr) in &self.key_to_id {
            let row_id = ComponentId(SIDEBAR_ROW_BASE + key.0);
            let title_id = ComponentId(SIDEBAR_ROW_DECOR_BASE + key.0 * 12 + 2);
            let snippet_id = ComponentId(SIDEBAR_ROW_DECOR_BASE + key.0 * 12 + 6);
            let Some(row_node) = host.get(row_id) else {
                continue;
            };
            let row_h = row_node.frame().size.height;
            if host.get(snippet_id).is_none() && row_h > 0.0 {
                max_non_search_row_height = max_non_search_row_height.max(row_h);
            }
            if let Some(title_node) = host.get(title_id) {
                let tf = title_node.frame();
                if tf.size.width > 0.0 {
                    row_title_frames.insert(
                        format!("{}/{}", addr.endpoint_id, addr.session_id),
                        [tf.min_x(), tf.min_y(), tf.size.width, tf.size.height],
                    );
                }
                if let Some(snap) = title_node.single_line_marquee_snapshot()
                    && (snap.phase != tekes_ui_controls::composition::MarqueePhase::Idle
                        || snap.offset_pt > 0.0)
                {
                    hovered_title_marquee = Some(SidebarMarqueeDiagnostic {
                        title_frame: [tf.min_x(), tf.min_y(), tf.size.width, tf.size.height],
                        row_height: row_h,
                        offset_pt: snap.offset_pt,
                        travel_pt: snap.travel_pt,
                        truncated: snap.truncated,
                        phase: snap.phase.as_str().to_owned(),
                    });
                }
            }
        }
        SidebarSelectionDiagnostics {
            selected_session: self.last_selected_session.clone(),
            selected_list_rows,
            expanded_groups,
            target_row_frame,
            scroll_viewport,
            scroll_offset_y,
            first_folder_header_frame,
            first_folder_plus_frame,
            first_folder_title_frame,
            first_section_header_title_frame,
            row_title_frames,
            hovered_title_marquee,
            max_non_search_row_height,
        }
    }

    fn default_group_archived(group: &SidebarGroup) -> bool {
        group.key == SidebarGroupKey::Archived
            || (!group.items.is_empty() && group.items.iter().all(|item| item.archived))
    }

    fn default_mounted_group_archived(&self, mounted: &MountedGroup) -> bool {
        mounted.key == SidebarGroupKey::Archived
            || (!mounted.item_keys.is_empty()
                && mounted.item_keys.iter().all(|key| {
                    self.key_to_id
                        .get(key)
                        .and_then(|addr| self.item_meta.get(addr))
                        .is_some_and(|meta| meta.archived)
                }))
    }

    fn resolve_list_context_target(
        &self,
        host: &ContentHost,
        mounted: &MountedGroup,
        selected_session: Option<&SessionAddress>,
    ) -> Option<SessionAddress> {
        host.get(mounted.list_id)
            .and_then(|c| c.component::<KeyedSelectableListContent>())
            .and_then(|list| list.focused_key().or_else(|| list.selected_key()))
            .filter(|key| mounted.item_keys.contains(key))
            .and_then(|key| self.key_to_id.get(&key))
            .filter(|addr| self.item_meta.contains_key(*addr))
            .cloned()
            .or_else(|| {
                selected_session
                    .filter(|addr| {
                        self.item_meta.contains_key(*addr)
                            && self
                                .id_to_key
                                .get(*addr)
                                .is_some_and(|key| mounted.item_keys.contains(key))
                    })
                    .cloned()
            })
    }

    fn retire_list_context_menu(
        host: &mut ContentHost,
        list_id: ComponentId,
        list_menu_id: ComponentId,
    ) {
        if host.bind_context_menu(list_id, list_menu_id).is_err()
            && let Some(menu) = host
                .get_mut(list_menu_id)
                .and_then(|c| c.component_mut::<MenuContent>())
        {
            menu.close();
        }
    }

    fn list_menu_open_identity(host: &ContentHost, list_menu_id: ComponentId) -> Option<usize> {
        let menu = host.get(list_menu_id)?.component::<MenuContent>()?;
        if !menu.is_open() {
            return None;
        }
        menu.semantic_parts()
            .into_iter()
            .find(|part| part.semantics.role == ContentRole::Menu)
            .map(|part| part.index)
    }

    fn observe_open_list_menus(
        &mut self,
        host: &ContentHost,
        selected_session: Option<&SessionAddress>,
    ) {
        let mounted = self.mounted_groups.clone();
        self.open_list_menus
            .retain(|menu_id, _| mounted.iter().any(|g| &g.list_menu_id == menu_id));

        for group in &mounted {
            let is_open = host
                .get(group.list_menu_id)
                .and_then(|c| c.component::<MenuContent>())
                .is_some_and(MenuContent::is_open);
            if !is_open {
                self.open_list_menus.remove(&group.list_menu_id);
                continue;
            }
            let current_open_id = Self::list_menu_open_identity(host, group.list_menu_id);
            match self.open_list_menus.get_mut(&group.list_menu_id) {
                Some(open) if open.open_id.is_some() && open.open_id == current_open_id => {}
                Some(open) if open.open_id.is_none() => {
                    if current_open_id.is_some() {
                        open.open_id = current_open_id;
                    }
                }
                _ => {
                    if let Some(target) = self
                        .resolve_list_context_target(host, group, selected_session)
                        .or_else(|| self.last_fallback_menu_targets.get(&group.list_id).cloned())
                        && let Some(meta) = self.item_meta.get(&target)
                    {
                        self.open_list_menus.insert(
                            group.list_menu_id,
                            OpenListMenu {
                                open_id: current_open_id,
                                list_id: group.list_id,
                                target,
                                state: meta.menu_state(),
                            },
                        );
                    } else {
                        self.open_list_menus.remove(&group.list_menu_id);
                    }
                }
            }
        }
    }

    /// Reconcile every mounted group's list-level context menu entries and open target with the live focused row.
    pub fn sync_list_context_menus(
        &mut self,
        host: &mut ContentHost,
        selected_session: Option<&SessionAddress>,
    ) {
        let mounted = self.mounted_groups.clone();
        self.open_list_menus
            .retain(|menu_id, _| mounted.iter().any(|g| &g.list_menu_id == menu_id));

        for group in &mounted {
            let live_target = self.resolve_list_context_target(host, group, selected_session);
            let resolved_target = live_target
                .clone()
                .or_else(|| self.last_fallback_menu_targets.get(&group.list_id).cloned());
            let desired_state = live_target
                .as_ref()
                .and_then(|addr| self.item_meta.get(addr))
                .map_or_else(
                    || SessionMenuState {
                        pinned: false,
                        harness_pinned: false,
                        can_unpin: true,
                        archived: self.default_mounted_group_archived(group),
                        application_archived: false,
                        harness_archived: false,
                        can_unarchive: false,
                    },
                    ItemMeta::menu_state,
                );
            let is_open = host
                .get(group.list_menu_id)
                .and_then(|c| c.component::<MenuContent>())
                .is_some_and(MenuContent::is_open);

            if !is_open {
                self.open_list_menus.remove(&group.list_menu_id);
                if let Some(target) = live_target {
                    self.last_fallback_menu_targets
                        .insert(group.list_id, target);
                }
                if self.last_list_menu_state.get(&group.list_menu_id).copied()
                    != Some(desired_state)
                    && let Some(menu) = host
                        .get_mut(group.list_menu_id)
                        .and_then(|c| c.component_mut::<MenuContent>())
                    && menu
                        .set_entries(Self::session_menu_entries(self.locale, desired_state))
                        .is_ok()
                {
                    Self::apply_session_menu_icons(menu, desired_state);
                    self.last_list_menu_state
                        .insert(group.list_menu_id, desired_state);
                }
                continue;
            }

            let current_open_id = Self::list_menu_open_identity(host, group.list_menu_id);
            match self.open_list_menus.get_mut(&group.list_menu_id) {
                Some(open) if open.open_id.is_some() && open.open_id == current_open_id => {
                    continue;
                }
                Some(open) if open.open_id.is_none() => {
                    if current_open_id.is_some() {
                        open.open_id = current_open_id;
                    }
                    continue;
                }
                _ => {}
            }

            // Freshly opened list menu: reconcile stale entries before keeping the menu open.
            let Some(target) = resolved_target else {
                Self::retire_list_context_menu(host, group.list_id, group.list_menu_id);
                self.open_list_menus.remove(&group.list_menu_id);
                continue;
            };
            let Some(meta) = self.item_meta.get(&target).cloned() else {
                Self::retire_list_context_menu(host, group.list_id, group.list_menu_id);
                self.open_list_menus.remove(&group.list_menu_id);
                continue;
            };
            let target_state = meta.menu_state();

            if self.last_list_menu_state.get(&group.list_menu_id).copied() != Some(target_state) {
                let updated = host
                    .get_mut(group.list_menu_id)
                    .and_then(|c| c.component_mut::<MenuContent>())
                    .is_some_and(|menu| {
                        let ok = menu
                            .set_entries(Self::session_menu_entries(self.locale, target_state))
                            .is_ok();
                        if ok {
                            Self::apply_session_menu_icons(menu, target_state);
                        }
                        ok
                    });
                if updated {
                    self.last_list_menu_state
                        .insert(group.list_menu_id, target_state);
                }
                if let Ok(binding) = host.bind_context_menu(group.list_id, group.list_menu_id) {
                    let _ = host.request_context_menu(binding, ContentActionSource::Keyboard);
                }
                let reopened_open_id = Self::list_menu_open_identity(host, group.list_menu_id);
                let still_open = host
                    .get(group.list_menu_id)
                    .and_then(|c| c.component::<MenuContent>())
                    .is_some_and(MenuContent::is_open);
                if still_open {
                    self.open_list_menus.insert(
                        group.list_menu_id,
                        OpenListMenu {
                            open_id: reopened_open_id,
                            list_id: group.list_id,
                            target,
                            state: target_state,
                        },
                    );
                } else {
                    self.open_list_menus.remove(&group.list_menu_id);
                }
            } else {
                self.open_list_menus.insert(
                    group.list_menu_id,
                    OpenListMenu {
                        open_id: current_open_id,
                        list_id: group.list_id,
                        target,
                        state: target_state,
                    },
                );
            }
        }
    }

    pub fn sync_search_status(
        &mut self,
        host: &mut ContentHost,
        status: Option<&SidebarSearchStatusModel>,
    ) {
        if let Some(s) = status
            && !s.query.is_empty()
            && self.search_query != s.query
        {
            self.search_query = s.query.clone();
            self.search_open = true;
            self.set_search_visible(host, true);
            let needs_apply = host
                .get(SIDEBAR_SEARCH_ID)
                .and_then(|c| c.component::<SearchFieldContent>())
                .is_some_and(|field| field.query() != self.search_query);
            if needs_apply
                && let Some(field) = host
                    .get_mut(SIDEBAR_SEARCH_ID)
                    .and_then(|c| c.component_mut::<SearchFieldContent>())
            {
                let baseline = field.input().external_baseline();
                self.search_synced_rev = self.search_synced_rev.saturating_add(1).max(1);
                let _ = field.apply_query(
                    &baseline,
                    &DraftRevision {
                        identity: "sidebar-search".to_owned(),
                        version: self.search_synced_rev,
                        payload: self.search_query.clone(),
                    },
                    ExternalSelection::Preserve,
                    ExternalUndo::Transaction,
                );
            }
        }

        let (summary_text, retry_targets, sig) = if let Some(s) = status {
            let mut parts: Vec<String> = Vec::new();
            let mut sig_parts: Vec<String> = Vec::new();
            let retry_targets: Vec<(String, SidebarSearchKey)> = s
                .retryable_failures
                .iter()
                .map(|t| (t.endpoint_id.clone(), t.key.clone()))
                .collect();

            if s.searching {
                parts.push(
                    self.locale
                        .text("Searching conversations\u{2026}", "正在搜索对话…")
                        .to_owned(),
                );
            }
            if !s.retryable_failures.is_empty() {
                let fail_msgs: Vec<String> = s
                    .retryable_failures
                    .iter()
                    .map(|f| {
                        format!(
                            "{}{}{}",
                            f.endpoint_label,
                            self.locale.text(" search failed: ", " 搜索失败："),
                            f.message
                        )
                    })
                    .collect();
                parts.push(fail_msgs.join("; "));
            }
            if !s.local_only_endpoints.is_empty() {
                let locals = s.local_only_endpoints.join(", ");
                if s.body_search_endpoints.is_empty() {
                    parts.push(format!(
                        "{}{locals}",
                        self.locale.text(
                            "Local filter only (titles & folders): ",
                            "仅筛选本地标题和文件夹："
                        )
                    ));
                } else {
                    parts.push(format!(
                        "{}{locals}",
                        self.locale.text(
                            "Local filter (titles & folders): ",
                            "筛选本地标题和文件夹："
                        )
                    ));
                }
            }
            if s.has_more_remote {
                parts.push(
                    self.locale
                        .text(
                            "More matches are available. Refine your search.",
                            "还有更多结果，请缩小搜索范围。",
                        )
                        .to_owned(),
                );
            }

            let text = parts.join(" \u{00b7} ");
            sig_parts.push(s.searching.to_string());
            sig_parts.push(s.has_more_remote.to_string());
            for t in &s.retryable_failures {
                sig_parts.push(format!(
                    "{}:{}:{}:{}",
                    t.endpoint_id, t.key.generation, t.key.connection_epoch, t.message
                ));
            }
            sig_parts.push(s.local_only_endpoints.join(","));
            sig_parts.push(s.body_search_endpoints.join(","));
            let sig = if text.is_empty() && retry_targets.is_empty() {
                String::new()
            } else {
                format!("{text}|{}", sig_parts.join("|"))
            };
            (text, retry_targets, sig)
        } else {
            (String::new(), Vec::new(), String::new())
        };

        self.search_retry_targets = retry_targets;
        if self.last_search_status_sig.as_deref() == Some(sig.as_str()) {
            return;
        }
        self.last_search_status_sig = Some(sig);

        let slot = if summary_text.is_empty() && self.search_retry_targets.is_empty() {
            None
        } else {
            let mut items = Vec::new();
            if !summary_text.is_empty() {
                items.push(Content::new(
                    SIDEBAR_SEARCH_STATUS_TEXT_ID,
                    caption_text(summary_text),
                ));
            }
            if !self.search_retry_targets.is_empty() {
                let mut retry_btn = Button::new(self.locale.text("Retry search", "重新搜索"))
                    .with_accessible_name(self.locale.text("Retry sidebar search", "重试侧栏搜索"));
                retry_btn.set_variant(ButtonVariant::Secondary);
                items.push(Content::new(SIDEBAR_SEARCH_RETRY_BTN_ID, retry_btn));
            }
            let m = NavigationMetrics::current();
            let panel = card_panel(
                SIDEBAR_SEARCH_STATUS_PANEL_ID,
                Content::new(
                    SIDEBAR_SEARCH_STATUS_STACK_ID,
                    StackContent::vertical(Spacing::Tight.value(), items),
                ),
                Insets::new(6.0, 8.0, 6.0, 8.0),
            );
            Some(
                StackContent::vertical(0.0, vec![panel]).into_content_with_padding(
                    SIDEBAR_SEARCH_STATUS_SLOT_ID,
                    Insets::new(0.0, m.pane_inset, m.action_gap, m.pane_inset),
                ),
            )
        };
        Self::sync_optional_slot(host, SIDEBAR_SEARCH_STATUS_SLOT_ID, slot);
    }

    fn sync_pagination(&mut self, host: &mut ContentHost, projection: &SidebarProjection) {
        let sig = if projection.has_more_items {
            let remaining = projection
                .total_active_count
                .saturating_sub(projection.visible_active_count);
            format!("more:{remaining}")
        } else {
            String::new()
        };
        if self.last_pagination_sig.as_deref() == Some(sig.as_str()) {
            return;
        }
        self.last_pagination_sig = Some(sig);

        let slot = if projection.has_more_items {
            let remaining = projection
                .total_active_count
                .saturating_sub(projection.visible_active_count);
            let label = match self.locale {
                crate::AgentLocale::ZhHans => format!("显示更多（还有 {remaining} 条）"),
                crate::AgentLocale::En => format!("Show more ({remaining} more)"),
            };
            let m = NavigationMetrics::current();
            let mut btn = Button::new(label)
                .with_accessible_name(self.locale.text("Show more threads", "显示更多对话"));
            btn.set_variant(ButtonVariant::Secondary);
            btn.set_fill_width(true);
            Some(
                StackContent::vertical(0.0, vec![Content::new(SIDEBAR_LOAD_MORE_BTN_ID, btn)])
                    .into_content_with_padding(
                        SIDEBAR_PAGINATION_SLOT_ID,
                        Insets::new(m.action_gap, m.pane_inset, m.action_gap, m.pane_inset),
                    ),
            )
        } else {
            None
        };
        Self::sync_optional_slot(host, SIDEBAR_PAGINATION_SLOT_ID, slot);
    }

    pub fn sync_connection_status(
        &mut self,
        host: &mut ContentHost,
        status: Option<&SidebarConnectionStatus>,
    ) {
        let sig = status
            .map(|s| format!("{}:{}:{}", s.endpoint_id, s.message, s.can_reconnect))
            .unwrap_or_default();
        if self.last_connection_sig.as_deref() == Some(sig.as_str()) {
            return;
        }
        self.last_connection_sig = Some(sig);
        self.connection_endpoint_id = status.map(|s| s.endpoint_id.clone());

        let slot = if let Some(s) = status {
            let msg = if s.endpoint_id == "unconfigured"
                || s.message.trim().eq_ignore_ascii_case("unconfigured")
            {
                self.locale
                    .text("No agent configured", "尚未配置智能体")
                    .to_owned()
            } else {
                s.message.clone()
            };
            let m = NavigationMetrics::current();
            let header = Content::new(
                SIDEBAR_CONNECTION_HEADER_ID,
                StackContent::horizontal(
                    Spacing::Snug.value(),
                    vec![
                        plain_icon(SIDEBAR_CONNECTION_ICON_ID, "tekes-warning-fill"),
                        Content::new(SIDEBAR_CONNECTION_TEXT_ID, caption_text(msg)),
                    ],
                )
                .with_flexible_child(SIDEBAR_CONNECTION_TEXT_ID),
            );
            let mut items = vec![header];
            if s.can_reconnect {
                let mut retry_btn = Button::new(self.locale.text("Retry connection", "重新连接"));
                retry_btn.set_variant(ButtonVariant::Secondary);
                retry_btn.set_fill_width(true);
                items.push(Content::new(SIDEBAR_RETRY_BTN_ID, retry_btn));
            }
            let panel = card_panel(
                SIDEBAR_CONNECTION_PANEL_ID,
                Content::new(
                    SIDEBAR_CONNECTION_STACK_ID,
                    StackContent::vertical(Spacing::Snug.value(), items),
                ),
                Insets::new(8.0, 8.0, 8.0, 8.0),
            );
            Some(
                StackContent::vertical(0.0, vec![panel]).into_content_with_padding(
                    SIDEBAR_CONNECTION_SLOT_ID,
                    Insets::new(m.action_gap, m.pane_inset, m.action_gap, m.pane_inset),
                ),
            )
        } else {
            None
        };
        Self::sync_optional_slot(host, SIDEBAR_CONNECTION_SLOT_ID, slot);
    }

    pub fn sync(
        &mut self,
        host: &mut ContentHost,
        view_model: &SidebarViewModel,
        width_mode: ResponsiveWidthMode,
    ) {
        self.last_mode = width_mode;
        self.sync_brand_header(host);

        let previous_selected = self.last_selected_session.clone();
        self.observe_open_list_menus(host, previous_selected.as_ref());

        let show_search = self.search_open || !self.search_query.is_empty();
        self.set_search_visible(host, show_search);

        let menu_state = (
            view_model.projection.group_by,
            view_model.projection.sort,
            view_model.projection.show_archived,
        );
        self.last_menu_state = Some(menu_state);

        let groups = Self::ordered_groups(&view_model.projection);
        let empty_msg = if self.search_query.trim().is_empty() {
            self.locale.text("No threads yet", "暂无对话")
        } else {
            self.locale.text("No matching threads", "无匹配的对话")
        };

        self.item_meta.clear();
        self.visible_expanded_items.clear();
        let mut group_display_titles: Vec<Vec<String>> = Vec::with_capacity(groups.len());
        for group in &groups {
            let titles = self.build_group_display_titles(&group.items);
            for (item, display_title) in group.items.iter().zip(titles.iter()) {
                self.item_meta.insert(
                    item.address.clone(),
                    ItemMeta {
                        title: item.title.clone(),
                        display_title: display_title.clone(),
                        pinned: item.pinned,
                        harness_pinned: item.harness_pinned,
                        can_unpin: item.can_unpin,
                        archived: item.archived,
                        application_archived: item.application_archived,
                        harness_archived: item.harness_archived,
                        can_unarchive: item.can_unarchive,
                    },
                );
                if !group.collapsed {
                    self.visible_expanded_items.insert(item.address.clone());
                }
            }
            group_display_titles.push(titles);
        }

        let has_pinned = view_model.projection.pinned.is_some();
        let group_keys: Vec<SidebarGroupKey> = groups.iter().map(|g| g.key.clone()).collect();
        let structure_sig = (view_model.projection.group_by, has_pinned, group_keys);
        let structure_changed = if groups.is_empty() {
            self.last_empty_msg != Some(empty_msg) || self.last_structure_sig.is_some()
        } else {
            self.last_structure_sig.as_ref() != Some(&structure_sig)
        };

        let mut list_replaced_any = false;
        if structure_changed {
            // Clean up any open menus & dynamic row/list context menus before replacing groups.
            self.open_list_menus.clear();
            let old_menus: Vec<ComponentId> = self
                .row_context_menus
                .keys()
                .copied()
                .chain(self.project_menu_targets.keys().copied())
                .chain(
                    self.mounted_groups
                        .iter()
                        .filter(|g| g.list_menu_id != SIDEBAR_CONTEXT_MENU_ID)
                        .map(|g| g.list_menu_id),
                )
                .collect();
            self.row_context_menus.clear();
            self.project_menu_targets.clear();
            self.last_list_menu_state.clear();
            self.last_row_sigs.clear();
            self.last_list_sigs.clear();
            for menu_id in old_menus {
                let _ = host.remove(menu_id);
            }

            if groups.is_empty() {
                let m = NavigationMetrics::current();
                replace_stack_children(
                    host,
                    SIDEBAR_GROUPS_STACK_ID,
                    vec![
                        StackContent::vertical(
                            0.0,
                            vec![Content::new(
                                SIDEBAR_EMPTY_STATE_ID,
                                secondary_text(empty_msg),
                            )],
                        )
                        .into_content_with_padding(
                            SIDEBAR_EMPTY_WRAP_ID,
                            Insets::new(4.0, m.row_inset, 4.0, m.row_inset),
                        ),
                    ],
                );
                self.mounted_groups.clear();
                self.last_structure_sig = None;
                self.last_empty_msg = Some(empty_msg);
            } else {
                let m = NavigationMetrics::current();
                let mut children = Vec::with_capacity(groups.len());
                let mut mounted = Vec::with_capacity(groups.len());
                for (idx, (group, titles)) in
                    groups.iter().zip(group_display_titles.iter()).enumerate()
                {
                    let group_label = self.locale.group_label(group);
                    let is_folder = matches!(group.key, SidebarGroupKey::Folder(_));
                    let base = SIDEBAR_GROUP_DISC_BASE + (idx as u64) * 16;
                    let disc_id = ComponentId(base);
                    let trigger_id = ComponentId(base + 1);
                    let header_id = ComponentId(base + 2);
                    let title_id = ComponentId(base + 3);
                    let folder_icon_id = ComponentId(base + 4);
                    let list_id = ComponentId(base + 5);
                    let list_menu_id = if idx == 0 {
                        SIDEBAR_CONTEXT_MENU_ID
                    } else {
                        ComponentId(base + 6)
                    };
                    let group_stack_id = ComponentId(base + 7);
                    let disc_empty_body_id = ComponentId(base + 8);
                    let empty_hint_id = ComponentId(base + 9);
                    let create_btn_id = ComponentId(base + 10);
                    let create_icon_id = ComponentId(base + 11);
                    let header_row_id = ComponentId(base + 12);
                    let count_id = ComponentId(base + 13);
                    let more_btn_id = ComponentId(base + 14);
                    let more_icon_id = ComponentId(base + 15);
                    let project_menu_id =
                        ComponentId(SIDEBAR_PROJECT_CONTEXT_MENU_BASE + idx as u64);

                    let default_state = SessionMenuState {
                        pinned: false,
                        harness_pinned: false,
                        can_unpin: true,
                        archived: Self::default_group_archived(group),
                        application_archived: false,
                        harness_archived: false,
                        can_unarchive: false,
                    };
                    if list_menu_id != SIDEBAR_CONTEXT_MENU_ID
                        && let Ok(menu) =
                            Self::build_session_context_menu(self.locale, default_state)
                        && host
                            .insert(SIDEBAR_CONTEXT_MENUS_ID, Content::new(list_menu_id, menu))
                            .is_ok()
                    {
                        self.last_list_menu_state
                            .insert(list_menu_id, default_state);
                    }
                    if is_folder
                        && group.workspace_path.is_some()
                        && let Ok(proj_menu) = Self::build_project_context_menu(self.locale)
                    {
                        let _ = host.insert(
                            SIDEBAR_CONTEXT_MENUS_ID,
                            Content::new(project_menu_id, proj_menu),
                        );
                    }

                    let count_label = if group.collapsed && !group.items.is_empty() {
                        group.items.len().to_string()
                    } else {
                        String::new()
                    };
                    let flat_no_header = group.key == SidebarGroupKey::All && !has_pinned;
                    let disc_content = if flat_no_header {
                        None
                    } else if is_folder {
                        let folder_glyph = if group.collapsed {
                            "tekes-folder"
                        } else {
                            "tekes-folder-open"
                        };
                        let header = StackContent::horizontal(
                            m.icon_gap,
                            vec![
                                m.leading_icon(plain_icon(folder_icon_id, folder_glyph)),
                                Content::new(title_id, label_text(group_label))
                                    .with_single_line_ellipsis(),
                                Content::new(count_id, caption_text(count_label)),
                            ],
                        )
                        .with_flexible_child(title_id)
                        .into_content_with_distribution(header_id, MainAxisDistribution::Start);
                        let disc = DisclosureContent::new(
                            trigger_id,
                            header,
                            Content::new(
                                disc_empty_body_id,
                                StackContent::vertical(0.0, Vec::new()),
                            ),
                            !group.collapsed,
                        )
                        .with_navigation_group_header_layout()
                        .with_preserve_activation_focus(true);
                        if group.workspace_path.is_some() {
                            let more_label = match self.locale {
                                crate::AgentLocale::ZhHans => format!("{group_label} 操作"),
                                crate::AgentLocale::En => format!("{group_label} actions"),
                            };
                            let more_btn = Self::nav_trailing_icon_button(
                                more_icon_id,
                                "tekes-more",
                                &more_label,
                                m.row_height,
                            );
                            let create_btn = Self::nav_trailing_icon_button(
                                create_icon_id,
                                "tekes-new",
                                &self.locale.new_thread_in(group_label),
                                m.row_height,
                            );
                            Some(Content::new(
                                header_row_id,
                                HoverRevealContent::horizontal_with_trailing(
                                    Content::new(disc_id, disc),
                                    Content::new(more_btn_id, more_btn),
                                    Content::new(create_btn_id, create_btn),
                                ),
                            ))
                        } else {
                            Some(Content::new(disc_id, disc))
                        }
                    } else {
                        let header = StackContent::horizontal(
                            Spacing::Snug.value(),
                            vec![
                                Content::new(title_id, caption_text(group_label))
                                    .with_single_line_ellipsis(),
                                Content::new(count_id, caption_text(count_label)),
                            ],
                        )
                        .with_flexible_child(title_id)
                        .into_content_with_distribution(header_id, MainAxisDistribution::Start);
                        let disc = DisclosureContent::new(
                            trigger_id,
                            header,
                            Content::new(
                                disc_empty_body_id,
                                StackContent::vertical(0.0, Vec::new()),
                            ),
                            !group.collapsed,
                        )
                        .with_navigation_section_header_layout()
                        .with_preserve_activation_focus(true);
                        Some(Content::new(disc_id, disc))
                    };

                    let mut list_sig = String::new();
                    let mut item_keys = Vec::with_capacity(group.items.len());
                    let mut list_items = Vec::with_capacity(group.items.len());
                    let mut display_rows = Vec::with_capacity(group.items.len());
                    let mut aux_actions = BTreeMap::new();
                    let mut progress_labels = BTreeMap::new();
                    for (item, title) in group.items.iter().zip(titles.iter()) {
                        let key = self.key_for(&item.address);
                        let kind_icon = Self::leading_kind_icon_for(item);
                        let status_icon = Self::status_icon_for(item);
                        let progress_label = Self::row_progress_label(self.locale, item);
                        let title = title.clone();
                        let badge = Self::badge_for(item, view_model);
                        let snippet = item.search_snippet.as_deref().map(Self::compact_snippet);
                        let meta_line = snippet
                            .as_ref()
                            .map(|_| Self::search_meta_line(self.locale, item));
                        let row_sig = format!(
                            "{}:{is_folder}:{}:{}:{}:{}:{}:{}:{title}:{}:{}:{}",
                            key.0,
                            item.pinned,
                            item.harness_pinned,
                            item.can_unpin,
                            kind_icon.unwrap_or(""),
                            status_icon.unwrap_or(""),
                            progress_label.as_deref().unwrap_or(""),
                            badge.as_deref().unwrap_or(""),
                            meta_line.as_deref().unwrap_or(""),
                            snippet.as_deref().unwrap_or(""),
                        );
                        list_sig.push_str(&row_sig);
                        list_sig.push('|');
                        if !group.collapsed {
                            self.last_row_sigs.insert(key, row_sig);
                        }
                        item_keys.push(key);
                        aux_actions.insert(key, Self::row_auxiliary_action(self.locale, item));
                        if let Some(label) = progress_label {
                            progress_labels.insert(key, label);
                        }
                        list_items.push(KeyedListItem {
                            key,
                            name: title.clone(),
                        });
                        display_rows.push(ListRowDisplay {
                            key,
                            row_id: ComponentId(SIDEBAR_ROW_BASE + key.0),
                            display: ListDisplayUpdate::Replace(Self::row_content(
                                key,
                                is_folder,
                                kind_icon,
                                status_icon,
                                title,
                                badge.as_deref(),
                                meta_line.as_deref(),
                                snippet.as_deref(),
                            )),
                        });
                    }

                    let mut group_children = Vec::with_capacity(2);
                    if let Some(header_node) = disc_content {
                        group_children.push(header_node);
                    }
                    if !group.collapsed && !group.items.is_empty() {
                        let snap = KeyedListSnapshot {
                            dataset: ListDatasetKey((idx as u64) + 1),
                            items: list_items,
                            display_items: item_keys.clone(),
                        };
                        if let Ok(mut list) = SelectableListContent::keyed(
                            group_label,
                            &snap,
                            &mut display_rows,
                            Self::budget(),
                        ) {
                            list.set_navigation_layout(true);
                            list.set_navigation_selection_fill_only(true);
                            list.set_trailing_context_action(Some(Self::row_trailing_action(
                                self.locale,
                            )));
                            list.set_row_auxiliary_actions(aux_actions);
                            list.set_row_progress(progress_labels);
                            group_children.push(Content::new(list_id, list));
                            self.last_list_sigs.insert(list_id, list_sig);
                        }
                    }
                    children.push(Content::new(
                        group_stack_id,
                        StackContent::vertical(m.row_gap, group_children),
                    ));
                    // Subtle hairline between Pinned and the first Folder group only (Page 9 ② / A).
                    if view_model.projection.group_by == SidebarGroupBy::Folder
                        && group.key == SidebarGroupKey::Pinned
                        && groups
                            .get(idx + 1)
                            .is_some_and(|next| matches!(next.key, SidebarGroupKey::Folder(_)))
                    {
                        children.push(
                            StackContent::vertical(
                                0.0,
                                vec![Content::new(
                                    SIDEBAR_PINNED_DIVIDER_ID,
                                    SeparatorContent::default(),
                                )],
                            )
                            .into_content_with_padding(
                                SIDEBAR_PINNED_DIVIDER_WRAP_ID,
                                Insets::new(0.0, m.row_inset, 0.0, m.row_inset),
                            ),
                        );
                    }
                    mounted.push(MountedGroup {
                        key: group.key.clone(),
                        label: group_label.to_owned(),
                        workspace_path: group.workspace_path.clone(),
                        workspace_id: group.workspace_id.clone(),
                        project_id: group.project_id.clone(),
                        folders: group.folders.clone(),
                        group_stack_id,
                        disc_id,
                        trigger_id,
                        title_id,
                        count_id,
                        folder_icon_id,
                        is_folder,
                        has_header: !flat_no_header,
                        header_row_id,
                        more_btn_id,
                        project_menu_id,
                        project_menu_bound_mount: None,
                        create_btn_id,
                        empty_hint_base: base,
                        list_id,
                        empty_hint_id,
                        list_menu_id,
                        list_menu_bound_mount: None,
                        item_keys,
                    });
                }
                replace_stack_children(host, SIDEBAR_GROUPS_STACK_ID, children);
                self.mounted_groups = mounted;
                self.last_structure_sig = Some(structure_sig);
                self.last_empty_msg = None;
                list_replaced_any = true;
            }
        } else if !groups.is_empty() {
            // Pre-compute target keys per group and evict any key moving to another group
            // BEFORE replacing target lists, preventing DuplicateId regardless of group order
            // (e.g. pinning from Folder[1] into Pinned[0] or bidirectional swaps).
            let mut key_targets: BTreeMap<ListItemKey, usize> = BTreeMap::new();
            for (idx, group) in groups.iter().enumerate() {
                for item in &group.items {
                    if let Some(&key) = self.id_to_key.get(&item.address) {
                        key_targets.insert(key, idx);
                    }
                }
            }
            let mut mounted_groups = std::mem::take(&mut self.mounted_groups);
            for (idx, (mounted, group)) in mounted_groups.iter_mut().zip(groups.iter()).enumerate()
            {
                if mounted.item_keys.is_empty() || host.get(mounted.list_id).is_none() {
                    continue;
                }
                let moving_out = mounted.item_keys.iter().any(|k| {
                    key_targets
                        .get(k)
                        .is_some_and(|&target_idx| target_idx != idx)
                });
                if !moving_out {
                    continue;
                }
                let remaining: Vec<ListItemKey> = mounted
                    .item_keys
                    .iter()
                    .copied()
                    .filter(|k| {
                        key_targets
                            .get(k)
                            .is_none_or(|&target_idx| target_idx == idx)
                    })
                    .collect();
                if remaining.is_empty() || group.collapsed {
                    let _ = host.remove(mounted.list_id);
                    mounted.list_menu_bound_mount = None;
                    mounted.item_keys.clear();
                    self.last_list_sigs.remove(&mounted.list_id);
                } else {
                    let items: Vec<KeyedListItem> = remaining
                        .iter()
                        .map(|&key| {
                            let name = self
                                .key_to_id
                                .get(&key)
                                .and_then(|addr| self.item_meta.get(addr))
                                .map(|meta| meta.display_title.clone())
                                .unwrap_or_default();
                            KeyedListItem { key, name }
                        })
                        .collect();
                    let mut keep_rows: Vec<ListRowDisplay> = remaining
                        .iter()
                        .map(|&key| ListRowDisplay {
                            key,
                            row_id: ComponentId(SIDEBAR_ROW_BASE + key.0),
                            display: ListDisplayUpdate::Keep,
                        })
                        .collect();
                    let snap = KeyedListSnapshot {
                        dataset: ListDatasetKey((idx as u64) + 1),
                        items,
                        display_items: remaining.clone(),
                    };
                    if host
                        .replace_keyed_list(mounted.list_id, &snap, &mut keep_rows, None)
                        .is_ok()
                    {
                        mounted.item_keys = remaining;
                        self.last_list_sigs.remove(&mounted.list_id);
                        list_replaced_any = true;
                    }
                }
            }
            // Update headers and per-group keyed lists IN-PLACE so unchanged rows preserve their mounts!
            for (idx, (mounted, (group, titles))) in mounted_groups
                .iter_mut()
                .zip(groups.iter().zip(group_display_titles.iter()))
                .enumerate()
            {
                let group_label = self.locale.group_label(group);
                if mounted.label != group_label
                    && let Some(text) = host
                        .get_mut(mounted.title_id)
                        .and_then(|c| c.component_mut::<TextContent>())
                {
                    text.set_text(group_label.to_owned());
                    mounted.label = group_label.to_owned();
                }
                if mounted.has_header {
                    if mounted.is_folder {
                        let desired_glyph = if group.collapsed {
                            "tekes-folder"
                        } else {
                            "tekes-folder-open"
                        };
                        let needs_glyph = host
                            .get(mounted.folder_icon_id)
                            .and_then(|c| c.component::<IconContent>())
                            .is_some_and(|icon| icon.glyph().name != desired_glyph);
                        if needs_glyph
                            && let Some(icon) = host
                                .get_mut(mounted.folder_icon_id)
                                .and_then(|c| c.component_mut::<IconContent>())
                        {
                            let _ = icon.set_glyph(desired_glyph);
                        }
                    }
                    let count_label = if group.collapsed && !group.items.is_empty() {
                        group.items.len().to_string()
                    } else {
                        String::new()
                    };
                    let needs_count = host
                        .get(mounted.count_id)
                        .and_then(|c| c.component::<TextContent>())
                        .is_some_and(|count_text| count_text.text() != count_label);
                    if needs_count
                        && let Some(count_text) = host
                            .get_mut(mounted.count_id)
                            .and_then(|c| c.component_mut::<TextContent>())
                    {
                        count_text.set_text(count_label);
                    }
                }

                mounted.workspace_path = group.workspace_path.clone();
                mounted.workspace_id = group.workspace_id.clone();
                mounted.project_id = group.project_id.clone();
                mounted.folders = group.folders.clone();

                if group.collapsed {
                    if host.get(mounted.list_id).is_some() {
                        let _ = host.remove(mounted.list_id);
                        mounted.list_menu_bound_mount = None;
                    }
                    self.last_list_sigs.remove(&mounted.list_id);
                    for item in &group.items {
                        let key = self.key_for(&item.address);
                        self.last_row_sigs.remove(&key);
                    }
                    mounted.item_keys = group
                        .items
                        .iter()
                        .map(|item| self.key_for(&item.address))
                        .collect();
                    continue;
                }

                if group.items.is_empty() {
                    if host.get(mounted.list_id).is_some() {
                        let _ = host.remove(mounted.list_id);
                        mounted.list_menu_bound_mount = None;
                    }
                    if host.get(mounted.empty_hint_id).is_some() {
                        let _ = host.remove(mounted.empty_hint_id);
                    }
                    self.last_list_sigs.remove(&mounted.list_id);
                    mounted.item_keys.clear();
                    continue;
                }

                if host.get(mounted.empty_hint_id).is_some() {
                    let _ = host.remove(mounted.empty_hint_id);
                }

                let list_mounted = host.get(mounted.list_id).is_some();
                let mut list_sig = String::new();
                let mut item_keys = Vec::with_capacity(group.items.len());
                let mut list_items = Vec::with_capacity(group.items.len());
                let mut display_rows = Vec::with_capacity(group.items.len());
                let mut updated_row_sigs = Vec::with_capacity(group.items.len());
                let mut aux_actions = BTreeMap::new();
                let mut progress_labels = BTreeMap::new();
                for (item, title) in group.items.iter().zip(titles.iter()) {
                    let key = if let Some(existing) = self.id_to_key.get(&item.address) {
                        *existing
                    } else {
                        let key = ListItemKey(self.next_key);
                        self.next_key += 1;
                        self.id_to_key.insert(item.address.clone(), key);
                        self.key_to_id.insert(key, item.address.clone());
                        key
                    };
                    let kind_icon = Self::leading_kind_icon_for(item);
                    let status_icon = Self::status_icon_for(item);
                    let progress_label = Self::row_progress_label(self.locale, item);
                    let title = title.clone();
                    let badge = Self::badge_for(item, view_model);
                    let snippet = item.search_snippet.as_deref().map(Self::compact_snippet);
                    let meta_line = snippet
                        .as_ref()
                        .map(|_| Self::search_meta_line(self.locale, item));
                    let row_sig = format!(
                        "{}:{}:{}:{}:{}:{}:{}:{}:{title}:{}:{}:{}",
                        key.0,
                        mounted.is_folder,
                        item.pinned,
                        item.harness_pinned,
                        item.can_unpin,
                        kind_icon.unwrap_or(""),
                        status_icon.unwrap_or(""),
                        progress_label.as_deref().unwrap_or(""),
                        badge.as_deref().unwrap_or(""),
                        meta_line.as_deref().unwrap_or(""),
                        snippet.as_deref().unwrap_or(""),
                    );
                    list_sig.push_str(&row_sig);
                    list_sig.push('|');
                    item_keys.push(key);
                    aux_actions.insert(key, Self::row_auxiliary_action(self.locale, item));
                    if let Some(label) = progress_label {
                        progress_labels.insert(key, label);
                    }
                    list_items.push(KeyedListItem {
                        key,
                        name: title.clone(),
                    });
                    let display = if list_mounted && self.last_row_sigs.get(&key) == Some(&row_sig)
                    {
                        ListDisplayUpdate::Keep
                    } else {
                        ListDisplayUpdate::Replace(Self::row_content(
                            key,
                            mounted.is_folder,
                            kind_icon,
                            status_icon,
                            title,
                            badge.as_deref(),
                            meta_line.as_deref(),
                            snippet.as_deref(),
                        ))
                    };
                    updated_row_sigs.push((key, row_sig));
                    display_rows.push(ListRowDisplay {
                        key,
                        row_id: ComponentId(SIDEBAR_ROW_BASE + key.0),
                        display,
                    });
                }

                if !list_mounted {
                    let snap = KeyedListSnapshot {
                        dataset: ListDatasetKey((idx as u64) + 1),
                        items: list_items,
                        display_items: item_keys.clone(),
                    };
                    if let Ok(mut list) = SelectableListContent::keyed(
                        group_label,
                        &snap,
                        &mut display_rows,
                        Self::budget(),
                    ) {
                        list.set_navigation_layout(true);
                        list.set_navigation_selection_fill_only(true);
                        list.set_trailing_context_action(Some(Self::row_trailing_action(
                            self.locale,
                        )));
                        list.set_row_auxiliary_actions(aux_actions);
                        list.set_row_progress(progress_labels);
                        if host
                            .insert(mounted.group_stack_id, Content::new(mounted.list_id, list))
                            .is_ok()
                        {
                            for (k, s) in updated_row_sigs {
                                self.last_row_sigs.insert(k, s);
                            }
                            self.last_list_sigs.insert(mounted.list_id, list_sig);
                            mounted.item_keys = item_keys;
                            mounted.list_menu_bound_mount = None;
                            list_replaced_any = true;
                        }
                    }
                } else if self.last_list_sigs.get(&mounted.list_id) != Some(&list_sig) {
                    let snap = KeyedListSnapshot {
                        dataset: ListDatasetKey((idx as u64) + 1),
                        items: list_items,
                        display_items: item_keys.clone(),
                    };
                    if host
                        .replace_keyed_list(mounted.list_id, &snap, &mut display_rows, None)
                        .is_ok()
                    {
                        if let Some(list) = host
                            .get_mut(mounted.list_id)
                            .and_then(|c| c.component_mut::<KeyedSelectableListContent>())
                        {
                            list.set_row_auxiliary_actions(aux_actions);
                            list.set_row_progress(progress_labels);
                        }
                        for (k, s) in updated_row_sigs {
                            self.last_row_sigs.insert(k, s);
                        }
                        self.last_list_sigs.insert(mounted.list_id, list_sig);
                        mounted.item_keys = item_keys;
                        list_replaced_any = true;
                    }
                }
            }
            self.mounted_groups = mounted_groups;
        }

        for (mounted, group) in self.mounted_groups.iter().zip(groups.iter()) {
            if !mounted.has_header {
                continue;
            }
            let expected_expanded = !group.collapsed;
            let needs_expand = host
                .get(mounted.disc_id)
                .and_then(|c| c.component::<DisclosureContent>())
                .is_some_and(|disc| disc.expanded() != expected_expanded);
            if needs_expand
                && let Some(disc) = host
                    .get_mut(mounted.disc_id)
                    .and_then(|c| c.component_mut::<DisclosureContent>())
            {
                let _ = disc.set_expanded(expected_expanded);
            }
        }

        for (mounted, group) in self.mounted_groups.iter_mut().zip(groups.iter()) {
            if mounted.is_folder
                && mounted.workspace_path.is_some()
                && let Some(header_mount) =
                    host.get(mounted.header_row_id).map(|n| n.mount_identity())
                && mounted.project_menu_bound_mount != Some(header_mount)
                && host
                    .bind_context_menu(mounted.header_row_id, mounted.project_menu_id)
                    .is_ok()
            {
                mounted.project_menu_bound_mount = Some(header_mount);
                let ep = match &mounted.key {
                    SidebarGroupKey::Folder(folder) => folder.endpoint_id.clone(),
                    _ => String::new(),
                };
                self.project_menu_targets.insert(
                    mounted.project_menu_id,
                    (
                        ep,
                        mounted.project_id.clone(),
                        mounted.workspace_path.clone().unwrap_or_default(),
                        mounted.header_row_id,
                        header_mount,
                    ),
                );
            }
            if group.collapsed {
                continue;
            }
            let current_mount = host.get(mounted.list_id).map(|n| n.mount_identity());
            if mounted.list_menu_bound_mount != current_mount {
                if let Some(list) = host
                    .get_mut(mounted.list_id)
                    .and_then(|c| c.component_mut::<KeyedSelectableListContent>())
                {
                    let _ = list.prepare_exposure();
                }
                if host
                    .bind_context_menu(mounted.list_id, mounted.list_menu_id)
                    .is_ok()
                {
                    mounted.list_menu_bound_mount = current_mount;
                }
            }
        }

        let target_group_key = view_model
            .selected_session
            .as_ref()
            .and_then(|addr| Self::followable_group_for(&groups, &view_model.projection, addr))
            .map(|g| g.key.clone());

        let search_active = !self.search_query.trim().is_empty();
        let session_changed = self.last_followed_session != view_model.selected_session;
        let target_group_changed = !session_changed
            && view_model.selected_session.is_some()
            && self.last_followed_group_key.is_some()
            && target_group_key.is_some()
            && target_group_key != self.last_followed_group_key;
        let group_by_changed = self.last_follow_group_by.is_some()
            && self.last_follow_group_by != Some(view_model.projection.group_by);
        let search_just_cleared = self.last_follow_search_active && !search_active;
        let reopened = std::mem::take(&mut self.reopened_needs_reveal);

        let mut allow_auto_expand = false;
        if session_changed {
            self.pending_auto_expand_group = None;
            self.pending_expand_waiting_for_mount = None;
            self.pending_reveal_session = view_model.selected_session.clone();
            allow_auto_expand = view_model.selected_session.is_some() && !search_active;
        } else if (group_by_changed || search_just_cleared || target_group_changed)
            && !search_active
        {
            if view_model.selected_session.is_some() {
                self.pending_reveal_session = view_model.selected_session.clone();
                allow_auto_expand = true;
            }
        } else if reopened && !search_active && view_model.selected_session.is_some() {
            self.pending_reveal_session = view_model.selected_session.clone();
        }
        if view_model.selected_session.is_none() {
            self.pending_auto_expand_group = None;
            self.pending_expand_waiting_for_mount = None;
            self.pending_reveal_session = None;
        }
        if let Some(addr) = view_model.selected_session.as_ref()
            && (allow_auto_expand || self.pending_expand_waiting_for_mount.as_ref() == Some(addr))
        {
            if let Some(target_group) =
                Self::followable_group_for(&groups, &view_model.projection, addr)
            {
                self.pending_expand_waiting_for_mount = None;
                if target_group.collapsed {
                    self.pending_auto_expand_group = Some((addr.clone(), target_group.key.clone()));
                }
            } else if !search_active {
                let known_disallowed_archived = self.item_meta.get(addr).is_some_and(|m| {
                    m.archived && (!view_model.projection.show_archived || m.harness_archived)
                });
                if !known_disallowed_archived {
                    self.pending_expand_waiting_for_mount = Some(addr.clone());
                } else {
                    self.pending_expand_waiting_for_mount = None;
                    self.pending_reveal_session = None;
                }
            }
        }
        self.last_followed_session = view_model.selected_session.clone();
        self.last_followed_group_key = target_group_key.clone();
        self.last_follow_group_by = Some(view_model.projection.group_by);
        self.last_follow_search_active = search_active;

        if list_replaced_any || self.last_selected_session != view_model.selected_session {
            let selected_key = view_model
                .selected_session
                .as_ref()
                .filter(|addr| {
                    self.item_meta.get(*addr).is_none_or(|meta| {
                        !meta.archived
                            || (view_model.projection.show_archived && !meta.harness_archived)
                    })
                })
                .and_then(|addr| self.id_to_key.get(addr).copied());
            for mounted in &self.mounted_groups {
                let target_key = if target_group_key.as_ref() == Some(&mounted.key) {
                    selected_key.filter(|k| mounted.item_keys.contains(k))
                } else {
                    None
                };
                let _ = host.set_keyed_list_selection(mounted.list_id, target_key);
            }
            self.last_selected_session = view_model.selected_session.clone();
        }

        if let Some((addr, prev_label)) = self.archived_notice_target.clone() {
            let valid_archived = view_model.projection.show_archived
                && self.item_meta.get(&addr).is_some_and(|meta| meta.archived);
            if !valid_archived {
                self.archived_notice_target = None;
                self.set_archived_notice_visible(host, None);
            } else if let Some(meta) = self.item_meta.get(&addr)
                && meta.display_title != prev_label
            {
                let next = (addr, meta.display_title.clone());
                self.archived_notice_target = Some(next.clone());
                self.set_archived_notice_visible(host, Some(&next));
            }
        }

        if let Some(addr) = self.renaming_session.as_ref()
            && !self.item_meta.contains_key(addr)
        {
            self.renaming_session = None;
            self.set_rename_visible(host, false, "");
        }

        // Remove context menus for rows no longer mounted & expanded.
        let obsolete_menus: Vec<ComponentId> = self
            .row_context_menus
            .iter()
            .filter_map(|(menu_id, state)| {
                (!self.visible_expanded_items.contains(&state.address)).then_some(*menu_id)
            })
            .collect();
        for menu_id in obsolete_menus {
            self.row_context_menus.remove(&menu_id);
            let _ = host.remove(menu_id);
        }

        // Bind per-row context menus 1-to-1 with each visible row's mount identity.
        for group in &groups {
            if group.collapsed {
                continue;
            }
            for item in &group.items {
                let Some(&key) = self.id_to_key.get(&item.address) else {
                    continue;
                };
                let row_id = ComponentId(SIDEBAR_ROW_BASE + key.0);
                let menu_id = ComponentId(SIDEBAR_ROW_CONTEXT_MENU_BASE + key.0);
                let Some(row_mount) = host.get(row_id).map(|node| node.mount_identity()) else {
                    continue;
                };
                if let Some(existing) = self.row_context_menus.get_mut(&menu_id) {
                    let desired_state = SessionMenuState::from_item(item);
                    if existing.state != desired_state
                        && let Some(menu) = host
                            .get_mut(menu_id)
                            .and_then(|c| c.component_mut::<MenuContent>())
                        && menu
                            .set_entries(Self::session_menu_entries(self.locale, desired_state))
                            .is_ok()
                    {
                        Self::apply_session_menu_icons(menu, desired_state);
                        existing.state = desired_state;
                    }
                    if (existing.row_mount != row_mount
                        || existing.row_id != row_id
                        || existing.address != item.address)
                        && host.bind_context_menu(row_id, menu_id).is_ok()
                    {
                        existing.address = item.address.clone();
                        existing.row_id = row_id;
                        existing.row_mount = row_mount;
                    }
                } else if let Ok(menu) =
                    Self::build_session_context_menu(self.locale, SessionMenuState::from_item(item))
                    && host
                        .insert(SIDEBAR_CONTEXT_MENUS_ID, Content::new(menu_id, menu))
                        .is_ok()
                {
                    if host.bind_context_menu(row_id, menu_id).is_ok() {
                        self.row_context_menus.insert(
                            menu_id,
                            RowContextMenuState {
                                address: item.address.clone(),
                                row_id,
                                row_mount,
                                menu_id,
                                state: SessionMenuState::from_item(item),
                            },
                        );
                    } else {
                        let _ = host.remove(menu_id);
                    }
                }
            }
        }

        // Retire any stale open group-list context menu and keep entries aligned.
        let mounted_snapshot = self.mounted_groups.clone();
        for (mounted, group) in mounted_snapshot.iter().zip(groups.iter()) {
            let fallback_target = if group.collapsed {
                None
            } else {
                self.resolve_list_context_target(
                    host,
                    mounted,
                    view_model.selected_session.as_ref(),
                )
            };
            let fallback_state = fallback_target
                .as_ref()
                .and_then(|addr| self.item_meta.get(addr))
                .map_or_else(
                    || SessionMenuState {
                        pinned: false,
                        harness_pinned: false,
                        can_unpin: true,
                        archived: self.default_mounted_group_archived(mounted),
                        application_archived: false,
                        harness_archived: false,
                        can_unarchive: false,
                    },
                    ItemMeta::menu_state,
                );
            let list_menu_open_after = host
                .get(mounted.list_menu_id)
                .and_then(|c| c.component::<MenuContent>())
                .is_some_and(MenuContent::is_open);
            if list_menu_open_after {
                let captured = self.open_list_menus.get(&mounted.list_menu_id);
                let target_stale = group.collapsed
                    || captured.map(|open| &open.target) != fallback_target.as_ref()
                    || captured.is_none_or(|open| {
                        self.item_meta
                            .get(&open.target)
                            .is_none_or(|meta| meta.menu_state() != open.state)
                    })
                    || self
                        .last_list_menu_state
                        .get(&mounted.list_menu_id)
                        .copied()
                        != Some(fallback_state);
                if target_stale {
                    Self::retire_list_context_menu(host, mounted.list_id, mounted.list_menu_id);
                    self.open_list_menus.remove(&mounted.list_menu_id);
                }
            } else {
                self.open_list_menus.remove(&mounted.list_menu_id);
            }
            if let Some(target) = fallback_target {
                self.last_fallback_menu_targets
                    .insert(mounted.list_id, target);
            } else {
                self.last_fallback_menu_targets.remove(&mounted.list_id);
            }
            if self
                .last_list_menu_state
                .get(&mounted.list_menu_id)
                .copied()
                != Some(fallback_state)
                && let Some(menu) = host
                    .get_mut(mounted.list_menu_id)
                    .and_then(|c| c.component_mut::<MenuContent>())
                && menu
                    .set_entries(Self::session_menu_entries(self.locale, fallback_state))
                    .is_ok()
            {
                Self::apply_session_menu_icons(menu, fallback_state);
                self.last_list_menu_state
                    .insert(mounted.list_menu_id, fallback_state);
            }
        }

        self.sync_pagination(host, &view_model.projection);
    }

    fn dispatch_menu_action(
        &mut self,
        host: &mut ContentHost,
        address: &SessionAddress,
        sel: &MenuSelection,
        out: &mut Vec<SidebarIntent>,
    ) {
        let Some(meta) = self.item_meta.get(address).cloned() else {
            return;
        };
        match sel.value_path() {
            Some([action]) if action == "pin" => {
                if !meta.menu_state().harness_only_pinned() {
                    out.push(SidebarIntent::TogglePin(address.clone()));
                }
            }
            Some([action]) if action == "rename" => {
                self.renaming_session = Some(address.clone());
                self.set_rename_visible(host, true, &meta.title);
            }
            Some([action]) if action == "copy_title" => {
                out.push(SidebarIntent::CopyText(meta.title.clone()));
            }
            Some([action]) if action == "copy_session_id" => {
                // Copy raw session_id text (never a `tekes://` URL).
                out.push(SidebarIntent::CopyText(address.session_id.clone()));
            }
            Some([action]) if action == "archive" => {
                if !meta.archived {
                    out.push(SidebarIntent::ArchiveSession(address.clone()));
                }
            }
            Some([action]) if action == "unarchive" => {
                if meta.archived && !meta.menu_state().harness_only_archived() {
                    out.push(SidebarIntent::UnarchiveSession(address.clone()));
                }
            }
            Some(_) => {}
            None => match sel.index() {
                0 if !meta.menu_state().harness_only_pinned() => {
                    out.push(SidebarIntent::TogglePin(address.clone()));
                }
                1 => {
                    self.renaming_session = Some(address.clone());
                    self.set_rename_visible(host, true, &meta.title);
                }
                2 => out.push(SidebarIntent::CopyText(meta.title.clone())),
                3 => out.push(SidebarIntent::CopyText(address.session_id.clone())),
                5 => {
                    if meta.archived {
                        if !meta.menu_state().harness_only_archived() {
                            out.push(SidebarIntent::UnarchiveSession(address.clone()));
                        }
                    } else {
                        out.push(SidebarIntent::ArchiveSession(address.clone()));
                    }
                }
                _ => {}
            },
        }
    }

    fn submit_project_form(&mut self, host: &mut ContentHost, out: &mut Vec<SidebarIntent>) {
        self.capture_project_form_name(host);
        let Some(form) = self.project_form.clone() else {
            return;
        };
        let name = form.name.trim().to_owned();
        if name.is_empty() {
            self.set_project_form_error(
                host,
                Some(
                    self.locale
                        .text("Project name cannot be empty", "项目名称不能为空")
                        .to_owned(),
                ),
            );
            return;
        }
        if form.folders.is_empty() {
            self.set_project_form_error(
                host,
                Some(
                    self.locale
                        .text(
                            "Project must contain at least one folder",
                            "项目至少需要包含一个文件夹",
                        )
                        .to_owned(),
                ),
            );
            return;
        }
        let primary = if form.folders.contains(&form.primary_folder) {
            form.primary_folder
        } else {
            form.folders[0].clone()
        };
        if let Some(pid) = form.project_id {
            out.push(SidebarIntent::UpdateManagedProject {
                project_id: pid,
                name,
                folders: form.folders,
                primary_folder: primary,
            });
        } else {
            out.push(SidebarIntent::CreateManagedProject {
                endpoint_id: form.endpoint_id,
                name,
                folders: form.folders,
                primary_folder: primary,
            });
        }
    }

    fn submit_rename(&mut self, host: &mut ContentHost, out: &mut Vec<SidebarIntent>) {
        if let Some(addr) = self
            .renaming_session
            .as_ref()
            .filter(|addr| self.item_meta.contains_key(*addr))
            && let Some(field) = host
                .get(SIDEBAR_RENAME_INPUT_ID)
                .and_then(|c| c.component::<TextFieldContent>())
        {
            let title = field.text().trim().to_owned();
            if !title.is_empty() {
                out.push(SidebarIntent::RenameSession {
                    address: addr.clone(),
                    title,
                });
            }
        }
        self.renaming_session = None;
        self.set_rename_visible(host, false, "");
    }

    pub fn handle_actions(
        &mut self,
        host: &mut ContentHost,
        selected_session: Option<&SessionAddress>,
        records: &[ContentActionRecord],
    ) -> Vec<SidebarIntent> {
        let mut out = Vec::new();
        self.poll_search_escape_dismiss(host, &mut out);
        if let Some(search) = host
            .get(SIDEBAR_SEARCH_ID)
            .and_then(|c| c.component::<SearchFieldContent>())
            && search.input().marked().is_none()
            && search.query() != self.search_query
        {
            self.search_query = search.query().to_owned();
            out.push(SidebarIntent::SearchChanged(self.search_query.clone()));
        }

        for record in records {
            if let Some(ContentActionPayload::Search(search)) = &record.payload
                && record.action.target == SIDEBAR_SEARCH_ID
            {
                let q = match search.kind {
                    SearchCommandKind::Submit => search.query.clone(),
                    SearchCommandKind::Clear => String::new(),
                };
                self.search_query = q.clone();
                out.push(SidebarIntent::SearchChanged(q));
                continue;
            }
            if let Some(ContentActionPayload::DisclosureExpansion(intent)) = &record.payload
                && let Some(mounted) = self
                    .mounted_groups
                    .iter()
                    .find(|g| g.trigger_id == record.action.target)
            {
                let accepted = if let Some(disc) = host
                    .get_mut(mounted.disc_id)
                    .and_then(|c| c.component_mut::<DisclosureContent>())
                {
                    disc.confirm(intent, true)
                } else {
                    true
                };
                if accepted {
                    if !intent.expanded() {
                        if self
                            .pending_auto_expand_group
                            .as_ref()
                            .is_some_and(|(_, g)| g == &mounted.key)
                        {
                            self.pending_auto_expand_group = None;
                        }
                        if self
                            .pending_reveal_session
                            .as_ref()
                            .and_then(|a| self.id_to_key.get(a))
                            .is_some_and(|k| mounted.item_keys.contains(k))
                        {
                            self.pending_reveal_session = None;
                            self.pending_expand_waiting_for_mount = None;
                        }
                    }
                    out.push(SidebarIntent::SetGroupCollapsed {
                        group: mounted.key.clone(),
                        collapsed: !intent.expanded(),
                    });
                }
                continue;
            }
            if let Some(ContentActionPayload::ListRowAction(row_action)) = &record.payload
                && self
                    .mounted_groups
                    .iter()
                    .any(|g| g.list_id == record.action.target)
                && row_action.action_id == "pin"
            {
                if let Some(addr) = self.key_to_id.get(&row_action.key).cloned()
                    && !self
                        .item_meta
                        .get(&addr)
                        .is_some_and(|meta| meta.menu_state().harness_only_pinned())
                {
                    out.push(SidebarIntent::TogglePin(addr));
                }
                continue;
            }
            if let Some(ContentActionPayload::ListIntent(list)) = &record.payload
                && self
                    .mounted_groups
                    .iter()
                    .any(|g| g.list_id == record.action.target)
                && matches!(
                    list.kind,
                    ListIntentKind::SelectionChanged | ListIntentKind::Activated
                )
            {
                if let Some(addr) = self.key_to_id.get(&list.key).cloned() {
                    let is_archived_row = self
                        .mounted_groups
                        .iter()
                        .find(|g| g.list_id == record.action.target)
                        .is_some_and(|g| g.key == SidebarGroupKey::Archived)
                        || self.item_meta.get(&addr).is_some_and(|meta| meta.archived);
                    if is_archived_row {
                        let _ = host.set_keyed_list_selection(record.action.target, None);
                        let label = self
                            .item_meta
                            .get(&addr)
                            .map(|meta| meta.display_title.clone())
                            .unwrap_or_else(|| {
                                self.locale
                                    .text("Archived session", "已归档对话")
                                    .to_owned()
                            });
                        let next = (addr, label);
                        self.archived_notice_target = Some(next.clone());
                        self.set_archived_notice_visible(host, Some(&next));
                        continue;
                    }
                    if self.archived_notice_target.take().is_some() {
                        self.set_archived_notice_visible(host, None);
                    }
                    out.push(SidebarIntent::SelectSession(addr));
                }
                continue;
            }
            if let Some(ContentActionPayload::MenuSelection(sel)) = &record.payload {
                if let Some((ep, proj_id, path, header_id, header_mount)) = self
                    .project_menu_targets
                    .get(&record.action.target)
                    .cloned()
                {
                    let request_matches = sel.context_request().is_some_and(|req| {
                        req.owner() == header_id && req.owner_mount() == header_mount
                    });
                    let header_still_mounted = host
                        .get(header_id)
                        .is_some_and(|node| node.mount_identity() == header_mount);
                    if request_matches && header_still_mounted {
                        match sel.value_path().and_then(|p| p.last()).map(String::as_str) {
                            Some("new_thread") => {
                                out.push(SidebarIntent::CreateThreadInWorkspace {
                                    endpoint_id: ep,
                                    workspace_id: proj_id.unwrap_or_default(),
                                    path,
                                });
                            }
                            Some("edit_project") => {
                                out.push(SidebarIntent::RequestEditProject {
                                    endpoint_id: ep,
                                    project_id: proj_id,
                                    path,
                                });
                            }
                            Some("archive_project") => {
                                out.push(SidebarIntent::ArchiveManagedProject {
                                    project_id: proj_id,
                                    endpoint_id: ep,
                                    path,
                                });
                            }
                            _ => {}
                        }
                    }
                    continue;
                }
                if let Some(state) = self.row_context_menus.get(&record.action.target).cloned() {
                    let request_matches = sel.context_request().is_some_and(|req| {
                        req.owner() == state.row_id && req.owner_mount() == state.row_mount
                    });
                    let row_still_mounted = host
                        .get(state.row_id)
                        .is_some_and(|node| node.mount_identity() == state.row_mount);
                    if request_matches && row_still_mounted {
                        self.dispatch_menu_action(host, &state.address, sel, &mut out);
                    }
                    continue;
                }
                if let Some(mounted) = self
                    .mounted_groups
                    .iter()
                    .find(|g| g.list_menu_id == record.action.target)
                    .cloned()
                {
                    if sel
                        .context_request()
                        .is_some_and(|req| req.source() == ContentActionSource::Pointer)
                    {
                        continue;
                    }
                    let last_anchor = self
                        .last_consumed_list_menu_anchors
                        .get(&mounted.list_menu_id)
                        .copied();
                    let request_valid = sel.context_request().is_none_or(|req| {
                        req.owner() == mounted.list_id
                            && host
                                .get(mounted.list_id)
                                .is_some_and(|node| node.mount_identity() == req.owner_mount())
                            && last_anchor != Some(req.anchor_identity())
                    });
                    if !request_valid {
                        continue;
                    }
                    if let Some(req) = sel.context_request() {
                        self.last_consumed_list_menu_anchors
                            .insert(mounted.list_menu_id, req.anchor_identity());
                    }
                    let target_addr =
                        if let Some(open) = self.open_list_menus.remove(&mounted.list_menu_id) {
                            self.item_meta
                                .get(&open.target)
                                .is_some_and(|meta| meta.menu_state() == open.state)
                                .then_some(open.target)
                        } else {
                            host.get(mounted.list_id)
                                .and_then(|c| c.component::<KeyedSelectableListContent>())
                                .and_then(|list| {
                                    if let Some(focused) = list.focused_key() {
                                        mounted
                                            .item_keys
                                            .contains(&focused)
                                            .then(|| self.key_to_id.get(&focused))
                                            .flatten()
                                            .filter(|addr| self.item_meta.contains_key(*addr))
                                            .cloned()
                                    } else {
                                        list.selected_key()
                                            .filter(|selected| mounted.item_keys.contains(selected))
                                            .and_then(|selected| self.key_to_id.get(&selected))
                                            .filter(|addr| {
                                                self.item_meta.contains_key(*addr)
                                                    && self
                                                        .last_fallback_menu_targets
                                                        .get(&mounted.list_id)
                                                        == Some(*addr)
                                            })
                                            .cloned()
                                            .or_else(|| {
                                                (mounted.key == SidebarGroupKey::Archived)
                                                    .then(|| {
                                                        self.last_fallback_menu_targets
                                                            .get(&mounted.list_id)
                                                            .filter(|addr| {
                                                                self.item_meta.contains_key(*addr)
                                                            })
                                                            .cloned()
                                                    })
                                                    .flatten()
                                            })
                                    }
                                })
                        };
                    if let Some(addr) = target_addr {
                        self.dispatch_menu_action(host, &addr, sel, &mut out);
                    }
                    continue;
                }
            }
            if record.action.target == SIDEBAR_PROJECT_FORM_NAME_INPUT_ID
                && matches!(record.action.kind, ContentActionKind::Submit)
            {
                self.submit_project_form(host, &mut out);
                continue;
            }
            if record.action.target == SIDEBAR_RENAME_INPUT_ID
                && matches!(record.action.kind, ContentActionKind::Submit)
            {
                self.submit_rename(host, &mut out);
                continue;
            }
            if matches!(record.action.kind, ContentActionKind::Activate) {
                if let Some(mounted) = self
                    .mounted_groups
                    .iter()
                    .find(|g| g.more_btn_id == record.action.target)
                    .cloned()
                {
                    if let Some(anchor) = host.get(mounted.more_btn_id).map(|n| n.frame())
                        && let Some(binding) = host.context_menu_binding(mounted.header_row_id)
                    {
                        let _ = host.request_context_menu_anchored(
                            binding,
                            anchor,
                            ContentActionSource::Pointer,
                        );
                    }
                    continue;
                }
                if let Some(mounted) = self
                    .mounted_groups
                    .iter()
                    .find(|g| g.create_btn_id == record.action.target)
                {
                    let endpoint_id = match &mounted.key {
                        SidebarGroupKey::Folder(folder) => folder.endpoint_id.clone(),
                        _ => String::new(),
                    };
                    if let Some(path) = mounted.workspace_path.clone() {
                        out.push(SidebarIntent::CreateThreadInWorkspace {
                            endpoint_id,
                            workspace_id: mounted.workspace_id.clone().unwrap_or_default(),
                            path,
                        });
                    }
                    continue;
                }
                match record.action.target {
                    id if id == SIDEBAR_OPEN_PROJECT_BTN_ID => {
                        out.push(SidebarIntent::OpenProject);
                    }
                    id if id == SIDEBAR_NEW_BTN_ID => out.push(SidebarIntent::CreateSession),
                    id if id == SIDEBAR_ARCHIVED_RESTORE_BTN_ID => {
                        if let Some((addr, _)) = self.archived_notice_target.take() {
                            self.set_archived_notice_visible(host, None);
                            out.push(SidebarIntent::UnarchiveSession(addr));
                        }
                    }
                    id if id == SIDEBAR_ARCHIVED_DISMISS_BTN_ID => {
                        self.archived_notice_target = None;
                        self.set_archived_notice_visible(host, None);
                    }
                    id if id == SIDEBAR_RENAME_BTN_ID => self.submit_rename(host, &mut out),
                    id if id == SIDEBAR_RENAME_CANCEL_BTN_ID => {
                        self.renaming_session = None;
                        self.set_rename_visible(host, false, "");
                    }
                    id if id == SIDEBAR_RETRY_BTN_ID => {
                        let ep = self.connection_endpoint_id.clone().unwrap_or_default();
                        out.push(SidebarIntent::ReconnectEndpoint(ep));
                    }
                    id if id == SIDEBAR_SEARCH_RETRY_BTN_ID
                        && !self.search_retry_targets.is_empty() =>
                    {
                        out.push(SidebarIntent::RetrySearch(
                            self.search_retry_targets.clone(),
                        ));
                    }
                    id if id == SIDEBAR_LOAD_MORE_BTN_ID => {
                        out.push(SidebarIntent::LoadMore);
                    }
                    id if id == SIDEBAR_PROJECT_FORM_ADD_FOLDER_BTN_ID => {
                        self.capture_project_form_name(host);
                        out.push(SidebarIntent::PickFolderForProjectForm);
                    }
                    id if id == SIDEBAR_PROJECT_FORM_CANCEL_BTN_ID => {
                        self.close_project_form(host);
                    }
                    id if id == SIDEBAR_PROJECT_FORM_SUBMIT_BTN_ID => {
                        self.submit_project_form(host, &mut out);
                    }
                    id if id == SIDEBAR_ARCHIVED_PROJECTS_CLOSE_BTN_ID => {
                        self.close_archived_projects_panel(host);
                    }
                    id if id == SIDEBAR_SETTINGS_BTN_ID => out.push(SidebarIntent::OpenSettings),
                    other => {
                        if let Some((_, pid)) = self
                            .archived_project_restore_btns
                            .iter()
                            .find(|(btn_id, _)| *btn_id == other)
                            .cloned()
                        {
                            out.push(SidebarIntent::RestoreManagedProject { project_id: pid });
                        } else if let Some((primary_id, remove_id, folder)) = self
                            .project_form_folder_actions
                            .iter()
                            .find(|(p_id, r_id, _)| *p_id == other || *r_id == other)
                            .cloned()
                        {
                            self.capture_project_form_name(host);
                            if let Some(form) = &mut self.project_form {
                                if other == primary_id {
                                    form.primary_folder = folder;
                                    form.error = None;
                                } else if other == remove_id && form.folders.len() > 1 {
                                    form.folders.retain(|f| f != &folder);
                                    if form.primary_folder == folder {
                                        form.primary_folder = form.folders[0].clone();
                                    }
                                    form.error = None;
                                }
                                self.sync_project_form_slot(host);
                            }
                        }
                    }
                }
            }
        }
        self.sync_list_context_menus(host, selected_session);
        self.sync_project_menu_reveal(host);
        out
    }

    fn sync_project_menu_reveal(&self, host: &mut ContentHost) {
        if host.pointer_capture().is_some() {
            return;
        }
        for mounted in &self.mounted_groups {
            if !mounted.is_folder || mounted.workspace_path.is_none() {
                continue;
            }
            let menu_open = host
                .get(mounted.project_menu_id)
                .and_then(|c| c.component::<MenuContent>())
                .is_some_and(MenuContent::is_open);
            let current = host
                .get(mounted.header_row_id)
                .and_then(|c| c.component::<HoverRevealContent>())
                .map(HoverRevealContent::force_revealed);
            // Avoid calling get_mut when unchanged: get_mut bumps tree_generation
            // and drops active pointer capture whenever a rounded PanelContent is mounted.
            if current == Some(menu_open) {
                continue;
            }
            if let Some(row) = host
                .get_mut(mounted.header_row_id)
                .and_then(|c| c.component_mut::<HoverRevealContent>())
            {
                row.set_force_revealed(menu_open);
            }
        }
    }

    pub fn row_count(&self, host: &ContentHost) -> usize {
        self.mounted_groups
            .iter()
            .filter_map(|g| {
                host.get(g.list_id)
                    .and_then(|c| c.component::<KeyedSelectableListContent>())
                    .map(|l| l.model().snapshot().display_items.len())
            })
            .sum()
    }

    pub fn group_count(&self) -> usize {
        self.mounted_groups.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgentLocale;
    use crate::test_support::render_host;
    use tekes_agent_contract::ThreadActivity;
    use tekes_agent_presentation::{
        SidebarFolderIdentity, SidebarFolderKey, SidebarGroup, SidebarGroupBy, SidebarGroupKey,
        SidebarProjection, SidebarSessionItem, SidebarSessionKind, SidebarSort,
    };

    fn empty_projection() -> SidebarProjection {
        SidebarProjection {
            group_by: SidebarGroupBy::Folder,
            sort: SidebarSort::RecentActivity,
            show_archived: false,
            pinned: None,
            groups: Vec::new(),
            archived_count: 0,
            archived: None,
            total_active_count: 0,
            visible_active_count: 0,
            has_more_items: false,
        }
    }

    fn make_session(id: &str, title: &str) -> SidebarSessionItem {
        SidebarSessionItem {
            address: SessionAddress {
                endpoint_id: "local".to_owned(),
                session_id: id.to_owned(),
            },
            endpoint_label: "Local".to_owned(),
            harness_kind: "pi".to_owned(),
            title: title.to_owned(),
            kind: SidebarSessionKind::Main,
            parent_session_id: None,
            folder_key: SidebarFolderKey {
                endpoint_id: "local".to_owned(),
                identity: SidebarFolderIdentity::Path("/work/app".to_owned()),
            },
            folder_label: Some("app".to_owned()),
            cwd: Some("/work/app".to_owned()),
            activity: ThreadActivity {
                status: "idle".to_owned(),
                is_stale: false,
            },
            updated_at_ms: 1_000,
            pinned: false,
            application_pinned: false,
            harness_pinned: false,
            can_unpin: true,
            archived: false,
            application_archived: false,
            harness_archived: false,
            can_unarchive: false,
            search_snippet: None,
        }
    }

    #[test]
    fn sidebar_brand_name_is_configurable_and_optional_slots_mount_on_demand() {
        let mut surface = SidebarSurface::new();
        assert_eq!(surface.brand_name(), None);
        assert!(surface.show_brand_header());

        let mut host = ContentHost::with_actions(surface.content()).expect("sidebar host");
        let model = SidebarViewModel {
            projection: empty_projection(),
            selected_session: None,
            show_endpoint_badges: false,
        };
        surface.sync(&mut host, &model, ResponsiveWidthMode::Expanded);

        let brand = host
            .get(SIDEBAR_BRAND_LABEL_ID)
            .and_then(|c| c.component::<TextContent>())
            .expect("brand label")
            .text()
            .to_owned();
        assert_eq!(brand, "Threads");
        assert!(!brand.contains("Tekes"));

        for always_mounted in [SIDEBAR_NEW_BTN_ID, SIDEBAR_OPEN_PROJECT_BTN_ID] {
            assert!(
                host.get(always_mounted).is_some(),
                "P11 sidebar control {always_mounted:?} must be mounted by default"
            );
        }
        assert!(
            host.get(SIDEBAR_SEARCH_ID).is_none(),
            "P11 search input must start collapsed"
        );
        assert!(
            host.get(SIDEBAR_PROJECTS_HEADER_ID).is_none(),
            "P11 must not render standalone '对话'/'Threads' toolbar row"
        );
        assert!(
            host.get(SIDEBAR_SEARCH_TOGGLE_BTN_ID).is_none(),
            "P11 search toggle moved to window Toolbar"
        );
        assert!(
            host.get(SIDEBAR_VIEW_MENU_ID).is_none(),
            "P11 group/sort menu moved to window Toolbar"
        );
        assert!(
            host.get(SIDEBAR_NEW_SHORTCUT_ID).is_none(),
            "New thread button must not display ⌘N shortcut (⌘N belongs to New Window)"
        );
        let new_btn = host
            .get(SIDEBAR_NEW_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .expect("new thread button");
        assert!(
            !new_btn.help().unwrap_or_default().0.contains("⌘N"),
            "New thread tooltip must not mention ⌘N"
        );
        assert_eq!(new_btn.variant(), ButtonVariant::Quiet);

        let _ = render_host(&mut host, 240.0, 720.0);
        let new_btn_frame = host.get(SIDEBAR_NEW_BTN_ID).unwrap().frame();
        assert_eq!(new_btn_frame.min_x(), 8.0);
        assert_eq!(new_btn_frame.max_x(), 232.0);
        assert_eq!(
            new_btn_frame.size.height, 32.0,
            "New thread button keeps 32pt primary navigation action height (resting fill removed in TekesUI)"
        );
        let open_proj_frame = host.get(SIDEBAR_OPEN_PROJECT_BTN_ID).unwrap().frame();
        assert_eq!(open_proj_frame.min_x(), 8.0);
        assert_eq!(open_proj_frame.max_x(), 232.0);
        assert_eq!(open_proj_frame.size.height, 28.0);

        let root = host
            .get(SIDEBAR_ROOT_ID)
            .and_then(|c| c.component::<StackContent>())
            .expect("sidebar root stack");
        let root_ids: Vec<ComponentId> = root.children().iter().map(|c| c.id()).collect();
        for optional_slot in [
            SIDEBAR_SEARCH_SLOT_ID,
            SIDEBAR_SEARCH_STATUS_SLOT_ID,
            SIDEBAR_PAGINATION_SLOT_ID,
            SIDEBAR_ARCHIVED_NOTICE_ROW_ID,
            SIDEBAR_RENAME_ROW_ID,
            SIDEBAR_CONNECTION_SLOT_ID,
        ] {
            assert!(
                !root_ids.contains(&optional_slot),
                "inactive optional slot {optional_slot:?} should not be permanently mounted"
            );
        }

        // Enabling connection banner mounts only that optional slot; search remains inline.
        let status = SidebarConnectionStatus {
            endpoint_id: "local".to_owned(),
            message: "unconfigured".to_owned(),
            can_reconnect: true,
        };
        surface.sync_connection_status(&mut host, Some(&status));
        let root = host
            .get(SIDEBAR_ROOT_ID)
            .and_then(|c| c.component::<StackContent>())
            .expect("sidebar root stack");
        let root_ids: Vec<ComponentId> = root.children().iter().map(|c| c.id()).collect();
        assert!(root_ids.contains(&SIDEBAR_CONNECTION_SLOT_ID));

        let status_text = host
            .get(SIDEBAR_CONNECTION_TEXT_ID)
            .and_then(|c| c.component::<TextContent>())
            .expect("connection text")
            .text()
            .to_owned();
        assert!(!status_text.to_lowercase().contains("unconfigured"));

        let retry = host
            .get(SIDEBAR_RETRY_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .expect("offline retry button");
        assert_eq!(retry.variant(), ButtonVariant::Secondary);

        // Configurable brand header & ZhHans localization.
        let mut zh_surface = SidebarSurface::localized(AgentLocale::ZhHans).with_brand_name("Acme");
        let mut zh_host = ContentHost::with_actions(zh_surface.content()).expect("zh sidebar");
        zh_surface.sync(&mut zh_host, &model, ResponsiveWidthMode::Expanded);
        let brand = zh_host
            .get(SIDEBAR_BRAND_LABEL_ID)
            .and_then(|c| c.component::<TextContent>())
            .expect("brand label")
            .text()
            .to_owned();
        assert_eq!(brand, "Acme");

        zh_surface.set_show_brand_header(false);
        zh_surface.sync(&mut zh_host, &model, ResponsiveWidthMode::Expanded);
        let header_row = zh_host
            .get(SIDEBAR_TOP_BAR_ID)
            .and_then(|c| c.component::<StackContent>())
            .expect("top bar stack");
        assert!(
            header_row
                .children()
                .iter()
                .all(|c| c.id() != SIDEBAR_BRAND_WRAP_ID)
        );
    }

    #[test]
    fn sidebar_folder_group_chrome_trailing_status_and_quiet_empty_action() {
        let mut surface = SidebarSurface::new();
        let mut host = ContentHost::with_actions(surface.content()).expect("sidebar host");
        let mut proj = empty_projection();
        let long_title = "Very long session title that keeps going well past sixty four characters so it must be ellipsized cleanly";
        let mut running = make_session("s1", long_title);
        running.activity.status = "running".to_owned();
        proj.groups.push(SidebarGroup {
            key: SidebarGroupKey::Folder(SidebarFolderKey {
                endpoint_id: "local".to_owned(),
                identity: SidebarFolderIdentity::Path("/work/app".to_owned()),
            }),
            label: "app".to_owned(),
            workspace_path: Some("/work/app".to_owned()),
            workspace_id: Some("ws-app".to_owned()),
            project_id: None,
            folders: Vec::new(),
            collapsed: false,
            items: vec![running],
        });
        proj.groups.push(SidebarGroup {
            key: SidebarGroupKey::Folder(SidebarFolderKey {
                endpoint_id: "local".to_owned(),
                identity: SidebarFolderIdentity::Path("/work/empty".to_owned()),
            }),
            label: "empty-project".to_owned(),
            workspace_path: Some("/work/empty".to_owned()),
            workspace_id: Some("ws-empty".to_owned()),
            project_id: None,
            folders: Vec::new(),
            collapsed: false,
            items: Vec::new(),
        });

        let mut model = SidebarViewModel {
            projection: proj,
            selected_session: None,
            show_endpoint_badges: false,
        };
        surface.sync(&mut host, &model, ResponsiveWidthMode::Expanded);
        let (_, rendered) = render_host(&mut host, 260.0, 720.0);

        let g0 = &surface.mounted_groups[0];
        assert!(g0.is_folder);
        let folder_icon = host
            .get(g0.folder_icon_id)
            .and_then(|c| c.component::<IconContent>())
            .expect("expanded folder icon");
        assert_eq!(folder_icon.glyph().name, "tekes-folder-open");

        let create_btn = host
            .get(g0.create_btn_id)
            .and_then(|c| c.component::<Button>())
            .expect("folder trailing + button");
        assert_eq!(create_btn.variant(), ButtonVariant::Quiet);

        // No redundant leading tekes-side-chat or static leading tekes-progress on running thread;
        // TekesUI renders a single rotating tekes-progress in the trailing slot and hides pin / … actions.
        let s1_key = surface.id_to_key[&SessionAddress {
            endpoint_id: "local".to_owned(),
            session_id: "s1".to_owned(),
        }];
        let decor_base = SIDEBAR_ROW_DECOR_BASE + s1_key.0 * 12;
        assert!(
            host.get(ComponentId(decor_base + 1)).is_none(),
            "ordinary thread must not render redundant leading side-chat icon"
        );
        assert!(
            host.get(ComponentId(decor_base + 7)).is_none(),
            "running thread must not render static leading tekes-progress icon"
        );
        assert_eq!(
            rendered
                .drawn_icons
                .iter()
                .filter(|name| name.as_str() == "tekes-progress")
                .count(),
            1,
            "running thread must render exactly one tekes-progress icon: {:?}",
            rendered.drawn_icons
        );
        let s1_list = host
            .get(g0.list_id)
            .and_then(|c| c.component::<KeyedSelectableListContent>())
            .expect("app group list");
        let s1_parts = s1_list.semantic_parts();
        assert!(
            s1_parts.iter().any(|p| {
                p.semantics.role == ContentRole::ListItem
                    && p.semantics.name == long_title
                    && p.semantics.value.as_deref() == Some("Running")
            }),
            "running row must preserve title in semantics.name and expose Running in semantics.value: {:?}",
            s1_parts
                .iter()
                .map(|p| (p.semantics.role, &p.semantics.name, &p.semantics.value))
                .collect::<Vec<_>>()
        );
        assert!(
            !s1_parts.iter().any(|p| {
                p.semantics.role == ContentRole::Button
                    && (p.semantics.name.contains("Pin")
                        || p.semantics.name.contains("Thread actions"))
            }),
            "running row must hide pin and … button AX parts: {:?}",
            s1_parts
                .iter()
                .map(|p| (p.semantics.role, &p.semantics.name))
                .collect::<Vec<_>>()
        );

        // Clicking trailing + emits CreateThreadInWorkspace.
        let create_mount = host.get(g0.create_btn_id).unwrap().mount_identity();
        let intents = surface.handle_actions(
            &mut host,
            None,
            &[ContentActionRecord {
                action: tekes_ui_controls::composition::ContentAction {
                    target: g0.create_btn_id,
                    kind: ContentActionKind::Activate,
                    source: ContentActionSource::Pointer,
                },
                mount: create_mount,
                payload: None,
            }],
        );
        assert!(matches!(
            intents.as_slice(),
            [SidebarIntent::CreateThreadInWorkspace { path, .. }] if path == "/work/app"
        ));

        // Collapsing folder toggles folder icon from open to closed.
        model.projection.groups[0].collapsed = true;
        surface.sync(&mut host, &model, ResponsiveWidthMode::Expanded);
        let folder_icon = host
            .get(surface.mounted_groups[0].folder_icon_id)
            .and_then(|c| c.component::<IconContent>())
            .expect("collapsed folder icon");
        assert_eq!(folder_icon.glyph().name, "tekes-folder");

        assert!(
            rendered.shaped_labels.iter().any(|t| t == long_title),
            "the single-line label shaper must receive the complete title: {:?}",
            rendered.shaped_labels
        );

        // Empty project renders ONLY its header row + fixed '+' (no "暂无对话" filler row),
        // and its trailing '+' still dispatches CreateThreadInWorkspace to /work/empty.
        let g1 = &surface.mounted_groups[1];
        assert!(
            host.get(g1.empty_hint_id).is_none(),
            "empty project must not render a filler 'No threads yet' row"
        );
        let empty_create_mount = host.get(g1.create_btn_id).unwrap().mount_identity();
        let empty_intents = surface.handle_actions(
            &mut host,
            None,
            &[ContentActionRecord {
                action: tekes_ui_controls::composition::ContentAction {
                    target: g1.create_btn_id,
                    kind: ContentActionKind::Activate,
                    source: ContentActionSource::Pointer,
                },
                mount: empty_create_mount,
                payload: None,
            }],
        );
        assert!(matches!(
            empty_intents.as_slice(),
            [SidebarIntent::CreateThreadInWorkspace { path, .. }] if path == "/work/empty"
        ));
    }

    #[test]
    fn sidebar_page8_axes_hold_at_240_and_224_with_overflow_and_locales() {
        let m = NavigationMetrics::current();
        for locale in [AgentLocale::ZhHans, AgentLocale::En] {
            for pane_w in [240.0_f32, 224.0_f32] {
                let mut surface = SidebarSurface::localized(locale).with_show_brand_header(false);
                let mut host = ContentHost::with_actions(surface.content()).expect("sidebar host");
                let mut proj = empty_projection();
                let mut items = Vec::new();
                for i in 0..16 {
                    let mut s = make_session(
                        &format!("s-{i}"),
                        &format!("Thread {i} with long title for overflow verification"),
                    );
                    if i == 0 {
                        s.pinned = true;
                        s.activity.status = "running".to_owned();
                    } else if i == 1 {
                        s.kind = SidebarSessionKind::DurableFork;
                        s.activity.status = "waitingForInput".to_owned();
                    }
                    items.push(s);
                }
                proj.groups.push(SidebarGroup {
                    key: SidebarGroupKey::Folder(SidebarFolderKey {
                        endpoint_id: "local".to_owned(),
                        identity: SidebarFolderIdentity::Path("/work/alpha".to_owned()),
                    }),
                    label: "Alpha Studio".to_owned(),
                    workspace_path: Some("/work/alpha".to_owned()),
                    workspace_id: Some("ws-alpha".to_owned()),
                    project_id: None,
                    folders: Vec::new(),
                    collapsed: false,
                    items,
                });
                let vm = SidebarViewModel {
                    projection: proj,
                    selected_session: Some(SessionAddress {
                        endpoint_id: "local".to_owned(),
                        session_id: "s-0".to_owned(),
                    }),
                    show_endpoint_badges: false,
                };
                surface.sync(&mut host, &vm, ResponsiveWidthMode::Expanded);
                let _ = render_host(&mut host, pane_w, 340.0);

                let new_f = host.get(SIDEBAR_NEW_BTN_ID).unwrap().frame();
                let open_f = host.get(SIDEBAR_OPEN_PROJECT_BTN_ID).unwrap().frame();
                let settings_f = host.get(SIDEBAR_SETTINGS_BTN_ID).unwrap().frame();
                let plus_f = host
                    .get(surface.mounted_groups[0].create_btn_id)
                    .unwrap()
                    .frame();
                let disc_f = host.get(surface.mounted_groups[0].disc_id).unwrap().frame();

                assert!(host.get(SIDEBAR_PROJECTS_HEADER_ID).is_none());
                assert!(host.get(SIDEBAR_SEARCH_TOGGLE_BTN_ID).is_none());
                assert!(host.get(SIDEBAR_VIEW_MENU_ID).is_none());
                assert_eq!(new_f.size.height, 32.0);
                assert_eq!(new_f.size.width, pane_w - 16.0);
                assert_eq!(open_f.size.height, 28.0);
                assert_eq!(open_f.size.width, pane_w - 16.0);
                assert_eq!(settings_f.size.height, 28.0);
                assert_eq!(settings_f.size.width, pane_w - 16.0);
                assert!(
                    (plus_f.center().x - m.trailing_center(pane_w)).abs() < 0.01,
                    "trailing drift at w={pane_w}: plus={}",
                    plus_f.center().x
                );
                let delta = disc_f.min_y() - open_f.max_y();
                assert!(
                    (0.0..=16.0).contains(&delta),
                    "open_project->first project gap at w={pane_w}: {delta}"
                );
                let wait_key = surface.id_to_key[&SessionAddress {
                    endpoint_id: "local".to_owned(),
                    session_id: "s-1".to_owned(),
                }];
                let wait_icon = host
                    .get(ComponentId(SIDEBAR_ROW_DECOR_BASE + wait_key.0 * 12 + 7))
                    .and_then(|c| c.component::<IconContent>())
                    .expect("waitingForInput row must keep leading status icon");
                assert_eq!(wait_icon.glyph().name, "tekes-warning-fill");
            }
        }

        // Verify short & very long running titles BOTH stay 28pt tall, omit static leading
        // tekes-progress, show exactly one rotating tekes-progress per row in trailing slot,
        // and keep titles clear of the trailing slot (with and without multi-endpoint badges).
        for show_badges in [false, true] {
            for pane_w in [240.0_f32, 224.0_f32] {
                let mut surface =
                    SidebarSurface::localized(AgentLocale::ZhHans).with_show_brand_header(false);
                let mut host = ContentHost::with_actions(surface.content()).expect("sidebar host");
                let mut proj = empty_projection();
                let mut short_run = make_session("s-short", "Hi");
                short_run.activity.status = "running".to_owned();
                let long_name = "超长虚构会话标题用于验证窄栏单行尾省略截断后仍不换行且不挤压右侧状态图标 with extra trailing words";
                let mut long_run = make_session("s-long", long_name);
                long_run.activity.status = "running".to_owned();
                proj.groups.push(SidebarGroup {
                    key: SidebarGroupKey::Folder(SidebarFolderKey {
                        endpoint_id: "local".to_owned(),
                        identity: SidebarFolderIdentity::Path("/work/beta".to_owned()),
                    }),
                    label: "Beta Service".to_owned(),
                    workspace_path: Some("/work/beta".to_owned()),
                    workspace_id: Some("ws-beta".to_owned()),
                    project_id: None,
                    folders: Vec::new(),
                    collapsed: false,
                    items: vec![short_run, long_run],
                });
                let vm = SidebarViewModel {
                    projection: proj,
                    selected_session: None,
                    show_endpoint_badges: show_badges,
                };
                surface.sync(&mut host, &vm, ResponsiveWidthMode::Expanded);
                let (_, rendered_run) = render_host(&mut host, pane_w, 340.0);

                for sid in ["s-short", "s-long"] {
                    let key = surface.id_to_key[&SessionAddress {
                        endpoint_id: "local".to_owned(),
                        session_id: sid.to_owned(),
                    }];
                    let row_f = host
                        .get(ComponentId(SIDEBAR_ROW_BASE + key.0))
                        .unwrap()
                        .frame();
                    let title_f = host
                        .get(ComponentId(SIDEBAR_ROW_DECOR_BASE + key.0 * 12 + 2))
                        .unwrap()
                        .frame();
                    assert_eq!(
                        row_f.size.height, 28.0,
                        "row {sid} wrapped at w={pane_w}, badges={show_badges}: h={}",
                        row_f.size.height
                    );
                    assert!(
                        host.get(ComponentId(SIDEBAR_ROW_DECOR_BASE + key.0 * 12 + 7))
                            .is_none(),
                        "running row {sid} must not mount static leading tekes-progress at w={pane_w}, badges={show_badges}"
                    );
                    assert!(
                        title_f.max_x() < m.trailing_center(pane_w) - m.icon_size * 0.5,
                        "running row {sid} title overlaps trailing progress slot at w={pane_w}, badges={show_badges}: title_max_x={}",
                        title_f.max_x()
                    );
                }
                assert_eq!(
                    rendered_run
                        .drawn_icons
                        .iter()
                        .filter(|name| name.as_str() == "tekes-progress")
                        .count(),
                    2,
                    "each running row must draw exactly one tekes-progress icon: {:?}",
                    rendered_run.drawn_icons
                );
                let list_node = host
                    .get(surface.mounted_groups[0].list_id)
                    .and_then(|c| c.component::<KeyedSelectableListContent>())
                    .unwrap();
                let parts = list_node.semantic_parts();
                for expected_name in ["Hi", long_name] {
                    assert!(
                        parts.iter().any(|p| {
                            p.semantics.role == ContentRole::ListItem
                                && p.semantics.name == expected_name
                                && p.semantics.value.as_deref() == Some("进行中")
                        }),
                        "running row `{expected_name}` must keep original name and expose 进行中 in semantics.value"
                    );
                }
                assert!(
                    !parts.iter().any(|p| {
                        p.semantics.role == ContentRole::Button
                            && (p.semantics.name.contains("置顶")
                                || p.semantics.name.contains("对话操作"))
                    }),
                    "running rows must hide pin and … AX buttons"
                );
                assert!(
                    list_node
                        .model()
                        .snapshot()
                        .items
                        .iter()
                        .any(|i| i.name == long_name),
                    "full untruncated semantic name must be preserved"
                );
            }
        }
    }

    #[test]
    fn page9_collapsible_search_escape_ime_and_menu_safety() {
        let mut surface =
            SidebarSurface::localized(AgentLocale::ZhHans).with_show_brand_header(false);
        let mut host = ContentHost::with_actions(surface.content()).expect("sidebar host");
        host.set_window_active(true);
        let vm = SidebarViewModel {
            projection: empty_projection(),
            selected_session: None,
            show_endpoint_badges: false,
        };
        surface.sync(&mut host, &vm, ResponsiveWidthMode::Expanded);
        let _ = render_host(&mut host, 240.0, 420.0);

        // Search hidden by default; no inline toggle/menu/caption row inside sidebar.
        assert!(!surface.search_open());
        assert!(host.get(SIDEBAR_SEARCH_ID).is_none());
        assert!(host.get(SIDEBAR_SEARCH_TOGGLE_BTN_ID).is_none());
        assert!(host.get(SIDEBAR_VIEW_MENU_ID).is_none());
        assert!(host.get(SIDEBAR_PROJECTS_HEADER_ID).is_none());

        // Open search via toolbar toggle API -> mounts & focuses search.
        let intents = surface.set_search_open(&mut host, true, true);
        assert!(intents.is_empty());
        assert!(surface.search_open());
        assert!(host.get(SIDEBAR_SEARCH_ID).is_some());
        assert_eq!(host.focused(), Some(SIDEBAR_SEARCH_ID));
        let _ = render_host(&mut host, 240.0, 420.0);

        // Search sits BELOW "打开项目" (no standalone "对话" row above it).
        let open_f = host.get(SIDEBAR_OPEN_PROJECT_BTN_ID).unwrap().frame();
        let search_f = host.get(SIDEBAR_SEARCH_ID).unwrap().frame();
        assert!(
            search_f.min_y() >= open_f.max_y() - 0.01,
            "search {:?} must expand below open project {:?}",
            search_f,
            open_f
        );

        // IME preedit consumes Escape without closing search.
        host.event(&tekes_ui_controls::composition::ContentEvent::Preedit {
            text: "ni".into(),
            selection: 2..2,
            clauses: Vec::new(),
            replacement: None,
        });
        host.event(&tekes_ui_controls::composition::ContentEvent::Key {
            key: tekes_ui_controls::ControlKey::Escape,
            down: true,
        });
        let intents = surface.drain_deferred_intents(&mut host, None);
        assert!(intents.is_empty());
        assert!(surface.search_open());
        assert!(host.get(SIDEBAR_SEARCH_ID).is_some());

        // Type real query.
        host.event(&tekes_ui_controls::composition::ContentEvent::Commit {
            text: "清单".into(),
            replacement: None,
        });
        let intents = surface.handle_actions(&mut host, None, &[]);
        assert_eq!(intents, vec![SidebarIntent::SearchChanged("清单".into())]);

        // Escape inside focused search clears query and collapses search.
        host.focus(Some(SIDEBAR_SEARCH_ID), true);
        host.event(&tekes_ui_controls::composition::ContentEvent::Key {
            key: tekes_ui_controls::ControlKey::Escape,
            down: true,
        });
        let intents = surface.drain_deferred_intents(&mut host, None);
        assert_eq!(intents, vec![SidebarIntent::SearchChanged(String::new())]);
        assert!(!surface.search_open());
        assert!(host.get(SIDEBAR_SEARCH_ID).is_none());
    }

    #[test]
    fn page9_sections_divider_counts_and_flat_ungrouped_headerless() {
        let mut surface =
            SidebarSurface::localized(AgentLocale::ZhHans).with_show_brand_header(false);
        let mut host = ContentHost::with_actions(surface.content()).expect("sidebar host");

        let mut pin = make_session("p1", "发布检查清单");
        pin.pinned = true;
        let mut s1 = make_session("s1", "Alpha Thread");
        s1.activity.status = "running".to_owned();

        // 1. Folder + 1 pin -> Pinned header (no '+'), hairline divider, folder header ('+'), no standalone "对话" row.
        let mut proj = empty_projection();
        proj.pinned = Some(SidebarGroup {
            key: SidebarGroupKey::Pinned,
            label: "Pinned".into(),
            workspace_path: None,
            workspace_id: None,
            project_id: None,
            folders: Vec::new(),
            collapsed: false,
            items: vec![pin.clone()],
        });
        proj.groups.push(SidebarGroup {
            key: SidebarGroupKey::Folder(SidebarFolderKey {
                endpoint_id: "local".into(),
                identity: SidebarFolderIdentity::Path("/work/alpha".into()),
            }),
            label: "Alpha Studio".into(),
            workspace_path: Some("/work/alpha".into()),
            workspace_id: Some("ws-a".into()),
            project_id: None,
            folders: Vec::new(),
            collapsed: false,
            items: vec![s1.clone()],
        });
        let vm = SidebarViewModel {
            projection: proj,
            selected_session: None,
            show_endpoint_badges: false,
        };
        surface.sync(&mut host, &vm, ResponsiveWidthMode::Expanded);
        let _ = render_host(&mut host, 240.0, 420.0);
        assert!(host.get(SIDEBAR_PROJECTS_CAPTION_ID).is_none());
        assert!(host.get(SIDEBAR_PINNED_DIVIDER_ID).is_some());
        assert_eq!(surface.mounted_groups[0].key, SidebarGroupKey::Pinned);
        assert!(surface.mounted_groups[0].has_header);
        assert!(host.get(surface.mounted_groups[0].create_btn_id).is_none());

        // 2. Collapsed Pinned shows count "1" right next to "置顶" (not pushed to far right).
        let mut collapsed_proj = vm.projection.clone();
        collapsed_proj.pinned.as_mut().unwrap().collapsed = true;
        surface.sync(
            &mut host,
            &SidebarViewModel {
                projection: collapsed_proj,
                selected_session: None,
                show_endpoint_badges: false,
            },
            ResponsiveWidthMode::Expanded,
        );
        let _ = render_host(&mut host, 240.0, 420.0);
        let title_f = host
            .get(surface.mounted_groups[0].title_id)
            .unwrap()
            .frame();
        let count_node = host.get(surface.mounted_groups[0].count_id).unwrap();
        assert_eq!(count_node.component::<TextContent>().unwrap().text(), "1");
        let count_f = count_node.frame();
        assert!(
            count_f.min_x() - title_f.max_x() < 12.0,
            "count {:?} must sit tightly next to title {:?}",
            count_f,
            title_f
        );

        // 3. Ungrouped + pinned -> "置顶" + "其他对话", no divider, toolbar still "对话".
        let mut none_pin_proj = empty_projection();
        none_pin_proj.group_by = SidebarGroupBy::None;
        none_pin_proj.pinned = Some(SidebarGroup {
            key: SidebarGroupKey::Pinned,
            label: "Pinned".into(),
            workspace_path: None,
            workspace_id: None,
            project_id: None,
            folders: Vec::new(),
            collapsed: false,
            items: vec![pin],
        });
        none_pin_proj.groups.push(SidebarGroup {
            key: SidebarGroupKey::All,
            label: "Other threads".into(),
            workspace_path: None,
            workspace_id: None,
            project_id: None,
            folders: Vec::new(),
            collapsed: false,
            items: vec![s1.clone()],
        });
        surface.sync(
            &mut host,
            &SidebarViewModel {
                projection: none_pin_proj,
                selected_session: None,
                show_endpoint_badges: false,
            },
            ResponsiveWidthMode::Expanded,
        );
        assert!(host.get(SIDEBAR_PINNED_DIVIDER_ID).is_none());
        assert_eq!(surface.mounted_groups[1].label, "其他对话");
        assert!(surface.mounted_groups[1].has_header);

        // 4. Ungrouped without pinned -> flat headerless list.
        let mut flat_proj = empty_projection();
        flat_proj.group_by = SidebarGroupBy::None;
        flat_proj.groups.push(SidebarGroup {
            key: SidebarGroupKey::All,
            label: "Threads".into(),
            workspace_path: None,
            workspace_id: None,
            project_id: None,
            folders: Vec::new(),
            collapsed: false,
            items: vec![s1],
        });
        surface.sync(
            &mut host,
            &SidebarViewModel {
                projection: flat_proj,
                selected_session: None,
                show_endpoint_badges: false,
            },
            ResponsiveWidthMode::Expanded,
        );
        assert!(!surface.mounted_groups[0].has_header);
        assert!(host.get(surface.mounted_groups[0].disc_id).is_none());
        assert!(host.get(surface.mounted_groups[0].list_id).is_some());
        assert!(host.get(SIDEBAR_PROJECTS_CAPTION_ID).is_none());
    }

    #[test]
    fn search_status_panel_preserves_pointer_up_on_clear_and_settings() {
        use tekes_ui_controls::composition::{
            ContentEvent, PointerButton, PointerEvent, PointerPhase,
        };

        let mut surface = SidebarSurface::localized(AgentLocale::En).with_show_brand_header(false);
        let mut host = ContentHost::with_actions(surface.content()).expect("sidebar host");
        host.set_window_active(true);

        let vm = SidebarViewModel {
            projection: empty_projection(),
            selected_session: None,
            show_endpoint_badges: false,
        };
        surface.sync(&mut host, &vm, ResponsiveWidthMode::Expanded);
        let _ = surface.set_search_open(&mut host, true, true);
        let _ = render_host(&mut host, 240.0, 640.0);

        host.event(&ContentEvent::Commit {
            text: "sidebar-focus-56".into(),
            replacement: None,
        });
        let intents = surface.handle_actions(&mut host, None, &[]);
        assert_eq!(
            intents,
            vec![SidebarIntent::SearchChanged("sidebar-focus-56".into())]
        );

        // Mount the rounded search status card (`PanelContent`) so `requires_curve_geometry()` is true.
        let status = SidebarSearchStatusModel {
            query: "sidebar-focus-56".into(),
            searching: false,
            has_more_remote: false,
            retryable_failures: Vec::new(),
            local_only_endpoints: vec!["unconfigured".into()],
            body_search_endpoints: Vec::new(),
            body_hit_count: 0,
        };
        surface.sync_search_status(&mut host, Some(&status));
        let _ = render_host(&mut host, 240.0, 640.0);
        assert!(
            host.requires_curve_geometry(),
            "search status card must exercise curve-geometry pointer capture path"
        );

        let ptr = |phase, pos| {
            ContentEvent::Pointer(PointerEvent {
                position: pos,
                phase,
                button: Some(PointerButton::Primary),
                modifiers: Default::default(),
                click_count: 1,
            })
        };

        // 1. Click Clear button inside SearchFieldContent.
        let search_node = host
            .semantics()
            .into_iter()
            .find(|n| n.id == SIDEBAR_SEARCH_ID)
            .expect("search semantic node");
        let clear_frame = search_node
            .parts
            .iter()
            .find(|p| p.semantics.name == "Clear")
            .expect("Clear part on search field")
            .frame;
        let clear_pt = clear_frame.center();
        host.event(&ptr(PointerPhase::Down, clear_pt));
        let records = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, None, &records);
        assert!(
            host.pointer_capture().is_some(),
            "handle_actions after PointerDown must not invalidate curve geometry or drop Clear capture"
        );
        host.event(&ptr(PointerPhase::Up, clear_pt));
        let records = host.drain_action_records();
        let intents = surface.handle_actions(&mut host, None, &records);
        assert!(
            intents.contains(&SidebarIntent::SearchChanged(String::new())),
            "Clear PointerUp must emit SearchChanged(\"\"), got {intents:?}"
        );

        // Re-render before clicking Settings.
        surface.sync_search_status(&mut host, Some(&status));
        let _ = render_host(&mut host, 240.0, 640.0);

        // 2. Click Settings button in footer while search + status Panel remain mounted.
        let settings_pt = host.get(SIDEBAR_SETTINGS_BTN_ID).unwrap().frame().center();
        host.event(&ptr(PointerPhase::Down, settings_pt));
        let records = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, None, &records);
        assert!(
            host.pointer_capture().is_some(),
            "handle_actions after PointerDown must not invalidate curve geometry or drop Settings capture"
        );
        host.event(&ptr(PointerPhase::Up, settings_pt));
        let records = host.drain_action_records();
        let intents = surface.handle_actions(&mut host, None, &records);
        assert!(
            intents.contains(&SidebarIntent::OpenSettings),
            "Settings PointerUp must emit OpenSettings, got {intents:?}"
        );
    }

    #[test]
    fn p12_session_menu_parity_axes_target_lock_and_project_form() {
        use tekes_ui_controls::composition::{
            ContentEvent, PointerButton, PointerEvent, PointerPhase,
        };

        let mut surface =
            SidebarSurface::localized(AgentLocale::ZhHans).with_show_brand_header(false);
        let mut host = ContentHost::with_actions(surface.content()).expect("sidebar host");
        host.set_window_active(true);

        let mut pinned_running = make_session("sid-pin", "已置顶运行中");
        pinned_running.pinned = true;
        pinned_running.activity.status = "running".to_owned();
        let unselected = make_session("sid-unselected", "未选中的对话");
        let mut harness_archived = make_session("sid-ro", "后端归档只读");
        harness_archived.archived = true;
        harness_archived.harness_archived = true;

        let mut proj = empty_projection();
        proj.pinned = Some(SidebarGroup {
            key: SidebarGroupKey::Pinned,
            label: "置顶".to_owned(),
            workspace_path: None,
            workspace_id: None,
            project_id: None,
            folders: Vec::new(),
            collapsed: false,
            items: vec![pinned_running.clone()],
        });
        proj.groups.push(SidebarGroup {
            key: SidebarGroupKey::Folder(SidebarFolderKey {
                endpoint_id: "local".to_owned(),
                identity: SidebarFolderIdentity::Path("/work/alpha".to_owned()),
            }),
            label: "Alpha".to_owned(),
            workspace_path: Some("/work/alpha".to_owned()),
            workspace_id: Some("proj-alpha".to_owned()),
            project_id: Some("proj-alpha".to_owned()),
            folders: vec!["/work/alpha".to_owned()],
            collapsed: false,
            items: vec![unselected.clone()],
        });
        proj.groups.push(SidebarGroup {
            key: SidebarGroupKey::Folder(SidebarFolderKey {
                endpoint_id: "local".to_owned(),
                identity: SidebarFolderIdentity::Path("/work/empty".to_owned()),
            }),
            label: "Empty".to_owned(),
            workspace_path: Some("/work/empty".to_owned()),
            workspace_id: Some("proj-empty".to_owned()),
            project_id: Some("proj-empty".to_owned()),
            folders: vec!["/work/empty".to_owned()],
            collapsed: false,
            items: Vec::new(),
        });
        proj.show_archived = true;
        proj.archived = Some(SidebarGroup {
            key: SidebarGroupKey::Archived,
            label: "已归档".to_owned(),
            workspace_path: None,
            workspace_id: None,
            project_id: None,
            folders: Vec::new(),
            collapsed: false,
            items: vec![harness_archived.clone()],
        });
        let vm = SidebarViewModel {
            projection: proj.clone(),
            selected_session: Some(pinned_running.address.clone()),
            show_endpoint_badges: false,
        };
        surface.sync(&mut host, &vm, ResponsiveWidthMode::Expanded);
        let rendered = render_host(&mut host, 240.0, 640.0);

        // 1. P14 axes: Thread `…` aligns with Project `+` (W - 22pt) and Thread `[pin]`
        // aligns with Project `…` (W - 50pt); pinned row keeps trailing `tekes-pinned`
        // (no duplicate leading pin) AND leading `tekes-progress` status icon.
        let alpha_group = &surface.mounted_groups[1];
        let empty_group = &surface.mounted_groups[2];
        assert!(host.get(empty_group.empty_hint_id).is_none());
        let project_more_center = host
            .get(alpha_group.more_btn_id)
            .unwrap()
            .frame()
            .center()
            .x;
        let project_plus_center = host
            .get(alpha_group.create_btn_id)
            .unwrap()
            .frame()
            .center()
            .x;
        assert!(
            (project_plus_center - (240.0 - 22.0)).abs() <= 0.5,
            "project + must stay at W-22: {project_plus_center}"
        );
        let list_node = host
            .semantics()
            .into_iter()
            .find(|n| n.id == alpha_group.list_id)
            .expect("alpha list semantics");
        let trailing_part = list_node
            .parts
            .iter()
            .find(|p| p.semantics.name.contains("对话操作"))
            .expect("session trailing more action part");
        let pin_part = list_node
            .parts
            .iter()
            .find(|p| p.semantics.name.contains("置顶"))
            .expect("session trailing pin action part");
        let session_more_center = trailing_part.frame.center().x;
        let session_pin_center = pin_part.frame.center().x;
        assert!(
            (project_plus_center - session_more_center).abs() <= 0.5,
            "project + ({project_plus_center}) and session … ({session_more_center}) must align on W-22"
        );
        assert!(
            (project_more_center - (240.0 - 50.0)).abs() <= 0.5
                && (session_pin_center - project_more_center).abs() <= 0.5,
            "project … ({project_more_center}) and session pin ({session_pin_center}) must align on W-50"
        );
        let pin_key = surface.id_to_key[&pinned_running.address];
        let pin_row_id = ComponentId(SIDEBAR_ROW_BASE + pin_key.0);
        assert!(
            host.get(ComponentId(SIDEBAR_ROW_DECOR_BASE + pin_key.0 * 12 + 7))
                .is_none(),
            "pinned running row must not mount static leading tekes-progress icon"
        );
        assert_eq!(
            rendered
                .1
                .drawn_icons
                .iter()
                .filter(|name| name.as_str() == "tekes-progress")
                .count(),
            1,
            "pinned running row must draw exactly one tekes-progress icon: {:?}",
            rendered.1.drawn_icons
        );
        assert_eq!(
            rendered
                .1
                .drawn_icons
                .iter()
                .filter(|name| name.as_str() == "tekes-pinned")
                .count(),
            0,
            "pinned running row must hide trailing tekes-pinned while progress spinner is active: {:?}",
            rendered.1.drawn_icons
        );
        let pinned_list_node = host
            .semantics()
            .into_iter()
            .find(|n| n.id == surface.mounted_groups[0].list_id)
            .expect("pinned list semantics");
        assert!(
            pinned_list_node.parts.iter().any(|p| {
                p.semantics.role == ContentRole::ListItem
                    && p.semantics.name == "已置顶运行中"
                    && p.semantics.value.as_deref() == Some("进行中")
            }),
            "pinned running row must keep original name and expose 进行中 in semantics.value"
        );
        assert!(
            !pinned_list_node.parts.iter().any(|p| {
                p.semantics.role == ContentRole::Button
                    && (p.semantics.name.contains("置顶") || p.semantics.name.contains("对话操作"))
            }),
            "pinned running row must hide pin and … AX buttons"
        );

        // Right-click menu on the pinned running row remains available and closes on Escape.
        let pin_row_center_y = host.get(pin_row_id).unwrap().frame().center().y;
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: tekes_ui_scene::Point::new(80.0, pin_row_center_y),
            phase: PointerPhase::Down,
            button: Some(PointerButton::Secondary),
            modifiers: Default::default(),
            click_count: 1,
        }));
        let _ = host.drain_action_records();
        let pinned_menu_id = surface.mounted_groups[0].list_menu_id;
        assert!(
            surface
                .row_context_menus
                .keys()
                .copied()
                .chain(std::iter::once(pinned_menu_id))
                .any(|mid| {
                    host.get(mid)
                        .and_then(|c| c.component::<MenuContent>())
                        .is_some_and(MenuContent::is_open)
                }),
            "right-click on pinned running row must open context menu"
        );
        let _ = host.event(&ContentEvent::Key {
            key: tekes_ui_controls::ControlKey::Escape,
            down: true,
        });
        let _ = host.drain_action_records();

        // Transition pinned running -> idle restores single trailing tekes-pinned (no duplicate leading pin)
        // and clears tekes-progress; returning to running hides both actions again.
        let mut proj_pin_idle = proj.clone();
        proj_pin_idle.pinned.as_mut().unwrap().items[0]
            .activity
            .status = "idle".to_owned();
        surface.sync(
            &mut host,
            &SidebarViewModel {
                projection: proj_pin_idle,
                selected_session: Some(pinned_running.address.clone()),
                show_endpoint_badges: false,
            },
            ResponsiveWidthMode::Expanded,
        );
        let rendered_idle = render_host(&mut host, 240.0, 640.0);
        assert_eq!(
            rendered_idle
                .1
                .drawn_icons
                .iter()
                .filter(|name| name.as_str() == "tekes-pinned")
                .count(),
            1,
            "pinned idle row must show exactly one trailing tekes-pinned icon: {:?}",
            rendered_idle.1.drawn_icons
        );
        assert_eq!(
            rendered_idle
                .1
                .drawn_icons
                .iter()
                .filter(|name| name.as_str() == "tekes-progress")
                .count(),
            0,
            "pinned idle row must clear tekes-progress icon: {:?}",
            rendered_idle.1.drawn_icons
        );
        let pinned_idle_node = host
            .semantics()
            .into_iter()
            .find(|n| n.id == surface.mounted_groups[0].list_id)
            .expect("pinned idle list semantics");
        assert!(
            pinned_idle_node.parts.iter().any(|p| {
                p.semantics.role == ContentRole::ListItem
                    && p.semantics.name == "已置顶运行中"
                    && p.semantics.value.is_none()
            }),
            "pinned idle row must clear semantics.value"
        );
        assert!(
            pinned_idle_node
                .parts
                .iter()
                .any(|p| p.semantics.name.contains("取消置顶")),
            "pinned idle row must restore unpin action"
        );
        assert!(
            pinned_idle_node
                .parts
                .iter()
                .any(|p| p.semantics.name.contains("对话操作")),
            "pinned idle row must restore … action"
        );

        surface.sync(&mut host, &vm, ResponsiveWidthMode::Expanded);
        let rendered_rerun = render_host(&mut host, 240.0, 640.0);
        assert_eq!(
            rendered_rerun
                .1
                .drawn_icons
                .iter()
                .filter(|name| name.as_str() == "tekes-progress")
                .count(),
            1,
            "pinned row returning to running must draw tekes-progress again: {:?}",
            rendered_rerun.1.drawn_icons
        );
        assert_eq!(
            rendered_rerun
                .1
                .drawn_icons
                .iter()
                .filter(|name| name.as_str() == "tekes-pinned")
                .count(),
            0,
            "pinned row returning to running must hide tekes-pinned again: {:?}",
            rendered_rerun.1.drawn_icons
        );
        let pinned_rerun_node = host
            .semantics()
            .into_iter()
            .find(|n| n.id == surface.mounted_groups[0].list_id)
            .expect("pinned rerun list semantics");
        assert!(pinned_rerun_node.parts.iter().any(|p| {
            p.semantics.role == ContentRole::ListItem
                && p.semantics.name == "已置顶运行中"
                && p.semantics.value.as_deref() == Some("进行中")
        }));

        // 2. Unified session menu entries & icons for normal, pinned, and harness-archived rows.
        let normal_state = SessionMenuState {
            pinned: false,
            harness_pinned: false,
            can_unpin: true,
            archived: false,
            application_archived: false,
            harness_archived: false,
            can_unarchive: false,
        };
        let pinned_state = SessionMenuState {
            pinned: true,
            ..normal_state
        };
        let ro_state = SessionMenuState {
            pinned: false,
            harness_pinned: false,
            can_unpin: true,
            archived: true,
            application_archived: false,
            harness_archived: true,
            can_unarchive: false,
        };
        let labels_of = |entries: &[MenuEntry]| -> Vec<(String, bool)> {
            entries
                .iter()
                .map(|e| match e {
                    MenuEntry::Item {
                        label, disabled, ..
                    } => (label.clone(), *disabled),
                    MenuEntry::Separator => ("---".to_owned(), false),
                    other => panic!("unexpected menu entry {other:?}"),
                })
                .collect()
        };
        assert_eq!(
            labels_of(&SidebarSurface::session_menu_entries(
                AgentLocale::ZhHans,
                normal_state
            )),
            vec![
                ("置顶".to_owned(), false),
                ("重命名".to_owned(), false),
                ("复制标题".to_owned(), false),
                ("复制会话 ID".to_owned(), false),
                ("---".to_owned(), false),
                ("归档对话".to_owned(), false),
            ]
        );
        assert_eq!(
            labels_of(&SidebarSurface::session_menu_entries(
                AgentLocale::ZhHans,
                pinned_state
            ))[0],
            ("取消置顶".to_owned(), false)
        );
        assert_eq!(
            labels_of(&SidebarSurface::session_menu_entries(
                AgentLocale::ZhHans,
                ro_state
            ))[5],
            ("由后端归档（无法取消）".to_owned(), true)
        );

        // 3. Clicking trailing `…` on UNSELECTED row opens menu without stealing selection;
        // right-click uses the exact same menu ID and entries.
        let more_pt = trailing_part.frame.center();
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: more_pt,
            phase: PointerPhase::Down,
            button: Some(PointerButton::Primary),
            modifiers: Default::default(),
            click_count: 1,
        }));
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: more_pt,
            phase: PointerPhase::Up,
            button: Some(PointerButton::Primary),
            modifiers: Default::default(),
            click_count: 1,
        }));
        let records = host.drain_action_records();
        let intents = surface.handle_actions(&mut host, Some(&pinned_running.address), &records);
        assert!(
            !intents
                .iter()
                .any(|i| matches!(i, SidebarIntent::SelectSession(_))),
            "clicking … must not steal selection: {intents:?}"
        );
        let open_menu_id = surface
            .row_context_menus
            .keys()
            .copied()
            .find(|mid| {
                host.get(*mid)
                    .and_then(|c| c.component::<MenuContent>())
                    .is_some_and(MenuContent::is_open)
            })
            .expect("clicking trailing … must open session context menu");
        assert_eq!(
            surface
                .row_context_menus
                .get(&open_menu_id)
                .map(|s| s.address.session_id.as_str()),
            Some("sid-unselected")
        );

        // Render menu so semantic parts are populated, then press 复制会话 ID via real MenuContent AXPress!
        let _ = render_host(&mut host, 240.0, 640.0);
        let copy_id_part = host
            .get(open_menu_id)
            .and_then(|c| c.component::<MenuContent>())
            .unwrap()
            .semantic_parts()
            .into_iter()
            .find(|p| p.semantics.name == "复制会话 ID")
            .expect("复制会话 ID item in open menu")
            .index;
        assert!(
            host.accessibility_action(
                open_menu_id,
                Some(copy_id_part),
                tekes_ui_controls::composition::AccessibilityAction::Press,
            )
            .activated
        );
        let records = host.drain_action_records();
        let copy_id_intents =
            surface.handle_actions(&mut host, Some(&pinned_running.address), &records);
        assert_eq!(
            copy_id_intents,
            vec![SidebarIntent::CopyText("sid-unselected".to_owned())]
        );

        // Right-click same unselected row -> opens same menu ID; Esc closes it.
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: tekes_ui_scene::Point::new(80.0, trailing_part.frame.center().y),
            phase: PointerPhase::Down,
            button: Some(PointerButton::Secondary),
            modifiers: Default::default(),
            click_count: 1,
        }));
        let _ = host.drain_action_records();
        assert!(
            host.get(open_menu_id)
                .and_then(|c| c.component::<MenuContent>())
                .is_some_and(MenuContent::is_open),
            "right-click must open the exact same session menu"
        );
        let _ = render_host(&mut host, 240.0, 640.0);
        let copy_title_part = host
            .get(open_menu_id)
            .and_then(|c| c.component::<MenuContent>())
            .unwrap()
            .semantic_parts()
            .into_iter()
            .find(|p| p.semantics.name == "复制标题")
            .expect("复制标题 item in right-click menu")
            .index;
        assert!(
            host.accessibility_action(
                open_menu_id,
                Some(copy_title_part),
                tekes_ui_controls::composition::AccessibilityAction::Press,
            )
            .activated
        );
        let records = host.drain_action_records();
        let copy_title_intents =
            surface.handle_actions(&mut host, Some(&pinned_running.address), &records);
        assert_eq!(
            copy_title_intents,
            vec![SidebarIntent::CopyText("未选中的对话".to_owned())]
        );

        // Open again and dismiss via Escape.
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: more_pt,
            phase: PointerPhase::Down,
            button: Some(PointerButton::Primary),
            modifiers: Default::default(),
            click_count: 1,
        }));
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: more_pt,
            phase: PointerPhase::Up,
            button: Some(PointerButton::Primary),
            modifiers: Default::default(),
            click_count: 1,
        }));
        assert!(
            host.get(open_menu_id)
                .and_then(|c| c.component::<MenuContent>())
                .is_some_and(MenuContent::is_open)
        );
        let _ = host.event(&ContentEvent::Key {
            key: tekes_ui_controls::ControlKey::Escape,
            down: true,
        });
        assert!(
            !host
                .get(open_menu_id)
                .and_then(|c| c.component::<MenuContent>())
                .is_some_and(MenuContent::is_open)
        );

        // Removing the row clears its target lookup / rejects stale mount.
        let mut proj_removed = proj.clone();
        proj_removed.groups[0].items.clear();
        surface.sync(
            &mut host,
            &SidebarViewModel {
                projection: proj_removed,
                selected_session: Some(pinned_running.address.clone()),
                show_endpoint_badges: false,
            },
            ResponsiveWidthMode::Expanded,
        );
        assert!(!surface.row_context_menus.contains_key(&open_menu_id));

        // 5. Project create form & cancel leave no empty shell; edit form deduplicates folders.
        surface.open_create_project_form(
            &mut host,
            "local".to_owned(),
            "/work/new-proj".to_owned(),
        );
        assert!(host.get(SIDEBAR_PROJECT_FORM_PANEL_ID).is_some());
        surface.add_folder_to_project_form(&mut host, "/work/new-proj".to_owned());
        surface.add_folder_to_project_form(&mut host, "/work/new-proj-2".to_owned());
        assert_eq!(surface.project_form.as_ref().unwrap().folders.len(), 2);
        surface.set_project_form_error(&mut host, Some("conflict".to_owned()));
        assert_eq!(
            surface.project_form.as_ref().unwrap().error.as_deref(),
            Some("conflict")
        );
        // Real PointerDown -> handle_actions -> PointerUp -> handle_actions on Cancel must keep
        // pointer capture alive (no spurious get_mut on HoverRevealContent) and close the form.
        let _ = render_host(&mut host, 240.0, 640.0);
        let cancel_pt = host
            .get(SIDEBAR_PROJECT_FORM_CANCEL_BTN_ID)
            .unwrap()
            .frame()
            .center();
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: cancel_pt,
            phase: PointerPhase::Down,
            button: Some(PointerButton::Primary),
            modifiers: Default::default(),
            click_count: 1,
        }));
        let down_records = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, Some(&pinned_running.address), &down_records);
        assert!(
            host.pointer_capture().is_some(),
            "handle_actions after PointerDown on Cancel must preserve pointer capture"
        );
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: cancel_pt,
            phase: PointerPhase::Up,
            button: Some(PointerButton::Primary),
            modifiers: Default::default(),
            click_count: 1,
        }));
        let up_records = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, Some(&pinned_running.address), &up_records);
        assert!(
            host.get(SIDEBAR_PROJECT_FORM_PANEL_ID).is_none(),
            "real Cancel click must close the project form"
        );

        // 6. Real project `…` click -> open project menu -> real Edit project… click emits RequestEditProject!
        let _ = render_host(&mut host, 240.0, 640.0);
        let alpha_more_id = surface.mounted_groups[1].more_btn_id;
        let alpha_proj_menu_id = surface.mounted_groups[1].project_menu_id;
        let proj_more_pt = host.get(alpha_more_id).unwrap().frame().center();
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: proj_more_pt,
            phase: PointerPhase::Down,
            button: Some(PointerButton::Primary),
            modifiers: Default::default(),
            click_count: 1,
        }));
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: proj_more_pt,
            phase: PointerPhase::Up,
            button: Some(PointerButton::Primary),
            modifiers: Default::default(),
            click_count: 1,
        }));
        let records = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, Some(&pinned_running.address), &records);
        let _ = render_host(&mut host, 240.0, 640.0);
        assert!(
            host.get(alpha_proj_menu_id)
                .and_then(|c| c.component::<MenuContent>())
                .is_some_and(MenuContent::is_open),
            "clicking project … must open project menu"
        );
        let edit_part = host
            .get(alpha_proj_menu_id)
            .and_then(|c| c.component::<MenuContent>())
            .unwrap()
            .semantic_parts()
            .into_iter()
            .find(|p| p.semantics.name == "编辑项目…")
            .expect("编辑项目… in project menu");
        let edit_pt = edit_part.frame.center();
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: edit_pt,
            phase: PointerPhase::Down,
            button: Some(PointerButton::Primary),
            modifiers: Default::default(),
            click_count: 1,
        }));
        let down_recs = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, Some(&pinned_running.address), &down_recs);
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: edit_pt,
            phase: PointerPhase::Up,
            button: Some(PointerButton::Primary),
            modifiers: Default::default(),
            click_count: 1,
        }));
        let up_recs = host.drain_action_records();
        let edit_intents =
            surface.handle_actions(&mut host, Some(&pinned_running.address), &up_recs);
        assert!(
            edit_intents
                .iter()
                .any(|i| matches!(i, SidebarIntent::RequestEditProject { .. })),
            "clicking 编辑项目… must emit RequestEditProject, got {edit_intents:?}"
        );
    }

    #[test]
    fn archived_projects_panel_disambiguates_same_parent_same_name_entries() {
        let mut surface = SidebarSurface::localized(AgentLocale::ZhHans);
        let mut host = ContentHost::with_actions(surface.content()).expect("host");
        surface.open_archived_projects_panel(
            &mut host,
            vec![
                SidebarArchivedProjectItem {
                    project_id: "p1".into(),
                    endpoint_id: "ep1".into(),
                    name: "SharedName".into(),
                    primary_folder: "/tmp/parent-xyz/shared-one".into(),
                },
                SidebarArchivedProjectItem {
                    project_id: "p2".into(),
                    endpoint_id: "ep1".into(),
                    name: "SharedName".into(),
                    primary_folder: "/tmp/parent-xyz/shared-two".into(),
                },
                SidebarArchivedProjectItem {
                    project_id: "p3".into(),
                    endpoint_id: "ep1".into(),
                    name: "Unique".into(),
                    primary_folder: "/tmp/parent-xyz/unique".into(),
                },
            ],
        );
        let name0 = host
            .get(ComponentId(SIDEBAR_ARCHIVED_PROJECT_ROW_BASE + 1))
            .unwrap()
            .component::<TextContent>()
            .unwrap()
            .text()
            .to_owned();
        let name1 = host
            .get(ComponentId(SIDEBAR_ARCHIVED_PROJECT_ROW_BASE + 5))
            .unwrap()
            .component::<TextContent>()
            .unwrap()
            .text()
            .to_owned();
        let name2 = host
            .get(ComponentId(SIDEBAR_ARCHIVED_PROJECT_ROW_BASE + 9))
            .unwrap()
            .component::<TextContent>()
            .unwrap()
            .text()
            .to_owned();
        assert_eq!(name0, "#1 shared-one · SharedName");
        assert_eq!(name1, "#2 shared-two · SharedName");
        assert_eq!(name2, "Unique");
        let btn0 = host
            .get(ComponentId(SIDEBAR_ARCHIVED_PROJECT_ROW_BASE + 2))
            .unwrap()
            .component::<Button>()
            .unwrap();
        let btn1 = host
            .get(ComponentId(SIDEBAR_ARCHIVED_PROJECT_ROW_BASE + 6))
            .unwrap()
            .component::<Button>()
            .unwrap();
        assert_eq!(
            btn0.accessible_name(),
            "恢复项目 #1 shared-one · SharedName"
        );
        assert_eq!(
            btn1.accessible_name(),
            "恢复项目 #2 shared-two · SharedName"
        );
        assert_eq!(btn0.help_text(), Some("/tmp/parent-xyz/shared-one"));
        assert_eq!(btn1.help_text(), Some("/tmp/parent-xyz/shared-two"));
    }

    #[test]
    fn p13_module2_project_header_hover_has_no_background_quad_at_240_and_224() {
        use tekes_ui_controls::composition::ContentEvent;
        use tekes_ui_scene::{Point, Primitive, Rect};

        let header_quad_count = |scene: &tekes_ui_scene::Scene, disc_rect: Rect| -> usize {
            scene
                .primitives()
                .iter()
                .filter(|p| {
                    let Primitive::Quad(q) = p else {
                        return false;
                    };
                    q.fill.a > 0.001
                        && q.rect.intersection(&disc_rect).is_some()
                        && q.rect.size.height >= disc_rect.size.height * 0.5
                        && q.rect.size.width >= 8.0
                })
                .count()
        };
        let rect_quad_count = |scene: &tekes_ui_scene::Scene, target: Rect| -> usize {
            scene
                .primitives()
                .iter()
                .filter(|p| {
                    let Primitive::Quad(q) = p else {
                        return false;
                    };
                    q.fill.a > 0.001
                        && q.rect.intersection(&target).is_some()
                        && q.rect.size.width <= target.size.width + 4.0
                        && q.rect.size.height <= target.size.height + 4.0
                })
                .count()
        };

        for width in [240.0_f32, 224.0_f32] {
            let mut surface = SidebarSurface::localized(AgentLocale::ZhHans);
            let mut host = ContentHost::with_actions(surface.content()).expect("host");
            host.set_window_active(true);
            let s1 = make_session("s1", "普通对话项");
            let mut proj = empty_projection();
            proj.groups.push(SidebarGroup {
                key: SidebarGroupKey::Folder(SidebarFolderKey {
                    endpoint_id: "local".to_owned(),
                    identity: SidebarFolderIdentity::Path("/work/app".to_owned()),
                }),
                label: "Alpha".to_owned(),
                workspace_path: Some("/work/app".to_owned()),
                workspace_id: Some("ws-alpha".to_owned()),
                project_id: Some("proj-alpha".to_owned()),
                folders: vec!["/work/app".to_owned()],
                collapsed: false,
                items: vec![s1.clone()],
            });
            let vm = SidebarViewModel {
                projection: proj,
                selected_session: None,
                show_endpoint_badges: false,
            };
            surface.sync(&mut host, &vm, ResponsiveWidthMode::Expanded);
            let (rest_scene, _) = render_host(&mut host, width, 640.0);

            let g = &surface.mounted_groups[0];
            let disc_rect = host.get(g.disc_id).unwrap().frame();
            let icon_rect = host.get(g.folder_icon_id).unwrap().frame();
            let title_rect = host.get(g.title_id).unwrap().frame();
            let more_rect = host.get(g.more_btn_id).unwrap().frame();
            let plus_rect = host.get(g.create_btn_id).unwrap().frame();
            let row_id = ComponentId(SIDEBAR_ROW_BASE + surface.id_to_key[&s1.address].0);
            let row_rect = host.get(row_id).unwrap().frame();

            assert!(
                (disc_rect.size.height - 28.0).abs() <= 0.5,
                "project header stays 28pt at {width}"
            );
            assert_eq!(
                header_quad_count(&rest_scene, disc_rect),
                0,
                "project header must have zero quads at rest ({width}pt)"
            );

            // Hovering folder icon, title, and trailing gap inside header must never paint a wash slab.
            let gap_pt = Point::new(disc_rect.max_x() - 6.0, disc_rect.center().y);
            for (label, pt) in [
                ("folder_icon", icon_rect.center()),
                ("title", title_rect.center()),
                ("gap", gap_pt),
            ] {
                let _ = host.event(&ContentEvent::PointerMove(pt));
                let (hov_scene, _) = render_host(&mut host, width, 640.0);
                assert_eq!(
                    header_quad_count(&hov_scene, disc_rect),
                    0,
                    "project header must have zero hover fill on {label} ({width}pt)"
                );
            }

            // Hovering trailing `…` and `＋` must keep their own independent hover feedback
            // without spilling a wash slab onto the header disclosure area.
            let _ = host.event(&ContentEvent::PointerMove(more_rect.center()));
            let (more_scene, _) = render_host(&mut host, width, 640.0);
            assert_eq!(header_quad_count(&more_scene, disc_rect), 0);
            assert!(
                rect_quad_count(&more_scene, more_rect) > 0,
                "project … button must retain independent hover feedback ({width}pt)"
            );

            let _ = host.event(&ContentEvent::PointerMove(plus_rect.center()));
            let (plus_scene, _) = render_host(&mut host, width, 640.0);
            assert_eq!(header_quad_count(&plus_scene, disc_rect), 0);
            assert!(
                rect_quad_count(&plus_scene, plus_rect) > 0,
                "project + button must retain independent hover feedback ({width}pt)"
            );

            // Ordinary session row must still paint hover fill.
            let _ = host.event(&ContentEvent::PointerMove(row_rect.center()));
            let (row_scene, _) = render_host(&mut host, width, 640.0);
            assert!(
                rect_quad_count(&row_scene, row_rect) > 0,
                "ordinary session row must still paint hover fill ({width}pt)"
            );
        }
    }

    #[test]
    fn p13_module1_focus_session_drives_highlight_auto_expand_reveal_and_guards() {
        let make_ep_session = |ep: &str,
                               id: &str,
                               title: &str,
                               folder: &str,
                               pinned: bool,
                               archived: bool,
                               harness_archived: bool| {
            let mut item = make_session(id, title);
            item.address = SessionAddress {
                endpoint_id: ep.to_owned(),
                session_id: id.to_owned(),
            };
            item.folder_key = SidebarFolderKey {
                endpoint_id: ep.to_owned(),
                identity: SidebarFolderIdentity::Path(folder.to_owned()),
            };
            item.cwd = Some(folder.to_owned());
            item.pinned = pinned;
            item.archived = archived;
            item.application_archived = archived && !harness_archived;
            item.harness_archived = harness_archived;
            item
        };

        let mut surface = SidebarSurface::localized(AgentLocale::ZhHans);
        let mut host = ContentHost::with_actions(surface.content()).expect("host");
        host.set_window_active(true);

        let a_s1 = make_ep_session(
            "ep1",
            "shared-id",
            "A Ep1 Shared",
            "/work/a",
            false,
            false,
            false,
        );
        let mut a_fillers = vec![a_s1.clone()];
        for i in 0..10 {
            a_fillers.push(make_ep_session(
                "ep1",
                &format!("a-{i}"),
                &format!("A {i}"),
                "/work/a",
                false,
                false,
                false,
            ));
        }
        let b_s1 = make_ep_session(
            "ep2",
            "shared-id",
            "B Ep2 Shared",
            "/work/b",
            false,
            false,
            false,
        );
        let mut b_items = Vec::new();
        for i in 0..12 {
            b_items.push(make_ep_session(
                "ep2",
                &format!("b-{i}"),
                &format!("B {i}"),
                "/work/b",
                false,
                false,
                false,
            ));
        }
        b_items.push(b_s1.clone());
        let p_item = make_ep_session(
            "ep1",
            "pin-1",
            "Pinned Thread",
            "/work/a",
            true,
            false,
            false,
        );
        let arch_app = make_ep_session(
            "ep1",
            "arch-app",
            "App Archived",
            "/work/a",
            false,
            true,
            false,
        );
        let arch_harness = make_ep_session(
            "ep1",
            "arch-h",
            "Harness Archived",
            "/work/a",
            false,
            true,
            true,
        );

        let build_proj = |b_collapsed: bool, show_archived: bool| -> SidebarProjection {
            let mut proj = empty_projection();
            proj.show_archived = show_archived;
            proj.pinned = Some(SidebarGroup {
                key: SidebarGroupKey::Pinned,
                label: "Pinned".to_owned(),
                workspace_path: None,
                workspace_id: None,
                project_id: None,
                folders: Vec::new(),
                collapsed: false,
                items: vec![p_item.clone()],
            });
            proj.groups.push(SidebarGroup {
                key: SidebarGroupKey::Folder(SidebarFolderKey {
                    endpoint_id: "ep1".to_owned(),
                    identity: SidebarFolderIdentity::Path("/work/a".to_owned()),
                }),
                label: "Project A".to_owned(),
                workspace_path: Some("/work/a".to_owned()),
                workspace_id: Some("ws-a".to_owned()),
                project_id: None,
                folders: vec!["/work/a".to_owned()],
                collapsed: false,
                items: a_fillers.clone(),
            });
            proj.groups.push(SidebarGroup {
                key: SidebarGroupKey::Folder(SidebarFolderKey {
                    endpoint_id: "ep2".to_owned(),
                    identity: SidebarFolderIdentity::Path("/work/b".to_owned()),
                }),
                label: "Project B".to_owned(),
                workspace_path: Some("/work/b".to_owned()),
                workspace_id: Some("ws-b".to_owned()),
                project_id: None,
                folders: vec!["/work/b".to_owned()],
                collapsed: b_collapsed,
                items: b_items.clone(),
            });
            if show_archived {
                proj.archived = Some(SidebarGroup {
                    key: SidebarGroupKey::Archived,
                    label: "Archived".to_owned(),
                    workspace_path: None,
                    workspace_id: None,
                    project_id: None,
                    folders: Vec::new(),
                    collapsed: true,
                    items: vec![arch_app.clone(), arch_harness.clone()],
                });
            }
            proj
        };

        // 1. Start on A (ep1/shared-id), B collapsed.
        let vm_a = SidebarViewModel {
            projection: build_proj(true, false),
            selected_session: Some(a_s1.address.clone()),
            show_endpoint_badges: true,
        };
        surface.sync(&mut host, &vm_a, ResponsiveWidthMode::Expanded);
        let _ = render_host(&mut host, 240.0, 320.0);
        let diag_a = surface.selection_diagnostics(&host);
        assert_eq!(diag_a.selected_list_rows.len(), 1);
        assert_eq!(diag_a.selected_list_rows[0].1, a_s1.address);
        assert!(surface.take_pending_auto_expand().is_none());

        // 2. Switch Focus to deep row in collapsed Project B with SAME session_id on ep2!
        let vm_b = SidebarViewModel {
            projection: build_proj(true, false),
            selected_session: Some(b_s1.address.clone()),
            show_endpoint_badges: true,
        };
        surface.sync(&mut host, &vm_b, ResponsiveWidthMode::Expanded);
        let expand = surface
            .take_pending_auto_expand()
            .expect("must request one-shot expand for B");
        match expand {
            SidebarIntent::SetGroupCollapsed { group, collapsed } => {
                assert!(!collapsed);
                assert_eq!(
                    group,
                    SidebarGroupKey::Folder(SidebarFolderKey {
                        endpoint_id: "ep2".to_owned(),
                        identity: SidebarFolderIdentity::Path("/work/b".to_owned()),
                    })
                );
            }
            other => panic!("unexpected intent {other:?}"),
        }
        // Apply expand & render so reveal scrolls B's deep row into viewport.
        let vm_b_open = SidebarViewModel {
            projection: build_proj(false, false),
            selected_session: Some(b_s1.address.clone()),
            show_endpoint_badges: true,
        };
        surface.sync(&mut host, &vm_b_open, ResponsiveWidthMode::Expanded);
        let _ = render_host(&mut host, 240.0, 320.0);
        assert!(surface.try_reveal_selected_row(&mut host));
        let _ = render_host(&mut host, 240.0, 320.0);
        let diag_b = surface.selection_diagnostics(&host);
        assert_eq!(
            diag_b.selected_list_rows.len(),
            1,
            "exactly one row highlighted across all lists"
        );
        assert_eq!(
            diag_b.selected_list_rows[0].1, b_s1.address,
            "must match full (ep2, shared-id)"
        );
        assert!(
            diag_b.scroll_offset_y > 0.0,
            "must minimally scroll deep row into view"
        );
        let row_f = diag_b.target_row_frame.expect("row frame");
        let vp_f = diag_b.scroll_viewport.expect("scroll viewport");
        assert!(
            row_f[1] >= vp_f[1] - 1.0 && row_f[1] + row_f[3] <= vp_f[1] + vp_f[3] + 1.0,
            "target row {row_f:?} must be visible inside scroll viewport {vp_f:?}"
        );

        // 3. Manual collapse of B must NOT be fought by subsequent syncs!
        let b_disc_trigger = surface.mounted_groups[2].trigger_id;
        let b_disc = host
            .get_mut(surface.mounted_groups[2].disc_id)
            .and_then(|c| c.component_mut::<DisclosureContent>())
            .unwrap();
        let _ = b_disc.set_expanded(true);
        let vm_b_manual_closed = SidebarViewModel {
            projection: build_proj(true, false),
            selected_session: Some(b_s1.address.clone()),
            show_endpoint_badges: true,
        };
        surface.sync(
            &mut host,
            &vm_b_manual_closed,
            ResponsiveWidthMode::Expanded,
        );
        assert!(
            surface.take_pending_auto_expand().is_none(),
            "same selected session must NOT re-expand manually collapsed group"
        );
        let _ = b_disc_trigger;

        // 4. Pinned session highlights inside Pinned group.
        let vm_pin = SidebarViewModel {
            projection: build_proj(true, false),
            selected_session: Some(p_item.address.clone()),
            show_endpoint_badges: true,
        };
        surface.sync(&mut host, &vm_pin, ResponsiveWidthMode::Expanded);
        let diag_pin = surface.selection_diagnostics(&host);
        assert_eq!(diag_pin.selected_list_rows.len(), 1);
        assert_eq!(diag_pin.selected_list_rows[0].0, SidebarGroupKey::Pinned);
        assert_eq!(diag_pin.selected_list_rows[0].1, p_item.address);

        // 5. Archived hidden does NOT follow or auto-expand; archived shown follows app-archived only.
        let vm_arch_hidden = SidebarViewModel {
            projection: build_proj(true, false),
            selected_session: Some(arch_app.address.clone()),
            show_endpoint_badges: true,
        };
        surface.sync(&mut host, &vm_arch_hidden, ResponsiveWidthMode::Expanded);
        assert!(surface.take_pending_auto_expand().is_none());
        assert!(
            surface
                .selection_diagnostics(&host)
                .selected_list_rows
                .is_empty()
        );

        let vm_arch_shown = SidebarViewModel {
            projection: build_proj(true, true),
            selected_session: Some(arch_app.address.clone()),
            show_endpoint_badges: true,
        };
        surface.sync(&mut host, &vm_arch_shown, ResponsiveWidthMode::Expanded);
        assert!(matches!(
            surface.take_pending_auto_expand(),
            Some(SidebarIntent::SetGroupCollapsed {
                group: SidebarGroupKey::Archived,
                collapsed: false
            })
        ));
        let mut proj_arch_open = build_proj(true, true);
        proj_arch_open.archived.as_mut().unwrap().collapsed = false;
        let vm_arch_open = SidebarViewModel {
            projection: proj_arch_open,
            selected_session: Some(arch_app.address.clone()),
            show_endpoint_badges: true,
        };
        surface.sync(&mut host, &vm_arch_open, ResponsiveWidthMode::Expanded);
        let diag_arch = surface.selection_diagnostics(&host);
        assert_eq!(diag_arch.selected_list_rows.len(), 1);
        assert_eq!(diag_arch.selected_list_rows[0].0, SidebarGroupKey::Archived);
        assert_eq!(diag_arch.selected_list_rows[0].1, arch_app.address);

        // Harness-only archived must NOT be followed even when show_archived == true.
        let vm_arch_h = SidebarViewModel {
            projection: build_proj(true, true),
            selected_session: Some(arch_harness.address.clone()),
            show_endpoint_badges: true,
        };
        surface.sync(&mut host, &vm_arch_h, ResponsiveWidthMode::Expanded);
        assert!(surface.take_pending_auto_expand().is_none());
        assert!(
            surface
                .selection_diagnostics(&host)
                .selected_list_rows
                .is_empty()
        );

        // 6. New draft (selected_session == None) clears ALL highlights.
        let vm_draft = SidebarViewModel {
            projection: build_proj(false, false),
            selected_session: None,
            show_endpoint_badges: true,
        };
        surface.sync(&mut host, &vm_draft, ResponsiveWidthMode::Expanded);
        assert!(
            surface
                .selection_diagnostics(&host)
                .selected_list_rows
                .is_empty(),
            "new draft must clear old highlight completely"
        );

        // 7. Same-address group move: active session in Folder A gets pinned into COLLAPSED Pinned group.
        let vm_a_open = SidebarViewModel {
            projection: build_proj(false, false),
            selected_session: Some(a_s1.address.clone()),
            show_endpoint_badges: true,
        };
        surface.sync(&mut host, &vm_a_open, ResponsiveWidthMode::Expanded);
        assert!(surface.take_pending_auto_expand().is_none());
        let mut proj_pinned_collapsed = build_proj(false, false);
        let mut moved_a = a_s1.clone();
        moved_a.pinned = true;
        proj_pinned_collapsed.pinned.as_mut().unwrap().collapsed = true;
        proj_pinned_collapsed
            .pinned
            .as_mut()
            .unwrap()
            .items
            .push(moved_a);
        proj_pinned_collapsed.groups[0]
            .items
            .retain(|it| it.address != a_s1.address);
        let vm_a_pinned_closed = SidebarViewModel {
            projection: proj_pinned_collapsed.clone(),
            selected_session: Some(a_s1.address.clone()),
            show_endpoint_badges: true,
        };
        surface.sync(
            &mut host,
            &vm_a_pinned_closed,
            ResponsiveWidthMode::Expanded,
        );
        assert!(
            matches!(
                surface.take_pending_auto_expand(),
                Some(SidebarIntent::SetGroupCollapsed {
                    group: SidebarGroupKey::Pinned,
                    collapsed: false,
                })
            ),
            "pinning already-selected session into collapsed Pinned must auto-expand Pinned"
        );
        proj_pinned_collapsed.pinned.as_mut().unwrap().collapsed = false;
        let vm_a_pinned_open = SidebarViewModel {
            projection: proj_pinned_collapsed,
            selected_session: Some(a_s1.address.clone()),
            show_endpoint_badges: true,
        };
        surface.sync(&mut host, &vm_a_pinned_open, ResponsiveWidthMode::Expanded);
        let diag_moved = surface.selection_diagnostics(&host);
        assert_eq!(diag_moved.selected_list_rows.len(), 1);
        assert_eq!(diag_moved.selected_list_rows[0].0, SidebarGroupKey::Pinned);
        assert_eq!(diag_moved.selected_list_rows[0].1, a_s1.address);

        // 8. Reopening sidebar after switching from A to collapsed B while hidden expands & reveals B.
        surface.note_reopened();
        let vm_reopen_b = SidebarViewModel {
            projection: build_proj(true, false),
            selected_session: Some(b_s1.address.clone()),
            show_endpoint_badges: true,
        };
        surface.sync(&mut host, &vm_reopen_b, ResponsiveWidthMode::Expanded);
        assert!(matches!(
            surface.take_pending_auto_expand(),
            Some(SidebarIntent::SetGroupCollapsed {
                group: SidebarGroupKey::Folder(_),
                collapsed: false,
            })
        ));
        let vm_reopen_b_open = SidebarViewModel {
            projection: build_proj(false, false),
            selected_session: Some(b_s1.address.clone()),
            show_endpoint_badges: true,
        };
        surface.sync(&mut host, &vm_reopen_b_open, ResponsiveWidthMode::Expanded);
        assert!(
            surface.has_pending_reveal(),
            "pending reveal must remain true until layout & try_reveal_selected_row finish"
        );
        let _ = render_host(&mut host, 240.0, 320.0);
        assert!(surface.try_reveal_selected_row(&mut host));
        let _ = render_host(&mut host, 240.0, 320.0);
        let diag_reopen = surface.selection_diagnostics(&host);
        assert_eq!(diag_reopen.selected_list_rows.len(), 1);
        assert_eq!(diag_reopen.selected_list_rows[0].1, b_s1.address);
        assert!(!surface.has_pending_reveal());

        // 9. External search clear closes search and triggers re-reveal.
        let _ = surface.set_search_open(&mut host, true, false);
        surface.search_query = "Short".to_owned();
        surface.sync(&mut host, &vm_reopen_b_open, ResponsiveWidthMode::Expanded);
        surface.sync_external_search_query(&mut host, "");
        assert!(surface.search_query().is_empty());
        assert!(!surface.search_open());
        surface.sync(&mut host, &vm_reopen_b_open, ResponsiveWidthMode::Expanded);
        assert!(surface.has_pending_reveal());
        let _ = render_host(&mut host, 240.0, 320.0);
        assert!(surface.try_reveal_selected_row(&mut host));
        assert!(!surface.has_pending_reveal());
    }

    #[test]
    fn search_rows_reserve_trailing_more_action_clearance_at_224_and_240() {
        use tekes_ui_controls::composition::ContentEvent;
        use tekes_ui_scene::Point;

        let m = NavigationMetrics::current();
        for pane_w in [224.0_f32, 240.0_f32] {
            let mut surface = SidebarSurface::localized(AgentLocale::En);
            let mut host = ContentHost::with_actions(surface.content()).expect("host");
            host.set_window_active(true);

            let mut idle_hit = make_session("s-idle-hit", "Shared Incident Review");
            idle_hit.folder_label = Some("ProjectBeta".to_owned());
            idle_hit.endpoint_label = "TekesKernel".to_owned();
            idle_hit.search_snippet = Some(
                "beta incident captured amber-zephyr-719 alongside shared-pagination-needle during triage."
                    .to_owned(),
            );

            let mut running_hit = make_session("s-running-hit", "Shared Incident Review Running");
            running_hit.folder_label = Some("ProjectBeta".to_owned());
            running_hit.endpoint_label = "TekesKernel".to_owned();
            running_hit.activity.status = "running".to_owned();
            running_hit.search_snippet = Some(
                "alpha telemetry logged cobalt-prism-404 alongside shared-pagination-needle during deploy."
                    .to_owned(),
            );

            let mut proj = empty_projection();
            proj.groups.push(SidebarGroup {
                key: SidebarGroupKey::Folder(SidebarFolderKey {
                    endpoint_id: "local".to_owned(),
                    identity: SidebarFolderIdentity::Path("/work/beta".to_owned()),
                }),
                label: "ProjectBeta".to_owned(),
                workspace_path: Some("/work/beta".to_owned()),
                workspace_id: Some("ws-beta".to_owned()),
                project_id: None,
                folders: Vec::new(),
                collapsed: false,
                items: vec![idle_hit.clone(), running_hit.clone()],
            });
            let vm = SidebarViewModel {
                projection: proj,
                selected_session: Some(idle_hit.address.clone()),
                show_endpoint_badges: false,
            };
            surface.search_open = true;
            surface.search_query = "amber-zephyr-719".to_owned();
            surface.sync(&mut host, &vm, ResponsiveWidthMode::Expanded);
            let (_, rendered_search) = render_host(&mut host, pane_w, 480.0);
            let base_pin_count = rendered_search
                .drawn_icons
                .iter()
                .filter(|n| n.as_str() == "tekes-pin")
                .count();
            let base_more_count = rendered_search
                .drawn_icons
                .iter()
                .filter(|n| n.as_str() == "tekes-more")
                .count();
            assert_eq!(
                base_pin_count, 1,
                "only selected idle_hit should draw tekes-pin before hover at {pane_w}pt: {:?}",
                rendered_search.drawn_icons
            );
            assert_eq!(
                rendered_search
                    .drawn_icons
                    .iter()
                    .filter(|n| n.as_str() == "tekes-progress")
                    .count(),
                1,
                "running search row must draw exactly one tekes-progress icon at {pane_w}pt: {:?}",
                rendered_search.drawn_icons
            );

            for (label, item, has_status) in [
                ("idle_selected", &idle_hit, false),
                ("running", &running_hit, true),
            ] {
                let key = surface.id_to_key[&item.address];
                let decor_base = SIDEBAR_ROW_DECOR_BASE + key.0 * 12;
                let row_id = ComponentId(SIDEBAR_ROW_BASE + key.0);
                let row_f = host.get(row_id).unwrap().frame();
                let title_f = host.get(ComponentId(decor_base + 2)).unwrap().frame();
                let meta_f = host.get(ComponentId(decor_base + 5)).unwrap().frame();
                let snippet_f = host.get(ComponentId(decor_base + 6)).unwrap().frame();

                let list = host
                    .get(surface.mounted_groups[0].list_id)
                    .and_then(|c| c.component::<KeyedSelectableListContent>())
                    .expect("mounted list");
                let expected_pin_name = format!("Pin: {}", item.title);
                let trailing_min_x = if has_status {
                    assert!(
                        host.get(ComponentId(decor_base + 7)).is_none(),
                        "running search row must not mount static leading tekes-progress at {pane_w}pt"
                    );
                    assert!(
                        list.auxiliary_action_rect_for_row(row_id).is_none(),
                        "running search row must suppress auxiliary pin hit rect at {pane_w}pt"
                    );
                    assert!(
                        list.trailing_action_rect_for_row(row_id).is_none(),
                        "running search row must suppress trailing … hit rect at {pane_w}pt"
                    );
                    let parts = list.semantic_parts();
                    assert!(
                        parts.iter().any(|p| {
                            p.semantics.role == ContentRole::ListItem
                                && p.semantics.name == item.title
                                && p.semantics.value.as_deref() == Some("Running")
                        }),
                        "running search row must keep original name and expose Running in semantics.value at {pane_w}pt"
                    );
                    assert!(
                        !parts.iter().any(|p| {
                            p.semantics.role == ContentRole::Button
                                && (p.semantics.name == expected_pin_name
                                    || (p.semantics.name.contains("Thread actions")
                                        && p.semantics.name.contains(&item.title)))
                        }),
                        "running search row must hide pin and … AX buttons at {pane_w}pt"
                    );
                    m.trailing_center(pane_w) - m.icon_size * 0.5
                } else {
                    // Read the real trailing action trigger frame directly from TekesUI.
                    // Compare text bounds against the real leftmost trailing action (`[pin]`).
                    let pin_rect = list
                        .auxiliary_action_rect_for_row(row_id)
                        .expect("auxiliary pin rect");
                    let pin_part = list
                        .semantic_parts()
                        .into_iter()
                        .find(|n| {
                            n.semantics.role == ContentRole::Button
                                && n.semantics.name == expected_pin_name
                        })
                        .expect("published pin button SemanticPart");
                    assert!(
                        list.semantic_parts().iter().any(|p| {
                            p.semantics.role == ContentRole::ListItem
                                && p.semantics.name == item.title
                                && p.semantics.value.is_none()
                        }),
                        "{label} idle search row must have empty semantics.value at {pane_w}pt"
                    );
                    assert_eq!(
                        pin_part.frame, pin_rect,
                        "{label} published pin frame must match list.auxiliary_action_rect_for_row at {pane_w}pt"
                    );
                    let trailing_rect = list
                        .trailing_action_rect_for_row(row_id)
                        .expect("trailing action rect");
                    assert!(
                        (trailing_rect.center().x - m.trailing_center(pane_w)).abs() < 0.01,
                        "{label} trailing … must align on W-22 at {pane_w}pt: {}",
                        trailing_rect.center().x
                    );
                    assert!(
                        pin_rect.max_x() < trailing_rect.min_x(),
                        "{label} pin and … rects overlap at {pane_w}pt"
                    );
                    pin_part.frame.min_x()
                };

                assert!(
                    title_f.max_x() < trailing_min_x,
                    "{label} title overlaps trailing slot at {pane_w}pt: title_max_x={} trailing_min_x={}",
                    title_f.max_x(),
                    trailing_min_x
                );
                assert!(
                    meta_f.max_x() < trailing_min_x,
                    "{label} meta overlaps trailing slot at {pane_w}pt: meta_max_x={} trailing_min_x={}",
                    meta_f.max_x(),
                    trailing_min_x
                );
                assert!(
                    snippet_f.max_x() < trailing_min_x,
                    "{label} snippet overlaps trailing slot at {pane_w}pt: snippet_max_x={} trailing_min_x={}",
                    snippet_f.max_x(),
                    trailing_min_x
                );
                assert!(
                    trailing_min_x - snippet_f.max_x() >= 3.5,
                    "{label} snippet gap before trailing slot too tight at {pane_w}pt: gap={}",
                    trailing_min_x - snippet_f.max_x()
                );
                assert!(
                    snippet_f.size.width >= 90.0 && snippet_f.size.height >= 12.0,
                    "{label} snippet unreadable at {pane_w}pt: {:?}",
                    snippet_f
                );

                // Hovering must not reflow title, meta, or snippet frames, and must not reveal pin/… on running row.
                let _ = host.event(&ContentEvent::PointerMove(Point::new(
                    row_f.center().x,
                    row_f.center().y,
                )));
                let (_, hov) = render_host(&mut host, pane_w, 480.0);
                if has_status {
                    assert_eq!(
                        hov.drawn_icons
                            .iter()
                            .filter(|n| n.as_str() == "tekes-pin")
                            .count(),
                        base_pin_count,
                        "hovering running search row must not reveal an extra tekes-pin (only selected idle_hit has one) at {pane_w}pt: {:?}",
                        hov.drawn_icons
                    );
                    assert_eq!(
                        hov.drawn_icons
                            .iter()
                            .filter(|n| n.as_str() == "tekes-more")
                            .count(),
                        base_more_count,
                        "hovering running search row must not reveal an extra tekes-more at {pane_w}pt: {:?}",
                        hov.drawn_icons
                    );
                    assert_eq!(
                        hov.drawn_icons
                            .iter()
                            .filter(|n| n.as_str() == "tekes-progress")
                            .count(),
                        1,
                        "hovering running search row must keep exactly one tekes-progress at {pane_w}pt: {:?}",
                        hov.drawn_icons
                    );
                    let hov_list = host
                        .get(surface.mounted_groups[0].list_id)
                        .and_then(|c| c.component::<KeyedSelectableListContent>())
                        .expect("mounted list after hover");
                    assert!(hov_list.auxiliary_action_rect_for_row(row_id).is_none());
                    assert!(hov_list.trailing_action_rect_for_row(row_id).is_none());
                    let hov_parts = hov_list.semantic_parts();
                    assert!(hov_parts.iter().any(|p| {
                        p.semantics.role == ContentRole::ListItem
                            && p.semantics.name == item.title
                            && p.semantics.value.as_deref() == Some("Running")
                    }));
                    assert!(!hov_parts.iter().any(|p| {
                        p.semantics.role == ContentRole::Button
                            && (p.semantics.name == expected_pin_name
                                || (p.semantics.name.contains("Thread actions")
                                    && p.semantics.name.contains(&item.title)))
                    }));
                }
                assert_eq!(
                    host.get(ComponentId(decor_base + 2)).unwrap().frame(),
                    title_f
                );
                assert_eq!(
                    host.get(ComponentId(decor_base + 5)).unwrap().frame(),
                    meta_f
                );
                assert_eq!(
                    host.get(ComponentId(decor_base + 6)).unwrap().frame(),
                    snippet_f
                );
            }
        }
    }

    #[test]
    fn p14_trailing_pin_more_alignment_direct_toggle_and_multi_endpoint() {
        use tekes_ui_controls::composition::{
            ContentEvent, PointerButton, PointerEvent, PointerPhase,
        };
        use tekes_ui_scene::Point;

        for pane_w in [240.0_f32, 224.0_f32] {
            let mut surface = SidebarSurface::localized(AgentLocale::En);
            let mut host = ContentHost::with_actions(surface.content()).expect("host");
            host.set_window_active(true);

            let mut selected_a = make_session("same-id", "Alpha Selected");
            selected_a.address.endpoint_id = "ep-1".to_owned();
            selected_a.endpoint_label = "EP1".to_owned();

            let mut target_b = make_session("same-id", "Beta Unselected");
            target_b.address.endpoint_id = "ep-2".to_owned();
            target_b.endpoint_label = "EP2".to_owned();
            target_b.activity.status = "waitingForInput".to_owned();

            let mut proj = empty_projection();
            proj.groups.push(SidebarGroup {
                key: SidebarGroupKey::Folder(SidebarFolderKey {
                    endpoint_id: "ep-1".to_owned(),
                    identity: SidebarFolderIdentity::Path("/work/shared".to_owned()),
                }),
                label: "Shared".to_owned(),
                workspace_path: Some("/work/shared".to_owned()),
                workspace_id: Some("ws-shared".to_owned()),
                project_id: None,
                folders: Vec::new(),
                collapsed: false,
                items: vec![selected_a.clone(), target_b.clone()],
            });
            let vm = SidebarViewModel {
                projection: proj,
                selected_session: Some(selected_a.address.clone()),
                show_endpoint_badges: true,
            };
            surface.sync(&mut host, &vm, ResponsiveWidthMode::Expanded);
            let rendered = render_host(&mut host, pane_w, 480.0);

            // Project `+` == Thread `…` (W - 22pt); Project `…` == Thread `[pin]` (W - 50pt).
            let g = &surface.mounted_groups[0];
            let p_plus = host.get(g.create_btn_id).unwrap().frame().center().x;
            let p_more = host.get(g.more_btn_id).unwrap().frame().center().x;
            let key_b = surface.id_to_key[&target_b.address];
            let row_b = ComponentId(SIDEBAR_ROW_BASE + key_b.0);
            let list = host
                .get(g.list_id)
                .and_then(|c| c.component::<KeyedSelectableListContent>())
                .unwrap();
            let b_more = list.trailing_action_rect_for_row(row_b).expect("b more");
            let b_pin = list.auxiliary_action_rect_for_row(row_b).expect("b pin");
            assert!((p_plus - b_more.center().x).abs() < 0.01);
            assert!((p_more - b_pin.center().x).abs() < 0.01);
            assert!(
                rendered
                    .1
                    .drawn_icons
                    .iter()
                    .any(|n| n == "tekes-warning-fill")
            );

            // Click [pin] on unselected row B (ep-2:same-id) -> emits TogglePin(ep-2:same-id) without switching selection!
            let _ = host.drain_action_records();
            let _ = host.event(&ContentEvent::Pointer(PointerEvent {
                position: b_pin.center(),
                phase: PointerPhase::Down,
                button: Some(PointerButton::Primary),
                modifiers: Default::default(),
                click_count: 1,
            }));
            let _ = host.event(&ContentEvent::Pointer(PointerEvent {
                position: b_pin.center(),
                phase: PointerPhase::Up,
                button: Some(PointerButton::Primary),
                modifiers: Default::default(),
                click_count: 1,
            }));
            let records = host.drain_action_records();
            let intents = surface.handle_actions(&mut host, Some(&selected_a.address), &records);
            assert_eq!(
                intents,
                vec![SidebarIntent::TogglePin(target_b.address.clone())]
            );

            // Hovering unselected row B reveals tekes-pin without moving title or badge.
            let decor_b = SIDEBAR_ROW_DECOR_BASE + key_b.0 * 12;
            let title_before = host.get(ComponentId(decor_b + 2)).unwrap().frame();
            let _ = host.event(&ContentEvent::Pointer(PointerEvent {
                position: Point::new(b_pin.center().x, b_pin.center().y),
                phase: PointerPhase::Move,
                button: Some(PointerButton::Primary),
                modifiers: Default::default(),
                click_count: 0,
            }));
            let hov = render_host(&mut host, pane_w, 480.0);
            assert!(hov.1.drawn_icons.iter().any(|n| n == "tekes-pin"));
            assert_eq!(
                host.get(ComponentId(decor_b + 2)).unwrap().frame(),
                title_before
            );
        }
    }

    #[test]
    fn backend_only_pinned_is_read_only_and_search_preserves_full_single_line_title() {
        use tekes_ui_controls::composition::{
            ContentEvent, PointerButton, PointerEvent, PointerPhase,
        };
        let mut harness_pin = make_session("sid-hp", "Backend Pinned");
        harness_pin.pinned = true;
        harness_pin.harness_pinned = true;
        harness_pin.can_unpin = false;
        let menu_entries = SidebarSurface::session_menu_entries(
            AgentLocale::ZhHans,
            SessionMenuState::from_item(&harness_pin),
        );
        match &menu_entries[0] {
            MenuEntry::Item {
                label, disabled, ..
            } => {
                assert_eq!(label, "由后端置顶（无法取消）");
                assert!(*disabled);
            }
            other => panic!("expected disabled pin menu item, got {other:?}"),
        }
        let aux = SidebarSurface::row_auxiliary_action(AgentLocale::ZhHans, &harness_pin);
        assert!(aux.always_visible);
        assert!(aux.disabled);
        assert_eq!(aux.accessible_name, "由后端置顶（无法取消）");

        let long_search_title = "这是一个超过四十八个字符的完整搜索对话标题用于验证不再被四十八字预截断而丢失完整文字内容🚀";
        let mut search_hit = make_session("sid-long-search", long_search_title);
        search_hit.search_snippet = Some("first line snippet\nsecond line snippet".to_owned());
        let mut proj = empty_projection();
        proj.groups = vec![SidebarGroup {
            key: SidebarGroupKey::All,
            label: "All".to_owned(),
            workspace_path: None,
            workspace_id: None,
            project_id: None,
            folders: Vec::new(),
            items: vec![harness_pin, search_hit],
            collapsed: false,
        }];
        let mut surface = SidebarSurface::localized(AgentLocale::ZhHans);
        let mut host = ContentHost::with_actions(surface.content()).expect("host");
        let vm = SidebarViewModel {
            projection: proj,
            selected_session: None,
            show_endpoint_badges: false,
        };
        surface.sync(&mut host, &vm, ResponsiveWidthMode::Expanded);
        let _ = render_host(&mut host, 224.0, 480.0);

        let key_hp = surface.id_to_key[&SessionAddress {
            endpoint_id: "local".to_owned(),
            session_id: "sid-hp".to_owned(),
        }];
        let row_hp = ComponentId(SIDEBAR_ROW_BASE + key_hp.0);
        let list_id = surface.mounted_groups[0].list_id;
        let hp_pin_rect = host
            .get(list_id)
            .and_then(|c| c.component::<KeyedSelectableListContent>())
            .and_then(|l| l.auxiliary_action_rect_for_row(row_hp))
            .expect("hp pin rect");
        let _ = host.drain_action_records();
        for (phase, count) in [(PointerPhase::Down, 1), (PointerPhase::Up, 1)] {
            let _ = host.event(&ContentEvent::Pointer(PointerEvent {
                position: hp_pin_rect.center(),
                phase,
                button: Some(PointerButton::Primary),
                modifiers: Default::default(),
                click_count: count,
            }));
        }
        let records = host.drain_action_records();
        let intents = surface.handle_actions(&mut host, None, &records);
        assert!(
            intents.is_empty(),
            "disabled backend-only pin must emit no intents: {intents:?}"
        );

        let key_s = surface.id_to_key[&SessionAddress {
            endpoint_id: "local".to_owned(),
            session_id: "sid-long-search".to_owned(),
        }];
        let title_id = ComponentId(SIDEBAR_ROW_DECOR_BASE + key_s.0 * 12 + 2);
        let text = host
            .get(title_id)
            .and_then(|c| c.component::<TextContent>())
            .map(TextContent::text);
        assert_eq!(text, Some(long_search_title));
    }

    #[test]
    fn cross_group_pin_and_unpin_move_immediately_without_duplicate_id() {
        let mut s_pin = make_session("sid-pin", "Pinned One");
        s_pin.pinned = true;
        let s_wait = make_session("sid-wait", "Wait One");
        let folder_key = SidebarFolderKey {
            endpoint_id: "local".to_owned(),
            identity: SidebarFolderIdentity::Path("/work/app".to_owned()),
        };
        let make_vm = |pinned_items: Vec<SidebarSessionItem>,
                       folder_items: Vec<SidebarSessionItem>| {
            let mut proj = empty_projection();
            proj.group_by = SidebarGroupBy::Folder;
            proj.pinned = Some(SidebarGroup {
                key: SidebarGroupKey::Pinned,
                label: "Pinned".to_owned(),
                workspace_path: None,
                workspace_id: None,
                project_id: None,
                folders: Vec::new(),
                items: pinned_items,
                collapsed: false,
            });
            proj.groups = vec![SidebarGroup {
                key: SidebarGroupKey::Folder(folder_key.clone()),
                label: "app".to_owned(),
                workspace_path: Some("/work/app".to_owned()),
                workspace_id: Some("ws-app".to_owned()),
                project_id: None,
                folders: Vec::new(),
                items: folder_items,
                collapsed: false,
            }];
            SidebarViewModel {
                projection: proj,
                selected_session: None,
                show_endpoint_badges: false,
            }
        };
        let mut surface = SidebarSurface::localized(AgentLocale::ZhHans);
        let mut host = ContentHost::with_actions(surface.content()).expect("host");
        let count_rows = |s: &SidebarSurface, h: &ContentHost, idx: usize| -> usize {
            let list_id = s.mounted_groups[idx].list_id;
            let keys = &s.mounted_groups[idx].item_keys;
            if keys.is_empty() {
                return usize::from(h.get(list_id).is_some());
            }
            keys.iter()
                .filter(|k| h.get(ComponentId(SIDEBAR_ROW_BASE + k.0)).is_some())
                .count()
        };
        // Initial: Pinned=[s_pin], Folder=[s_wait]
        surface.sync(
            &mut host,
            &make_vm(vec![s_pin.clone()], vec![s_wait.clone()]),
            ResponsiveWidthMode::Expanded,
        );
        assert_eq!(count_rows(&surface, &host, 0), 1);
        assert_eq!(count_rows(&surface, &host, 1), 1);

        // 1. Pin s_wait (Folder[1] -> Pinned[0]) in a SINGLE sync -> zero DuplicateId!
        let mut s_wait_pinned = s_wait.clone();
        s_wait_pinned.pinned = true;
        surface.sync(
            &mut host,
            &make_vm(vec![s_pin.clone(), s_wait_pinned.clone()], vec![]),
            ResponsiveWidthMode::Expanded,
        );
        assert_eq!(count_rows(&surface, &host, 0), 2);
        assert_eq!(count_rows(&surface, &host, 1), 0);

        // 2. Unpin s_wait (Pinned[0] -> Folder[1]) in a SINGLE sync!
        surface.sync(
            &mut host,
            &make_vm(vec![s_pin.clone()], vec![s_wait.clone()]),
            ResponsiveWidthMode::Expanded,
        );
        assert_eq!(count_rows(&surface, &host, 0), 1);
        assert_eq!(count_rows(&surface, &host, 1), 1);

        // 3. Simultaneous bidirectional swap (s_pin -> Folder[1], s_wait -> Pinned[0]) in a SINGLE sync!
        let mut s_pin_unpinned = s_pin.clone();
        s_pin_unpinned.pinned = false;
        surface.sync(
            &mut host,
            &make_vm(vec![s_wait_pinned], vec![s_pin_unpinned]),
            ResponsiveWidthMode::Expanded,
        );
        assert_eq!(count_rows(&surface, &host, 0), 1);
        assert_eq!(count_rows(&surface, &host, 1), 1);
        let pinned_keys = &surface.mounted_groups[0].item_keys;
        let folder_keys = &surface.mounted_groups[1].item_keys;
        assert_eq!(surface.key_to_id[&pinned_keys[0]].session_id, "sid-wait");
        assert_eq!(surface.key_to_id[&folder_keys[0]].session_id, "sid-pin");
    }

    #[test]
    fn thread_titles_follow_visible_parent_across_all_groupings() {
        use tekes_agent_presentation::{
            SidebarActivityBucket, SidebarFolderIdentity, SidebarFolderKey, SidebarTimeBucket,
        };

        let m = NavigationMetrics::current();
        let make_item = |id: &str,
                         title: &str,
                         status: &str,
                         pinned: bool,
                         kind: SidebarSessionKind,
                         archived: bool,
                         snippet: Option<&str>| {
            let mut s = make_session(id, title);
            s.folder_label = Some("alpha-proj".to_owned());
            s.endpoint_label = "AlphaHost".to_owned();
            s.activity.status = status.to_owned();
            s.pinned = pinned;
            s.kind = kind;
            s.archived = archived;
            s.search_snippet = snippet.map(str::to_owned);
            s
        };
        let folder_key = SidebarFolderKey {
            endpoint_id: "local".to_owned(),
            identity: SidebarFolderIdentity::Path("/work/alpha-proj".to_owned()),
        };

        let s_pin_run = make_item(
            "sid-pin-run",
            "Pinned running",
            "running",
            true,
            SidebarSessionKind::Main,
            false,
            None,
        );
        let mut s_pin_ro = make_item(
            "sid-pin-ro",
            "Backend pinned",
            "idle",
            true,
            SidebarSessionKind::Main,
            false,
            None,
        );
        s_pin_ro.harness_pinned = true;
        s_pin_ro.can_unpin = false;
        let s_wait = make_item(
            "sid-wait",
            "Waiting task",
            "waitingForInput",
            false,
            SidebarSessionKind::Main,
            false,
            None,
        );
        let s_fail = make_item(
            "sid-fail",
            "Failed task",
            "failed",
            false,
            SidebarSessionKind::Main,
            false,
            None,
        );
        let s_idle = make_item(
            "sid-idle",
            "Idle task",
            "idle",
            false,
            SidebarSessionKind::Main,
            false,
            None,
        );
        let s_fork = make_item(
            "sid-fork",
            "Forked task",
            "idle",
            false,
            SidebarSessionKind::DurableFork,
            false,
            None,
        );
        let s_arch = make_item(
            "sid-arch",
            "Archived task",
            "idle",
            false,
            SidebarSessionKind::Main,
            true,
            None,
        );
        let s_dual = make_item(
            "sid-dual",
            "Running fork",
            "running",
            false,
            SidebarSessionKind::DurableFork,
            false,
            None,
        );

        let all_items = vec![
            s_pin_run.clone(),
            s_pin_ro.clone(),
            s_wait.clone(),
            s_fail.clone(),
            s_idle.clone(),
            s_fork.clone(),
            s_arch.clone(),
            s_dual.clone(),
        ];

        for pane_w in [240.0_f32, 224.0_f32] {
            // 1. Folder grouping: measure actual project-name title axis.
            let mut surface = SidebarSurface::localized(AgentLocale::ZhHans);
            let mut host = ContentHost::with_actions(surface.content()).expect("host");
            let mut proj_folder = empty_projection();
            proj_folder.group_by = SidebarGroupBy::Folder;
            proj_folder.pinned = Some(SidebarGroup {
                key: SidebarGroupKey::Pinned,
                label: String::new(),
                workspace_path: None,
                workspace_id: None,
                project_id: None,
                folders: Vec::new(),
                items: vec![s_pin_run.clone(), s_pin_ro.clone()],
                collapsed: false,
            });
            proj_folder.groups = vec![SidebarGroup {
                key: SidebarGroupKey::Folder(folder_key.clone()),
                label: "alpha-proj".to_owned(),
                workspace_path: Some("/work/alpha-proj".to_owned()),
                workspace_id: Some("ws-a".to_owned()),
                project_id: None,
                folders: Vec::new(),
                items: vec![
                    s_wait.clone(),
                    s_fail.clone(),
                    s_idle.clone(),
                    s_fork.clone(),
                    s_arch.clone(),
                    s_dual.clone(),
                ],
                collapsed: false,
            }];
            let vm_folder = SidebarViewModel {
                projection: proj_folder,
                selected_session: Some(s_pin_run.address.clone()),
                show_endpoint_badges: true,
            };
            surface.sync(&mut host, &vm_folder, ResponsiveWidthMode::Expanded);
            let _ = render_host(&mut host, pane_w, 600.0);

            let diag_folder = surface.selection_diagnostics(&host);
            let project_title_x = diag_folder
                .first_folder_title_frame
                .expect("folder project title frame")[0];
            assert!(
                (project_title_x - m.text_axis()).abs() < 0.01,
                "project title x={project_title_x} != text_axis={} at {pane_w}pt",
                m.text_axis()
            );
            let pinned_sec_x = diag_folder
                .first_section_header_title_frame
                .expect("pinned section header title frame")[0];
            assert!(
                (pinned_sec_x - m.leading_axis()).abs() < 0.01,
                "section header title x={pinned_sec_x} != leading_axis={} at {pane_w}pt",
                m.leading_axis()
            );
            assert!(diag_folder.max_non_search_row_height <= 28.5);
            for item in &all_items {
                let k = format!("{}/{}", item.address.endpoint_id, item.address.session_id);
                let tf = diag_folder.row_title_frames[&k];
                let expected = if item.pinned {
                    pinned_sec_x
                } else {
                    project_title_x
                };
                assert!(
                    (tf[0] - expected).abs() < 0.01,
                    "Folder row {k} starts at {}, expected {expected} at {pane_w}pt",
                    tf[0]
                );
            }
            // Verify running fork omits static leading tekes-progress (fork icon takes leading slot 28pt)
            // and hides trailing pin/… AX parts, while idle/waiting/failed keep original axes and icons.
            let dual_key = surface.id_to_key[&s_dual.address];
            let dual_base = SIDEBAR_ROW_DECOR_BASE + dual_key.0 * 12;
            let dual_kind_f = host.get(ComponentId(dual_base + 1)).unwrap().frame();
            let dual_title_f = host.get(ComponentId(dual_base + 2)).unwrap().frame();
            let idle_key = surface.id_to_key[&s_idle.address];
            let idle_row_id = ComponentId(SIDEBAR_ROW_BASE + idle_key.0);
            let wait_key = surface.id_to_key[&s_wait.address];
            let fail_key = surface.id_to_key[&s_fail.address];
            let dual_list = host
                .get(surface.mounted_groups[1].list_id)
                .and_then(|c| c.component::<KeyedSelectableListContent>())
                .unwrap();
            let idle_pin_rect = dual_list
                .auxiliary_action_rect_for_row(idle_row_id)
                .unwrap();
            let idle_more_rect = dual_list.trailing_action_rect_for_row(idle_row_id).unwrap();
            assert!(
                host.get(ComponentId(dual_base + 7)).is_none(),
                "running fork must not mount static leading tekes-progress"
            );
            assert!((dual_kind_f.center().x - 28.0).abs() < 0.01);
            assert!((dual_title_f.min_x() - project_title_x).abs() < 0.01);
            assert!((idle_pin_rect.center().x - (pane_w - 50.0)).abs() < 0.01);
            assert!((idle_more_rect.center().x - (pane_w - 22.0)).abs() < 0.01);
            let wait_status = host
                .get(ComponentId(SIDEBAR_ROW_DECOR_BASE + wait_key.0 * 12 + 7))
                .and_then(|c| c.component::<IconContent>())
                .expect("waitingForInput leading status icon");
            assert_eq!(wait_status.glyph().name, "tekes-warning-fill");
            let fail_status = host
                .get(ComponentId(SIDEBAR_ROW_DECOR_BASE + fail_key.0 * 12 + 7))
                .and_then(|c| c.component::<IconContent>())
                .expect("failed leading status icon");
            assert_eq!(fail_status.glyph().name, "tekes-error");
            let alpha_parts = dual_list.semantic_parts();
            assert!(
                alpha_parts.iter().any(|p| {
                    p.semantics.role == ContentRole::ListItem
                        && p.semantics.name == "Running fork"
                        && p.semantics.value.as_deref() == Some("进行中")
                }),
                "running fork must keep original name and expose 进行中 in semantics.value"
            );
            assert!(
                !alpha_parts.iter().any(|p| {
                    p.semantics.role == ContentRole::Button
                        && p.semantics.name.contains("Running fork")
                }),
                "running fork must hide pin and … AX buttons"
            );

            // 2. Activity (Status) grouping: pinned + status buckets, with/without icons.
            let mut proj_status = empty_projection();
            proj_status.group_by = SidebarGroupBy::Activity;
            proj_status.pinned = Some(SidebarGroup {
                key: SidebarGroupKey::Pinned,
                label: String::new(),
                workspace_path: None,
                workspace_id: None,
                project_id: None,
                folders: Vec::new(),
                items: vec![s_pin_run.clone(), s_pin_ro.clone()],
                collapsed: false,
            });
            proj_status.groups = vec![
                SidebarGroup {
                    key: SidebarGroupKey::Activity(SidebarActivityBucket::WaitingForInput),
                    label: String::new(),
                    workspace_path: None,
                    workspace_id: None,
                    project_id: None,
                    folders: Vec::new(),
                    items: vec![s_wait.clone()],
                    collapsed: false,
                },
                SidebarGroup {
                    key: SidebarGroupKey::Activity(SidebarActivityBucket::Running),
                    label: String::new(),
                    workspace_path: None,
                    workspace_id: None,
                    project_id: None,
                    folders: Vec::new(),
                    items: vec![s_dual.clone()],
                    collapsed: false,
                },
                SidebarGroup {
                    key: SidebarGroupKey::Activity(SidebarActivityBucket::Failed),
                    label: String::new(),
                    workspace_path: None,
                    workspace_id: None,
                    project_id: None,
                    folders: Vec::new(),
                    items: vec![s_fail.clone()],
                    collapsed: false,
                },
                SidebarGroup {
                    key: SidebarGroupKey::Activity(SidebarActivityBucket::Idle),
                    label: String::new(),
                    workspace_path: None,
                    workspace_id: None,
                    project_id: None,
                    folders: Vec::new(),
                    items: vec![s_idle.clone(), s_fork.clone(), s_arch.clone()],
                    collapsed: false,
                },
            ];
            let vm_status = SidebarViewModel {
                projection: proj_status.clone(),
                selected_session: Some(s_pin_run.address.clone()),
                show_endpoint_badges: true,
            };
            surface.sync(&mut host, &vm_status, ResponsiveWidthMode::Expanded);
            let _ = render_host(&mut host, pane_w, 600.0);
            let diag_status = surface.selection_diagnostics(&host);
            assert!(
                (diag_status.first_section_header_title_frame.unwrap()[0] - m.leading_axis()).abs()
                    < 0.01
            );
            let root_x = diag_status.first_section_header_title_frame.unwrap()[0];
            for item in &all_items {
                let k = format!("{}/{}", item.address.endpoint_id, item.address.session_id);
                let tf = diag_status.row_title_frames[&k];
                assert!(
                    (tf[0] - root_x).abs() < 0.01,
                    "Status mode row `{k}` title x={} != root_x={root_x} at {pane_w}pt",
                    tf[0]
                );
            }
            // Status toggle on s_idle (idle -> running -> idle) produces 0.0pt title jump and updates progress cleanly.
            let idle_x_before = diag_status.row_title_frames["local/sid-idle"][0];
            let mut s_idle_now_running = s_idle.clone();
            s_idle_now_running.activity.status = "running".to_owned();
            let mut proj_status_run = proj_status.clone();
            proj_status_run.groups[3].items[0] = s_idle_now_running;
            surface.sync(
                &mut host,
                &SidebarViewModel {
                    projection: proj_status_run,
                    selected_session: Some(s_pin_run.address.clone()),
                    show_endpoint_badges: true,
                },
                ResponsiveWidthMode::Expanded,
            );
            let _ = render_host(&mut host, pane_w, 600.0);
            let idle_key_status = surface.id_to_key[&s_idle.address];
            assert!(
                host.get(ComponentId(
                    SIDEBAR_ROW_DECOR_BASE + idle_key_status.0 * 12 + 7
                ))
                .is_none()
            );
            let idle_x_after =
                surface.selection_diagnostics(&host).row_title_frames["local/sid-idle"][0];
            assert!((idle_x_after - idle_x_before).abs() < 0.01);

            surface.sync(
                &mut host,
                &SidebarViewModel {
                    projection: proj_status,
                    selected_session: Some(s_pin_run.address.clone()),
                    show_endpoint_badges: true,
                },
                ResponsiveWidthMode::Expanded,
            );
            let _ = render_host(&mut host, pane_w, 600.0);
            let idle_x_restored =
                surface.selection_diagnostics(&host).row_title_frames["local/sid-idle"][0];
            assert!((idle_x_restored - idle_x_before).abs() < 0.01);
            let idle_group_list = host
                .get(surface.mounted_groups[4].list_id)
                .and_then(|c| c.component::<KeyedSelectableListContent>())
                .unwrap();
            assert!(
                !idle_group_list
                    .semantic_parts()
                    .iter()
                    .any(|p| p.semantics.value.is_some()),
                "idle group must clear semantics.value after running -> idle"
            );

            // 3. Time, Endpoint, Flat (None) groupings: all level-1 rows align to root_x.
            for (name, group_by, group_key) in [
                (
                    "Time",
                    SidebarGroupBy::Time,
                    SidebarGroupKey::Time(SidebarTimeBucket::Today),
                ),
                (
                    "Endpoint",
                    SidebarGroupBy::Endpoint,
                    SidebarGroupKey::Endpoint("local".to_owned()),
                ),
                ("None", SidebarGroupBy::None, SidebarGroupKey::All),
            ] {
                let mut proj = empty_projection();
                proj.group_by = group_by;
                proj.groups = vec![SidebarGroup {
                    key: group_key,
                    label: "Group".to_owned(),
                    workspace_path: None,
                    workspace_id: None,
                    project_id: None,
                    folders: Vec::new(),
                    items: vec![
                        s_pin_ro.clone(),
                        s_wait.clone(),
                        s_fork.clone(),
                        s_dual.clone(),
                    ],
                    collapsed: false,
                }];
                surface.sync(
                    &mut host,
                    &SidebarViewModel {
                        projection: proj,
                        selected_session: None,
                        show_endpoint_badges: group_by != SidebarGroupBy::Endpoint,
                    },
                    ResponsiveWidthMode::Expanded,
                );
                let _ = render_host(&mut host, pane_w, 600.0);
                let d = surface.selection_diagnostics(&host);
                for id in [
                    "local/sid-pin-ro",
                    "local/sid-wait",
                    "local/sid-fork",
                    "local/sid-dual",
                ] {
                    let tf = d.row_title_frames[id];
                    assert!(
                        (tf[0] - root_x).abs() < 0.01,
                        "{name} mode row `{id}` title x={} != root_x={root_x} at {pane_w}pt",
                        tf[0]
                    );
                }
            }

            // 4. Search results (0-icon idle & 1-icon running): title, meta, snippet all at the section axis.
            let s_search_idle = make_item(
                "sid-srch-idle",
                "Search idle",
                "idle",
                false,
                SidebarSessionKind::Main,
                false,
                Some("snippet alpha"),
            );
            let s_search_run = make_item(
                "sid-srch-run",
                "Search run",
                "running",
                false,
                SidebarSessionKind::Main,
                false,
                Some("snippet beta"),
            );
            let mut proj_search = empty_projection();
            proj_search.group_by = SidebarGroupBy::None;
            proj_search.groups = vec![SidebarGroup {
                key: SidebarGroupKey::All,
                label: "All".to_owned(),
                workspace_path: None,
                workspace_id: None,
                project_id: None,
                folders: Vec::new(),
                items: vec![s_search_idle.clone(), s_search_run.clone()],
                collapsed: false,
            }];
            surface.sync(
                &mut host,
                &SidebarViewModel {
                    projection: proj_search,
                    selected_session: None,
                    show_endpoint_badges: false,
                },
                ResponsiveWidthMode::Expanded,
            );
            let _ = render_host(&mut host, pane_w, 600.0);
            for item in [&s_search_idle, &s_search_run] {
                let k = surface.id_to_key[&item.address];
                let base = SIDEBAR_ROW_DECOR_BASE + k.0 * 12;
                let tx = host.get(ComponentId(base + 2)).unwrap().frame().min_x();
                let mx = host.get(ComponentId(base + 5)).unwrap().frame().min_x();
                let sx = host.get(ComponentId(base + 6)).unwrap().frame().min_x();
                assert!((tx - root_x).abs() < 0.01, "search title x={tx}");
                assert!((mx - root_x).abs() < 0.01, "search meta x={mx}");
                assert!((sx - root_x).abs() < 0.01, "search snippet x={sx}");
            }
        }
    }

    #[test]
    fn row_progress_covers_trailing_actions_and_clears_across_transitions_and_groups() {
        use tekes_ui_controls::composition::{
            ContentEvent, PointerButton, PointerEvent, PointerPhase,
        };
        use tekes_ui_scene::Point;

        let mut surface =
            SidebarSurface::localized(AgentLocale::ZhHans).with_show_brand_header(false);
        let mut host = ContentHost::with_actions(surface.content()).expect("sidebar host");
        host.set_window_active(true);

        let folder_key = SidebarFolderKey {
            endpoint_id: "local".to_owned(),
            identity: SidebarFolderIdentity::Path("/work/prog".to_owned()),
        };
        let make_vm = |pinned_items: Vec<SidebarSessionItem>,
                       folder_items: Vec<SidebarSessionItem>,
                       collapsed: bool| {
            let mut proj = empty_projection();
            proj.group_by = SidebarGroupBy::Folder;
            proj.pinned = Some(SidebarGroup {
                key: SidebarGroupKey::Pinned,
                label: "Pinned".to_owned(),
                workspace_path: None,
                workspace_id: None,
                project_id: None,
                folders: Vec::new(),
                collapsed: false,
                items: pinned_items,
            });
            proj.groups = vec![SidebarGroup {
                key: SidebarGroupKey::Folder(folder_key.clone()),
                label: "prog".to_owned(),
                workspace_path: Some("/work/prog".to_owned()),
                workspace_id: Some("ws-prog".to_owned()),
                project_id: None,
                folders: Vec::new(),
                collapsed,
                items: folder_items,
            }];
            SidebarViewModel {
                projection: proj,
                selected_session: None,
                show_endpoint_badges: false,
            }
        };

        let mut run_a = make_session("run-a", "活跃任务");
        run_a.activity.status = "running".to_owned();
        let mut idle_b = make_session("idle-b", "空闲任务");
        idle_b.activity.status = "idle".to_owned();
        let mut wait_c = make_session("wait-c", "等待任务");
        wait_c.activity.status = "waitingForInput".to_owned();
        let mut err_d = make_session("err-d", "失败任务");
        err_d.activity.status = "failed".to_owned();

        // 1. Initial running row in folder group: no static leading icon, one tekes-progress,
        //    trailing pin/… hidden on hover and in AX, while waiting/failed icons stay intact.
        surface.sync(
            &mut host,
            &make_vm(
                Vec::new(),
                vec![run_a.clone(), idle_b.clone(), wait_c.clone(), err_d.clone()],
                false,
            ),
            ResponsiveWidthMode::Expanded,
        );
        let (_, r1) = render_host(&mut host, 240.0, 480.0);
        let key_a = surface.id_to_key[&run_a.address];
        let row_a = ComponentId(SIDEBAR_ROW_BASE + key_a.0);
        let key_c = surface.id_to_key[&wait_c.address];
        let key_d = surface.id_to_key[&err_d.address];
        assert!(
            host.get(ComponentId(SIDEBAR_ROW_DECOR_BASE + key_a.0 * 12 + 7))
                .is_none()
        );
        assert_eq!(
            host.get(ComponentId(SIDEBAR_ROW_DECOR_BASE + key_c.0 * 12 + 7))
                .and_then(|n| n.component::<IconContent>())
                .unwrap()
                .glyph()
                .name,
            "tekes-warning-fill"
        );
        assert_eq!(
            host.get(ComponentId(SIDEBAR_ROW_DECOR_BASE + key_d.0 * 12 + 7))
                .and_then(|n| n.component::<IconContent>())
                .unwrap()
                .glyph()
                .name,
            "tekes-error"
        );
        assert_eq!(
            r1.drawn_icons
                .iter()
                .filter(|n| n.as_str() == "tekes-progress")
                .count(),
            1
        );
        let init_parts = host
            .get(surface.mounted_groups.last().unwrap().list_id)
            .and_then(|c| c.component::<KeyedSelectableListContent>())
            .unwrap()
            .semantic_parts();
        assert!(init_parts.iter().any(|p| {
            p.semantics.role == ContentRole::ListItem
                && p.semantics.name == "活跃任务"
                && p.semantics.value.as_deref() == Some("进行中")
        }));
        assert!(init_parts.iter().any(|p| {
            p.semantics.role == ContentRole::ListItem
                && p.semantics.name == "空闲任务"
                && p.semantics.value.is_none()
        }));
        assert!(!init_parts.iter().any(|p| {
            p.semantics.role == ContentRole::Button && p.semantics.name.contains("活跃任务")
        }));

        let row_a_frame = host.get(row_a).unwrap().frame();
        let title_a_before = host
            .get(ComponentId(SIDEBAR_ROW_DECOR_BASE + key_a.0 * 12 + 2))
            .unwrap()
            .frame();
        let _ = host.event(&ContentEvent::PointerMove(row_a_frame.center()));
        let (_, r_hover) = render_host(&mut host, 240.0, 480.0);
        assert!(
            !r_hover.drawn_icons.iter().any(|n| n == "tekes-pin"),
            "hovering running row must not draw tekes-pin"
        );
        assert_eq!(
            host.get(ComponentId(SIDEBAR_ROW_DECOR_BASE + key_a.0 * 12 + 2))
                .unwrap()
                .frame(),
            title_a_before
        );

        // Right-click menu on running row remains available and executes CopyText without selecting.
        let list_menu_id = surface.mounted_groups.last().unwrap().list_menu_id;
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: Point::new(80.0, row_a_frame.center().y),
            phase: PointerPhase::Down,
            button: Some(PointerButton::Secondary),
            modifiers: Default::default(),
            click_count: 1,
        }));
        let _ = host.drain_action_records();
        let _ = render_host(&mut host, 240.0, 480.0);
        let open_menu_id = surface
            .row_context_menus
            .keys()
            .copied()
            .chain(std::iter::once(list_menu_id))
            .find(|mid| {
                host.get(*mid)
                    .and_then(|c| c.component::<MenuContent>())
                    .is_some_and(MenuContent::is_open)
            })
            .expect("right-click on running row must open context menu");
        let copy_idx = host
            .get(open_menu_id)
            .and_then(|c| c.component::<MenuContent>())
            .unwrap()
            .semantic_parts()
            .into_iter()
            .find(|p| p.semantics.name == "复制标题")
            .expect("复制标题 menu item")
            .index;
        assert!(
            host.accessibility_action(
                open_menu_id,
                Some(copy_idx),
                tekes_ui_controls::composition::AccessibilityAction::Press,
            )
            .activated
        );
        let recs = host.drain_action_records();
        let intents = surface.handle_actions(&mut host, None, &recs);
        assert_eq!(
            intents,
            vec![SidebarIntent::CopyText("活跃任务".to_owned())]
        );

        // 2. Running -> idle incremental update clears tekes-progress and restores clickable pin.
        let mut a_idle = run_a.clone();
        a_idle.activity.status = "idle".to_owned();
        surface.sync(
            &mut host,
            &make_vm(
                Vec::new(),
                vec![
                    a_idle.clone(),
                    idle_b.clone(),
                    wait_c.clone(),
                    err_d.clone(),
                ],
                false,
            ),
            ResponsiveWidthMode::Expanded,
        );
        let (_, r_idle) = render_host(&mut host, 240.0, 480.0);
        assert_eq!(
            r_idle
                .drawn_icons
                .iter()
                .filter(|n| n.as_str() == "tekes-progress")
                .count(),
            0
        );
        let list_after_idle = host
            .get(surface.mounted_groups.last().unwrap().list_id)
            .and_then(|c| c.component::<KeyedSelectableListContent>())
            .unwrap();
        let pin_rect_a = list_after_idle
            .auxiliary_action_rect_for_row(row_a)
            .expect("restored pin rect after running -> idle");
        let _ = host.drain_action_records();
        for phase in [PointerPhase::Down, PointerPhase::Up] {
            let _ = host.event(&ContentEvent::Pointer(PointerEvent {
                position: pin_rect_a.center(),
                phase,
                button: Some(PointerButton::Primary),
                modifiers: Default::default(),
                click_count: 1,
            }));
        }
        let pin_recs = host.drain_action_records();
        assert_eq!(
            surface.handle_actions(&mut host, None, &pin_recs),
            vec![SidebarIntent::TogglePin(run_a.address.clone())]
        );

        // 3. Idle -> running incremental update hides pin/… again and draws one tekes-progress.
        surface.sync(
            &mut host,
            &make_vm(
                Vec::new(),
                vec![run_a.clone(), idle_b.clone(), wait_c.clone(), err_d.clone()],
                false,
            ),
            ResponsiveWidthMode::Expanded,
        );
        let (_, r_rerun) = render_host(&mut host, 240.0, 480.0);
        assert_eq!(
            r_rerun
                .drawn_icons
                .iter()
                .filter(|n| n.as_str() == "tekes-progress")
                .count(),
            1
        );
        assert!(
            host.get(ComponentId(SIDEBAR_ROW_DECOR_BASE + key_a.0 * 12 + 7))
                .is_none()
        );
        let rerun_parts = host
            .get(surface.mounted_groups.last().unwrap().list_id)
            .and_then(|c| c.component::<KeyedSelectableListContent>())
            .unwrap()
            .semantic_parts();
        assert!(
            !rerun_parts.iter().any(|p| {
                p.semantics.role == ContentRole::Button && p.semantics.name.contains("活跃任务")
            }),
            "returning to running must hide pin and … buttons again"
        );

        // 4a. Moving a running row into a newly shown Pinned group (structure rebuild) leaves no duplicate.
        let mut run_a_pinned = run_a.clone();
        run_a_pinned.pinned = true;
        surface.sync(
            &mut host,
            &make_vm(
                vec![run_a_pinned.clone()],
                vec![idle_b.clone(), wait_c.clone(), err_d.clone()],
                false,
            ),
            ResponsiveWidthMode::Expanded,
        );
        let (_, r_moved) = render_host(&mut host, 240.0, 480.0);
        assert_eq!(
            r_moved
                .drawn_icons
                .iter()
                .filter(|n| n.as_str() == "tekes-progress")
                .count(),
            1
        );
        assert_eq!(
            r_moved
                .drawn_icons
                .iter()
                .filter(|n| n.as_str() == "tekes-pinned")
                .count(),
            0
        );
        let folder_parts = host
            .get(surface.mounted_groups[1].list_id)
            .and_then(|c| c.component::<KeyedSelectableListContent>())
            .unwrap()
            .semantic_parts();
        assert!(
            !folder_parts.iter().any(|p| p.semantics.value.is_some()),
            "source folder list must clear progress when running row moves out"
        );

        // 4b. In-place cross-group moving_out eviction (Pinned already mounted with an idle anchor)
        //     keeps progress only in the destination list with no duplicate or stale spinner.
        let mut pin_keep = make_session("pin-keep", "常驻置顶");
        pin_keep.pinned = true;
        pin_keep.activity.status = "idle".to_owned();
        surface.sync(
            &mut host,
            &make_vm(
                vec![pin_keep.clone()],
                vec![run_a.clone(), idle_b.clone()],
                false,
            ),
            ResponsiveWidthMode::Expanded,
        );
        surface.sync(
            &mut host,
            &make_vm(
                vec![pin_keep.clone(), run_a_pinned.clone()],
                vec![idle_b.clone()],
                false,
            ),
            ResponsiveWidthMode::Expanded,
        );
        let (_, r_evicted) = render_host(&mut host, 240.0, 480.0);
        assert_eq!(
            r_evicted
                .drawn_icons
                .iter()
                .filter(|n| n.as_str() == "tekes-progress")
                .count(),
            1
        );
        assert_eq!(
            r_evicted
                .drawn_icons
                .iter()
                .filter(|n| n.as_str() == "tekes-pinned")
                .count(),
            1
        );
        let pinned_after_move = host
            .get(surface.mounted_groups[0].list_id)
            .and_then(|c| c.component::<KeyedSelectableListContent>())
            .unwrap()
            .semantic_parts();
        assert!(
            pinned_after_move.iter().any(|p| {
                p.semantics.role == ContentRole::ListItem
                    && p.semantics.name == "活跃任务"
                    && p.semantics.value.as_deref() == Some("进行中")
            }),
            "destination pinned list must keep original name and expose 进行中 in semantics.value after in-place move"
        );
        let folder_after_move = host
            .get(surface.mounted_groups[1].list_id)
            .and_then(|c| c.component::<KeyedSelectableListContent>())
            .unwrap()
            .semantic_parts();
        assert!(
            !folder_after_move
                .iter()
                .any(|p| p.semantics.value.is_some()),
            "source folder list must clear progress after in-place moving_out"
        );

        // 4c. Same row transitions: running -> completed (selected + pinned) shows Unpin + …,
        //     unpinning restores Pin + … (revealed on hover), re-pinning shows Unpin + …,
        //     and returning to running hides both trailing buttons even when selected & hovered.
        let mut a_done_pinned = run_a_pinned.clone();
        a_done_pinned.activity.status = "completed".to_owned();
        let make_selected_vm =
            |pinned_items: Vec<SidebarSessionItem>, folder_items: Vec<SidebarSessionItem>| {
                let mut vm = make_vm(pinned_items, folder_items, false);
                vm.selected_session = Some(run_a.address.clone());
                vm
            };
        surface.sync(
            &mut host,
            &make_selected_vm(
                vec![pin_keep.clone(), a_done_pinned.clone()],
                vec![idle_b.clone()],
            ),
            ResponsiveWidthMode::Expanded,
        );
        let (_, r_done_pinned) = render_host(&mut host, 240.0, 480.0);
        assert_eq!(
            r_done_pinned
                .drawn_icons
                .iter()
                .filter(|n| n.as_str() == "tekes-progress")
                .count(),
            0
        );
        assert_eq!(
            r_done_pinned
                .drawn_icons
                .iter()
                .filter(|n| n.as_str() == "tekes-pinned")
                .count(),
            2
        );
        let pinned_done_parts = host
            .get(surface.mounted_groups[0].list_id)
            .and_then(|c| c.component::<KeyedSelectableListContent>())
            .unwrap()
            .semantic_parts();
        assert!(pinned_done_parts.iter().any(|p| {
            p.semantics.role == ContentRole::ListItem
                && p.semantics.name == "活跃任务"
                && p.semantics.value.is_none()
                && p.semantics.selected
        }));
        assert!(pinned_done_parts.iter().any(|p| {
            p.semantics.role == ContentRole::Button && p.semantics.name == "取消置顶: 活跃任务"
        }));
        assert!(pinned_done_parts.iter().any(|p| {
            p.semantics.role == ContentRole::Button && p.semantics.name == "对话操作: 活跃任务"
        }));

        // Unpinned completed (same row, selected) shows Pin + … instead of Unpin.
        let mut a_done_unpinned = a_done_pinned.clone();
        a_done_unpinned.pinned = false;
        surface.sync(
            &mut host,
            &make_selected_vm(
                vec![pin_keep.clone()],
                vec![a_done_unpinned.clone(), idle_b.clone()],
            ),
            ResponsiveWidthMode::Expanded,
        );
        let (_, r_done_unpinned) = render_host(&mut host, 240.0, 480.0);
        assert_eq!(
            r_done_unpinned
                .drawn_icons
                .iter()
                .filter(|n| n.as_str() == "tekes-pinned")
                .count(),
            1
        );
        let unpinned_done_parts = host
            .get(surface.mounted_groups[1].list_id)
            .and_then(|c| c.component::<KeyedSelectableListContent>())
            .unwrap()
            .semantic_parts();
        assert!(unpinned_done_parts.iter().any(|p| {
            p.semantics.role == ContentRole::ListItem
                && p.semantics.name == "活跃任务"
                && p.semantics.value.is_none()
                && p.semantics.selected
        }));
        assert!(unpinned_done_parts.iter().any(|p| {
            p.semantics.role == ContentRole::Button && p.semantics.name == "置顶: 活跃任务"
        }));
        assert!(unpinned_done_parts.iter().any(|p| {
            p.semantics.role == ContentRole::Button && p.semantics.name == "对话操作: 活跃任务"
        }));

        // Hovering the unpinned completed row reveals tekes-pin.
        let row_a_done_frame = host.get(row_a).unwrap().frame();
        let _ = host.event(&ContentEvent::PointerMove(row_a_done_frame.center()));
        let (_, r_done_hover) = render_host(&mut host, 240.0, 480.0);
        assert!(r_done_hover.drawn_icons.iter().any(|n| n == "tekes-pin"));

        // Re-pinning and restarting the same selected hovered row leaves ONLY progress on the right.
        surface.sync(
            &mut host,
            &make_selected_vm(vec![pin_keep, run_a_pinned], vec![idle_b.clone()]),
            ResponsiveWidthMode::Expanded,
        );
        let _ = render_host(&mut host, 240.0, 480.0);
        let row_a_pinned_frame = host.get(row_a).unwrap().frame();
        let _ = host.event(&ContentEvent::PointerMove(row_a_pinned_frame.center()));
        let (_, r_sel_hov_run) = render_host(&mut host, 240.0, 480.0);
        assert_eq!(
            r_sel_hov_run
                .drawn_icons
                .iter()
                .filter(|n| n.as_str() == "tekes-progress")
                .count(),
            1
        );
        assert_eq!(
            r_sel_hov_run
                .drawn_icons
                .iter()
                .filter(|n| n.as_str() == "tekes-pinned")
                .count(),
            1,
            "only the idle pin_keep row should draw tekes-pinned while selected+hovered run_a is running"
        );
        assert!(!r_sel_hov_run.drawn_icons.iter().any(|n| n == "tekes-pin"));
        let sel_hov_run_parts = host
            .get(surface.mounted_groups[0].list_id)
            .and_then(|c| c.component::<KeyedSelectableListContent>())
            .unwrap()
            .semantic_parts();
        assert!(sel_hov_run_parts.iter().any(|p| {
            p.semantics.role == ContentRole::ListItem
                && p.semantics.name == "活跃任务"
                && p.semantics.value.as_deref() == Some("进行中")
                && p.semantics.selected
        }));
        assert!(!sel_hov_run_parts.iter().any(|p| {
            p.semantics.role == ContentRole::Button && p.semantics.name.contains("活跃任务")
        }));

        // 5. Collapse then re-expand a folder containing a running row keeps set_row_progress applied.
        surface.sync(
            &mut host,
            &make_vm(Vec::new(), vec![run_a.clone(), idle_b.clone()], true),
            ResponsiveWidthMode::Expanded,
        );
        surface.sync(
            &mut host,
            &make_vm(Vec::new(), vec![run_a, idle_b], false),
            ResponsiveWidthMode::Expanded,
        );
        let (_, r_reexpanded) = render_host(&mut host, 240.0, 480.0);
        assert_eq!(
            r_reexpanded
                .drawn_icons
                .iter()
                .filter(|n| n.as_str() == "tekes-progress")
                .count(),
            1
        );
        assert!(
            host.get(ComponentId(SIDEBAR_ROW_DECOR_BASE + key_a.0 * 12 + 7))
                .is_none()
        );
    }
}
