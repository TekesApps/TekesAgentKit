//! Phase 1 Core Trio integration tests: Sidebar, Transcript, Composer, Summary on AppHost.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use tekes_agent_apphost::{
    AgentRunContainer, AppHostWakeHub, RUN_TOOLBAR_APPROVAL_CMD, RUN_TOOLBAR_EFFORT_CMD,
    RUN_TOOLBAR_HARNESS_CMD, RUN_TOOLBAR_MODEL_CMD, SessionSidebarContainer, SharedAgentWorkbench,
    SummaryContainer,
};
use tekes_agent_components_ui::{
    COMPOSER_ATTACH_BTN_ID, COMPOSER_CARD_ID, COMPOSER_CONTROLS_STACK_ID, COMPOSER_EDITOR_ID,
    COMPOSER_EFFORT_SELECT_ID, COMPOSER_HARNESS_SELECT_ID, COMPOSER_INPUT_ROW_ID,
    COMPOSER_MODEL_SELECT_ID, COMPOSER_PRESET_SELECT_ID, COMPOSER_SEND_BTN_ID,
    RUN_SETUP_TOOLBAR_ROOT_ID, ResponsiveWidthMode, SIDEBAR_GROUPS_STACK_ID, SUMMARY_HEADER_ID,
    TRANSCRIPT_EARLIER_BTN_ID, TRANSCRIPT_LATEST_BTN_ID, TRANSCRIPT_READER_ID,
    TRANSCRIPT_RICH_BODY_ID, TRANSCRIPT_ROOT_ID, TRANSCRIPT_SCROLL_ID, TRANSCRIPT_THINKING_DISC_ID,
    TRANSCRIPT_TURNS_STACK_ID, TranscriptReader, TranscriptSurface,
};
use tekes_agent_contract::{EndpointConnector, SessionAddress};
use tekes_agent_presentation::{ComposerDestination, RunController, RunScope};
use tekes_agent_session::SessionRuntime;
use tekes_agent_ui_bindings::{
    DEFAULT_MAIN_SESSION_ID, FixtureSessionEndpoint, RunWorkbenchBinding, SECONDARY_SESSION_ID,
    SidebarFilterMode, UiWakeNotifier,
};
use tekes_ui_app_host::{
    AppWindow, Container, LocalToolbarAction, LocalToolbarItem, LocalToolbarTone, OthersOptions,
    PresentationOptions, navigation,
};
use tekes_ui_controls::{
    ReadingAnchorUpdate,
    composition::{
        AccessibilityAction, Button, Component, ComponentId, Content, ContentAction,
        ContentActionKind, ContentActionPayload, ContentActionRecord, ContentActionSource,
        ContentEvent, ContentHost, ContentReadingAnchorUpdate, ContentRole,
        KeyedSelectableListContent, MenuContent, MenuEntry, RichContent, ScrollContent,
        StackContent, TextContent, TextFieldContent,
    },
    extended::Axis,
};
use tekes_ui_render::Renderer;
use tekes_ui_scene::{Point, Rect, Scene};
use tekes_ui_text::{
    coretext::{CoreTextFonts, CoreTextShaper},
    traits::Shaper,
};
use tekes_ui_tokens::{Palette, Theme, proposal};

struct TestTextBackend(CoreTextShaper, Option<BTreeSet<String>>);

impl TestTextBackend {
    fn new() -> Self {
        Self(CoreTextShaper::new(CoreTextFonts::new()), None)
    }
}

impl tekes_ui_controls::TextSurfaceTextRenderer for TestTextBackend {
    fn push_visible(
        &mut self,
        _: &mut Scene,
        _: &tekes_ui_text::Paragraph,
        _: Point,
        _: tekes_ui_tokens::Rgba,
        _: Rect,
    ) {
    }
}

impl tekes_ui_controls::TextSurfaceHost for TestTextBackend {
    fn shape_surface(
        &mut self,
        text: &str,
        role: proposal::TextRole,
        width: Option<f32>,
    ) -> std::rc::Rc<tekes_ui_text::Paragraph> {
        if let Some(labels) = &mut self.1 {
            labels.insert(text.to_owned());
        }
        std::rc::Rc::new(self.0.shape(
            text,
            &tekes_ui_text::TextStyle::system(role.style().size),
            &tekes_ui_text::ShapeOptions {
                width: width.map(f64::from),
                line_spacing: 0.0,
            },
        ))
    }

    fn shape_label(
        &mut self,
        text: &str,
        role: proposal::TextRole,
        width: f32,
        _options: tekes_ui_text::LabelOptions,
    ) -> Option<std::rc::Rc<tekes_ui_text::LabelLayout>> {
        let paragraph = (*self.shape_surface(text, role, Some(width))).clone();
        Some(std::rc::Rc::new(tekes_ui_text::LabelLayout::new(
            text,
            paragraph,
            f64::from(width),
            0.0,
            Vec::new(),
        )))
    }
}

impl tekes_ui_controls::ButtonTextRenderer for TestTextBackend {
    fn measure(
        &mut self,
        text: &str,
        role: proposal::TextRole,
        width: f32,
    ) -> tekes_ui_scene::Size {
        let p = tekes_ui_controls::TextSurfaceHost::shape_surface(self, text, role, Some(width));
        tekes_ui_scene::Size::new(p.width as f32, p.height as f32)
    }

    fn draw(
        &mut self,
        _: &mut Scene,
        _: &str,
        _: proposal::TextRole,
        _: Rect,
        _: tekes_ui_controls::ButtonTextAlign,
        _: tekes_ui_tokens::Rgba,
    ) {
    }

    fn text_surface_host(&mut self) -> Option<&mut dyn tekes_ui_controls::TextSurfaceHost> {
        Some(self)
    }

    fn icon_renderer(&mut self) -> Option<&mut dyn tekes_ui_controls::layout_view::IconRenderer> {
        Some(self)
    }
}

impl tekes_ui_controls::layout_view::IconRenderer for TestTextBackend {
    fn draw_icon(&mut self, _: &mut Scene, _: &str, _: Rect, _: tekes_ui_tokens::Rgba) {}

    fn prepare_icon(
        &mut self,
        _: &str,
        _: f32,
        _: f32,
        _: tekes_ui_tokens::Rgba,
    ) -> Result<
        tekes_ui_controls::composition::IconImage,
        tekes_ui_controls::composition::IconRenderError,
    > {
        Ok(tekes_ui_controls::composition::IconImage::new(
            tekes_ui_scene::ImageId(1),
            std::rc::Rc::new(()),
        ))
    }
}

fn setup_workbench() -> (
    tokio::runtime::Runtime,
    FixtureSessionEndpoint,
    Arc<RunWorkbenchBinding>,
    SharedAgentWorkbench,
) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let endpoint = FixtureSessionEndpoint::with_timing(Duration::ZERO, Duration::from_millis(5));
    let connector: Arc<dyn EndpointConnector> = Arc::new(endpoint.clone());
    let (runtime, controller) = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn("fixture", connector));
        runtime.wait_ready(Duration::from_secs(5)).await.unwrap();
        let controller = Arc::new(RunController::new(Arc::clone(&runtime)).unwrap());
        (runtime, controller)
    });
    let workbench = SharedAgentWorkbench::new();
    let wake: Arc<dyn UiWakeNotifier> = workbench.wake_hub();
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new("fixture", runtime, controller, rt.handle().clone(), wake)
    };
    binding
        .open_initial_session(DEFAULT_MAIN_SESSION_ID)
        .unwrap();
    workbench.attach_run_binding(Arc::clone(&binding));
    (rt, endpoint, binding, workbench)
}

