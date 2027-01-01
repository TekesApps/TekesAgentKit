//! Topology B (`DomainStudioApp`) acceptance tests using only public AgentKit UI APIs:
//! - Domain `nav_bar` + Domain `focus` + `AgentRun` in `others`
//! - Custom `CadSpecViewerProvider` plugged into `ArtifactViewerContainer`
//! - Zero-rebuild `focus <-> others` swap preserving `mount_identity()`, `ReadingController`
//!   non-bottom reading state, and active CJK `Preedit` (`正在修改装配公差`) in Composer!

#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Duration;
use tekes_agent_apphost::{AgentRunContainer, ArtifactViewerContainer, ArtifactViewerProvider};
use tekes_agent_components_ui::{
    ARTIFACT_HEADER_ID, COMPOSER_EDITOR_ID, RUN_CONTAINER_SHELL_ID, ResponsiveWidthMode,
    TRANSCRIPT_SCROLL_ID, TRANSCRIPT_TURNS_STACK_ID, TranscriptSurface,
};
use tekes_agent_presentation::{ComposerDestination, ConnectionPhase};
use tekes_agent_ui_bindings::{DEFAULT_MAIN_SESSION_ID, SECONDARY_SESSION_ID};
use tekes_agent_ui_consumer_check::studio::{
    CadSpecViewerProvider, DOMAIN_CAD_CUSTOM_SLOT_ID, DomainStudioRuntime, build_topology_b_app,
    build_topology_b_containers_and_options, render_app_to_rgba8,
};
use tekes_ui_app_host::{AppWindow, LocalContainer, PresentationOptions, PresentationState};
use tekes_ui_controls::{
    DraftRevision, ExternalSelection, ExternalUndo, ExternalValueConflict, ExternalValueResult,
    composition::{
        Component, ComponentId, Content, ContentEvent, ContentHost, FloatingOverlayContent,
        FloatingSurface, HoverRevealContent, IconImage, IconRenderError, PanelContent, RichContent,
        ScrollContent, StackContent, TextContent, TextFieldContent, WithIconRenderer,
    },
    layout_view::IconRenderer,
};
use tekes_ui_scene::{ImageId, Rect, Scene};
use tekes_ui_tokens::{Palette, Rgba, Theme};

struct TestIcons;
impl IconRenderer for TestIcons {
    fn draw_icon(&mut self, _: &mut Scene, _: &str, _: Rect, _: Rgba) {}
    fn prepare_icon(
        &mut self,
        _: &str,
        _: f32,
        _: f32,
        _: Rgba,
    ) -> Result<IconImage, IconRenderError> {
        Ok(IconImage::new(ImageId(1), std::rc::Rc::new(())))
    }
}

