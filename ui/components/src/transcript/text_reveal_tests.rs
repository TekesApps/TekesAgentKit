//! Unit tests for `TranscriptSurface` live assistant `TextRevealState` lifecycle,
//! bounded state retention, Markdown/A2UI stability, and paging coexistence.

use super::*;
use crate::AgentLocale;
use crate::test_support::{StubTextRenderer, base_snapshot};
use tekes_agent_presentation::{
    ComposerDestination, ConnectionPhase, RunPhase, RunPresentation, RunScope, SelectionToken,
    SubmissionPhase, SubmissionState, TokenUsage, TranscriptItem, TranscriptItemKind,
    TranscriptToolCall, TranscriptTurn,
};
use tekes_ui_a2ui::{A2UI_PROTOCOL_VERSION, BASIC_CORE_V3_CATALOG_ID};
use tekes_ui_controls::TextRevealState;
use tekes_ui_controls::composition::{
    ContentAction, ContentActionKind, ContentActionRecord, ContentActionSource, ContentEvent,
    ContentHost, PointerButton, PointerEvent, PointerPhase,
};
use tekes_ui_scene::Point;

struct ClockTextRenderer {
    inner: StubTextRenderer,
    now: Duration,
    reduced_motion: bool,
    requested_frames: usize,
}

impl ClockTextRenderer {
    fn new(reduced_motion: bool) -> Self {
        Self {
            inner: StubTextRenderer::default(),
            now: Duration::ZERO,
            reduced_motion,
            requested_frames: 0,
        }
    }
}

impl ButtonTextRenderer for ClockTextRenderer {
    fn measure(&mut self, text: &str, role: proposal::TextRole, max_width: f32) -> Size {
        self.inner.measure(text, role, max_width)
    }

    fn draw(
        &mut self,
        scene: &mut Scene,
        text: &str,
        role: proposal::TextRole,
        bounds: Rect,
        align: ButtonTextAlign,
        color: tekes_ui_tokens::Rgba,
    ) {
        self.inner.draw(scene, text, role, bounds, align, color);
    }

    fn text_surface_host(&mut self) -> Option<&mut dyn tekes_ui_controls::TextSurfaceHost> {
        self.inner.text_surface_host()
    }

    fn icon_renderer(&mut self) -> Option<&mut dyn tekes_ui_controls::layout_view::IconRenderer> {
        self.inner.icon_renderer()
    }

    fn motion_context(&self) -> Option<tekes_ui_controls::ControlMotionContext> {
        Some(tekes_ui_controls::ControlMotionContext {
            now: self.now,
            reduced_motion: self.reduced_motion,
        })
    }

    fn request_animation_frame(&mut self) {
        self.requested_frames = self.requested_frames.saturating_add(1);
    }
}

fn make_turn(
    id: &str,
    status: &str,
    started_at: Option<f64>,
    ended_at: Option<f64>,
) -> TranscriptTurn {
    TranscriptTurn {
        id: id.to_owned(),
        status: status.to_owned(),
        input: String::new(),
        started_at,
        ended_at,
        usage: TokenUsage::default(),
        fork_boundary: None,
        footnote_actions: Vec::new(),
        live_usage: None,
        reported_usage: None,
    }
}

fn make_item(id: &str, turn_id: &str, kind: TranscriptItemKind, text: &str) -> TranscriptItem {
    TranscriptItem {
        id: id.to_owned(),
        record_id: None,
        reconciliation_id: None,
        turn_id: turn_id.to_owned(),
        kind,
        text: text.to_owned(),
        reasoning: String::new(),
        attachments: Vec::new(),
        content_blocks: None,
        is_visible: true,
        is_final: true,
        is_provisional: false,
        reasoning_ended: false,
        source_sequence: None,
        source_position: None,
        time: None,
        metadata: serde_json::Value::Null,
    }
}

fn make_tool(id: &str, turn_id: &str, name: &str) -> TranscriptToolCall {
    TranscriptToolCall {
        id: id.to_owned(),
        turn_id: turn_id.to_owned(),
        name: name.to_owned(),
        arguments: serde_json::json!({ "command": "echo ok" }),
        result: Some(serde_json::json!({ "stdout": "ok" })),
        result_meta: None,
        result_error: None,
        phase: "done".to_owned(),
        call_view: None,
        result_view: None,
        source_position: None,
        result_position: None,
    }
}

fn make_run(scope: &RunScope, epoch: u64, phase: RunPhase) -> RunPresentation {
    let can_cancel = phase == RunPhase::Running;
    RunPresentation {
        scope: scope.clone(),
        connection_epoch: epoch,
        phase,
        connection: tekes_agent_presentation::ConnectionPresentation {
            phase: ConnectionPhase::Connected,
            can_submit: true,
            history_is_stale: false,
            read_only_reason: None,
            message: None,
        },
        can_submit: true,
        can_cancel,
        can_update_queue: false,
        actionables: Vec::new(),
        queue: Vec::new(),
        jobs: Vec::new(),
        error: None,
        read_only_reason: None,
    }
}

fn scoped_snapshot(scope: &RunScope, epoch: u64, phase: RunPhase) -> RunSnapshot {
    let mut snapshot = base_snapshot();
    snapshot.connection_epoch = epoch;
    snapshot.selection = Some(SelectionToken {
        destination: ComposerDestination::run(scope.clone()),
        generation: 1,
    });
    snapshot.run = Some(make_run(scope, epoch, phase));
    snapshot
}

fn render_with_clock(host: &mut ContentHost, text: &mut ClockTextRenderer, bounds: Rect) {
    host.render(
        &mut Scene::new(),
        text,
        bounds,
        bounds,
        tekes_ui_tokens::Theme::LIGHT.into(),
    )
    .expect("render transcript host");
}

fn rich_for_turn<'a>(
    surface: &TranscriptSurface,
    host: &'a ContentHost,
    turn_key: &str,
    part_idx: usize,
) -> Option<&'a RichContent> {
    let rich_id = *surface.turn_all_rich_ids.get(turn_key)?.get(part_idx)?;
    host.get(rich_id)?.component::<RichContent>()
}