#[test]
fn phase1_sidebar_navigation_summary_and_actionable_respond_work() {
    let (_rt, _endpoint, binding, workbench) = setup_workbench();

    let sidebar = SessionSidebarContainer::build("agent-sidebar", workbench.clone()).unwrap();
    let run_container = AgentRunContainer::build("agent-run", workbench.clone()).unwrap();
    let summary = SummaryContainer::build_tab("agent-summary", workbench.clone()).unwrap();

    let containers = vec![
        Container::from(sidebar),
        Container::from(run_container),
        Container::from(summary),
    ];
    drop(containers);

    let mut sidebar = SessionSidebarContainer::build("agent-sidebar", workbench.clone()).unwrap();
    let mut run = AgentRunContainer::build("agent-run", workbench.clone()).unwrap();
    let mut summary = SummaryContainer::build_tab("agent-summary", workbench.clone()).unwrap();

    let mut text = TestTextBackend::new();
    let mut scene = Scene::new();
    let palette = Palette::from(Theme::LIGHT);
    let area = Rect::new(0.0, 0.0, 760.0, 720.0);

    // Trigger direct prepare via host simulation: switch to session-beta via binding & verify Summary subagents update.
    binding.select_session(SECONDARY_SESSION_ID);
    workbench.set_active_session(tekes_agent_contract::SessionAddress {
        endpoint_id: "fixture".into(),
        session_id: SECONDARY_SESSION_ID.into(),
    });
    assert!(workbench.pop_navigation().is_some());

    // Wait briefly for session-beta journal snapshot.
    for _ in 0..40 {
        if binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|i| i.text.contains("只读子代理"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let snap = binding.run_snapshot();
    assert!(!snap.transcript.items.is_empty());

    // Verify actionable prompt on session-beta ("q-beta-1") and resolve it via RunWorkbenchBinding.
    let actionables = binding.actionables_for(&snap);
    assert_eq!(actionables.len(), 1);
    assert_eq!(actionables[0].id(), "q-beta-1");
    let choice = &actionables[0].choices[0];
    binding.respond_actionable(
        actionables[0].scope(),
        actionables[0].id(),
        actionables[0].revision(),
        choice.outcome().clone(),
    );

    for _ in 0..40 {
        let s = binding.run_snapshot();
        if binding.actionables_for(&s).is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(binding.actionables_for(&binding.run_snapshot()).is_empty());

    // Summary facts on session-beta resolve the child UUID subagent link.
    let facts = binding
        .summary_facts_for(&binding.run_snapshot())
        .expect("summary facts");
    assert_eq!(facts.subagents.len(), 1);
    assert!(facts.subagents[0].session_id.is_some());

    // Host summary custom section injection works cleanly.
    binding.set_host_summary_sections(vec![(
        "CAD 模型状态".to_owned(),
        vec![("零件总数".to_owned(), "42".to_owned())],
    )]);

    // Sidebar filter & pin work synchronously.
    assert!(binding.sidebar_rows().len() >= 2);
    binding.toggle_pin(SECONDARY_SESSION_ID);
    binding.set_sidebar_filter(SidebarFilterMode::Pinned);
    let pinned_rows = binding.sidebar_rows();
    assert!(pinned_rows.iter().all(|r| r.pinned));
    binding.set_sidebar_filter(SidebarFilterMode::All);

    sidebar.with_host(&mut |h| assert!(h.get(SIDEBAR_GROUPS_STACK_ID).is_some()));
    run.with_host(&mut |h| {
        assert!(h.get(COMPOSER_EDITOR_ID).is_some());
        assert!(h.get(TRANSCRIPT_SCROLL_ID).is_some());
        let turn_count = h
            .get(TRANSCRIPT_TURNS_STACK_ID)
            .and_then(|c| c.component::<StackContent>())
            .map_or(0, |s| s.children().len());
        assert!(
            turn_count >= 1,
            "expected structured turns mounted in transcript scroll"
        );
        h.render(&mut scene, &mut text, area, area, palette)
            .unwrap();
    });
    summary.with_host(&mut |h| assert!(h.get(SUMMARY_HEADER_ID).is_some()));
}

#[test]
fn phase1_streaming_load_earlier_anchor_compact_layout_and_gpu_render() {
    let (_rt, _endpoint, binding, workbench) = setup_workbench();

    // Send a prompt on session-alpha after changing model/effort/preset toolbar settings
    // so RunSubmissionPreparation handles non-empty draft.settings cleanly.
    binding.set_model(1);
    binding.set_effort(2);
    binding.set_preset(1);
    let dest = ComposerDestination::run(RunScope::main("fixture", DEFAULT_MAIN_SESSION_ID));
    binding.set_draft_text(&dest, "测试流式推送".to_owned());
    binding.submit_destination(&dest);

    let initial_len = binding.run_snapshot().transcript.items.len();
    for _ in 0..80 {
        let snap = binding.run_snapshot();
        if snap
            .transcript
            .items
            .iter()
            .any(|i| i.text.contains("WindowWake OK") && !i.is_provisional)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(binding.last_error(), None);
    assert!(
        binding.run_snapshot().transcript.items.len() > initial_len,
        "streamed response must commit into transcript"
    );

    // Check TranscriptReader prepend anchor preservation + JumpToLatest.
    let mut reader = TranscriptReader::new();
    let base_turns: Vec<String> = (10..=26)
        .map(|i| format!("你 · #t-{i}\n轮次 {i} 内容，用来测量加载更早消息时的阅读锚点位移。"))
        .collect();
    let doc_v1 = base_turns.join("\n\n");
    reader.set_or_update("alpha", &doc_v1);
    let mut text = TestTextBackend::new();
    let viewport = Rect::new(0.0, 0.0, 680.0, 280.0);
    {
        let role = reader.surface.role();
        reader.reading.layout_with(
            &mut reader.surface,
            viewport,
            Some(viewport),
            2.0,
            1.0,
            |s, w| tekes_ui_controls::TextSurfaceHost::shape_surface(&mut text, s, role, w),
        );
    }
    reader.surface.scroll_mut().scroll_by(0.0, 160.0);
    reader.stop_following();
    {
        let role = reader.surface.role();
        reader.reading.layout_with(
            &mut reader.surface,
            viewport,
            Some(viewport),
            2.0,
            1.0,
            |s, w| tekes_ui_controls::TextSurfaceHost::shape_surface(&mut text, s, role, w),
        );
    }
    let y_before = reader.surface.scroll().offset.y;

    let older_turns: Vec<String> = (1..=9)
        .map(|i| format!("你 · #t-{i}\n更早历史消息 {i}，验证前置分页保持滚动偏移。"))
        .collect();
    let doc_v2 = format!("{}\n\n{doc_v1}", older_turns.join("\n\n"));
    reader.set_or_update("alpha", &doc_v2);
    assert_eq!(reader.last_anchor_update, Some(ReadingAnchorUpdate::Mapped));
    {
        let role = reader.surface.role();
        reader.reading.layout_with(
            &mut reader.surface,
            viewport,
            Some(viewport),
            2.0,
            1.0,
            |s, w| tekes_ui_controls::TextSurfaceHost::shape_surface(&mut text, s, role, w),
        );
    }
    assert!(
        reader.surface.scroll().offset.y > y_before + 80.0,
        "prepend must advance scroll offset to keep reading anchor"
    );
    reader.follow_latest();
    assert!(reader.reading.is_following_latest());

    // Check single-row pure-input ComposerSurface & top RunSetupToolbar responsive layout + locking.
    let composer_host = tekes_ui_controls::composition::ContentHost::new(
        tekes_agent_components_ui::ComposerSurface::build_content(),
    )
    .unwrap();
    assert!(composer_host.get(COMPOSER_CARD_ID).is_some());
    assert!(composer_host.get(COMPOSER_INPUT_ROW_ID).is_some());
    assert!(composer_host.get(COMPOSER_ATTACH_BTN_ID).is_some());
    assert!(composer_host.get(COMPOSER_EDITOR_ID).is_some());
    assert!(composer_host.get(COMPOSER_SEND_BTN_ID).is_some());
    assert!(composer_host.get(COMPOSER_MODEL_SELECT_ID).is_none());
    assert!(composer_host.get(COMPOSER_PRESET_SELECT_ID).is_none());
    assert!(composer_host.get(COMPOSER_EFFORT_SELECT_ID).is_none());
    assert!(composer_host.get(COMPOSER_HARNESS_SELECT_ID).is_none());

    let mut setup_toolbar = tekes_agent_components_ui::RunSetupToolbar::new();
    let snap = binding.run_snapshot();
    assert!(snap.run.is_some() && !snap.transcript.items.is_empty());
    let mut toolbar_host = tekes_ui_controls::composition::ContentHost::new(
        tekes_agent_components_ui::RunSetupToolbar::build_content(
            vec!["Tekes".into(), "Pi".into(), "DSH".into()],
            vec!["Workspace Write".into()],
            vec!["claude-sonnet-4".into()],
            vec!["Low".into(), "Medium".into(), "High".into()],
        ),
    )
    .unwrap();
    setup_toolbar.sync(
        &mut toolbar_host,
        &snap,
        0,
        0,
        0,
        1,
        ResponsiveWidthMode::Compact,
    );
    assert_eq!(
        toolbar_host
            .get(COMPOSER_CONTROLS_STACK_ID)
            .unwrap()
            .component::<StackContent>()
            .unwrap()
            .axis(),
        Axis::Vertical
    );
    setup_toolbar.sync(
        &mut toolbar_host,
        &snap,
        0,
        0,
        0,
        1,
        ResponsiveWidthMode::Expanded,
    );
    assert_eq!(
        toolbar_host
            .get(COMPOSER_CONTROLS_STACK_ID)
            .unwrap()
            .component::<StackContent>()
            .unwrap()
            .axis(),
        Axis::Horizontal
    );

    // Harness stays locked on an established thread: label omits dropdown chevron, items disable.
    let harness_menu = toolbar_host
        .get(COMPOSER_HARNESS_SELECT_ID)
        .unwrap()
        .component::<MenuContent>()
        .unwrap();
    assert_eq!(harness_menu.trigger().label(), "Tekes");
    assert!(
        format!("{harness_menu:?}").contains("disabled: true"),
        "expected locked harness items to be disabled"
    );
    assert_eq!(binding.selected_harness(), "Tekes");
    binding.set_harness(1);
    assert_eq!(binding.selected_harness(), "Tekes");

    // Verify Window Toolbar dynamic menus & actions on AgentRunContainer.
    fn menu_selection_payload(
        value: &str,
        text: &mut TestTextBackend,
    ) -> Option<ContentActionPayload> {
        let mut menu = MenuContent::new("toolbar-test", vec![value.to_owned()]);
        menu.set_entries(vec![MenuEntry::item(value, value)])
            .unwrap();
        let mut h = ContentHost::new(Content::new(ComponentId(1), menu)).unwrap();
        h.set_action_events(true);
        let open_resp = h.accessibility_action(ComponentId(1), None, AccessibilityAction::Press);
        assert!(open_resp.consumed);
        let rect = Rect::new(0.0, 0.0, 240.0, 240.0);
        h.render(
            &mut Scene::new(),
            text,
            rect,
            rect,
            Palette::from(Theme::LIGHT),
        )
        .unwrap();
        let part_id = h
            .get(ComponentId(1))
            .unwrap()
            .component::<MenuContent>()
            .unwrap()
            .semantic_parts()
            .into_iter()
            .find(|p| p.semantics.role == ContentRole::MenuItem)
            .expect("rendered MenuItem semantic part")
            .index;
        let pick_resp =
            h.accessibility_action(ComponentId(1), Some(part_id), AccessibilityAction::Press);
        assert!(pick_resp.activated);
        h.drain_action_records().into_iter().find_map(|r| r.payload)
    }

    binding.set_model(0);
    binding.set_preset(0);
    binding.set_effort(1);
    let initial_items = AgentRunContainer::build_toolbar_items(&workbench);
    assert_eq!(initial_items.len(), 1);
    let LocalToolbarItem::Group(initial_group) = &initial_items[0] else {
        panic!("expected single setup group, got {initial_items:?}");
    };
    assert!(initial_group.plain);
    assert_eq!(initial_group.items.len(), 3);
    match &initial_group.items[0] {
        LocalToolbarItem::Menu(m) => {
            assert_eq!(m.id, RUN_TOOLBAR_HARNESS_CMD);
            assert_eq!(m.title, "Tekes");
            assert!(m.icon.is_none());
            assert!(!m.dropdown_indicator);
            assert!(m.enabled);
            assert!(m.read_only);
            assert_eq!(m.tone, LocalToolbarTone::Secondary);
            assert!(!m.tooltip.as_deref().is_some_and(|t| t.contains("Coding")));
            assert_eq!(
                m.entries,
                vec![
                    MenuEntry::Item {
                        value: "Tekes".to_owned(),
                        label: "Tekes".to_owned(),
                        checked: Some(true),
                        disabled: false,
                    },
                    MenuEntry::Item {
                        value: "Pi".to_owned(),
                        label: "Pi".to_owned(),
                        checked: Some(false),
                        disabled: false,
                    },
                    MenuEntry::Item {
                        value: "DSH".to_owned(),
                        label: "DSH".to_owned(),
                        checked: Some(false),
                        disabled: false,
                    },
                ]
            );
        }
        other => panic!("expected Harness menu item, got {other:?}"),
    }
    match &initial_group.items[1] {
        LocalToolbarItem::Menu(m) => {
            assert_eq!(m.id, RUN_TOOLBAR_APPROVAL_CMD);
            assert_eq!(m.title, "Workspace Write");
            assert!(m.icon.is_none());
            assert!(!m.dropdown_indicator);
            assert!(m.enabled);
            assert_eq!(m.tone, LocalToolbarTone::Secondary);
        }
        other => panic!("expected Approval menu item, got {other:?}"),
    }
    match &initial_group.items[2] {
        LocalToolbarItem::Button(status) => {
            assert_eq!(status.id, tekes_agent_apphost::RUN_TOOLBAR_MODEL_STATUS_CMD);
            assert!(!status.enabled);
            assert_eq!(status.title, "No models");
            assert!(status.tooltip.is_some());
        }
        other => {
            panic!("expected non-menu model status button when catalog is empty, got {other:?}")
        }
    }

    // Locked Harness ignores toolbar selection while keeping action handled.
    let harness_action = LocalToolbarAction {
        id: RUN_TOOLBAR_HARNESS_CMD,
        source: ContentActionSource::Pointer,
        payload: menu_selection_payload("Pi", &mut text),
    };
    assert!(AgentRunContainer::handle_toolbar_action(
        &workbench,
        &harness_action
    ));
    assert_eq!(binding.selected_harness(), "Tekes");

    // Empty-catalog endpoint ignores fake Model/Effort menu selections.
    let effort_action = LocalToolbarAction {
        id: RUN_TOOLBAR_EFFORT_CMD,
        source: ContentActionSource::Pointer,
        payload: menu_selection_payload("High", &mut text),
    };
    assert!(AgentRunContainer::handle_toolbar_action(
        &workbench,
        &effort_action
    ));
    assert!(!binding.has_model_selection());

    let model_action = LocalToolbarAction {
        id: RUN_TOOLBAR_MODEL_CMD,
        source: ContentActionSource::Pointer,
        payload: menu_selection_payload("gpt-5", &mut text),
    };
    assert!(AgentRunContainer::handle_toolbar_action(
        &workbench,
        &model_action
    ));
    assert!(!binding.has_model_selection());

    let approval_read_only = LocalToolbarAction {
        id: RUN_TOOLBAR_APPROVAL_CMD,
        source: ContentActionSource::Pointer,
        payload: menu_selection_payload("read-only", &mut text),
    };
    assert!(AgentRunContainer::handle_toolbar_action(
        &workbench,
        &approval_read_only
    ));
    assert_eq!(binding.selected_preset(), "Read Only");

    let refreshed_read_only = AgentRunContainer::build_toolbar_items(&workbench);
    let LocalToolbarItem::Group(refreshed_group) = &refreshed_read_only[0] else {
        panic!("expected setup group");
    };
    match &refreshed_group.items[1] {
        LocalToolbarItem::Menu(m) => {
            assert_eq!(m.title, "Read Only");
            assert!(m.icon.is_none());
            assert_eq!(m.tone, LocalToolbarTone::Secondary);
            assert!(!m.dropdown_indicator);
            assert!(m.enabled);
        }
        other => panic!("expected Approval menu, got {other:?}"),
    }
    assert!(matches!(
        &refreshed_group.items[2],
        LocalToolbarItem::Button(b) if b.id == tekes_agent_apphost::RUN_TOOLBAR_MODEL_STATUS_CMD && !b.enabled
    ));

    let approval_full_access = LocalToolbarAction {
        id: RUN_TOOLBAR_APPROVAL_CMD,
        source: ContentActionSource::Pointer,
        payload: menu_selection_payload("danger-full-access", &mut text),
    };
    let revision = workbench.revision();
    let settings = binding.draft_snapshot().settings;
    assert!(AgentRunContainer::handle_toolbar_action(
        &workbench,
        &approval_full_access
    ));
    assert_eq!(workbench.revision(), revision);
    assert_eq!(binding.draft_snapshot().settings, settings);
    assert_eq!(binding.selected_preset(), "Read Only");

    workbench.set_full_access_confirmation(|| true);
    assert!(AgentRunContainer::handle_toolbar_action(
        &workbench,
        &approval_full_access
    ));
    assert_eq!(binding.selected_preset(), "Full Access");
    let refreshed_full = AgentRunContainer::build_toolbar_items(&workbench);
    let LocalToolbarItem::Group(refreshed_full_group) = &refreshed_full[0] else {
        panic!("expected setup group");
    };
    match &refreshed_full_group.items[1] {
        LocalToolbarItem::Menu(m) => {
            assert_eq!(m.title, "Full Access");
            assert!(m.icon.is_none());
            assert!(!m.dropdown_indicator);
            assert_eq!(m.tone, LocalToolbarTone::Warning);
        }
        other => panic!("expected Full Access Approval menu, got {other:?}"),
    }

    // Assemble full 3-column AppWindow (`nav_bar`, `focus`, `others` List card) & render Metal GPU frame.
    let sidebar = SessionSidebarContainer::build("agent-sidebar", workbench.clone()).unwrap();
    let mut run = AgentRunContainer::build("agent-run", workbench.clone()).unwrap();
    run.with_host(&mut |h| {
        assert!(h.get(TRANSCRIPT_ROOT_ID).is_some());
        assert!(h.get(COMPOSER_CARD_ID).is_some());
        assert!(h.get(COMPOSER_INPUT_ROW_ID).is_some());
        assert!(h.get(RUN_SETUP_TOOLBAR_ROOT_ID).is_none());
        assert!(h.get(COMPOSER_HARNESS_SELECT_ID).is_none());
        assert!(h.get(COMPOSER_PRESET_SELECT_ID).is_none());
        assert!(h.get(COMPOSER_MODEL_SELECT_ID).is_none());
        assert!(h.get(COMPOSER_EFFORT_SELECT_ID).is_none());
    });
    let summary =
        SummaryContainer::build_list_card("agent-summary", 280.0, workbench.clone()).unwrap();

    let presentation = PresentationOptions::new("agent-run")
        .nav_bar("agent-sidebar")
        .navigation_toolbar("agent-sidebar")
        .workspace_switch(true)
        .others(OthersOptions::new(vec!["agent-summary".to_owned()]));

    let app = AppWindow::from_containers(
        vec![sidebar.into(), run.into(), summary.into()],
        presentation,
    )
    .unwrap();
    let (_menus, mut hosted) = app.into_window_handler().unwrap();
    let mut gpu = Renderer::new_headless().unwrap();
    let rgba = hosted
        .render_headless_rgba8(&mut gpu, (1280, 800), 1)
        .unwrap();
    assert_eq!(rgba.len(), 1280 * 800 * 4);

    // Also test real load_earlier against FixtureSessionEndpoint.
    let count_before = binding.run_snapshot().transcript.items.len();
    binding.load_earlier(&RunScope::main("fixture", DEFAULT_MAIN_SESSION_ID));
    for _ in 0..40 {
        if binding.run_snapshot().transcript.items.len() > count_before {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        binding.run_snapshot().transcript.items.len() > count_before,
        "load_earlier must prepend older fixture messages"
    );

    // Keep compiler clean on imported constants used to verify public API exports.
    let _ = (
        SIDEBAR_GROUPS_STACK_ID,
        tekes_agent_components_ui::SIDEBAR_VIEW_MENU_ID,
        tekes_agent_components_ui::SIDEBAR_SEARCH_TOGGLE_BTN_ID,
        COMPOSER_SEND_BTN_ID,
        TRANSCRIPT_EARLIER_BTN_ID,
        TRANSCRIPT_LATEST_BTN_ID,
        TRANSCRIPT_READER_ID,
        TRANSCRIPT_THINKING_DISC_ID,
    );
    let _ = (AppHostWakeHub::new(), TranscriptSurface::new());
    let _ = (
        Button::new("x"),
        KeyedSelectableListContent::semantic_part_for_key,
        RichContent::version,
        TextContent::new("x"),
        TextFieldContent::new("a", "b"),
        ContentEvent::Cancel,
    );
    let _ = TRANSCRIPT_RICH_BODY_ID;
}

#[test]
fn navbar_repeated_session_switches_emit_strictly_unique_navigation_ids() {
    let (_rt, _endpoint, binding, workbench) = setup_workbench();

    // Alternate alpha <-> beta repeatedly (7 switches); TekesUI navigation History::validate
    // rejects any duplicate Entry.id and locks input (`nav.host.input_open = false`).
    let sequence = [
        SECONDARY_SESSION_ID,
        DEFAULT_MAIN_SESSION_ID,
        SECONDARY_SESSION_ID,
        DEFAULT_MAIN_SESSION_ID,
        SECONDARY_SESSION_ID,
        DEFAULT_MAIN_SESSION_ID,
        SECONDARY_SESSION_ID,
    ];
    for sid in sequence {
        workbench.set_active_session(SessionAddress {
            endpoint_id: "fixture".into(),
            session_id: sid.into(),
        });
    }
    // Also enqueue an explicit duplicate Entry.id and ensure workbench deduplicates it cleanly.
    workbench.enqueue_navigation(navigation::Entry {
        id: "visit-1:fixture:session-beta".to_owned(),
        route: "agent-session".to_owned(),
        params: serde_json::json!({ "endpointId": "fixture", "sessionId": SECONDARY_SESSION_ID }),
    });

    let mut emitted_ids = Vec::new();
    while let Some(entry) = workbench.pop_navigation() {
        emitted_ids.push(entry.id);
    }
    assert_eq!(emitted_ids.len(), sequence.len() + 1);
    // A fresh window reopens persisted history whose earlier visits it has not observed.
    let reopened = SharedAgentWorkbench::new();
    reopened.set_active_session(SessionAddress {
        endpoint_id: "fixture".into(),
        session_id: SECONDARY_SESSION_ID.into(),
    });
    emitted_ids.push(reopened.pop_navigation().unwrap().id);
    let unique: BTreeSet<&str> = emitted_ids.iter().map(String::as_str).collect();
    assert_eq!(
        unique.len(),
        emitted_ids.len(),
        "navigation Entry IDs must stay strictly unique across repeated switches: {emitted_ids:?}"
    );

    // Rapid binding session selection must never revert due to async open_session re-select.
    binding.select_session(SECONDARY_SESSION_ID);
    binding.select_session(DEFAULT_MAIN_SESSION_ID);
    binding.select_session(SECONDARY_SESSION_ID);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
        binding.current_scope().unwrap().session_id,
        SECONDARY_SESSION_ID
    );
}

#[test]
fn transcript_thinking_status_and_reasoning_scroll_follow_the_live_turn() {
    use tekes_agent_components_ui::AgentLocale;
    use tekes_agent_presentation::{RunPhase, RunSnapshot, TranscriptItemKind};

    let (_rt, _endpoint, binding, _workbench) = setup_workbench();
    let mut snap = (*binding.run_snapshot()).clone();
    let run = snap.run.as_mut().unwrap();
    run.phase = RunPhase::Running;
    run.can_cancel = true;
    let turn = snap.transcript.turns.last_mut().unwrap();
    turn.status = "running".into();
    turn.ended_at = None;
    let key = turn.id.clone();
    let tool = snap
        .transcript
        .tools
        .iter()
        .find(|t| t.turn_id == key)
        .unwrap()
        .clone();
    snap.transcript.tools.clear();
    let output = snap
        .transcript
        .items
        .iter()
        .position(|item| item.turn_id == key && item.kind == TranscriptItemKind::Assistant)
        .unwrap();
    let item = &mut snap.transcript.items[output];
    item.text.clear();
    item.is_final = false;
    item.is_provisional = true;
    item.content_blocks = None;
    item.reasoning = "private reasoning".into();

    let mut text = TestTextBackend::new();
    let area = Rect::new(0., 0., 720., 540.);
    let mut render =
        |surface: &mut TranscriptSurface, host: &mut ContentHost, snapshot: &RunSnapshot| {
            surface.sync(host, snapshot, &[], ResponsiveWidthMode::Expanded);
            host.render(
                &mut Scene::new(),
                &mut text,
                area,
                area,
                Palette::from(Theme::LIGHT),
            )
            .unwrap();
        };

    for (locale, status) in [
        (AgentLocale::En, "Thinking…"),
        (AgentLocale::ZhHans, "思考中…"),
    ] {
        let mut surface = TranscriptSurface::localized(locale);
        let mut host = ContentHost::new(TranscriptSurface::build_content()).unwrap();
        surface.set_show_reasoning(false);
        let mut check = |snapshot: &RunSnapshot, expected: bool| {
            render(&mut surface, &mut host, snapshot);
            let nodes = host.semantics();
            assert_eq!(
                nodes
                    .iter()
                    .any(|node| node.semantics.name == status && node.visible.is_some()),
                expected
            );
            assert!(!nodes.iter().any(|node| {
                node.semantics.name.contains("private reasoning")
                    || node
                        .semantics
                        .value
                        .as_deref()
                        .is_some_and(|v| v.contains("private reasoning"))
            }));
        };
        let mut next = snap.clone();
        next.transcript.items.remove(output);
        check(&next, true);
        check(&snap, true);
        next = snap.clone();
        next.transcript.items[output].text = "Narration".into();
        check(&next, false);
        next = snap.clone();
        next.transcript.tools.push(tool.clone());
        check(&next, false);
        next = snap.clone();
        next.transcript.items[output].content_blocks =
            Some(vec![tekes_agent_presentation::TranscriptContentBlock {
                index: 0,
                content: tekes_agent_presentation::TranscriptBlockContent::ToolCall {
                    tool_id: tool.id.clone(),
                },
            }]);
        check(&next, false);
        next = snap.clone();
        next.run.as_mut().unwrap().error = Some("Disconnected".into());
        check(&next, false);
        for status in ["aborted", "completed"] {
            next = snap.clone();
            next.transcript.turns.last_mut().unwrap().status = status.into();
            check(&next, false);
        }
    }

    let mut surface = TranscriptSurface::new();
    let mut host = ContentHost::new(TranscriptSurface::build_content()).unwrap();
    surface.set_default_expand_thinking(true);
    render(&mut surface, &mut host, &snap);
    let reasoning = host
        .semantics()
        .into_iter()
        .find(|n| n.semantics.value.as_deref() == Some("private reasoning"))
        .unwrap();
    assert!(reasoning.frame.size.height < 60.);
    let id = reasoning.id;
    snap.transcript.items[output].reasoning = "private reasoning\n".repeat(80);
    snap.transcript.items[output].text = "Answer".into();
    snap.transcript.tools.push(tool);
    render(&mut surface, &mut host, &snap);
    let field = host.get(id).unwrap();
    assert!(field.frame().size.height < area.size.height / 2.);
    assert!(
        field
            .component::<TextFieldContent>()
            .unwrap()
            .is_read_only()
    );
    let before = TranscriptSurface::scroll_offset(&host);
    let wheel = ContentEvent::Scroll {
        position: field.frame().center(),
        delta: Point::new(0., 48.),
        precise: true,
        begin: true,
        end: true,
        momentum: false,
        time: 1.,
    };
    assert!(host.event(&wheel).consumed);
    assert!(
        host.get(id)
            .unwrap()
            .component::<TextFieldContent>()
            .unwrap()
            .surface()
            .scroll()
            .offset
            .y
            > 0.
    );
    assert_eq!(TranscriptSurface::scroll_offset(&host), before);
    assert!(!surface.tool_action_ids_for_turn_key(&key).is_empty());
    surface.set_show_reasoning(false);
    render(&mut surface, &mut host, &snap);
    assert!(host.get(id).is_none());
    assert!(surface.is_turn_activity_expanded(&key));
}

#[test]
fn transcript_structural_reading_anchor_and_activity_toggle_work() {
    let (_rt, _endpoint, binding, _workbench) = setup_workbench();
    let mut surface = TranscriptSurface::new();
    let mut host = ContentHost::new(TranscriptSurface::build_content()).unwrap();
    host.set_action_events(true);

    let mut text = TestTextBackend::new();
    let mut scene = Scene::new();
    let palette = Palette::from(Theme::LIGHT);
    let area = Rect::new(0.0, 0.0, 960.0, 620.0);

    let snap = binding.run_snapshot();
    surface.sync(&mut host, &snap, &[], ResponsiveWidthMode::Expanded);
    host.render(&mut scene, &mut text, area, area, palette)
        .unwrap();

    let turns_before = surface.mounted_turn_count(&host);
    assert!(
        turns_before >= 5,
        "expected structured multi-turn conversation, got {turns_before}"
    );
    assert_eq!(TranscriptSurface::is_following_latest(&host), Some(true));
    assert!(
        TranscriptSurface::scroll_offset(&host).unwrap_or(0.0) > 0.0,
        "multi-turn transcript must start scrolled down to latest turn"
    );

    // Scroll up into history so ContentReading pauses auto-follow and anchors a visible turn.
    if let Some(scroll) = host
        .get_mut(TRANSCRIPT_SCROLL_ID)
        .and_then(|c| c.component_mut::<ScrollContent>())
    {
        scroll.scroll_by(0.0, -260.0);
        scroll.stop_following();
    }
    host.render(&mut scene, &mut text, area, area, palette)
        .unwrap();
    assert_eq!(TranscriptSurface::is_following_latest(&host), Some(false));
    let y_before = TranscriptSurface::scroll_offset(&host).unwrap();

    // Load earlier turns -> ContentReading preserves the reading anchor smoothly.
    binding.load_earlier(&RunScope::main("fixture", DEFAULT_MAIN_SESSION_ID));
    for _ in 0..40 {
        if binding.run_snapshot().transcript.turns.len() > turns_before {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let snap_after = binding.run_snapshot();
    assert!(snap_after.transcript.turns.len() > turns_before);
    surface.sync(&mut host, &snap_after, &[], ResponsiveWidthMode::Expanded);
    host.render(&mut scene, &mut text, area, area, palette)
        .unwrap();

    assert!(surface.mounted_turn_count(&host) > turns_before);
    let reading_res = host
        .get(TRANSCRIPT_SCROLL_ID)
        .unwrap()
        .component::<ScrollContent>()
        .unwrap()
        .reading_result()
        .cloned()
        .unwrap();
    assert!(
        matches!(reading_res.anchor, ContentReadingAnchorUpdate::Preserved(_)),
        "expected ContentReading to preserve visible turn anchor, got {:?}",
        reading_res.anchor
    );
    assert!(
        TranscriptSurface::scroll_offset(&host).unwrap() > y_before,
        "prepending earlier turns must advance scroll offset to keep reading anchor"
    );

    // Clicking a turn's quiet activity button toggles expansion cleanly without full rebuild.
    let latest_key = surface.mounted_turn_keys().last().cloned().unwrap();
    let toggle_id = surface
        .activity_toggle_id_for_turn_key(&latest_key)
        .expect("latest fixture turn should expose an activity toggle");
    assert!(!surface.is_turn_activity_expanded(&latest_key));

    let toggle_record = ContentActionRecord {
        action: ContentAction {
            target: toggle_id,
            kind: ContentActionKind::Activate,
            source: ContentActionSource::Pointer,
        },
        mount: host.get(toggle_id).unwrap().mount_identity(),
        payload: None,
    };
    let intents = surface.handle_actions(&mut host, &snap_after, &[toggle_record]);
    assert!(intents.is_empty());
    assert!(surface.is_turn_activity_expanded(&latest_key));
    host.render(&mut scene, &mut text, area, area, palette)
        .unwrap();
    let expanded_has_tool_details = host
        .get(TRANSCRIPT_TURNS_STACK_ID)
        .and_then(|c| c.component::<StackContent>())
        .and_then(|s| s.children().last())
        .and_then(|turn| turn.component::<StackContent>())
        .is_some_and(|turn_stack| turn_stack.children().iter().any(|c| c.id().0 % 32 == 7));
    assert!(
        expanded_has_tool_details,
        "expanded activity disclosure must mount tool/reasoning detail stack"
    );

    let has_reasoning = |host: &ContentHost| {
        host.semantics().iter().any(|node| {
            node.semantics.name.contains("正在核对 WindowWake")
                || node
                    .semantics
                    .value
                    .as_deref()
                    .is_some_and(|value| value.contains("正在核对 WindowWake"))
        })
    };
    assert!(has_reasoning(&host));
    surface.set_show_reasoning(false);
    surface.sync(&mut host, &snap_after, &[], ResponsiveWidthMode::Expanded);
    host.render(&mut scene, &mut text, area, area, palette)
        .unwrap();
    assert!(!has_reasoning(&host));
    assert!(surface.is_turn_activity_expanded(&latest_key));
    assert!(!surface.tool_action_ids_for_turn_key(&latest_key).is_empty());

    let collapse_record = ContentActionRecord {
        action: ContentAction {
            target: toggle_id,
            kind: ContentActionKind::Activate,
            source: ContentActionSource::Pointer,
        },
        mount: host.get(toggle_id).unwrap().mount_identity(),
        payload: None,
    };
    let _ = surface.handle_actions(&mut host, &snap_after, &[collapse_record]);
    assert!(!surface.is_turn_activity_expanded(&latest_key));
    host.render(&mut scene, &mut text, area, area, palette)
        .unwrap();
}

#[test]
fn phase1_grouped_sidebar_switches_modes_collapses_and_selects_across_endpoints() {
    use tekes_agent_components_ui::{
        SIDEBAR_GROUP_DISC_BASE, SIDEBAR_SEARCH_ID, SidebarIntent, SidebarSurface, SidebarViewModel,
    };
    use tekes_agent_presentation::{SidebarGroupBy, SidebarGroupKey};
    use tekes_agent_ui_bindings::SidebarWorkbenchBinding;
    use tekes_ui_controls::composition::{
        DisclosureContent, KeyedSelectableListContent, PointerButton, PointerEvent,
        PointerModifiers, PointerPhase,
    };

    let (rt, _fixture_ep, binding, workbench) = setup_workbench();
    let wake: Arc<dyn UiWakeNotifier> = workbench.wake_hub();

    let pi_connector = Arc::new(FixtureSessionEndpoint::secondary_pi_fixture(
        Duration::ZERO,
        Duration::ZERO,
    ));
    let (pi_runtime, pi_controller) = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn("pi-local", pi_connector));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        let ctrl = Arc::new(RunController::new(Arc::clone(&runtime)).unwrap());
        (runtime, ctrl)
    });
    let pi_binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "pi-local",
            Arc::clone(&pi_runtime),
            pi_controller,
            rt.handle().clone(),
            Arc::clone(&wake),
        )
    };
    workbench.attach_run_binding(Arc::clone(&pi_binding));

    let sidebar_binding = {
        let _guard = rt.enter();
        SidebarWorkbenchBinding::new(rt.handle().clone(), Arc::clone(&wake), None)
    };
    sidebar_binding.register_run_binding(Arc::clone(&binding));
    sidebar_binding.register_run_binding(Arc::clone(&pi_binding));
    workbench.attach_sidebar_binding(Arc::clone(&sidebar_binding));

    // Confirm public SessionSidebarContainer mounts multi-endpoint groups inside nav_bar.
    let mut sidebar = SessionSidebarContainer::build("sidebar", workbench.clone()).unwrap();
    sidebar.with_host(&mut |h| {
        assert!(h.get(SIDEBAR_GROUPS_STACK_ID).is_some());
        let child_count = h
            .get(SIDEBAR_GROUPS_STACK_ID)
            .and_then(|c| c.component::<StackContent>())
            .map_or(0, |s| s.children().len());
        assert!(
            child_count >= 2,
            "expected grouped Disclosure sections across fixture + pi-local, got {child_count}"
        );
    });

    // Drive SidebarSurface on ContentHost: real View Options menu, Search, Disclosure collapse,
    // real pointer clicks on rows, and cross-endpoint switching while keeping active session stable.
    let mut host = ContentHost::new(SidebarSurface::build_content()).unwrap();
    host.set_window_active(true);
    host.set_action_events(true);
    SidebarSurface::bind_context_menu(&mut host);
    let mut surface = SidebarSurface::new();
    let mut text = TestTextBackend::new();
    let mut scene = Scene::new();
    let palette = Palette::from(Theme::LIGHT);
    let area = Rect::new(0.0, 0.0, 260.0, 720.0);

    let sync_and_render = |surface: &mut SidebarSurface,
                           host: &mut ContentHost,
                           scene: &mut Scene,
                           text: &mut TestTextBackend| {
        let vm = SidebarViewModel {
            projection: sidebar_binding.projection(),
            selected_session: workbench.active_session(),
            show_endpoint_badges: sidebar_binding.endpoint_count() > 1,
        };
        surface.sync(host, &vm, ResponsiveWidthMode::Expanded);
        host.render(scene, text, area, area, palette).unwrap();
    };

    sync_and_render(&mut surface, &mut host, &mut scene, &mut text);
    assert!(surface.group_count() >= 2);
    assert!(surface.row_count(&host) >= 5);

    let initial_selected = SessionAddress {
        endpoint_id: "fixture".to_owned(),
        session_id: DEFAULT_MAIN_SESSION_ID.to_owned(),
    };
    assert_eq!(workbench.active_session(), Some(initial_selected.clone()));

    // Pin default session -> standalone Pinned section appears first while Folder grouping stays intact.
    sidebar_binding.toggle_pin(&initial_selected);
    let proj_with_pin = sidebar_binding.projection();
    assert!(proj_with_pin.pinned.is_some());
    assert_eq!(proj_with_pin.group_by, SidebarGroupBy::Folder);
    sync_and_render(&mut surface, &mut host, &mut scene, &mut text);

    // Toggle collapse of Pinned Disclosure section via trigger Press; active session must stay intact.
    let first_trigger = ComponentId(SIDEBAR_GROUP_DISC_BASE + 1);
    let first_disc = ComponentId(SIDEBAR_GROUP_DISC_BASE);
    assert!(
        host.get(first_disc)
            .and_then(|c| c.component::<DisclosureContent>())
            .is_some_and(DisclosureContent::expanded)
    );
    let _ = host.accessibility_action(first_trigger, None, AccessibilityAction::Press);
    let records = host.drain_action_records();
    let active = workbench.active_session();
    let intents = surface.handle_actions(&mut host, active.as_ref(), &records);
    assert!(
        intents.contains(&SidebarIntent::SetGroupCollapsed {
            group: SidebarGroupKey::Pinned,
            collapsed: true,
        }),
        "expected collapse intent for Pinned section, got {intents:?}"
    );
    for intent in intents {
        if let SidebarIntent::SetGroupCollapsed { group, collapsed } = intent {
            sidebar_binding.set_group_collapsed(group, collapsed);
        }
    }
    sync_and_render(&mut surface, &mut host, &mut scene, &mut text);
    assert!(
        !host
            .get(first_disc)
            .and_then(|c| c.component::<DisclosureContent>())
            .unwrap()
            .expanded()
    );
    assert_eq!(workbench.active_session(), Some(initial_selected.clone()));
    assert_eq!(
        binding.current_scope().unwrap().session_id,
        DEFAULT_MAIN_SESSION_ID
    );

    // Expand back.
    let _ = host.accessibility_action(first_trigger, None, AccessibilityAction::Press);
    let records = host.drain_action_records();
    for intent in surface.handle_actions(&mut host, active.as_ref(), &records) {
        if let SidebarIntent::SetGroupCollapsed { group, collapsed } = intent {
            sidebar_binding.set_group_collapsed(group, collapsed);
        }
    }
    sync_and_render(&mut surface, &mut host, &mut scene, &mut text);
    assert!(
        host.get(first_disc)
            .and_then(|c| c.component::<DisclosureContent>())
            .unwrap()
            .expanded()
    );

    // Drive View Options menu via the P11 window Toolbar menu value API across all 5 Group By modes + Show Archived.
    let activate_view_menu = |host: &mut ContentHost,
                              surface: &mut SidebarSurface,
                              scene: &mut Scene,
                              text: &mut TestTextBackend,
                              item_label: &str| {
        let prefs = sidebar_binding.preferences();
        let entries =
            surface.view_menu_entries_for(prefs.group_by, prefs.sort, prefs.show_archived);
        let value = entries
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Item { label, value, .. } if label == item_label => Some(value.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing View Options item `{item_label}`"));
        let intent = surface
            .handle_view_menu_value(&value)
            .unwrap_or_else(|| panic!("unhandled View Options value `{value}`"));
        match intent {
            SidebarIntent::SetGroupBy(mode) => sidebar_binding.set_group_by(mode),
            SidebarIntent::SetSort(sort) => sidebar_binding.set_sort(sort),
            SidebarIntent::ToggleShowArchived => sidebar_binding.toggle_show_archived(),
            _ => {}
        }
        sync_and_render(surface, host, scene, text);
        // Active session NEVER changes during grouping, sorting, or archive-visibility toggles.
        assert_eq!(workbench.active_session(), Some(initial_selected.clone()));
    };

    for (label, expected_mode) in [
        ("Time", SidebarGroupBy::Time),
        ("Status", SidebarGroupBy::Activity),
        ("Endpoint", SidebarGroupBy::Endpoint),
        ("None (All threads)", SidebarGroupBy::None),
        ("Projects", SidebarGroupBy::Folder),
    ] {
        activate_view_menu(&mut host, &mut surface, &mut scene, &mut text, label);
        assert_eq!(sidebar_binding.preferences().group_by, expected_mode);
        assert!(surface.group_count() >= 1);
    }

    // Show Archived via View Options menu surfaces archived pi-session-archived without switching selection.
    activate_view_menu(
        &mut host,
        &mut surface,
        &mut scene,
        &mut text,
        "Show Archived",
    );
    assert!(sidebar_binding.preferences().show_archived);
    assert!(sidebar_binding.projection().archived.is_some());
    assert_eq!(workbench.active_session(), Some(initial_selected.clone()));

    // Filter out all other rows via collapsible Search -> open via toolbar toggle API first, then type; active selection remains intact!
    let _ = surface.set_search_open(&mut host, true, true);
    let _ = host.focus(Some(SIDEBAR_SEARCH_ID), true);
    let _ = host.event(&ContentEvent::Commit {
        text: "pi-session-2".to_owned(),
        replacement: None,
    });
    let _ = host.event(&ContentEvent::Pointer(PointerEvent {
        phase: PointerPhase::Move,
        position: Point::new(10.0, 10.0),
        button: None,
        modifiers: PointerModifiers::default(),
        click_count: 0,
    }));
    let search_records = host.drain_action_records();
    for intent in surface.handle_actions(&mut host, Some(&initial_selected), &search_records) {
        if let SidebarIntent::SearchChanged(q) = intent {
            sidebar_binding.set_search_query(q);
        }
    }
    sync_and_render(&mut surface, &mut host, &mut scene, &mut text);
    assert_eq!(workbench.active_session(), Some(initial_selected.clone()));
    assert_eq!(
        binding.current_scope().unwrap().session_id,
        DEFAULT_MAIN_SESSION_ID
    );

    // Clear search and verify real pointer click on secondary pi-local row selects ("pi-local", "pi-session-2").
    sidebar_binding.set_search_query(String::new());
    sync_and_render(&mut surface, &mut host, &mut scene, &mut text);

    let pi2_frame = surface
        .group_list_ids()
        .into_iter()
        .find_map(|list_id| {
            host.get(list_id)
                .and_then(|n| n.component::<KeyedSelectableListContent>())
                .and_then(|list| {
                    list.semantic_parts()
                        .into_iter()
                        .find(|p| p.semantics.name == "文档站点架构评审与部署")
                        .map(|p| p.frame)
                })
        })
        .expect("expected pi-session-2 row frame");
    let pi2_point = Point::new(
        pi2_frame.origin.x + pi2_frame.size.width * 0.5,
        pi2_frame.origin.y + pi2_frame.size.height * 0.5,
    );
    for (phase, button) in [
        (PointerPhase::Move, None),
        (PointerPhase::Down, Some(PointerButton::Primary)),
        (PointerPhase::Up, Some(PointerButton::Primary)),
    ] {
        let _ = host.event_with_text(
            &ContentEvent::Pointer(PointerEvent {
                phase,
                position: pi2_point,
                button,
                modifiers: PointerModifiers::default(),
                click_count: u32::from(!matches!(phase, PointerPhase::Move)),
            }),
            &mut text,
        );
    }
    let click_records = host.drain_action_records();
    let active = workbench.active_session();
    let click_intents = surface.handle_actions(&mut host, active.as_ref(), &click_records);
    let pi_addr = SessionAddress {
        endpoint_id: "pi-local".to_owned(),
        session_id: "pi-session-2".to_owned(),
    };
    assert!(
        click_intents.contains(&SidebarIntent::SelectSession(pi_addr.clone())),
        "real primary click on pi-session-2 must emit SelectSession with full endpoint_id: {click_intents:?}"
    );
    workbench.select_session(pi_addr.clone());
    assert_eq!(workbench.active_session(), Some(pi_addr));
    assert_eq!(workbench.run_binding().unwrap().endpoint_id(), "pi-local");
    sync_and_render(&mut surface, &mut host, &mut scene, &mut text);

    let _ = host.accessibility_action(first_trigger, None, AccessibilityAction::Press);
    // Registering a new-thread policy must not disturb the currently selected
    // endpoint, and routing a new thread must not evict its pending draft.
    let dest = pi_binding.current_destination().unwrap();
    pi_binding.set_draft_text(&dest, "Unsent Pi draft".to_owned());
    workbench.register_open_project("pi-local", "/remote/project", true);
    workbench.set_new_thread_hook(|wb, endpoint, cwd, remote| {
        if remote {
            assert_eq!(cwd, "/remote/project");
            return;
        }
        assert_eq!(endpoint, "pi-local");
        wb.begin_new_thread_in_project("fixture", cwd, remote);
    });
    assert_eq!(workbench.run_binding().unwrap().endpoint_id(), "pi-local");
    workbench.request_new_thread_in_project("pi-local", "/remote/project", false);
    assert_eq!(workbench.run_binding().unwrap().endpoint_id(), "pi-local");
    workbench.begin_new_thread_for_active_project();
    assert!(binding.is_new_thread_draft());
    assert_eq!(workbench.run_binding().unwrap().endpoint_id(), "fixture");
    assert_eq!(pi_binding.current_destination(), Some(dest));
    assert_eq!(pi_binding.run_snapshot().draft.text, "Unsent Pi draft");
    rt.block_on(pi_runtime.stop()).unwrap();
}

#[test]
fn switching_endpoints_rebinds_same_id_prompt_and_rejects_previous_click() {
    use tekes_agent_components_ui::TranscriptIntent;
    use tekes_agent_presentation::ActionablePrompt;

    let (_rt, _endpoint, binding, _workbench) = setup_workbench();
    let snap = binding.run_snapshot();
    let mut surface = TranscriptSurface::new();
    let mut host = ContentHost::new(TranscriptSurface::build_content()).unwrap();
    let mut text = TestTextBackend::new();
    let area = Rect::new(0.0, 0.0, 960.0, 620.0);
    let mut mount =
        |ep: &str| {
            let prompt = ActionablePrompt::read(RunScope::main(ep, "s"), serde_json::json!({
            "id":"q", "sessionId":"s", "revision":1, "kind":"question",
            "payload":{"questions":[{"id":"q","question":"Confirm?", "options":[{"label":ep}]}]}
        })).unwrap();
            surface.sync(&mut host, &snap, &[prompt], ResponsiveWidthMode::Expanded);
            host.render(
                &mut Scene::new(),
                &mut text,
                area,
                area,
                Palette::from(Theme::LIGHT),
            )
            .unwrap();
            let target = host
                .semantics()
                .into_iter()
                .find(|n| n.semantics.name == ep)
                .expect("current endpoint choice")
                .id;
            ContentActionRecord {
                action: ContentAction {
                    target,
                    kind: ContentActionKind::Activate,
                    source: ContentActionSource::Pointer,
                },
                mount: host.get(target).unwrap().mount_identity(),
                payload: None,
            }
        };
    let old = mount("endpoint-a");
    let current = mount("endpoint-b");
    assert!(surface.handle_actions(&mut host, &snap, &[old]).is_empty());
    let intents = surface.handle_actions(&mut host, &snap, &[current]);
    assert!(
        matches!(&intents[..], [TranscriptIntent::RespondActionable { scope, .. }] if scope.endpoint_id == "endpoint-b")
    );
}

#[test]
fn composer_uses_return_for_send_but_not_for_line_break_or_ime() {
    use tekes_agent_components_ui::{ComposerIntent, ComposerSurface};
    use tekes_ui_controls::{
        ControlKey,
        composition::{ContentKeyEvent, InputModifiers},
    };
    let (_rt, _endpoint, binding, _wb) = setup_workbench();
    for formatted in [false, true] {
        let mut surface = ComposerSurface::new();
        surface.set_format_composer_text(formatted);
        let mut host = ContentHost::with_actions(ComposerSurface::build_content()).unwrap();
        let snap = binding.run_snapshot();
        surface.sync(&mut host, &snap, ResponsiveWidthMode::Expanded);
        let area = Rect::new(0.0, 0.0, 720.0, 200.0);
        host.render(
            &mut Scene::new(),
            &mut TestTextBackend::new(),
            area,
            area,
            Palette::from(Theme::LIGHT),
        )
        .unwrap();
        assert!(
            host.semantics()
                .iter()
                .any(|node| node.semantics.name == "Message input")
        );
        assert!(host.focus(Some(COMPOSER_EDITOR_ID), true));
        let enter = |shift| {
            ContentEvent::KeyInput(ContentKeyEvent {
                key: Some(ControlKey::Enter),
                down: true,
                repeat: false,
                modifiers: InputModifiers {
                    shift,
                    ..Default::default()
                },
                native_code: 36,
                characters: "\r".into(),
                characters_ignoring_modifiers: "\r".into(),
            })
        };
        host.event(&ContentEvent::Commit {
            text: "# hello".into(),
            replacement: None,
        });
        host.event(&enter(true));
        let records = host.drain_action_records();
        let intents = surface.handle_actions(&host, &snap, &records);
        assert!(
            matches!(&intents[..], [ComposerIntent::EditText { text, .. }] if text == "# hello\n"),
            "{intents:?}"
        );
        host.event(&ContentEvent::Preedit {
            text: "ni".into(),
            selection: 2..2,
            clauses: std::iter::once(0..2).collect(),
            replacement: None,
        });
        assert!(ComposerSurface::composing(&host));
        assert_eq!(ComposerSurface::marked_range(&host).unwrap().len(), 2);
        host.event(&enter(false));
        let records = host.drain_action_records();
        assert!(surface.handle_actions(&host, &snap, &records).is_empty());
        host.event(&ContentEvent::Commit {
            text: "你".into(),
            replacement: None,
        });
        host.event(&enter(false));
        let records = host.drain_action_records();
        let intents = surface.handle_actions(&host, &snap, &records);
        assert!(
            matches!(&intents[..], [ComposerIntent::EditText {text, ..}, ComposerIntent::Send{..}] if text == "# hello\n你"),
            "{intents:?}"
        );
        // A send can clear the draft in this same event batch, before the preceding
        // edit has been reflected in a separate snapshot.
        surface.sync(&mut host, &snap, ResponsiveWidthMode::Expanded);
        assert_eq!(ComposerSurface::editor_source(&host), Some(""));
    }
}

#[test]
fn file_picker_cancel_keeps_draft_and_selection_sends_the_picked_path() {
    let (_rt, _endpoint, binding, wb) = setup_workbench();
    let dest = binding.current_destination().unwrap();
    binding.set_draft_text(&dest, "Review".into());
    wb.set_local_file_picker(|_| None);
    wb.pick_file_reference(dest.clone());
    assert!(binding.draft_snapshot().artifacts.is_empty());
    assert_eq!(binding.draft_snapshot().text, "Review");
    wb.set_local_file_picker(|_| Some("/project/实测 file.md".into()));
    wb.pick_file_reference(dest.clone());
    binding.submit_destination(&dest);
    for _ in 0..100 {
        if binding.runtime().inspect(|store| {
            store.sessions[DEFAULT_MAIN_SESSION_ID]
                .entries
                .values()
                .any(|e| {
                    e.event.kind == "user/message"
                        && e.event.data["content"][0]["text"]
                            .as_str()
                            .is_some_and(|s| {
                                s.contains("/project/实测 file.md") && s.contains("Review")
                            })
                })
        }) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("selected path missing from the fixture endpoint's user message");
}

#[test]
fn conversation_and_composer_share_swift_widths_even_when_compact() {
    use tekes_agent_components_ui::TRANSCRIPT_SCROLL_INNER_ID;
    let (_rt, _endpoint, _binding, wb) = setup_workbench();
    let mut run = AgentRunContainer::build("agent-run", wb).unwrap();
    run.with_host(&mut |host| {
        let mut text = TestTextBackend::new();
        for (width, expected) in [
            (300.0, 260.0),
            (360.0, 320.0),
            (420.0, 320.0),
            (720.0, 620.0),
            (870.0, 770.0),
            (1100.0, 770.0),
        ] {
            let area = Rect::new(0.0, 0.0, width, 740.0);
            host.render(
                &mut Scene::new(),
                &mut text,
                area,
                area,
                Palette::from(Theme::LIGHT),
            )
            .unwrap();
            let editor = host.get(COMPOSER_EDITOR_ID).unwrap().frame();
            let send = host.get(COMPOSER_SEND_BTN_ID).unwrap().frame();
            let add = host.get(COMPOSER_ATTACH_BTN_ID).unwrap().frame();
            let card = host.get(COMPOSER_CARD_ID).unwrap().frame();
            assert!(editor.size.width > 0.0 && editor.max_x() <= add.min_x());
            assert!(add.max_x() <= send.min_x() && send.max_x() <= card.max_x());
            for action in [send, add] {
                assert!(
                    action.size.width >= 28.0 && action.size.height >= 28.0,
                    "{action:?}"
                );
                assert!(action.min_y() >= card.min_y() && action.max_y() <= card.max_y());
            }
            for id in [TRANSCRIPT_SCROLL_INNER_ID, COMPOSER_CARD_ID] {
                let frame = host.get(id).unwrap().frame();
                assert_eq!(frame.size.width, expected, "width={width} id={id:?}");
                assert_eq!(
                    frame.min_x(),
                    (width - expected) / 2.0,
                    "width={width} id={id:?}"
                );
            }
        }
    });
}

#[test]
fn toggling_markdown_keeps_source_focus_and_destination() {
    use tekes_agent_components_ui::ComposerSurface;
    use tekes_ui_controls::composition::MarkdownEditorContent;
    let (_rt, _endpoint, binding, _wb) = setup_workbench();
    let mut surface = ComposerSurface::new();
    let mut host = ContentHost::with_actions(ComposerSurface::build_content()).unwrap();
    let dest = binding.current_destination().unwrap();
    let source = "# Header\n\n**你好** and `inline`";
    binding.set_draft_text(&dest, source.into());
    let snap = binding.run_snapshot();
    surface.sync(&mut host, &snap, ResponsiveWidthMode::Expanded);
    let area = Rect::new(0.0, 0.0, 720.0, 240.0);
    let mut text = TestTextBackend::new();
    host.render(
        &mut Scene::new(),
        &mut text,
        area,
        area,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    assert!(host.focus(Some(COMPOSER_EDITOR_ID), true));
    host.get_mut(COMPOSER_EDITOR_ID)
        .unwrap()
        .component_mut::<TextFieldContent>()
        .unwrap()
        .set_selection(2, 5);
    surface.set_format_composer_text(true);
    surface.sync(&mut host, &snap, ResponsiveWidthMode::Expanded);
    let field = host
        .get(COMPOSER_EDITOR_ID)
        .unwrap()
        .component::<MarkdownEditorContent>()
        .unwrap();
    assert_eq!(field.source(), source);
    assert_eq!(field.source_selection(), (2, 5));
    assert!(!field.display_text().contains("**你好**"));
    host.render(
        &mut Scene::new(),
        &mut text,
        area,
        area,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    surface.restore_focus_after_layout(&mut host);
    assert_eq!(host.focused(), Some(COMPOSER_EDITOR_ID));
    assert!(surface.handle_actions(&host, &snap, &[]).is_empty());
    surface.set_format_composer_text(false);
    surface.sync(&mut host, &snap, ResponsiveWidthMode::Expanded);
    let field = host
        .get(COMPOSER_EDITOR_ID)
        .unwrap()
        .component::<TextFieldContent>()
        .unwrap();
    assert_eq!(field.text(), source);
    assert_eq!(field.input().selection(), 2..5);
    assert_eq!(binding.current_destination(), Some(dest));
}

#[tokio::test]
async fn chinese_clean_start_localizes_mounted_actions_and_preserves_project_names() {
    use tekes_agent_apphost::AgentLocale;
    use tekes_agent_components_ui::{SIDEBAR_SETTINGS_BTN_ID, TRANSCRIPT_SETTINGS_BTN_ID};
    let wb = SharedAgentWorkbench::new();
    wb.set_locale(AgentLocale::ZhHans);
    wb.set_open_settings_hook(|| {});
    let runtime = Arc::new(SessionRuntime::spawn(
        "unconfigured",
        Arc::new(FixtureSessionEndpoint::with_timing(
            Duration::ZERO,
            Duration::ZERO,
        )),
    ));
    let controller = Arc::new(RunController::new(runtime.clone()).unwrap());
    wb.attach_run_binding(RunWorkbenchBinding::new(
        "unconfigured",
        runtime,
        controller,
        tokio::runtime::Handle::current(),
        wb.wake_hub(),
    ));
    // A real folder named Today must never be translated as a time bucket.
    wb.register_open_project("unconfigured", "/local/Today", false);
    let mut sidebar = SessionSidebarContainer::build("sidebar", wb.clone()).unwrap();
    let mut text = TestTextBackend::new();
    let mut render = |host: &mut ContentHost, width: f32| {
        let rect = Rect::new(0.0, 0.0, width, 680.0);
        text.1 = Some(BTreeSet::new());
        host.render(
            &mut Scene::new(),
            &mut text,
            rect,
            rect,
            Palette::from(Theme::LIGHT),
        )
        .unwrap();
        text.1.take().unwrap()
    };
    sidebar.with_host(&mut |host| {
        let labels = render(host, 300.0);
        assert!(labels.contains("Today"), "{labels:?}");
        assert!(labels.contains("新建项目"), "{labels:?}");
        assert!(
            !labels.contains("暂无对话"),
            "P12 empty project must not render filler row: {labels:?}"
        );
        assert!(!labels.contains("在「Today」中新建对话"), "{labels:?}");
        assert!(
            host.semantics()
                .iter()
                .any(|row| row.semantics.name == "在「Today」中新建对话"),
            "trailing + button must preserve localized accessible name"
        );
        assert!(
            host.semantics()
                .iter()
                .any(|row| row.semantics.name == "设置")
        );
        assert!(
            host.accessibility_action(SIDEBAR_SETTINGS_BTN_ID, None, AccessibilityAction::Press)
                .activated
        );
    });
    for formatted in [false, true] {
        wb.set_format_composer_text(formatted);
        let mut run = AgentRunContainer::build("run", wb.clone()).unwrap();
        run.with_host(&mut |host| {
            let labels = render(host, 720.0);
            assert!(labels.contains("输入你想做什么…"), "{labels:?}");
            for expected in ["输入消息", "打开设置", "发送"] {
                assert!(
                    host.semantics()
                        .iter()
                        .any(|row| row.semantics.name == expected),
                    "{expected}"
                );
            }
            assert!(
                host.accessibility_action(
                    TRANSCRIPT_SETTINGS_BTN_ID,
                    None,
                    AccessibilityAction::Press
                )
                .activated
            );
        });
    }
    wb.set_brand_name(Some("Tekes".to_owned()));
    let mut branded_run = AgentRunContainer::build("run-branded", wb.clone()).unwrap();
    branded_run.with_host(&mut |host| {
        let labels = render(host, 720.0);
        assert!(labels.contains("告诉 Tekes 你想做什么…"), "{labels:?}");
    });
}

#[test]
fn shortcut_overlay_preserves_both_editor_mounts_and_defers_to_ime() {
    use tekes_agent_components_ui::{
        AgentLocale, ComposerSurface,
        shortcuts::{PaletteKey, SHORTCUT_PANEL, SHORTCUT_SEARCH, ShortcutLayer},
    };
    use tekes_ui_controls::ControlKey;
    let (_rt, _endpoint, binding, _wb) = setup_workbench();
    for formatted in [false, true] {
        let mut surface = ComposerSurface::new();
        surface.set_format_composer_text(formatted);
        let mut host = ContentHost::with_actions(ShortcutLayer::wrap(surface.content())).unwrap();
        surface.sync(
            &mut host,
            &binding.run_snapshot(),
            ResponsiveWidthMode::Expanded,
        );
        let mut text = TestTextBackend::new();
        let rect = Rect::new(0., 0., 580., 480.);
        let mut render = |host: &mut ContentHost| {
            host.render(
                &mut Scene::new(),
                &mut text,
                rect,
                rect,
                Palette::from(Theme::LIGHT),
            )
            .unwrap();
        };
        render(&mut host);
        let editor = host.get(COMPOSER_EDITOR_ID).unwrap();
        let original = (editor.mount_identity(), editor.frame());
        host.focus(Some(COMPOSER_EDITOR_ID), true);
        host.event(&ContentEvent::Commit {
            text: "/".into(),
            replacement: None,
        });
        ShortcutLayer::open(&mut host, AgentLocale::En, false);
        ShortcutLayer::show(&mut host, &[], None, true, "Loading…");
        render(&mut host);
        let editor = host.get(COMPOSER_EDITOR_ID).unwrap();
        assert_eq!(original, (editor.mount_identity(), editor.frame()));
        assert_eq!(host.focused(), Some(COMPOSER_EDITOR_ID));
        host.event(&ContentEvent::Key {
            key: ControlKey::Down,
            down: true,
        });
        assert_eq!(ShortcutLayer::take_key(&host), Some(PaletteKey::Down));
        host.event(&ContentEvent::Preedit {
            text: "ni".into(),
            selection: 2..2,
            clauses: std::iter::once(0..2).collect(),
            replacement: None,
        });
        assert!(ComposerSurface::composing(&host));
        host.event(&ContentEvent::Key {
            key: ControlKey::Enter,
            down: true,
        });
        assert!(ShortcutLayer::take_key(&host).is_none());
        host.event(&ContentEvent::Commit {
            text: "你".into(),
            replacement: None,
        });
        ShortcutLayer::close(&mut host, false);
        ShortcutLayer::open(&mut host, AgentLocale::En, true);
        ShortcutLayer::show(&mut host, &[], None, false, "No matches");
        render(&mut host);
        assert!(host.get(SHORTCUT_PANEL).unwrap().frame().size.height > 0.);
        assert!(host.focus(Some(SHORTCUT_SEARCH), true));
        assert_eq!(ComposerSurface::editor_source(&host), Some("/你"));
        use tekes_ui_controls::{TextEditCommand as Edit, composition::ContentKeyEvent};
        // Native editing callbacks finish as a single key only after the input
        // context has had its chance. No pre-finish row action or double delivery.
        ShortcutLayer::show(&mut host, &[], None, true, "Loading…");
        render(&mut host);
        for (id, (code, chars, key, command, expected)) in [
            (
                126,
                "\u{f700}",
                ControlKey::Up,
                Edit::MoveUp,
                PaletteKey::Up,
            ),
            (
                125,
                "\u{f701}",
                ControlKey::Down,
                Edit::MoveDown,
                PaletteKey::Down,
            ),
            (
                48,
                "\t",
                ControlKey::Tab { reverse: false },
                Edit::InsertTab,
                PaletteKey::Complete,
            ),
            (
                36,
                "\r",
                ControlKey::Enter,
                Edit::InsertNewline,
                PaletteKey::Accept,
            ),
            (
                53,
                "\u{1b}",
                ControlKey::Escape,
                Edit::CancelOperation,
                PaletteKey::Escape,
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, keys)| (index as u64 + 1, keys))
        {
            host.event(&ContentEvent::TextKeyStart {
                id,
                key: ContentKeyEvent {
                    key: Some(key),
                    down: true,
                    repeat: false,
                    native_code: code,
                    modifiers: Default::default(),
                    characters: chars.into(),
                    characters_ignoring_modifiers: chars.into(),
                },
                composing: false,
            });
            host.event(&ContentEvent::TextCommand(command));
            assert!(ShortcutLayer::take_key(&host).is_none());
            host.event(&ContentEvent::TextKeyEnd {
                id,
                input_context_consumed: false,
            });
            assert_eq!(ShortcutLayer::take_key(&host), Some(expected));
            assert!(ShortcutLayer::take_key(&host).is_none());
        }

        ShortcutLayer::close(&mut host, true);
        assert_eq!(host.focused(), Some(COMPOSER_EDITOR_ID));
        host.event(&ContentEvent::Commit {
            text: "/".into(),
            replacement: None,
        });
        assert_eq!(ComposerSurface::editor_source(&host), Some("/你/"));
        assert_eq!(
            host.get(COMPOSER_EDITOR_ID).unwrap().mount_identity(),
            original.0
        );
    }
}

#[test]
fn shortcut_file_lookup_does_not_navigate_or_search_in_the_files_panel() {
    use tekes_agent_presentation::{ShortcutQuery, ShortcutRequest, ShortcutTrigger};
    use tekes_agent_ui_bindings::{DeterministicWorkspaceEndpoint, WorkspaceBinding};
    let (runtime, _endpoint, binding, _wb) = setup_workbench();
    let ws = WorkspaceBinding::new(
        "desk",
        Arc::new(DeterministicWorkspaceEndpoint::new("desk")),
        runtime.handle().clone(),
        AppHostWakeHub::new(),
    );
    ws.set_file_search_query("README".into());
    let before = (ws.current_dir(), ws.file_search_query());
    for query in ["src/", "lib.rs"] {
        let found = runtime.block_on(ws.shortcut_files(query)).unwrap();
        assert!(found.iter().any(|e| e.path == "src/lib.rs"));
        assert_eq!((ws.current_dir(), ws.file_search_query()), before);
    }
    assert!(runtime.block_on(ws.shortcut_files("../")).is_err());
    let request = ShortcutRequest::capture(
        &binding.run_snapshot(),
        ShortcutQuery {
            trigger: ShortcutTrigger::Plus,
            text: "/".into(),
            range: None,
        },
    )
    .unwrap();
    let mut discovery = binding.discover_shortcuts(request, Some(ws));
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while discovery.pending > 0 && std::time::Instant::now() < deadline {
        discovery.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(discovery.pending, 0);
    assert!(discovery.failures.is_empty(), "{:?}", discovery.failures);
}

#[test]
fn shortcut_idle_poll_preserves_mounted_run_send_pointer_and_accessibility_geometry() {
    use tekes_agent_components_ui::shortcuts::{SHORTCUT_PANEL, ShortcutLayer};
    let (_rt, _endpoint, binding, wb) = setup_workbench();
    binding.set_draft_text(
        &binding.current_destination().unwrap(),
        "Ordinary draft".into(),
    );
    assert!(binding.run_snapshot().can_submit);
    let mut run = AgentRunContainer::build("agent-run", wb).unwrap();
    run.with_host(&mut |host| {
        let mut text = TestTextBackend::new();
        let area = Rect::new(0., 0., 720., 680.);
        let mut render = |host: &mut ContentHost| {
            host.render(
                &mut Scene::new(),
                &mut text,
                area,
                area,
                Palette::from(Theme::LIGHT),
            )
            .unwrap();
        };
        for paint_between_press_and_release in [false, true] {
            render(host);
            assert!(host.get(SHORTCUT_PANEL).is_none());
            let send = host
                .semantics()
                .into_iter()
                .find(|row| row.id == COMPOSER_SEND_BTN_ID)
                .unwrap();
            assert_eq!(send.semantics.name, "Send");
            assert!(!send.semantics.disabled);
            let point = send.visible.unwrap().center();
            let geometry = host.geometry_snapshot().unwrap();
            // The mounted adapter polls before rendering and after every native delivery,
            // including moves, down and up that carry no shortcut key.
            assert!(ShortcutLayer::take_key(host).is_none());
            assert!(geometry.is_current());
            assert_eq!(host.pointer_hit_test(point), Some(COMPOSER_SEND_BTN_ID));
            let down = host.event(&ContentEvent::PointerDown(point));
            assert!(down.consumed && down.capture_pointer);
            assert!(ShortcutLayer::take_key(host).is_none());
            if paint_between_press_and_release {
                render(host);
            }
            let up = host.event(&ContentEvent::PointerUp(point));
            assert!(up.activated);
            let records = host.drain_action_records();
            assert_eq!(
                records
                    .iter()
                    .filter(|r| r.action.target == COMPOSER_SEND_BTN_ID
                        && matches!(r.action.kind, ContentActionKind::Activate))
                    .count(),
                1
            );
        }
    });
}

#[test]
fn shortcut_click_then_immediate_multiline_typing_cannot_restore_the_old_trigger() {
    use tekes_agent_components_ui::{
        AgentLocale, ComposerIntent, ComposerSurface, shortcuts::ShortcutLayer,
    };
    use tekes_agent_presentation::{ShortcutDescriptor, ShortcutRequest, ShortcutResolution};
    use tekes_ui_controls::{
        ControlKey, ExternalSelection,
        composition::{ContentKeyEvent, InputModifiers},
    };
    for formatted in [false, true] {
        let (_rt, _endpoint, binding, _wb) = setup_workbench();
        let mut surface = ComposerSurface::new();
        surface.set_format_composer_text(formatted);
        let mut host = ContentHost::with_actions(ShortcutLayer::wrap(surface.content())).unwrap();
        let snapshot = binding.run_snapshot();
        surface.sync(&mut host, &snapshot, ResponsiveWidthMode::Expanded);
        let area = Rect::new(0., 0., 720., 480.);
        let mut text = TestTextBackend::new();
        let mut paint = |host: &mut ContentHost| {
            host.render(
                &mut Scene::new(),
                &mut text,
                area,
                area,
                Palette::from(Theme::LIGHT),
            )
            .unwrap();
        };
        paint(&mut host);
        assert!(host.focus(Some(COMPOSER_EDITOR_ID), true));
        let mount = host.get(COMPOSER_EDITOR_ID).unwrap().mount_identity();
        host.event(&ContentEvent::Commit {
            text: "@project-brief".into(),
            replacement: None,
        });
        let records = host.drain_action_records();
        let edits = surface.handle_actions(&host, &snapshot, &records);
        let [ComposerIntent::EditText { destination, text }] = edits.as_slice() else {
            panic!("missing inline edit")
        };
        binding.set_draft_text(destination, text.clone());
        let snapshot = binding.run_snapshot();
        let request =
            ShortcutRequest::capture(&snapshot, ShortcutLayer::inline(&host).unwrap()).unwrap();
        let row = ShortcutDescriptor {
            title: "project-brief.md".into(),
            detail: String::new(),
            resolution: ShortcutResolution::File {
                path: "project-brief.md".into(),
                directory: false,
            },
            unavailable: None,
        };
        ShortcutLayer::open(&mut host, AgentLocale::En, false);
        ShortcutLayer::show(&mut host, std::slice::from_ref(&row), Some(0), false, "");
        paint(&mut host);
        let point = host
            .semantics()
            .into_iter()
            .find(|n| n.semantics.name == row.title)
            .unwrap()
            .visible
            .unwrap()
            .center();
        host.event(&ContentEvent::PointerDown(point));
        host.event(&ContentEvent::PointerUp(point));
        let records = host.drain_action_records();
        assert_eq!(
            records.iter().find_map(|r| ShortcutLayer::row(&host, r)),
            Some(0)
        );
        ShortcutLayer::close(&mut host, true);
        let caret = binding
            .controller()
            .apply_shortcut(&request, &row.resolution, false)
            .unwrap();
        let accepted = binding.run_snapshot();
        surface.sync_editor_source(&mut host, &accepted, ExternalSelection::Set(caret..caret));
        assert!(
            surface
                .handle_actions(&host, &snapshot, &records)
                .is_empty()
        );
        assert_eq!(host.focused(), Some(COMPOSER_EDITOR_ID));
        assert_eq!(
            host.get(COMPOSER_EDITOR_ID).unwrap().mount_identity(),
            mount
        );
        // No layout or editor click occurs between the row release and these inputs.
        for event in [
            ContentEvent::Commit {
                text: "Desktop **draft**".into(),
                replacement: None,
            },
            ContentEvent::KeyInput(ContentKeyEvent {
                key: Some(ControlKey::Enter),
                down: true,
                repeat: false,
                modifiers: InputModifiers {
                    shift: true,
                    ..Default::default()
                },
                native_code: 36,
                characters: "\r".into(),
                characters_ignoring_modifiers: "\r".into(),
            }),
            ContentEvent::Commit {
                text: "second line".into(),
                replacement: None,
            },
        ] {
            host.event(&event);
            let records = host.drain_action_records();
            let edits = surface.handle_actions(&host, &binding.run_snapshot(), &records);
            let [ComposerIntent::EditText { destination, text }] = edits.as_slice() else {
                panic!("unexpected input {edits:?}")
            };
            binding.set_draft_text(destination, text.clone());
        }
        let final_snapshot = binding.run_snapshot();
        assert_eq!(final_snapshot.draft.text, "Desktop **draft**\nsecond line");
        assert_eq!(final_snapshot.draft.artifacts, accepted.draft.artifacts);
        assert_eq!(final_snapshot.draft.artifacts.len(), 1);
    }
}
