//! Grouped Session Sidebar surface aligned with Tekes: collapsible sections via
//! `DisclosureContent` + `KeyedSelectableListContent`, view-options menu (`Group by` /
//! `Sort by` / `Show Archived`), minimal icon header actions, per-row and per-list
//! context menus (`Pin`, `Rename`, `Archive` / `Unarchive`) keyed by full `SessionAddress`,
//! and bottom `Settings` action.

use crate::ResponsiveWidthMode;
use crate::ids::*;
use crate::ui_helpers::{
    caption_text, card_panel, heading_text, icon_button, icon_text_button, label_text, plain_icon,
    secondary_text,
};
use std::collections::{BTreeMap, BTreeSet};
use tekes_agent_contract::SessionAddress;
use tekes_agent_presentation::{
    SidebarGroup, SidebarGroupBy, SidebarGroupKey, SidebarProjection, SidebarSearchKey,
    SidebarSessionItem, SidebarSessionKind, SidebarSort,
};
use tekes_ui_controls::{
    ButtonVariant, DraftRevision, ExternalSelection, ExternalUndo, ScrollArea,
    composition::{
        Button, Component, ComponentId, Content, ContentActionKind, ContentActionPayload,
        ContentActionRecord, ContentActionSource, ContentHost, ContentRole, DisclosureContent,
        IconContent, KeyedSelectableListContent, ListDisplayUpdate, ListIntentKind, ListRowDisplay,
        MenuContent, MenuEntry, MenuSelection, ScrollContent, SearchCommandKind,
        SearchFieldContent, SelectableListContent, StackContent, TextContent, TextFieldContent,
        TextSubmitPolicy,
    },
    extended::{KeyedListItem, KeyedListSnapshot, ListBudget, ListDatasetKey, ListItemKey},
    layout::Insets,
};
use tekes_ui_tokens::{Spacing, proposal, proposal::layout::MainAxisDistribution};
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
pub enum SidebarIntent {
    SelectSession(SessionAddress),
    CreateSession,
    OpenProject,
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
    group_stack_id: ComponentId,
    disc_id: ComponentId,
    trigger_id: ComponentId,
    title_id: ComponentId,
    folder_icon_id: ComponentId,
    is_folder: bool,
    create_btn_id: ComponentId,
    empty_btn_base: u64,
    list_id: ComponentId,
    empty_btn_id: ComponentId,
    list_menu_id: ComponentId,
    list_menu_bound_mount: Option<u64>,
    item_keys: Vec<ListItemKey>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RowContextMenuState {
    address: SessionAddress,
    row_id: ComponentId,
    row_mount: u64,
    menu_id: ComponentId,
    archived: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OpenListMenu {
    open_id: Option<usize>,
    list_id: ComponentId,
    target: SessionAddress,
    archived: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ItemMeta {
    title: String,
    display_title: String,
    archived: bool,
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
    last_group_keys_sig: Option<Vec<SidebarGroupKey>>,
    last_empty_msg: Option<&'static str>,
    last_row_sigs: BTreeMap<ListItemKey, String>,
    last_list_sigs: BTreeMap<ComponentId, String>,
    last_menu_state: Option<(SidebarGroupBy, SidebarSort, bool)>,
    last_selected_session: Option<SessionAddress>,
    row_context_menus: BTreeMap<ComponentId, RowContextMenuState>,
    last_list_menu_archived: BTreeMap<ComponentId, bool>,
    open_list_menus: BTreeMap<ComponentId, OpenListMenu>,
    last_consumed_list_menu_anchors: BTreeMap<ComponentId, u64>,
    last_fallback_menu_targets: BTreeMap<ComponentId, SessionAddress>,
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
            SidebarGroupKey::All => "全部对话",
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
            last_group_keys_sig: None,
            last_empty_msg: None,
            last_row_sigs: BTreeMap::new(),
            last_list_sigs: BTreeMap::new(),
            last_menu_state: None,
            last_selected_session: None,
            row_context_menus: BTreeMap::new(),
            last_list_menu_archived: BTreeMap::new(),
            open_list_menus: BTreeMap::new(),
            last_consumed_list_menu_anchors: BTreeMap::new(),
            last_fallback_menu_targets: BTreeMap::new(),
            last_mode: ResponsiveWidthMode::Expanded,
            search_query: String::new(),
            search_open: true,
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

    fn context_menu_entries(locale: crate::AgentLocale, archived: bool) -> Vec<MenuEntry> {
        vec![
            MenuEntry::item("pin", locale.text("Pin / Unpin", "置顶或取消置顶")),
            MenuEntry::item("rename", locale.text("Rename", "重命名")),
            if archived {
                MenuEntry::item("unarchive", locale.text("Unarchive", "取消归档"))
            } else {
                MenuEntry::item("archive", locale.text("Archive", "归档"))
            },
        ]
    }

    fn view_menu_entries(
        locale: crate::AgentLocale,
        group_by: SidebarGroupBy,
        sort: SidebarSort,
        show_archived: bool,
    ) -> Vec<MenuEntry> {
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
        ]
    }

    fn nav_container_inset() -> f32 {
        proposal::metric("spacing", "space-nav-container-inset").unwrap_or(8.0)
    }

    fn nav_row_inset() -> f32 {
        proposal::metric("spacing", "space-nav-row-inset").unwrap_or(8.0)
    }

    fn nav_group_gap() -> f32 {
        proposal::metric("spacing", "space-nav-group-gap").unwrap_or(6.0)
    }

    fn nav_child_indent() -> f32 {
        proposal::metric("size", "size-icon-standard").unwrap_or(16.0) + Spacing::Tight.value()
    }

    fn section_header_label(locale: crate::AgentLocale, group_by: SidebarGroupBy) -> &'static str {
        match group_by {
            SidebarGroupBy::Folder => locale.text("PROJECTS", "项目"),
            SidebarGroupBy::Time | SidebarGroupBy::None => locale.text("THREADS", "对话"),
            SidebarGroupBy::Activity => locale.text("STATUS", "状态"),
            SidebarGroupBy::Endpoint => locale.text("ENDPOINTS", "端点"),
        }
    }

    pub fn build_content() -> Content {
        Self::new().content()
    }

    pub fn content(&self) -> Content {
        let nav_container_inset = Self::nav_container_inset();
        let nav_row_inset = Self::nav_row_inset();
        let nav_group_gap = Self::nav_group_gap();

        let mut view_menu =
            MenuContent::new(self.locale.text("View options", "显示选项"), Vec::new())
                .with_trigger_content(
                    self.locale.text("Group and sort threads", "对话分组和排序"),
                    plain_icon(SIDEBAR_VIEW_MENU_ICON_ID, "tekes-sort"),
                )
                .expect("valid sidebar view menu trigger");
        view_menu.set_trigger_variant(ButtonVariant::Quiet);
        view_menu.set_trigger_toolbar_icon_slot(true);
        view_menu.set_trigger_help(Some(
            self.locale
                .text("Group and sort threads", "对话分组和排序")
                .to_owned(),
        ));
        view_menu
            .set_entries(Self::view_menu_entries(
                self.locale,
                SidebarGroupBy::Folder,
                SidebarSort::RecentActivity,
                false,
            ))
            .expect("valid sidebar view menu entries");

        let new_label = self.locale.text("New thread", "新建对话");
        let new_leading = Content::new(
            SIDEBAR_NEW_LEADING_ID,
            StackContent::horizontal(
                Spacing::Tight.value(),
                vec![
                    plain_icon(SIDEBAR_NEW_ICON_ID, "tekes-new"),
                    Content::new(SIDEBAR_NEW_LABEL_ID, label_text(new_label)),
                ],
            ),
        );
        let new_row = StackContent::horizontal(
            Spacing::Tight.value(),
            vec![
                new_leading,
                Content::new(SIDEBAR_NEW_SHORTCUT_ID, caption_text("⌘N")),
            ],
        )
        .into_content_with_distribution(SIDEBAR_NEW_ROW_ID, MainAxisDistribution::SpaceBetween);
        let mut new_btn = Button::new(new_row)
            .with_accessible_name(new_label)
            .with_help(format!("{new_label} (⌘N)"));
        new_btn.set_variant(ButtonVariant::Quiet);
        new_btn.set_fill_width(true);
        new_btn.set_content_alignment(MainAxisDistribution::SpaceBetween);

        let mut search_field = SearchFieldContent::new(
            self.locale.text("Search threads", "搜索对话"),
            &self.search_query,
        );
        search_field.set_placeholder(Some(
            self.locale
                .text("Search threads\u{2026}", "搜索对话…")
                .to_owned(),
        ));
        let search_row = Content::new(
            SIDEBAR_SEARCH_ROW_ID,
            StackContent::horizontal(
                Spacing::Tight.value(),
                vec![
                    Content::new(SIDEBAR_SEARCH_ID, search_field),
                    Content::new(SIDEBAR_VIEW_MENU_ID, view_menu),
                ],
            )
            .with_flexible_child(SIDEBAR_SEARCH_ID),
        );

        let top_bar = self.build_top_bar(Content::new(SIDEBAR_NEW_BTN_ID, new_btn), search_row);

        let open_project_btn = icon_button(
            SIDEBAR_OPEN_PROJECT_ICON_ID,
            "tekes-folder",
            self.locale.text("Open project", "打开项目"),
        );
        let projects_row = StackContent::horizontal(
            Spacing::Tight.value(),
            vec![
                Content::new(
                    SIDEBAR_PROJECTS_CAPTION_ID,
                    caption_text(Self::section_header_label(
                        self.locale,
                        SidebarGroupBy::Folder,
                    )),
                ),
                Content::new(SIDEBAR_OPEN_PROJECT_BTN_ID, open_project_btn),
            ],
        )
        .into_content_with_distribution(
            SIDEBAR_PROJECTS_ROW_ID,
            MainAxisDistribution::SpaceBetween,
        );
        let projects_header = StackContent::vertical(0.0, vec![projects_row])
            .into_content_with_padding(
                SIDEBAR_PROJECTS_HEADER_ID,
                Insets::new(4.0, 0.0, 0.0, nav_row_inset),
            );

        let groups_stack = Content::new(
            SIDEBAR_GROUPS_STACK_ID,
            StackContent::vertical(nav_group_gap, Vec::new()),
        );

        let list_scroll = ScrollContent::new(ScrollArea::default(), groups_stack).scrollbar(true);

        let mut settings_btn = icon_text_button(
            ComponentId(624),
            SIDEBAR_SETTINGS_ICON_ID,
            ComponentId(625),
            "tekes-settings",
            self.locale.text("Settings", "设置"),
        );
        settings_btn.set_fill_width(true);

        let context_menu = Content::new(
            SIDEBAR_CONTEXT_MENU_ID,
            MenuContent::context_menu(
                self.locale.text("Thread actions", "对话操作"),
                Self::context_menu_entries(self.locale, false),
            )
            .expect("valid sidebar context menu entries"),
        );
        let row_context_menus = Content::new(
            SIDEBAR_CONTEXT_MENUS_ID,
            StackContent::vertical(0.0, Vec::new()),
        );

        StackContent::vertical(
            Spacing::Regular.value(),
            vec![
                top_bar,
                projects_header,
                Content::new(SIDEBAR_LIST_SCROLL_ID, list_scroll),
                Content::new(SIDEBAR_SETTINGS_BTN_ID, settings_btn),
                context_menu,
                row_context_menus,
            ],
        )
        .with_flexible_child(SIDEBAR_LIST_SCROLL_ID)
        .into_content_with_padding(
            SIDEBAR_ROOT_ID,
            Insets::new(8.0, nav_container_inset, 10.0, nav_container_inset),
        )
        .with_surface("sidebar")
        .expect("valid sidebar surface")
    }

    fn reorder_root_slots(host: &mut ContentHost) {
        const ORDER: &[ComponentId] = &[
            SIDEBAR_TOP_BAR_ID,
            SIDEBAR_SEARCH_SLOT_ID,
            SIDEBAR_SEARCH_STATUS_SLOT_ID,
            SIDEBAR_PROJECTS_HEADER_ID,
            SIDEBAR_LIST_SCROLL_ID,
            SIDEBAR_PAGINATION_SLOT_ID,
            SIDEBAR_ARCHIVED_NOTICE_ROW_ID,
            SIDEBAR_RENAME_ROW_ID,
            SIDEBAR_CONNECTION_SLOT_ID,
            SIDEBAR_SETTINGS_BTN_ID,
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

    fn build_top_bar(&self, new_btn: Content, search_row: Content) -> Content {
        let mut children = Vec::with_capacity(3);
        if self.show_brand_header {
            let brand_label = self
                .brand_name
                .as_deref()
                .unwrap_or_else(|| self.locale.text("Threads", "对话"));
            children.push(Content::new(
                SIDEBAR_BRAND_LABEL_ID,
                heading_text(brand_label),
            ));
        }
        children.push(new_btn);
        children.push(search_row);
        Content::new(
            SIDEBAR_TOP_BAR_ID,
            StackContent::vertical(Spacing::Tight.value(), children),
        )
    }

    fn sync_brand_header(&self, host: &mut ContentHost) {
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
            if host
                .insert(
                    SIDEBAR_TOP_BAR_ID,
                    Content::new(SIDEBAR_BRAND_LABEL_ID, heading_text(desired_label)),
                )
                .is_ok()
            {
                let order: Vec<ComponentId> = [
                    SIDEBAR_BRAND_LABEL_ID,
                    SIDEBAR_NEW_BTN_ID,
                    SIDEBAR_SEARCH_ROW_ID,
                ]
                .into_iter()
                .filter(|id| host.get(*id).is_some())
                .collect();
                let _ = host.reorder(SIDEBAR_TOP_BAR_ID, &order);
            }
        } else if !self.show_brand_header && mounted_brand {
            let _ = host.remove(SIDEBAR_BRAND_LABEL_ID);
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

    /// Currently open context menu `ComponentId` (row-targeted or group-list-level), if any.
    pub fn open_context_menu_id(&self, host: &ContentHost) -> Option<ComponentId> {
        self.row_context_menus
            .keys()
            .copied()
            .chain(self.mounted_groups.iter().map(|g| g.list_menu_id))
            .chain(std::iter::once(SIDEBAR_CONTEXT_MENU_ID))
            .find(|menu_id| {
                host.get(*menu_id)
                    .and_then(|node| node.component::<MenuContent>())
                    .is_some_and(MenuContent::is_open)
            })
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

    fn leading_icon_for(
        item: &SidebarSessionItem,
        group_key: &SidebarGroupKey,
    ) -> Option<&'static str> {
        if item.kind == SidebarSessionKind::DurableFork {
            Some("tekes-fork")
        } else if item.archived {
            Some("tekes-archive")
        } else if item.pinned && *group_key != SidebarGroupKey::Pinned {
            Some("tekes-pinned")
        } else {
            None
        }
    }

    fn status_icon_for(item: &SidebarSessionItem) -> Option<&'static str> {
        match item.activity.status.as_str() {
            "running" => Some("tekes-progress"),
            "waitingForInput" => Some("tekes-warning-fill"),
            "failed" | "error" => Some("tekes-error"),
            _ => None,
        }
    }

    fn build_empty_folder_cta(&self, group_label: &str, base: u64) -> Content {
        let empty_btn_id = ComponentId(base + 9);
        let empty_btn_stack_id = ComponentId(base + 13);
        let empty_btn_icon_id = ComponentId(base + 14);
        let empty_btn_text_id = ComponentId(base + 15);
        let cta_label = self.locale.new_thread_in(group_label);
        let mut cta_btn = icon_text_button(
            empty_btn_stack_id,
            empty_btn_icon_id,
            empty_btn_text_id,
            "tekes-new",
            cta_label,
        );
        cta_btn.set_fill_width(true);
        Content::new(empty_btn_id, cta_btn)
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
        if trimmed.graphemes(true).count() > 10 {
            let truncated: String = trimmed.graphemes(true).take(9).collect();
            Some(format!("{truncated}\u{2026}"))
        } else {
            Some(trimmed.to_owned())
        }
    }

    fn ellipsize_title(title: &str, max_graphemes: usize) -> String {
        let normalized: String = title.split_whitespace().collect::<Vec<_>>().join(" ");
        if normalized.graphemes(true).count() <= max_graphemes {
            return normalized;
        }
        let mut graphemes: Vec<&str> = normalized.graphemes(true).take(max_graphemes - 1).collect();
        if let Some(space_idx) = graphemes
            .iter()
            .rposition(|g| *g == " ")
            .filter(|&i| i >= max_graphemes / 2)
        {
            graphemes.truncate(space_idx);
        }
        let mut out: String = graphemes.concat();
        while out.ends_with([' ', '-', '·', ',']) {
            out.pop();
        }
        out.push('\u{2026}');
        out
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

    #[allow(clippy::too_many_arguments)]
    fn row_content(
        key: ListItemKey,
        leading_icon: Option<&str>,
        status_icon: Option<&str>,
        is_folder_child: bool,
        title: String,
        endpoint_badge: Option<&str>,
        meta_line: Option<&str>,
        snippet: Option<&str>,
    ) -> Content {
        let decor_base = SIDEBAR_ROW_DECOR_BASE + key.0 * 8;
        let row_id = ComponentId(decor_base);
        let icon_id = ComponentId(decor_base + 1);
        let title_id = ComponentId(decor_base + 2);
        let badge_id = ComponentId(decor_base + 3);
        let top_row_id = ComponentId(decor_base + 4);
        let meta_id = ComponentId(decor_base + 5);
        let snippet_id = ComponentId(decor_base + 6);
        let status_icon_id = ComponentId(decor_base + 7);

        let display_title = Self::ellipsize_title(&title, if snippet.is_some() { 48 } else { 64 });
        let mut top_children = Vec::with_capacity(4);
        if let Some(icon_name) = leading_icon {
            top_children.push(plain_icon(icon_id, icon_name));
        }
        top_children.push(Content::new(title_id, TextContent::new(display_title)));
        if snippet.is_none()
            && let Some(badge) = endpoint_badge
        {
            top_children.push(Content::new(badge_id, caption_text(badge)));
        }
        if let Some(status_name) = status_icon {
            top_children.push(plain_icon(status_icon_id, status_name));
        }
        let top_row = StackContent::horizontal(Spacing::Tight.value(), top_children)
            .with_flexible_child(title_id);
        let left_indent = if is_folder_child && leading_icon.is_none() {
            Insets::new(0.0, 0.0, 0.0, Self::nav_child_indent())
        } else {
            Insets::ZERO
        };

        if let Some(snippet_text) = snippet {
            let mut lines = vec![Content::new(top_row_id, top_row)];
            if let Some(meta) = meta_line
                && !meta.trim().is_empty()
            {
                lines.push(Content::new(meta_id, caption_text(meta.to_owned())));
            }
            lines.push(Content::new(
                snippet_id,
                caption_text(snippet_text.to_owned()),
            ));
            StackContent::vertical(Spacing::Micro.value(), lines)
                .into_content_with_padding(row_id, left_indent)
        } else {
            top_row.into_content_with_padding(row_id, left_indent)
        }
    }

    fn set_search_visible(&self, host: &mut ContentHost, visible: bool) {
        if visible && host.get(SIDEBAR_SEARCH_ID).is_some() {
            return;
        }
        let is_mounted = host.get(SIDEBAR_SEARCH_ID).is_some();
        if visible && !is_mounted {
            let mut search = SearchFieldContent::new(
                self.locale.text("Search threads", "搜索对话"),
                &self.search_query,
            );
            search.set_placeholder(Some(
                self.locale
                    .text("Search threads\u{2026}", "搜索对话…")
                    .to_owned(),
            ));
            let slot = Content::new(
                SIDEBAR_SEARCH_SLOT_ID,
                StackContent::vertical(0.0, vec![Content::new(SIDEBAR_SEARCH_ID, search)]),
            );
            Self::sync_optional_slot(host, SIDEBAR_SEARCH_SLOT_ID, Some(slot));
        }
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
            let slot = Content::new(
                SIDEBAR_RENAME_ROW_ID,
                StackContent::horizontal(
                    Spacing::Tight.value(),
                    vec![
                        Content::new(SIDEBAR_RENAME_INPUT_ID, input),
                        Content::new(SIDEBAR_RENAME_BTN_ID, save_btn),
                        Content::new(SIDEBAR_RENAME_CANCEL_BTN_ID, cancel_btn),
                    ],
                )
                .with_flexible_child(SIDEBAR_RENAME_INPUT_ID),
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
            let slot = Content::new(
                SIDEBAR_ARCHIVED_NOTICE_ROW_ID,
                StackContent::horizontal(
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
                .with_flexible_child(SIDEBAR_ARCHIVED_NOTICE_LABEL_ID),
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
                                archived: meta.archived,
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
            let desired_archived = live_target
                .as_ref()
                .and_then(|addr| self.item_meta.get(addr))
                .map_or_else(
                    || self.default_mounted_group_archived(group),
                    |meta| meta.archived,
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
                if self
                    .last_list_menu_archived
                    .get(&group.list_menu_id)
                    .copied()
                    != Some(desired_archived)
                    && let Some(menu) = host
                        .get_mut(group.list_menu_id)
                        .and_then(|c| c.component_mut::<MenuContent>())
                    && menu
                        .set_entries(Self::context_menu_entries(self.locale, desired_archived))
                        .is_ok()
                {
                    self.last_list_menu_archived
                        .insert(group.list_menu_id, desired_archived);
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

            if self
                .last_list_menu_archived
                .get(&group.list_menu_id)
                .copied()
                != Some(meta.archived)
            {
                let updated = host
                    .get_mut(group.list_menu_id)
                    .and_then(|c| c.component_mut::<MenuContent>())
                    .is_some_and(|menu| {
                        menu.set_entries(Self::context_menu_entries(self.locale, meta.archived))
                            .is_ok()
                    });
                if updated {
                    self.last_list_menu_archived
                        .insert(group.list_menu_id, meta.archived);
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
                            archived: meta.archived,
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
                        archived: meta.archived,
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
            if let Some(field) = host
                .get_mut(SIDEBAR_SEARCH_ID)
                .and_then(|c| c.component_mut::<SearchFieldContent>())
                && field.query() != self.search_query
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
            let panel = card_panel(
                SIDEBAR_SEARCH_STATUS_PANEL_ID,
                Content::new(
                    SIDEBAR_SEARCH_STATUS_STACK_ID,
                    StackContent::vertical(Spacing::Tight.value(), items),
                ),
                Insets::new(6.0, 8.0, 6.0, 8.0),
            );
            Some(Content::new(
                SIDEBAR_SEARCH_STATUS_SLOT_ID,
                StackContent::vertical(0.0, vec![panel]),
            ))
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
            let mut btn = Button::new(label)
                .with_accessible_name(self.locale.text("Show more threads", "显示更多对话"));
            btn.set_variant(ButtonVariant::Secondary);
            Some(Content::new(
                SIDEBAR_PAGINATION_SLOT_ID,
                StackContent::vertical(0.0, vec![Content::new(SIDEBAR_LOAD_MORE_BTN_ID, btn)]),
            ))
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
            let mut items = vec![Content::new(SIDEBAR_CONNECTION_TEXT_ID, caption_text(msg))];
            if s.can_reconnect {
                let mut retry_btn = Button::new(self.locale.text("Retry connection", "重新连接"));
                retry_btn.set_variant(ButtonVariant::Secondary);
                items.push(Content::new(SIDEBAR_RETRY_BTN_ID, retry_btn));
            }
            let panel = card_panel(
                SIDEBAR_CONNECTION_PANEL_ID,
                Content::new(
                    ComponentId(641),
                    StackContent::vertical(Spacing::Tight.value(), items),
                ),
                Insets::new(8.0, 10.0, 8.0, 10.0),
            );
            Some(Content::new(
                SIDEBAR_CONNECTION_SLOT_ID,
                StackContent::vertical(0.0, vec![panel]),
            ))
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

        let section_label = Self::section_header_label(self.locale, view_model.projection.group_by);
        if let Some(caption) = host
            .get_mut(SIDEBAR_PROJECTS_CAPTION_ID)
            .and_then(|c| c.component_mut::<TextContent>())
            && caption.text() != section_label
        {
            caption.set_text(section_label);
        }

        let menu_state = (
            view_model.projection.group_by,
            view_model.projection.sort,
            view_model.projection.show_archived,
        );
        if self.last_menu_state != Some(menu_state) {
            if let Some(menu) = host
                .get_mut(SIDEBAR_VIEW_MENU_ID)
                .and_then(|c| c.component_mut::<MenuContent>())
            {
                let _ = menu.set_entries(Self::view_menu_entries(
                    self.locale,
                    menu_state.0,
                    menu_state.1,
                    menu_state.2,
                ));
            }
            self.last_menu_state = Some(menu_state);
        }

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
                        archived: item.archived,
                    },
                );
                if !group.collapsed {
                    self.visible_expanded_items.insert(item.address.clone());
                }
            }
            group_display_titles.push(titles);
        }

        let group_keys: Vec<SidebarGroupKey> = groups.iter().map(|g| g.key.clone()).collect();
        let structure_changed = if groups.is_empty() {
            self.last_empty_msg != Some(empty_msg) || self.last_group_keys_sig.is_some()
        } else {
            self.last_group_keys_sig.as_ref() != Some(&group_keys)
        };

        let mut list_replaced_any = false;
        if structure_changed {
            // Clean up any open menus & dynamic row/list context menus before replacing groups.
            self.open_list_menus.clear();
            let old_menus: Vec<ComponentId> = self
                .row_context_menus
                .keys()
                .copied()
                .chain(
                    self.mounted_groups
                        .iter()
                        .filter(|g| g.list_menu_id != SIDEBAR_CONTEXT_MENU_ID)
                        .map(|g| g.list_menu_id),
                )
                .collect();
            self.row_context_menus.clear();
            self.last_list_menu_archived.clear();
            self.last_row_sigs.clear();
            self.last_list_sigs.clear();
            for menu_id in old_menus {
                let _ = host.remove(menu_id);
            }

            if groups.is_empty() {
                replace_stack_children(
                    host,
                    SIDEBAR_GROUPS_STACK_ID,
                    vec![Content::new(
                        SIDEBAR_EMPTY_STATE_ID,
                        secondary_text(empty_msg),
                    )],
                );
                self.mounted_groups.clear();
                self.last_group_keys_sig = None;
                self.last_empty_msg = Some(empty_msg);
            } else {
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
                    let empty_btn_id = ComponentId(base + 9);
                    let create_btn_id = ComponentId(base + 10);
                    let create_icon_id = ComponentId(base + 11);
                    let header_row_id = ComponentId(base + 12);

                    let default_archived = Self::default_group_archived(group);
                    if list_menu_id != SIDEBAR_CONTEXT_MENU_ID
                        && let Ok(menu) = MenuContent::context_menu(
                            self.locale.text("Thread actions", "对话操作"),
                            Self::context_menu_entries(self.locale, default_archived),
                        )
                        && host
                            .insert(SIDEBAR_CONTEXT_MENUS_ID, Content::new(list_menu_id, menu))
                            .is_ok()
                    {
                        self.last_list_menu_archived
                            .insert(list_menu_id, default_archived);
                    }

                    let disc_content = if is_folder {
                        let folder_glyph = if group.collapsed {
                            "tekes-folder"
                        } else {
                            "tekes-folder-open"
                        };
                        let header = StackContent::horizontal(
                            Spacing::Tight.value(),
                            vec![
                                plain_icon(folder_icon_id, folder_glyph),
                                Content::new(title_id, TextContent::new(group_label)),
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
                        .with_group_row_layout()
                        .with_trigger_focusable(false);
                        if group.workspace_path.is_some() {
                            let create_btn = icon_button(
                                create_icon_id,
                                "tekes-new",
                                &self.locale.new_thread_in(group_label),
                            );
                            Content::new(
                                header_row_id,
                                StackContent::horizontal(
                                    Spacing::Micro.value(),
                                    vec![
                                        Content::new(disc_id, disc),
                                        Content::new(create_btn_id, create_btn),
                                    ],
                                )
                                .with_flexible_child(disc_id),
                            )
                        } else {
                            Content::new(disc_id, disc)
                        }
                    } else {
                        let header = StackContent::horizontal(
                            Spacing::Tight.value(),
                            vec![Content::new(title_id, caption_text(group_label))],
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
                        .with_section_header_layout()
                        .with_trigger_focusable(false);
                        Content::new(disc_id, disc)
                    };

                    let mut list_sig = String::new();
                    let mut item_keys = Vec::with_capacity(group.items.len());
                    let mut list_items = Vec::with_capacity(group.items.len());
                    let mut display_rows = Vec::with_capacity(group.items.len());
                    for (item, title) in group.items.iter().zip(titles.iter()) {
                        let key = self.key_for(&item.address);
                        let leading_icon = Self::leading_icon_for(item, &group.key);
                        let status_icon = Self::status_icon_for(item);
                        let title = title.clone();
                        let badge = Self::badge_for(item, view_model);
                        let snippet = item.search_snippet.as_deref().map(Self::compact_snippet);
                        let meta_line = snippet
                            .as_ref()
                            .map(|_| Self::search_meta_line(self.locale, item));
                        let row_sig = format!(
                            "{}:{is_folder}:{}:{}:{title}:{}:{}:{}",
                            key.0,
                            leading_icon.unwrap_or(""),
                            status_icon.unwrap_or(""),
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
                        list_items.push(KeyedListItem {
                            key,
                            name: title.clone(),
                        });
                        display_rows.push(ListRowDisplay {
                            key,
                            row_id: ComponentId(SIDEBAR_ROW_BASE + key.0),
                            display: ListDisplayUpdate::Replace(Self::row_content(
                                key,
                                leading_icon,
                                status_icon,
                                is_folder,
                                title,
                                badge.as_deref(),
                                meta_line.as_deref(),
                                snippet.as_deref(),
                            )),
                        });
                    }

                    let mut group_children = vec![disc_content];
                    if !group.collapsed {
                        if group.items.is_empty() {
                            group_children.push(self.build_empty_folder_cta(group_label, base));
                        } else {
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
                                group_children.push(Content::new(list_id, list));
                                self.last_list_sigs.insert(list_id, list_sig);
                            }
                        }
                    }
                    children.push(Content::new(
                        group_stack_id,
                        StackContent::vertical(0.0, group_children),
                    ));
                    mounted.push(MountedGroup {
                        key: group.key.clone(),
                        label: group_label.to_owned(),
                        workspace_path: group.workspace_path.clone(),
                        workspace_id: group.workspace_id.clone(),
                        group_stack_id,
                        disc_id,
                        trigger_id,
                        title_id,
                        folder_icon_id,
                        is_folder,
                        create_btn_id,
                        empty_btn_base: base,
                        list_id,
                        empty_btn_id,
                        list_menu_id,
                        list_menu_bound_mount: None,
                        item_keys,
                    });
                }
                replace_stack_children(host, SIDEBAR_GROUPS_STACK_ID, children);
                self.mounted_groups = mounted;
                self.last_group_keys_sig = Some(group_keys);
                self.last_empty_msg = None;
                list_replaced_any = true;
            }
        } else if !groups.is_empty() {
            // Update headers and per-group keyed lists IN-PLACE so unchanged rows preserve their mounts!
            let mut mounted_groups = std::mem::take(&mut self.mounted_groups);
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
                if mounted.is_folder {
                    let desired_glyph = if group.collapsed {
                        "tekes-folder"
                    } else {
                        "tekes-folder-open"
                    };
                    if let Some(icon) = host
                        .get_mut(mounted.folder_icon_id)
                        .and_then(|c| c.component_mut::<IconContent>())
                    {
                        let _ = icon.set_glyph(desired_glyph);
                    }
                }

                mounted.workspace_path = group.workspace_path.clone();
                mounted.workspace_id = group.workspace_id.clone();

                if group.collapsed {
                    if host.get(mounted.list_id).is_some() {
                        let _ = host.remove(mounted.list_id);
                        mounted.list_menu_bound_mount = None;
                    }
                    if host.get(mounted.empty_btn_id).is_some() {
                        let _ = host.remove(mounted.empty_btn_id);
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
                    self.last_list_sigs.remove(&mounted.list_id);
                    let cta_label = self.locale.new_thread_in(group_label);
                    let empty_btn_text_id = ComponentId(mounted.empty_btn_base + 15);
                    if host.get(mounted.empty_btn_id).is_some() {
                        if let Some(text) = host
                            .get_mut(empty_btn_text_id)
                            .and_then(|c| c.component_mut::<TextContent>())
                            && text.text() != cta_label
                        {
                            text.set_text(cta_label.clone());
                        }
                        if let Some(btn) = host
                            .get_mut(mounted.empty_btn_id)
                            .and_then(|c| c.component_mut::<Button>())
                        {
                            btn.set_accessible_name(Some(cta_label));
                        }
                    } else {
                        let _ = host.insert(
                            mounted.group_stack_id,
                            self.build_empty_folder_cta(group_label, mounted.empty_btn_base),
                        );
                    }
                    mounted.item_keys.clear();
                    continue;
                }

                if host.get(mounted.empty_btn_id).is_some() {
                    let _ = host.remove(mounted.empty_btn_id);
                }

                let list_mounted = host.get(mounted.list_id).is_some();
                let mut list_sig = String::new();
                let mut item_keys = Vec::with_capacity(group.items.len());
                let mut list_items = Vec::with_capacity(group.items.len());
                let mut display_rows = Vec::with_capacity(group.items.len());
                let mut updated_row_sigs = Vec::with_capacity(group.items.len());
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
                    let leading_icon = Self::leading_icon_for(item, &group.key);
                    let status_icon = Self::status_icon_for(item);
                    let title = title.clone();
                    let badge = Self::badge_for(item, view_model);
                    let snippet = item.search_snippet.as_deref().map(Self::compact_snippet);
                    let meta_line = snippet
                        .as_ref()
                        .map(|_| Self::search_meta_line(self.locale, item));
                    let row_sig = format!(
                        "{}:{}:{}:{}:{title}:{}:{}:{}",
                        key.0,
                        mounted.is_folder,
                        leading_icon.unwrap_or(""),
                        status_icon.unwrap_or(""),
                        badge.as_deref().unwrap_or(""),
                        meta_line.as_deref().unwrap_or(""),
                        snippet.as_deref().unwrap_or(""),
                    );
                    list_sig.push_str(&row_sig);
                    list_sig.push('|');
                    item_keys.push(key);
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
                            leading_icon,
                            status_icon,
                            mounted.is_folder,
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
            let expected_expanded = !group.collapsed;
            if let Some(disc) = host
                .get_mut(mounted.disc_id)
                .and_then(|c| c.component_mut::<DisclosureContent>())
                && disc.expanded() != expected_expanded
            {
                let _ = disc.set_expanded(expected_expanded);
            }
        }

        for (mounted, group) in self.mounted_groups.iter_mut().zip(groups.iter()) {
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

        if list_replaced_any || self.last_selected_session != view_model.selected_session {
            let selected_key = view_model
                .selected_session
                .as_ref()
                .filter(|addr| self.item_meta.get(*addr).is_none_or(|meta| !meta.archived))
                .and_then(|addr| self.id_to_key.get(addr).copied());
            for mounted in &self.mounted_groups {
                let target_key = if mounted.key == SidebarGroupKey::Archived {
                    None
                } else {
                    selected_key.filter(|k| mounted.item_keys.contains(k))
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
                    if existing.archived != item.archived
                        && let Some(menu) = host
                            .get_mut(menu_id)
                            .and_then(|c| c.component_mut::<MenuContent>())
                        && menu
                            .set_entries(Self::context_menu_entries(self.locale, item.archived))
                            .is_ok()
                    {
                        existing.archived = item.archived;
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
                } else if let Ok(menu) = MenuContent::context_menu(
                    self.locale.text("Thread actions", "对话操作"),
                    Self::context_menu_entries(self.locale, item.archived),
                ) && host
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
                                archived: item.archived,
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
            let fallback_archived = fallback_target
                .as_ref()
                .and_then(|addr| self.item_meta.get(addr))
                .map_or_else(
                    || self.default_mounted_group_archived(mounted),
                    |meta| meta.archived,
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
                            .is_none_or(|meta| meta.archived != open.archived)
                    })
                    || self
                        .last_list_menu_archived
                        .get(&mounted.list_menu_id)
                        .copied()
                        != Some(fallback_archived);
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
                .last_list_menu_archived
                .get(&mounted.list_menu_id)
                .copied()
                != Some(fallback_archived)
                && let Some(menu) = host
                    .get_mut(mounted.list_menu_id)
                    .and_then(|c| c.component_mut::<MenuContent>())
                && menu
                    .set_entries(Self::context_menu_entries(self.locale, fallback_archived))
                    .is_ok()
            {
                self.last_list_menu_archived
                    .insert(mounted.list_menu_id, fallback_archived);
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
                out.push(SidebarIntent::TogglePin(address.clone()));
            }
            Some([action]) if action == "rename" => {
                self.renaming_session = Some(address.clone());
                self.set_rename_visible(host, true, &meta.title);
            }
            Some([action]) if action == "archive" => {
                if !meta.archived {
                    out.push(SidebarIntent::ArchiveSession(address.clone()));
                }
            }
            Some([action]) if action == "unarchive" => {
                if meta.archived {
                    out.push(SidebarIntent::UnarchiveSession(address.clone()));
                }
            }
            Some(_) => {}
            None => match sel.index() {
                0 => out.push(SidebarIntent::TogglePin(address.clone())),
                1 => {
                    self.renaming_session = Some(address.clone());
                    self.set_rename_visible(host, true, &meta.title);
                }
                2 => {
                    if meta.archived {
                        out.push(SidebarIntent::UnarchiveSession(address.clone()));
                    } else {
                        out.push(SidebarIntent::ArchiveSession(address.clone()));
                    }
                }
                _ => {}
            },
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
                    out.push(SidebarIntent::SetGroupCollapsed {
                        group: mounted.key.clone(),
                        collapsed: !intent.expanded(),
                    });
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
                if record.action.target == SIDEBAR_VIEW_MENU_ID {
                    match sel.value_path().and_then(|p| p.last()).map(String::as_str) {
                        Some("group:folder") => {
                            out.push(SidebarIntent::SetGroupBy(SidebarGroupBy::Folder));
                        }
                        Some("group:time") => {
                            out.push(SidebarIntent::SetGroupBy(SidebarGroupBy::Time));
                        }
                        Some("group:activity") => {
                            out.push(SidebarIntent::SetGroupBy(SidebarGroupBy::Activity));
                        }
                        Some("group:endpoint") => {
                            out.push(SidebarIntent::SetGroupBy(SidebarGroupBy::Endpoint));
                        }
                        Some("group:none") => {
                            out.push(SidebarIntent::SetGroupBy(SidebarGroupBy::None));
                        }
                        Some("sort:recent") => {
                            out.push(SidebarIntent::SetSort(SidebarSort::RecentActivity));
                        }
                        Some("sort:titleAsc") => {
                            out.push(SidebarIntent::SetSort(SidebarSort::TitleAscending));
                        }
                        Some("sort:titleDesc") => {
                            out.push(SidebarIntent::SetSort(SidebarSort::TitleDescending));
                        }
                        Some("toggle:archived") => out.push(SidebarIntent::ToggleShowArchived),
                        _ => {}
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
                                .is_some_and(|meta| meta.archived == open.archived)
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
            if record.action.target == SIDEBAR_RENAME_INPUT_ID
                && matches!(record.action.kind, ContentActionKind::Submit)
            {
                self.submit_rename(host, &mut out);
                continue;
            }
            if matches!(record.action.kind, ContentActionKind::Activate) {
                if let Some(mounted) = self.mounted_groups.iter().find(|g| {
                    g.empty_btn_id == record.action.target
                        || g.create_btn_id == record.action.target
                }) {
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
                    id if id == SIDEBAR_SEARCH_TOGGLE_BTN_ID => {
                        self.search_open = !self.search_open;
                        if !self.search_open && !self.search_query.is_empty() {
                            self.search_query.clear();
                            out.push(SidebarIntent::SearchChanged(String::new()));
                        }
                        self.set_search_visible(host, self.search_open);
                        if self.search_open {
                            let _ = host.focus(Some(SIDEBAR_SEARCH_ID), true);
                        }
                    }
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
                    id if id == SIDEBAR_SETTINGS_BTN_ID => out.push(SidebarIntent::OpenSettings),
                    _ => {}
                }
            }
        }
        self.sync_list_context_menus(host, selected_session);
        out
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
            archived: false,
            application_archived: false,
            harness_archived: false,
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

        for always_mounted in [
            SIDEBAR_NEW_BTN_ID,
            SIDEBAR_SEARCH_ID,
            SIDEBAR_VIEW_MENU_ID,
            SIDEBAR_OPEN_PROJECT_BTN_ID,
        ] {
            assert!(
                host.get(always_mounted).is_some(),
                "S1 control {always_mounted:?} must be mounted by default"
            );
        }

        let _ = render_host(&mut host, 260.0, 720.0);
        let shortcut_max_x = host.get(SIDEBAR_NEW_SHORTCUT_ID).unwrap().frame().max_x();
        let open_proj_max_x = host
            .get(SIDEBAR_OPEN_PROJECT_BTN_ID)
            .unwrap()
            .frame()
            .max_x();
        assert!(
            shortcut_max_x > 200.0,
            "⌘N shortcut must pin to trailing edge (got max_x={shortcut_max_x})"
        );
        assert!(
            open_proj_max_x > 220.0,
            "open-project icon must pin to trailing edge (got max_x={open_proj_max_x})"
        );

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
            .expect("header row");
        assert!(
            header_row
                .children()
                .iter()
                .all(|c| c.id() != SIDEBAR_BRAND_LABEL_ID)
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

        // No redundant leading tekes-side-chat on ordinary thread; status icon trails title.
        let s1_key = surface.id_to_key[&SessionAddress {
            endpoint_id: "local".to_owned(),
            session_id: "s1".to_owned(),
        }];
        let decor_base = SIDEBAR_ROW_DECOR_BASE + s1_key.0 * 8;
        assert!(
            host.get(ComponentId(decor_base + 1)).is_none(),
            "ordinary thread must not render redundant leading side-chat icon"
        );
        let status_icon = host
            .get(ComponentId(decor_base + 7))
            .and_then(|c| c.component::<IconContent>())
            .expect("running status icon at trailing edge");
        assert_eq!(status_icon.glyph().name, "tekes-progress");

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
            rendered
                .drawn_texts
                .iter()
                .any(|t| t.contains('…') && t.chars().count() < long_title.chars().count()),
            "expected ellipsized title in {:?}",
            rendered.drawn_texts
        );

        let g1 = &surface.mounted_groups[1];
        let empty_btn = host
            .get(g1.empty_btn_id)
            .and_then(|c| c.component::<Button>())
            .expect("empty group button");
        assert_eq!(empty_btn.variant(), ButtonVariant::Quiet);
    }
}