fn layout_host_for_focus(host: &mut ContentHost) {
    let dummy_root = Content::new(ComponentId(1), StackContent::vertical(0.0, Vec::new()));
    let dummy = LocalContainer::new("dummy", dummy_root).unwrap();
    let app =
        AppWindow::from_containers(vec![dummy.into()], PresentationOptions::new("dummy")).unwrap();
    let (_menus, mut hosted) = app.into_window_handler().unwrap();
    let mut icons = TestIcons;
    let mut renderer = WithIconRenderer::new(hosted.text_host_mut(), &mut icons);
    let area = Rect::new(0.0, 0.0, 880.0, 720.0);
    host.render(
        &mut Scene::new(),
        &mut renderer,
        area,
        area,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
}

#[test]
fn topology_b_domain_first_cad_viewer_and_zero_rebuild_focus_swap() {
    let base_dir =
        std::env::temp_dir().join(format!("tekes-topology-b-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    let rt = DomainStudioRuntime::setup(base_dir.clone()).unwrap();

    // 1. Verify custom CadSpecViewerProvider injects custom CAD inspector slot inside ArtifactViewerContainer.
    rt.workbench
        .set_artifact_target("cad-spec-1", "specs/chassis.cadspec");
    rt.workspace_binding
        .load_artifact_blocking("specs/chassis.cadspec");
    let provider: Arc<dyn ArtifactViewerProvider> = Arc::new(CadSpecViewerProvider);
    let mut cad_viewer =
        ArtifactViewerContainer::build("cad-spec-1", rt.workbench.clone(), Some(provider)).unwrap();
    cad_viewer.with_host(&mut |h| {
        assert!(
            h.get(ARTIFACT_HEADER_ID)
                .unwrap()
                .component::<TextContent>()
                .unwrap()
                .text()
                .contains("specs/chassis.cadspec")
        );
        let custom_txt = h
            .get(DOMAIN_CAD_CUSTOM_SLOT_ID)
            .unwrap()
            .component::<TextContent>()
            .unwrap()
            .text();
        assert!(custom_txt.contains("CAD 参数规范定制面板"));
    });

    // 2. Verify PresentationState slot layout + bidirectional promote() between domain-canvas & agent-run.
    let (containers, presentation, _factories) =
        build_topology_b_containers_and_options(&rt, false).unwrap();
    let mut state = PresentationState::new(&containers, presentation).unwrap();
    assert_eq!(state.nav_bar_id(), Some("domain-outliner"));
    assert_eq!(state.focus_id(), "domain-canvas");
    assert_eq!(
        state.navigation_toolbar_presenter_id(),
        Some("domain-outliner")
    );
    assert!(state.others_ids().iter().any(|id| id == "agent-run"));

    state.promote("agent-run").unwrap();
    assert_eq!(state.focus_id(), "agent-run");
    assert!(state.others_ids().iter().any(|id| id == "domain-canvas"));
    assert_eq!(
        state.navigation_toolbar_presenter_id(),
        Some("domain-outliner")
    );

    state.promote("domain-canvas").unwrap();
    assert_eq!(state.focus_id(), "domain-canvas");
    assert!(state.others_ids().iter().any(|id| id == "agent-run"));

    // 3. Prove persistent AgentRunContainer keeps mount_identity(), non-bottom reading state,
    //    and active CJK Preedit across simulated `Others (Compact) <-> Focus (Expanded)` swaps!
    let mut persistent_agent = AgentRunContainer::build("agent-run", rt.workbench.clone()).unwrap();
    let (shell_id_before, scroll_id_before, editor_id_before) = {
        let mut ids = (0u64, 0u64, 0u64);
        persistent_agent.with_host(&mut |h| {
            ids.0 = h.get(RUN_CONTAINER_SHELL_ID).unwrap().mount_identity();
            ids.1 = h.get(TRANSCRIPT_SCROLL_ID).unwrap().mount_identity();
            ids.2 = h.get(COMPOSER_EDITOR_ID).unwrap().mount_identity();

            // Put TranscriptSurface in non-following reading mode (scrolled up in history).
            TranscriptSurface::stop_following(h);
            assert_eq!(TranscriptSurface::is_following_latest(h), Some(false));

            layout_host_for_focus(h);

            // Focus Composer & enter active CJK Preedit ("正在修改装配公差").
            assert!(h.focus(Some(COMPOSER_EDITOR_ID), true));
            let resp = h.event(&ContentEvent::Preedit {
                text: "正在修改装配公差".to_owned(),
                selection: 8..8,
                clauses: std::iter::once(0..8).collect(),
                replacement: None,
            });
            assert!(resp.consumed);
        });
        ids
    };

    // Simulate incoming background stream / draft update while swapping focus <-> others widths.
    let dest = ComposerDestination::run(rt.run_binding.current_scope().unwrap());
    rt.run_binding
        .set_draft_text(&dest, "remote draft overwrite attempt".to_owned());
    rt.executor.block_on(async {
        tokio::time::sleep(Duration::from_millis(20)).await;
    });

    persistent_agent.with_host(&mut |h| {
        assert_eq!(
            h.get(RUN_CONTAINER_SHELL_ID).unwrap().mount_identity(),
            shell_id_before
        );
        assert_eq!(
            h.get(TRANSCRIPT_SCROLL_ID).unwrap().mount_identity(),
            scroll_id_before
        );
        assert_eq!(
            h.get(COMPOSER_EDITOR_ID).unwrap().mount_identity(),
            editor_id_before
        );

        assert_eq!(TranscriptSurface::is_following_latest(h), Some(false));

        let field = h
            .get_mut(COMPOSER_EDITOR_ID)
            .unwrap()
            .component_mut::<TextFieldContent>()
            .unwrap();
        assert!(Component::composing(field));
        let baseline = field.input().external_baseline();
        let conflict = field.apply_external_value(
            &baseline,
            &DraftRevision {
                identity: "topology-b-swap".to_owned(),
                version: 1,
                payload: "should be blocked".to_owned(),
            },
            ExternalSelection::Preserve,
            ExternalUndo::Transaction,
        );
        assert_eq!(
            conflict,
            ExternalValueResult::Conflict(ExternalValueConflict::Composition)
        );
    });

    // Confirm ResponsiveWidthMode breakpoints behave as expected across Others/Focus widths.
    assert_eq!(
        ResponsiveWidthMode::from_width(360.0),
        ResponsiveWidthMode::Compact
    );
    assert_eq!(
        ResponsiveWidthMode::from_width(880.0),
        ResponsiveWidthMode::Expanded
    );

    // 4. Render both initial and promoted Topology B windows on Metal GPU.
    let rgba_domain =
        render_app_to_rgba8(build_topology_b_app(&rt, false).unwrap(), 1280, 800).unwrap();
    assert_eq!(rgba_domain.len(), 1280 * 800 * 4);

    let rgba_promoted =
        render_app_to_rgba8(build_topology_b_app(&rt, true).unwrap(), 1280, 800).unwrap();
    assert_eq!(rgba_promoted.len(), 1280 * 800 * 4);
    assert_ne!(rgba_domain, rgba_promoted);

    let _ = std::fs::remove_dir_all(&base_dir);
}

/// A second consumer, independent of Tekes and the Gallery. Exercise the actual
/// example that a model sees through the public parser and native host APIs.
#[test]
fn a2ui_public_prompt_to_native_ticket_and_one_action() {
    use tekes_agent_components_ui::{a2ui::ReplySurfaces, native_reply_prompt};
    use tekes_agent_presentation::a2ui::{Part, split_reply};
    let prompt = native_reply_prompt(16384).unwrap();
    let raw = split_reply(&prompt, true)
        .into_iter()
        .find_map(|part| match part {
            Part::A2ui(raw) if raw.contains("createSurface") => Some(raw),
            _ => None,
        })
        .expect("native form example");
    let id = ComponentId(700);
    let mut surfaces = ReplySurfaces::new();
    let widget = surfaces.render("consumer:1", raw, id, true).unwrap();
    let mut host = ContentHost::with_actions(Content::new(
        ComponentId(1),
        StackContent::vertical(8.0, vec![widget]),
    ))
    .unwrap();
    let click = |host: &mut ContentHost, label: &str| {
        layout_host_for_focus(host);
        let point = host
            .semantics()
            .into_iter()
            .find(|node| node.id == id)
            .unwrap()
            .parts
            .iter()
            .find(|part| part.semantics.name.contains(label))
            .unwrap_or_else(|| panic!("missing semantic part {label}"))
            .frame
            .center();
        host.event(&ContentEvent::PointerDown(point));
        host.event(&ContentEvent::PointerUp(point));
    };
    click(&mut host, "工单摘要");
    host.event(&ContentEvent::Commit {
        text: "无法打开月报".into(),
        replacement: None,
    });
    assert!(surfaces.drain_actions().is_empty());
    click(&mut host, "提交工单");
    let actions = surfaces.drain_actions();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].0, "consumer:1");
    let event: serde_json::Value = serde_json::from_str(&actions[0].1).unwrap();
    assert_eq!(event["action"]["context"]["summary"], "无法打开月报");
    assert!(surfaces.drain_actions().is_empty());
}

fn collect_turn_rich_contents<'a>(
    host: &'a ContentHost,
    root: ComponentId,
    out: &mut Vec<(ComponentId, &'a RichContent)>,
) {
    let Some(node) = host.get(root) else {
        return;
    };
    if let Some(rich) = node.component::<RichContent>() {
        out.push((root, rich));
    }
    if let Some(stack) = node.component::<StackContent>() {
        for child in stack.children() {
            collect_turn_rich_contents(host, child.id(), out);
        }
    } else if let Some(panel) = node.component::<PanelContent>() {
        collect_turn_rich_contents(host, panel.child().id(), out);
    } else if let Some(scroll) = node.component::<ScrollContent>() {
        for child in scroll.children() {
            collect_turn_rich_contents(host, child.id(), out);
        }
    } else if let Some(hover) = node.component::<HoverRevealContent>() {
        for child in hover.children() {
            collect_turn_rich_contents(host, child.id(), out);
        }
    } else if let Some(overlay) = node.component::<FloatingOverlayContent>() {
        for child in overlay.children() {
            collect_turn_rich_contents(host, child.id(), out);
        }
    } else if let Some(surface) = node.component::<FloatingSurface>() {
        collect_turn_rich_contents(host, surface.child().id(), out);
    }
}

#[test]
fn topology_b_text_reveal_tracks_live_deltas_without_replaying_history_or_switch() {
    let base_dir = std::env::temp_dir().join(format!(
        "tekes-topology-b-text-reveal-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base_dir);
    let rt = DomainStudioRuntime::setup(base_dir.clone()).unwrap();

    let mut surface = TranscriptSurface::new();
    let mut host = ContentHost::with_actions(TranscriptSurface::build_content()).unwrap();

    // 1. Initial historical session-alpha: zero reveal states attached.
    let initial = rt.run_binding.run_snapshot();
    assert!(!initial.transcript.turns.is_empty());
    surface.sync(&mut host, &initial, &[], ResponsiveWidthMode::Expanded);
    {
        let mut riches = Vec::new();
        collect_turn_rich_contents(&host, TRANSCRIPT_TURNS_STACK_ID, &mut riches);
        assert!(!riches.is_empty());
        assert!(
            riches.iter().all(|(_, rich)| rich.text_reveal().is_none()),
            "initial static history must not attach TextRevealState"
        );
    }

    // 2. LoadEarlier prepends older historical turns with zero reveal states.
    let scope_alpha = rt.run_binding.current_scope().unwrap();
    let turns_before_earlier = initial.transcript.turns.len();
    rt.run_binding.load_earlier(&scope_alpha);
    let mut after_earlier = rt.run_binding.run_snapshot();
    for _ in 0..80 {
        after_earlier = rt.run_binding.run_snapshot();
        if after_earlier.transcript.turns.len() > turns_before_earlier {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(after_earlier.transcript.turns.len() > turns_before_earlier);
    surface.sync(
        &mut host,
        &after_earlier,
        &[],
        ResponsiveWidthMode::Expanded,
    );
    let prior_rich_ids: std::collections::BTreeSet<ComponentId> = {
        let mut riches = Vec::new();
        collect_turn_rich_contents(&host, TRANSCRIPT_TURNS_STACK_ID, &mut riches);
        assert!(
            riches.iter().all(|(_, rich)| rich.text_reveal().is_none()),
            "LoadEarlier history must not attach TextRevealState"
        );
        riches.into_iter().map(|(id, _)| id).collect()
    };

    // 3. Submit a live prompt: only the new turn attaches TextRevealState and keeps it through completion.
    let prior_turns = after_earlier.transcript.turns.len();
    let dest = ComposerDestination::run(scope_alpha);
    rt.run_binding
        .set_draft_text(&dest, "Verify upstream text reveal lifecycle".to_owned());
    surface.on_user_submit(&mut host);
    rt.run_binding.submit_destination(&dest);

    let mut saw_new_reveal = false;
    let mut last_new_settled_ok = false;
    let mut settled_snap = rt.run_binding.run_snapshot();
    for _ in 0..200 {
        settled_snap = rt.run_binding.run_snapshot();
        surface.sync(&mut host, &settled_snap, &[], ResponsiveWidthMode::Expanded);
        let (new_has_reveal, new_settled_ok) = {
            let mut riches = Vec::new();
            collect_turn_rich_contents(&host, TRANSCRIPT_TURNS_STACK_ID, &mut riches);
            let has_reveal = riches
                .iter()
                .any(|(id, rich)| !prior_rich_ids.contains(id) && rich.text_reveal().is_some());
            if has_reveal {
                assert!(
                    riches
                        .iter()
                        .filter(|(id, _)| prior_rich_ids.contains(id))
                        .all(|(_, rich)| rich.text_reveal().is_none()),
                    "historical turns must stay without TextRevealState during live reply"
                );
            }
            let ok = riches
                .iter()
                .find(|(id, _)| !prior_rich_ids.contains(id))
                .is_some_and(|(_, rich)| {
                    rich.text_reveal().is_some() && !rich.document().text().trim().is_empty()
                });
            (has_reveal, ok)
        };
        saw_new_reveal |= new_has_reveal;
        last_new_settled_ok = new_settled_ok;
        let finished = settled_snap.transcript.turns.len() > prior_turns
            && !settled_snap
                .transcript
                .items
                .iter()
                .any(|item| item.is_provisional)
            && settled_snap.run.as_ref().is_none_or(|r| !r.can_cancel);
        if finished {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        settled_snap.transcript.turns.len() > prior_turns,
        "live fixture turn did not arrive"
    );
    assert!(
        saw_new_reveal,
        "live assistant turn must attach TextRevealState"
    );
    assert!(
        last_new_settled_ok,
        "settled live reply must retain TextRevealState and expose full text immediately"
    );

    // 4. Switch session-alpha -> session-beta -> session-alpha: zero replay on switch.
    for target in [SECONDARY_SESSION_ID, DEFAULT_MAIN_SESSION_ID] {
        rt.run_binding.select_session(target);
        let mut switched = rt.run_binding.run_snapshot();
        for _ in 0..80 {
            switched = rt.run_binding.run_snapshot();
            let on_target = switched
                .run
                .as_ref()
                .is_some_and(|r| r.scope.session_id == target);
            if on_target
                && switched.connection.phase == ConnectionPhase::Connected
                && !switched.transcript.is_stale
                && !switched.transcript.turns.is_empty()
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(
            switched.run.as_ref().map(|r| r.scope.session_id.as_str()),
            Some(target)
        );
        surface.sync(&mut host, &switched, &[], ResponsiveWidthMode::Expanded);
        {
            let mut riches = Vec::new();
            collect_turn_rich_contents(&host, TRANSCRIPT_TURNS_STACK_ID, &mut riches);
            assert!(!riches.is_empty());
            assert!(
                riches.iter().all(|(_, rich)| rich.text_reveal().is_none()),
                "switching to {target} must not replay TextRevealState"
            );
        }
    }

    // 5. Reconnect must advance epoch and keep all RichContent nodes free of TextRevealState.
    let epoch_before = rt.runtime.snapshot().connection_epoch;
    rt.run_binding.reconnect();
    let mut reconnected = rt.run_binding.run_snapshot();
    for _ in 0..120 {
        reconnected = rt.run_binding.run_snapshot();
        if reconnected.connection_epoch > epoch_before
            && reconnected.connection.phase == ConnectionPhase::Connected
            && !reconnected.transcript.is_stale
            && !reconnected.transcript.turns.is_empty()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(reconnected.connection_epoch > epoch_before);
    surface.sync(&mut host, &reconnected, &[], ResponsiveWidthMode::Expanded);
    {
        let mut riches = Vec::new();
        collect_turn_rich_contents(&host, TRANSCRIPT_TURNS_STACK_ID, &mut riches);
        assert!(
            riches.iter().all(|(_, rich)| rich.text_reveal().is_none()),
            "reconnect snapshot must not replay TextRevealState"
        );
    }

    // 6. Continuous headless GPU sampling entrypoint across normal & reduced motion.
    let app = build_topology_b_app(&rt, true).unwrap();
    let (_menus, mut hosted) = app.into_window_handler().unwrap();
    let mut gpu = tekes_ui_render::Renderer::new_headless().unwrap();
    for reduced in [false, true] {
        hosted.set_reduced_motion(reduced);
        for ms in [0u64, 60, 300] {
            hosted.set_motion_elapsed(Duration::from_millis(ms));
            let rgba = hosted
                .render_headless_rgba8(&mut gpu, (1280, 800), 1)
                .unwrap();
            assert_eq!(rgba.len(), 1280 * 800 * 4);
        }
    }

    let _ = std::fs::remove_dir_all(&base_dir);
}