fn reveal_for_turn<'a>(
    surface: &TranscriptSurface,
    host: &'a ContentHost,
    turn_key: &str,
    part_idx: usize,
) -> Option<&'a TextRevealState> {
    rich_for_turn(surface, host, turn_key, part_idx)?.text_reveal()
}

fn a2ui_button_block(surface_id: &str, action_name: &str, label: &str) -> String {
    let payload = serde_json::json!({
        "version": A2UI_PROTOCOL_VERSION,
        "createSurface": {
            "surfaceId": surface_id,
            "catalogId": BASIC_CORE_V3_CATALOG_ID,
            "dataModel": { "ticket": "T-1" },
            "components": [
                {
                    "id": "root",
                    "component": "Button",
                    "child": "btn_text",
                    "variant": "primary",
                    "action": {
                        "event": {
                            "name": action_name,
                            "context": { "ticket": { "@path": "/ticket" } }
                        }
                    }
                },
                {
                    "id": "btn_text",
                    "component": "Text",
                    "text": label
                }
            ]
        }
    });
    format!("<a2ui-json>\n{payload}\n</a2ui-json>")
}

fn pointer_click_at(host: &mut ContentHost, point: Point) {
    let _ = host.event(&ContentEvent::PointerMove(point));
    let _ = host.event(&ContentEvent::Pointer(PointerEvent {
        position: point,
        phase: PointerPhase::Down,
        button: Some(PointerButton::Primary),
        click_count: 1,
        modifiers: Default::default(),
    }));
    let _ = host.event(&ContentEvent::Pointer(PointerEvent {
        position: point,
        phase: PointerPhase::Up,
        button: Some(PointerButton::Primary),
        click_count: 1,
        modifiers: Default::default(),
    }));
}

#[test]
fn static_history_switch_reconnect_load_earlier_and_search_never_reveal() {
    let bounds = Rect::new(0.0, 0.0, 920.0, 680.0);
    let scope_a = RunScope::main("local", "sess-a");
    let scope_b = RunScope::main("local", "sess-b");
    let mut surface = TranscriptSurface::new();
    let mut host =
        ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
    let mut text = ClockTextRenderer::new(false);

    // 1. Opening completed history produces zero reveal states and zero animation frames.
    let mut snap_a = scoped_snapshot(&scope_a, 1, RunPhase::Idle);
    snap_a
        .transcript
        .turns
        .push(make_turn("a-1", "completed", Some(1_000.0), Some(2_000.0)));
    snap_a.transcript.items.push(make_item(
        "au-1",
        "a-1",
        TranscriptItemKind::User,
        "Hello A",
    ));
    snap_a.transcript.items.push(make_item(
        "aa-1",
        "a-1",
        TranscriptItemKind::Assistant,
        "Static answer A",
    ));
    surface.sync(&mut host, &snap_a, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(reveal_for_turn(&surface, &host, "a-1", 0).is_none());
    assert_eq!(surface.tracked_reveal_segment_count(), 0);
    assert_eq!(text.requested_frames, 0);

    // 2. LoadEarlier prepended history produces zero reveal states and zero animation frames.
    let mut with_earlier = snap_a.clone();
    with_earlier
        .transcript
        .turns
        .insert(0, make_turn("a-0", "completed", Some(500.0), Some(900.0)));
    with_earlier.transcript.items.insert(
        0,
        make_item(
            "aa-0",
            "a-0",
            TranscriptItemKind::Assistant,
            "Earlier reply",
        ),
    );
    with_earlier.transcript.items.insert(
        0,
        make_item("au-0", "a-0", TranscriptItemKind::User, "Earlier prompt"),
    );
    surface.sync(&mut host, &with_earlier, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(reveal_for_turn(&surface, &host, "a-0", 0).is_none());
    assert!(reveal_for_turn(&surface, &host, "a-1", 0).is_none());
    assert_eq!(surface.tracked_reveal_segment_count(), 0);
    assert_eq!(text.requested_frames, 0);

    // 3. Append a live turn in A so A has active reveal state before switching away.
    let mut live_a = with_earlier.clone();
    live_a.run.as_mut().unwrap().phase = RunPhase::Running;
    live_a
        .transcript
        .turns
        .push(make_turn("a-live", "running", Some(3_000.0), None));
    let mut live_a_item = make_item("aa-live", "a-live", TranscriptItemKind::Assistant, "Live A");
    live_a_item.is_provisional = true;
    live_a_item.is_final = false;
    live_a.transcript.items.push(live_a_item);
    surface.sync(&mut host, &live_a, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(
        reveal_for_turn(&surface, &host, "a-live", 0).is_some_and(TextRevealState::is_animating)
    );
    assert_eq!(surface.tracked_reveal_segment_count(), 1);

    // 4. Switch A -> B where B has completed history + mid-stream provisional turn:
    //    switch frame must not animate; only the live turn retains a baselined state.
    text.requested_frames = 0;
    let mut snap_b = scoped_snapshot(&scope_b, 1, RunPhase::Running);
    snap_b.transcript.turns.push(make_turn(
        "b-hist",
        "completed",
        Some(1_000.0),
        Some(1_500.0),
    ));
    snap_b.transcript.items.push(make_item(
        "ba-hist",
        "b-hist",
        TranscriptItemKind::Assistant,
        "History B",
    ));
    snap_b
        .transcript
        .turns
        .push(make_turn("b-live", "running", Some(2_000.0), None));
    let mut b_live = make_item(
        "ba-live",
        "b-live",
        TranscriptItemKind::Assistant,
        "Pre-switch prefix",
    );
    b_live.is_provisional = true;
    b_live.is_final = false;
    snap_b.transcript.items.push(b_live);
    surface.sync(&mut host, &snap_b, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(reveal_for_turn(&surface, &host, "b-hist", 0).is_none());
    assert!(reveal_for_turn(&surface, &host, "b-live", 0).is_none());
    assert_eq!(surface.tracked_reveal_segment_count(), 1);
    assert!(surface.has_tracked_reveal_segment("b-live", 0));
    assert_eq!(text.requested_frames, 0);

    // Real delta arriving after switch animates only the new suffix using the stored baseline.
    text.now += Duration::from_millis(16);
    let mut b_delta = snap_b.clone();
    b_delta.transcript.items.last_mut().unwrap().text = "Pre-switch prefix + live".to_owned();
    surface.sync(&mut host, &b_delta, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    let b_state = reveal_for_turn(&surface, &host, "b-live", 0)
        .expect("live delta after switch must attach reveal state")
        .clone();
    assert!(b_state.is_animating());
    assert_eq!(b_state.active_span_count(), 1);
    assert!(reveal_for_turn(&surface, &host, "b-hist", 0).is_none());

    // 5. Reconnect (Connected -> Reconnecting -> Connected with epoch bump):
    //    must immediately settle/baseline without animating snapshot text.
    let mut reconnecting = b_delta.clone();
    reconnecting.connection.phase = ConnectionPhase::Reconnecting;
    reconnecting.connection.history_is_stale = true;
    reconnecting.transcript.is_stale = true;
    reconnecting.run.as_mut().unwrap().connection.phase = ConnectionPhase::Reconnecting;
    reconnecting
        .run
        .as_mut()
        .unwrap()
        .connection
        .history_is_stale = true;
    reconnecting.transcript.items.last_mut().unwrap().text =
        "Pre-switch prefix + live + offline-cached".to_owned();
    surface.sync(&mut host, &reconnecting, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(reveal_for_turn(&surface, &host, "b-live", 0).is_none());

    let mut reconnected = b_delta.clone();
    reconnected.connection_epoch = 2;
    reconnected.run.as_mut().unwrap().connection_epoch = 2;
    reconnected.transcript.items.last_mut().unwrap().text =
        "Pre-switch prefix + live + snapshot".to_owned();
    surface.sync(&mut host, &reconnected, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(reveal_for_turn(&surface, &host, "b-live", 0).is_none());
    assert!(!b_state.is_animating());
    assert!(surface.has_tracked_reveal_segment("b-live", 0));

    // Direct epoch bump with unchanged text while animating must rebaseline the mounted state.
    text.now += Duration::from_millis(16);
    let mut b_live_again = reconnected.clone();
    b_live_again.transcript.items.last_mut().unwrap().text =
        "Pre-switch prefix + live + snapshot + delta2".to_owned();
    surface.sync(&mut host, &b_live_again, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    let b_state_2 = reveal_for_turn(&surface, &host, "b-live", 0)
        .expect("live delta in epoch 2")
        .clone();
    assert!(b_state_2.is_animating());

    let mut epoch3_same = b_live_again.clone();
    epoch3_same.connection_epoch = 3;
    epoch3_same.run.as_mut().unwrap().connection_epoch = 3;
    surface.sync(&mut host, &epoch3_same, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(!b_state_2.is_animating());

    // Stale -> fresh initial loading of a completed session never animates.
    let scope_c = RunScope::main("local", "sess-c");
    let mut stale_c = scoped_snapshot(&scope_c, 1, RunPhase::Loading);
    stale_c.transcript.is_stale = true;
    stale_c.connection.history_is_stale = true;
    surface.sync(&mut host, &stale_c, &[], ResponsiveWidthMode::Expanded);
    let mut fresh_c = scoped_snapshot(&scope_c, 1, RunPhase::Idle);
    fresh_c
        .transcript
        .turns
        .push(make_turn("c-1", "completed", Some(1_000.0), Some(2_000.0)));
    fresh_c.transcript.items.push(make_item(
        "ca-1",
        "c-1",
        TranscriptItemKind::Assistant,
        "Loaded after stale",
    ));
    surface.sync(&mut host, &fresh_c, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(reveal_for_turn(&surface, &host, "c-1", 0).is_none());
    assert_eq!(surface.tracked_reveal_segment_count(), 0);

    // 6. Switching back to A after A had live turns never replays.
    text.requested_frames = 0;
    surface.sync(&mut host, &live_a, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(reveal_for_turn(&surface, &host, "a-live", 0).is_none());
    assert_eq!(text.requested_frames, 0);

    // 7. Search filter enter & clear never replays.
    surface.search_query = "Static".to_owned();
    surface.sync(&mut host, &live_a, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(reveal_for_turn(&surface, &host, "a-1", 0).is_none());
    assert_eq!(surface.tracked_reveal_segment_count(), 0);

    surface.search_query.clear();
    surface.sync(&mut host, &live_a, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(reveal_for_turn(&surface, &host, "a-1", 0).is_none());
    assert!(reveal_for_turn(&surface, &host, "a-live", 0).is_none());
    assert_eq!(text.requested_frames, 0);
}

#[test]
fn live_first_delta_empty_initial_state_and_new_thread_materialization_reveal_from_start() {
    let bounds = Rect::new(0.0, 0.0, 920.0, 680.0);

    // 1. Empty fresh connected session -> first turn arrives directly with non-empty delta.
    {
        let scope = RunScope::main("local", "empty-direct");
        let mut surface = TranscriptSurface::new();
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut text = ClockTextRenderer::new(false);

        let empty = scoped_snapshot(&scope, 1, RunPhase::Idle);
        surface.sync(&mut host, &empty, &[], ResponsiveWidthMode::Expanded);
        render_with_clock(&mut host, &mut text, bounds);
        assert_eq!(surface.tracked_reveal_segment_count(), 0);

        let mut first_delta = scoped_snapshot(&scope, 1, RunPhase::Running);
        first_delta
            .transcript
            .turns
            .push(make_turn("t-1", "running", Some(1_000.0), None));
        let mut a1 = make_item("a-1", "t-1", TranscriptItemKind::Assistant, "Hello");
        a1.is_provisional = true;
        a1.is_final = false;
        first_delta.transcript.items.push(a1);
        surface.sync(&mut host, &first_delta, &[], ResponsiveWidthMode::Expanded);
        render_with_clock(&mut host, &mut text, bounds);
        assert!(
            reveal_for_turn(&surface, &host, "t-1", 0).is_some_and(TextRevealState::is_animating)
        );
    }

    // 2. Existing session -> user bubble / Thinking (no assistant prose) -> first assistant delta.
    {
        let scope = RunScope::main("local", "existing-thinking");
        let mut surface = TranscriptSurface::new();
        surface.set_show_reasoning(false);
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut text = ClockTextRenderer::new(false);

        let mut hist = scoped_snapshot(&scope, 1, RunPhase::Idle);
        hist.transcript
            .turns
            .push(make_turn("t-0", "completed", Some(100.0), Some(200.0)));
        hist.transcript.items.push(make_item(
            "a-0",
            "t-0",
            TranscriptItemKind::Assistant,
            "Prior history",
        ));
        surface.sync(&mut host, &hist, &[], ResponsiveWidthMode::Expanded);
        render_with_clock(&mut host, &mut text, bounds);
        assert_eq!(surface.tracked_reveal_segment_count(), 0);

        let mut thinking = hist.clone();
        thinking.run.as_mut().unwrap().phase = RunPhase::Running;
        thinking
            .transcript
            .turns
            .push(make_turn("t-1", "running", Some(500.0), None));
        thinking.transcript.items.push(make_item(
            "u-1",
            "t-1",
            TranscriptItemKind::User,
            "Explain",
        ));
        surface.sync(&mut host, &thinking, &[], ResponsiveWidthMode::Expanded);
        render_with_clock(&mut host, &mut text, bounds);
        assert_eq!(surface.tracked_reveal_segment_count(), 0);

        let mut delta = thinking.clone();
        let mut a1 = make_item("a-1", "t-1", TranscriptItemKind::Assistant, "First delta");
        a1.is_provisional = true;
        a1.is_final = false;
        delta.transcript.items.push(a1);
        surface.sync(&mut host, &delta, &[], ResponsiveWidthMode::Expanded);
        render_with_clock(&mut host, &mut text, bounds);
        assert!(reveal_for_turn(&surface, &host, "t-0", 0).is_none());
        assert!(
            reveal_for_turn(&surface, &host, "t-1", 0).is_some_and(TextRevealState::is_animating)
        );
    }

    // 3. NewThread -> on_user_submit -> materializes as stale Run -> becomes fresh with first delta.
    {
        let mut surface = TranscriptSurface::new();
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut text = ClockTextRenderer::new(false);

        let draft = base_snapshot();
        surface.sync(&mut host, &draft, &[], ResponsiveWidthMode::Expanded);
        surface.on_user_submit(&mut host);

        let scope = RunScope::main("local", "mat-stale");
        let mut stale_run = scoped_snapshot(&scope, 1, RunPhase::Loading);
        stale_run.transcript.is_stale = true;
        stale_run.connection.history_is_stale = true;
        stale_run.run.as_mut().unwrap().connection.history_is_stale = true;
        surface.sync(&mut host, &stale_run, &[], ResponsiveWidthMode::Expanded);

        let mut fresh_delta = scoped_snapshot(&scope, 1, RunPhase::Running);
        fresh_delta
            .transcript
            .turns
            .push(make_turn("t-1", "running", Some(1_000.0), None));
        let mut a1 = make_item("a-1", "t-1", TranscriptItemKind::Assistant, "Materialized");
        a1.is_provisional = true;
        a1.is_final = false;
        fresh_delta.transcript.items.push(a1);
        surface.sync(&mut host, &fresh_delta, &[], ResponsiveWidthMode::Expanded);
        render_with_clock(&mut host, &mut text, bounds);
        assert!(
            reveal_for_turn(&surface, &host, "t-1", 0).is_some_and(TextRevealState::is_animating)
        );
    }

    // 4. NewThread -> direct fresh materialization via SubmissionState (no on_user_submit) + coalesced reply.
    {
        let mut surface = TranscriptSurface::new();
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut text = ClockTextRenderer::new(false);

        let draft = base_snapshot();
        let draft_dest = draft.selection.as_ref().unwrap().destination.clone();
        surface.sync(&mut host, &draft, &[], ResponsiveWidthMode::Expanded);

        let scope = RunScope::main("local", "mat-direct");
        let mut materialized = scoped_snapshot(&scope, 1, RunPhase::Idle);
        materialized.submissions.push(SubmissionState {
            id: "sub-mat".to_owned(),
            destination: draft_dest,
            resolved_scope: Some(scope.clone()),
            phase: SubmissionPhase::Admitted,
            operation: "prompt".to_owned(),
            message: None,
            reconciled: true,
        });
        materialized.transcript.turns.push(make_turn(
            "t-1",
            "completed",
            Some(1_000.0),
            Some(1_100.0),
        ));
        materialized.transcript.items.push(make_item(
            "a-1",
            "t-1",
            TranscriptItemKind::Assistant,
            "Coalesced first reply",
        ));
        surface.sync(&mut host, &materialized, &[], ResponsiveWidthMode::Expanded);
        render_with_clock(&mut host, &mut text, bounds);
        assert!(
            reveal_for_turn(&surface, &host, "t-1", 0).is_some_and(TextRevealState::is_animating)
        );
    }

    // 5. NewThread + on_user_submit -> user clicks existing historical session instead: no false positive.
    {
        let mut surface = TranscriptSurface::new();
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut text = ClockTextRenderer::new(false);

        let draft = base_snapshot();
        surface.sync(&mut host, &draft, &[], ResponsiveWidthMode::Expanded);
        surface.on_user_submit(&mut host);

        let scope = RunScope::main("local", "existing-hist");
        let mut hist = scoped_snapshot(&scope, 1, RunPhase::Idle);
        for i in 0..2 {
            let tid = format!("h-{i}");
            hist.transcript
                .turns
                .push(make_turn(&tid, "completed", Some(100.0), Some(200.0)));
            hist.transcript.items.push(make_item(
                &format!("ha-{i}"),
                &tid,
                TranscriptItemKind::Assistant,
                "Historical turn",
            ));
        }
        surface.sync(&mut host, &hist, &[], ResponsiveWidthMode::Expanded);
        render_with_clock(&mut host, &mut text, bounds);
        assert!(reveal_for_turn(&surface, &host, "h-0", 0).is_none());
        assert!(reveal_for_turn(&surface, &host, "h-1", 0).is_none());
        assert_eq!(surface.tracked_reveal_segment_count(), 0);
    }
}

#[test]
fn streaming_rebuilds_markdown_reparse_15ms_settle_and_same_frame_coalesced_final_preserve_state() {
    let bounds = Rect::new(0.0, 0.0, 920.0, 680.0);
    let scope = RunScope::main("local", "stream-settle");
    let mut surface = TranscriptSurface::new();
    let mut host =
        ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
    let mut text = ClockTextRenderer::new(false);

    let empty = scoped_snapshot(&scope, 1, RunPhase::Idle);
    surface.sync(&mut host, &empty, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);

    let mut snap = scoped_snapshot(&scope, 1, RunPhase::Running);
    snap.transcript
        .turns
        .push(make_turn("t-1", "running", Some(1_000.0), None));
    snap.transcript
        .tools
        .push(make_tool("tool-1", "t-1", "shell"));
    let mut item = make_item("a-1", "t-1", TranscriptItemKind::Assistant, "Intro **bo");
    item.is_provisional = true;
    item.is_final = false;
    snap.transcript.items.push(item);

    // Batch 1: unclosed bold marker.
    surface.sync(&mut host, &snap, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    let shared = reveal_for_turn(&surface, &host, "t-1", 0)
        .expect("initial live batch must attach reveal state")
        .clone();
    assert!(shared.is_animating());
    assert_eq!(
        rich_for_turn(&surface, &host, "t-1", 0)
            .unwrap()
            .document()
            .text(),
        "Intro **bo"
    );

    // Batch 2 & 3: Markdown delimiter collapse and code fence completion preserve shared Arc.
    for body in [
        "Intro **bold** text",
        "Intro **bold** text\n\n```rust\nlet x = 1;",
        "Intro **bold** text\n\n```rust\nlet x = 1;\n```",
    ] {
        text.now += Duration::from_millis(16);
        snap.transcript.items[0].text = body.to_owned();
        surface.sync(&mut host, &snap, &[], ResponsiveWidthMode::Expanded);
        render_with_clock(&mut host, &mut text, bounds);
        let current = reveal_for_turn(&surface, &host, "t-1", 0).expect("reveal retained");
        assert_eq!(current.active_span_count(), shared.active_span_count());
        assert_eq!(current.is_animating(), shared.is_animating());
        assert!(
            rich_for_turn(&surface, &host, "t-1", 0)
                .unwrap()
                .document()
                .text()
                .contains("Intro")
        );
    }

    // 15ms gap before same-frame coalesced final append + completed settlement.
    text.now += Duration::from_millis(15);
    let final_md = "Intro **bold** text\n\n```rust\nlet x = 1;\n```\n\nFinal tail";
    let mut done = snap.clone();
    done.run.as_mut().unwrap().phase = RunPhase::Idle;
    done.transcript.turns[0].status = "completed".to_owned();
    done.transcript.turns[0].ended_at = Some(2_000.0);
    done.transcript.items[0].text = final_md.to_owned();
    done.transcript.items[0].is_provisional = false;
    done.transcript.items[0].is_final = true;
    surface.sync(&mut host, &done, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);

    // Settled RichContent keeps shared state so the final batch fades naturally.
    assert!(reveal_for_turn(&surface, &host, "t-1", 0).is_some());
    assert!(shared.is_animating());
    assert!(
        rich_for_turn(&surface, &host, "t-1", 0)
            .unwrap()
            .document()
            .text()
            .contains("Final tail")
    );

    // Footnote Copy immediately returns the complete raw assistant markdown.
    let copy_rec = ContentActionRecord {
        action: ContentAction {
            target: TRANSCRIPT_COPY_BTN_ID,
            kind: ContentActionKind::Activate,
            source: ContentActionSource::Pointer,
        },
        mount: host.get(TRANSCRIPT_COPY_BTN_ID).unwrap().mount_identity(),
        payload: None,
    };
    let intents = surface.handle_actions(&mut host, &done, &[copy_rec]);
    assert_eq!(
        intents,
        vec![TranscriptIntent::CopyText(final_md.to_owned())]
    );

    // Natural tail-off settles cleanly after advancing the clock.
    text.now += Duration::from_secs(2);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(!shared.is_animating());
    assert_eq!(shared.active_span_count(), 0);

    // Toggling tool disclosure on the just-settled tail turn keeps the settled Arc without re-fading.
    let toggle_id = surface
        .activity_toggle_id_for_turn_key("t-1")
        .expect("tool toggle mounted");
    let toggle_rec = ContentActionRecord {
        action: ContentAction {
            target: toggle_id,
            kind: ContentActionKind::Activate,
            source: ContentActionSource::Pointer,
        },
        mount: host.get(toggle_id).unwrap().mount_identity(),
        payload: None,
    };
    let _ = surface.handle_actions(&mut host, &done, &[toggle_rec]);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(reveal_for_turn(&surface, &host, "t-1", 0).is_some());
    assert!(!shared.is_animating());
    assert_eq!(shared.active_span_count(), 0);
}

#[test]
fn non_assistant_items_and_mixed_a2ui_segment_stability() {
    let bounds = Rect::new(0.0, 0.0, 920.0, 720.0);
    let scope = RunScope::main("local", "mixed-a2ui");
    let mut surface = TranscriptSurface::localized(AgentLocale::ZhHans);
    surface.set_a2ui_scope(Some((scope.clone(), 1)));
    let mut host =
        ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
    let mut text = ClockTextRenderer::new(false);

    // 1. User, Tool, Reasoning, Error, System, and Notice never attach text reveal.
    let empty = scoped_snapshot(&scope, 1, RunPhase::Idle);
    surface.sync(&mut host, &empty, &[], ResponsiveWidthMode::Expanded);

    let mut non_assistant = scoped_snapshot(&scope, 1, RunPhase::Running);
    non_assistant
        .transcript
        .turns
        .push(make_turn("t-non", "running", Some(1_000.0), None));
    non_assistant.transcript.items.push(make_item(
        "u-1",
        "t-non",
        TranscriptItemKind::User,
        "User prompt",
    ));
    let mut sys = make_item("s-1", "t-non", TranscriptItemKind::System, "System line");
    sys.is_final = false;
    non_assistant.transcript.items.push(sys);
    let mut notice = make_item("n-1", "t-non", TranscriptItemKind::Notice, "Notice line");
    notice.is_final = false;
    non_assistant.transcript.items.push(notice);
    non_assistant.transcript.items.push(make_item(
        "e-1",
        "t-non",
        TranscriptItemKind::Error,
        "Error line",
    ));
    non_assistant
        .transcript
        .tools
        .push(make_tool("tool-1", "t-non", "shell"));
    let mut reason_only = make_item("r-1", "t-non", TranscriptItemKind::Assistant, "");
    reason_only.reasoning = "Internal reasoning".to_owned();
    reason_only.is_provisional = true;
    reason_only.is_final = false;
    non_assistant.transcript.items.push(reason_only);
    surface.sync(
        &mut host,
        &non_assistant,
        &[],
        ResponsiveWidthMode::Expanded,
    );
    render_with_clock(&mut host, &mut text, bounds);
    assert!(reveal_for_turn(&surface, &host, "t-non", 0).is_none());
    assert_eq!(surface.tracked_reveal_segment_count(), 0);

    // 2. Append a new live turn in the same session: mixed Markdown + A2UI streaming keeps
    //    segment 0 stable across split, gives segment 1 its own independent reveal state,
    //    and never attaches reveal to A2UI blocks or the preceding non-assistant turn.
    let mut mixed = non_assistant.clone();
    mixed.transcript.turns[0].status = "completed".to_owned();
    mixed.transcript.turns[0].ended_at = Some(1_500.0);
    if let Some(reason_item) = mixed.transcript.items.iter_mut().find(|i| i.id == "r-1") {
        reason_item.is_provisional = false;
        reason_item.is_final = true;
    }
    mixed
        .transcript
        .turns
        .push(make_turn("t-mix", "running", Some(2_000.0), None));
    let mut a_item = make_item("a-mix", "t-mix", TranscriptItemKind::Assistant, "前文说明");
    a_item.is_provisional = true;
    a_item.is_final = false;
    mixed.transcript.items.push(a_item);
    surface.sync(&mut host, &mixed, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(reveal_for_turn(&surface, &host, "t-non", 0).is_none());
    let shared_0 = reveal_for_turn(&surface, &host, "t-mix", 0)
        .expect("leading markdown reveal")
        .clone();
    assert!(shared_0.is_animating());
    assert_eq!(surface.tracked_reveal_segment_count(), 1);

    // Advance past segment 0 reveal duration, then stream closed A2UI block + trailing Markdown.
    text.now += Duration::from_secs(2);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(!shared_0.is_animating());

    let block = a2ui_button_block("surf-mix", "submitMix", "提交");
    mixed
        .transcript
        .items
        .iter_mut()
        .find(|i| i.id == "a-mix")
        .expect("mixed assistant item")
        .text = format!("前文说明\n{block}\n\n尾段");
    surface.sync(&mut host, &mixed, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(reveal_for_turn(&surface, &host, "t-non", 0).is_none());
    assert_eq!(surface.turn_all_rich_ids["t-mix"].len(), 2);
    assert_eq!(surface.tracked_reveal_segment_count(), 2);
    assert!(surface.has_tracked_reveal_segment("t-mix", 0));
    assert!(surface.has_tracked_reveal_segment("t-mix", 1));
    assert!(!shared_0.is_animating());
    let shared_1 = reveal_for_turn(&surface, &host, "t-mix", 1)
        .expect("trailing markdown reveal")
        .clone();
    assert!(shared_1.is_animating());

    // Trailing delta continues segment 1 without re-fading segment 0.
    text.now += Duration::from_millis(16);
    mixed
        .transcript
        .items
        .iter_mut()
        .find(|i| i.id == "a-mix")
        .expect("mixed assistant item")
        .text = format!("前文说明\n{block}\n\n尾段继续");
    surface.sync(&mut host, &mixed, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(!shared_0.is_animating());
    assert!(shared_1.is_animating());
    assert_eq!(
        reveal_for_turn(&surface, &host, "t-mix", 1)
            .unwrap()
            .active_span_count(),
        shared_1.active_span_count()
    );

    // Revoking A2UI scope rebaselines fallback raw tags with no reveal animation and prunes segment 1.
    surface.set_a2ui_scope(None);
    surface.sync(&mut host, &mixed, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert!(reveal_for_turn(&surface, &host, "t-mix", 0).is_none());
    assert!(!shared_0.is_animating());
    assert!(!shared_1.is_animating());
    assert!(!surface.has_tracked_reveal_segment("t-mix", 1));
}

#[test]
fn bounded_state_with_large_completed_history_and_turn_rollover() {
    let bounds = Rect::new(0.0, 0.0, 920.0, 680.0);
    let scope = RunScope::main("local", "long-history");
    let mut surface = TranscriptSurface::new();
    surface.set_a2ui_scope(Some((scope.clone(), 1)));
    let mut host =
        ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
    let mut text = ClockTextRenderer::new(false);

    // 1. Load 250 completed historical turns: zero reveal states accumulated.
    let mut snap = scoped_snapshot(&scope, 1, RunPhase::Idle);
    for i in 0..250 {
        let tid = format!("t-{i}");
        snap.transcript.turns.push(make_turn(
            &tid,
            "completed",
            Some(i as f64 * 100.0),
            Some(i as f64 * 100.0 + 50.0),
        ));
        snap.transcript.items.push(make_item(
            &format!("u-{i}"),
            &tid,
            TranscriptItemKind::User,
            &format!("Prompt {i}"),
        ));
        snap.transcript.items.push(make_item(
            &format!("a-{i}"),
            &tid,
            TranscriptItemKind::Assistant,
            &format!("Completed historical answer #{i} with steady prose."),
        ));
    }
    surface.sync(&mut host, &snap, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert_eq!(surface.tracked_reveal_segment_count(), 0);
    assert!(reveal_for_turn(&surface, &host, "t-0", 0).is_none());
    assert!(reveal_for_turn(&surface, &host, "t-249", 0).is_none());

    // 2. Prepend 50 older turns via LoadEarlier: still zero reveal states accumulated.
    for i in (0..50).rev() {
        let tid = format!("old-{i}");
        snap.transcript
            .turns
            .insert(0, make_turn(&tid, "completed", Some(1.0), Some(2.0)));
        snap.transcript.items.insert(
            0,
            make_item(
                &format!("oa-{i}"),
                &tid,
                TranscriptItemKind::Assistant,
                &format!("Older historical answer #{i}"),
            ),
        );
        snap.transcript.items.insert(
            0,
            make_item(
                &format!("ou-{i}"),
                &tid,
                TranscriptItemKind::User,
                &format!("Older prompt #{i}"),
            ),
        );
    }
    surface.sync(&mut host, &snap, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert_eq!(surface.tracked_reveal_segment_count(), 0);

    // 3. Stream turn 250 with mixed A2UI (2 Markdown segments): only those 2 segments tracked.
    let block = a2ui_button_block("surf-250", "ok", "OK");
    snap.run.as_mut().unwrap().phase = RunPhase::Running;
    snap.transcript
        .turns
        .push(make_turn("t-250", "running", Some(30_000.0), None));
    let mut a250 = make_item(
        "a-250",
        "t-250",
        TranscriptItemKind::Assistant,
        &format!("Lead 250\n{block}\n\nTail 250"),
    );
    a250.is_provisional = true;
    a250.is_final = false;
    snap.transcript.items.push(a250);
    surface.sync(&mut host, &snap, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert_eq!(surface.tracked_reveal_segment_count(), 2);
    assert!(surface.has_tracked_reveal_segment("t-250", 0));
    assert!(surface.has_tracked_reveal_segment("t-250", 1));

    // 4. Turn 250 settles (still tail): keeps its 2 segments so the final batch finishes naturally.
    snap.run.as_mut().unwrap().phase = RunPhase::Idle;
    snap.transcript.turns.last_mut().unwrap().status = "completed".to_owned();
    snap.transcript.turns.last_mut().unwrap().ended_at = Some(31_000.0);
    let last_item = snap.transcript.items.last_mut().unwrap();
    last_item.is_provisional = false;
    last_item.is_final = true;
    surface.sync(&mut host, &snap, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert_eq!(surface.tracked_reveal_segment_count(), 2);

    // 5. Entering turn 251 prunes completed turn 250 immediately; only turn 251 stays tracked.
    snap.run.as_mut().unwrap().phase = RunPhase::Running;
    snap.transcript
        .turns
        .push(make_turn("t-251", "running", Some(32_000.0), None));
    let mut a251 = make_item(
        "a-251",
        "t-251",
        TranscriptItemKind::Assistant,
        "New turn 251",
    );
    a251.is_provisional = true;
    a251.is_final = false;
    snap.transcript.items.push(a251);
    surface.sync(&mut host, &snap, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert_eq!(surface.tracked_reveal_segment_count(), 1);
    assert!(!surface.has_tracked_reveal_segment("t-250", 0));
    assert!(!surface.has_tracked_reveal_segment("t-250", 1));
    assert!(surface.has_tracked_reveal_segment("t-251", 0));

    // 6. Reconnect after turn 251 completed clears all tracked state.
    snap.connection_epoch = 2;
    snap.run.as_mut().unwrap().connection_epoch = 2;
    snap.run.as_mut().unwrap().phase = RunPhase::Idle;
    snap.transcript.turns.last_mut().unwrap().status = "completed".to_owned();
    snap.transcript.turns.last_mut().unwrap().ended_at = Some(33_000.0);
    let last_item = snap.transcript.items.last_mut().unwrap();
    last_item.is_provisional = false;
    last_item.is_final = true;
    surface.sync(&mut host, &snap, &[], ResponsiveWidthMode::Expanded);
    render_with_clock(&mut host, &mut text, bounds);
    assert_eq!(surface.tracked_reveal_segment_count(), 0);
}

#[test]
fn text_reveal_coexists_with_paged_output_detach_jump_pill_and_reduced_motion() {
    let bounds = Rect::new(0.0, 0.0, 720.0, 420.0);
    let composer_occlusion = 76.0;

    for reduced_motion in [false, true] {
        let scope = RunScope::main("local", format!("paged-{reduced_motion}"));
        let latest_slot = Content::new(
            TRANSCRIPT_LATEST_SLOT_ID,
            StackContent::horizontal(0.0, Vec::new()),
        );
        let root = Content::new(
            RUN_CONTAINER_STACK_ID,
            FloatingOverlayContent::new(
                TranscriptSurface::build_content_for_floating_composer(),
                latest_slot,
                OverlayAnchor::BottomCenter,
                Insets::ZERO,
            ),
        );
        let mut surface = TranscriptSurface::new();
        let mut host = ContentHost::with_actions(root).expect("floating transcript host");
        let mut text = ClockTextRenderer::new(reduced_motion);

        let render_step = |surface: &mut TranscriptSurface,
                           host: &mut ContentHost,
                           text: &mut ClockTextRenderer,
                           snap: &RunSnapshot| {
            surface.sync(host, snap, &[], ResponsiveWidthMode::Expanded);
            surface.sync_floating_composer_occlusion(host, composer_occlusion);
            render_with_clock(host, text, bounds);
            surface.reconcile_paged_output(host, composer_occlusion);
            surface.sync_jump_pill(host);
            render_with_clock(host, text, bounds);
            host.get(TRANSCRIPT_SCROLL_ID)
                .unwrap()
                .component::<ScrollContent>()
                .unwrap()
                .reading_viewport_metrics()
                .unwrap()
        };

        // 1. Seed completed history: zero tracked reveal state.
        let mut snap = scoped_snapshot(&scope, 1, RunPhase::Idle);
        for i in 0..18 {
            let tid = format!("hist-{i}");
            snap.transcript.turns.push(make_turn(
                &tid,
                "completed",
                Some(i as f64 * 1_000.0),
                Some(i as f64 * 1_000.0 + 500.0),
            ));
            snap.transcript.items.push(make_item(
                &format!("u-{i}"),
                &tid,
                TranscriptItemKind::User,
                &format!("History prompt {i}"),
            ));
            snap.transcript.items.push(make_item(
                &format!("a-{i}"),
                &tid,
                TranscriptItemKind::Assistant,
                &format!("History reply {i}\n\nParagraph {i}"),
            ));
        }
        render_step(&mut surface, &mut host, &mut text, &snap);
        assert_eq!(surface.tracked_reveal_segment_count(), 0);

        // 2. Submit new prompt and stream first delta: reveal attaches and paging anchors.
        surface.on_user_submit(&mut host);
        snap.run.as_mut().unwrap().phase = RunPhase::Running;
        snap.transcript
            .turns
            .push(make_turn("live-1", "running", Some(20_000.0), None));
        snap.transcript.items.push(make_item(
            "u-live",
            "live-1",
            TranscriptItemKind::User,
            "Stream long answer",
        ));
        let mut live_item = make_item(
            "a-live",
            "live-1",
            TranscriptItemKind::Assistant,
            "Opening line of live reply.",
        );
        live_item.is_provisional = true;
        live_item.is_final = false;
        snap.transcript.items.push(live_item);
        let m0 = render_step(&mut surface, &mut host, &mut text, &snap);
        assert!(
            m0.page_origin.is_some(),
            "reduced={reduced_motion}: live reply must anchor page_origin"
        );
        let shared = reveal_for_turn(&surface, &host, "live-1", 0)
            .expect("live reply must attach reveal state")
            .clone();
        if !reduced_motion {
            assert!(shared.is_animating());
        }

        // 3. Stream long multi-page output: ~90% page advance runs alongside reveal.
        text.now += Duration::from_millis(16);
        let long_body = (1..=60)
            .map(|i| format!("{i}. Streaming line {i} covering layout and reveal stability."))
            .collect::<Vec<_>>()
            .join("\n\n");
        snap.transcript.items.last_mut().unwrap().text = long_body.clone();
        let m_paged = render_step(&mut surface, &mut host, &mut text, &snap);
        assert!(
            surface.paged_output_diagnostics().advance_count >= 2,
            "reduced={reduced_motion}: expected >=2 page advances, got {:?}",
            surface.paged_output_diagnostics()
        );
        assert!(
            m_paged.page_origin.is_some(),
            "reduced={reduced_motion}: page_origin stays active during stream"
        );
        assert!(
            rich_for_turn(&surface, &host, "live-1", 0)
                .unwrap()
                .document()
                .text()
                .contains("60. Streaming line 60"),
            "full text must remain immediately readable/selectable during reveal"
        );

        // 4. Manual scroll up detaches following and reveals jump pill.
        let center = host.get(TRANSCRIPT_SCROLL_ID).unwrap().frame().center();
        let _ = host.event(&ContentEvent::Scroll {
            position: center,
            delta: Point::new(0.0, -260.0),
            precise: true,
            begin: false,
            end: false,
            momentum: false,
            time: 0.0,
        });
        render_with_clock(&mut host, &mut text, bounds);
        surface.reconcile_paged_output(&mut host, composer_occlusion);
        surface.sync_jump_pill(&mut host);
        render_with_clock(&mut host, &mut text, bounds);
        assert_eq!(TranscriptSurface::is_following_latest(&host), Some(false));
        assert!(host.get(TRANSCRIPT_LATEST_BTN_ID).is_some());

        // 5. Clicking jump pill resumes following and hides pill.
        let btn_center = host.get(TRANSCRIPT_LATEST_BTN_ID).unwrap().frame().center();
        pointer_click_at(&mut host, btn_center);
        let records = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, &snap, &records);
        assert_eq!(TranscriptSurface::is_following_latest(&host), Some(true));
        assert!(host.get(TRANSCRIPT_LATEST_BTN_ID).is_none());

        // 6. Completion cleans up paging slack and keeps reveal state for natural tail-off.
        text.now += Duration::from_millis(15);
        snap.run.as_mut().unwrap().phase = RunPhase::Idle;
        snap.transcript.turns.last_mut().unwrap().status = "completed".to_owned();
        snap.transcript.turns.last_mut().unwrap().ended_at = Some(25_000.0);
        let last_item = snap.transcript.items.last_mut().unwrap();
        last_item.is_provisional = false;
        last_item.is_final = true;
        let m_done = render_step(&mut surface, &mut host, &mut text, &snap);
        assert_eq!(m_done.page_origin, None);
        assert_eq!(m_done.trailing_slack, 0.0);
        assert!(reveal_for_turn(&surface, &host, "live-1", 0).is_some());

        text.now += Duration::from_secs(2);
        render_with_clock(&mut host, &mut text, bounds);
        assert!(!shared.is_animating());
    }
}
