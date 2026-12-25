//! Opt-in Metal acceptance. Uses public APIs only, with no network or real account.
use std::{fs::File, path::PathBuf};
use tekes_agent_components_ui::{
    AgentLocale, ResponsiveWidthMode, TranscriptSurface, native_reply_prompt,
};
use tekes_agent_presentation::{
    ComposerDestination, ConnectionPhase, RunPhase, RunScope, RunSnapshot, SelectionToken,
    TokenUsage, TranscriptItem, TranscriptItemKind, TranscriptTurn,
    a2ui::{Part, split_reply},
};
use tekes_agent_ui_consumer_check::studio::render_app_to_rgba8;
use tekes_ui_app_host::{AppWindow, LocalContainer, PresentationOptions};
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

fn make_run(
    scope: &RunScope,
    epoch: u64,
    phase: RunPhase,
) -> tekes_agent_presentation::RunPresentation {
    let can_cancel = phase == RunPhase::Running;
    tekes_agent_presentation::RunPresentation {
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

fn scoped_snapshot(scope: &RunScope, epoch: u64) -> RunSnapshot {
    let mut snapshot = base_snapshot();
    snapshot.connection_epoch = epoch;
    snapshot.selection = Some(SelectionToken {
        destination: ComposerDestination::run(scope.clone()),
        generation: 1,
    });
    snapshot.run = Some(make_run(scope, epoch, RunPhase::Idle));
    snapshot
}

fn base_snapshot() -> tekes_agent_presentation::RunSnapshot {
    use std::collections::BTreeMap;
    use tekes_agent_presentation::{
        ComposerDestination, ComposerDraft, ConnectionPhase, ConnectionPresentation, RunSnapshot,
        SelectionToken, TranscriptSnapshot,
    };
    RunSnapshot {
        revision: 1,
        connection_epoch: 1,
        selection: Some(SelectionToken {
            destination: ComposerDestination::NewThread {
                endpoint_id: "local".into(),
                workspace_id: "ws-1".into(),
            },
            generation: 1,
        }),
        connection: ConnectionPresentation {
            phase: ConnectionPhase::Connected,
            can_submit: true,
            history_is_stale: false,
            message: None,
            read_only_reason: None,
        },
        run: None,
        transcript: TranscriptSnapshot::default(),
        summary: None,
        goal: None,
        draft: ComposerDraft {
            text: String::new(),
            artifacts: Vec::new(),
            annotations: Vec::new(),
            settings: BTreeMap::new(),
        },
        draft_context_revision: 1,
        can_submit: true,
        child_availability: None,
        submissions: Vec::new(),
        events: Vec::new(),
    }
}

#[test]
#[ignore = "requires a free Metal review window and TEKES_A2UI_CAPTURE_DIR"]
fn a2ui_capture_transcript() {
    let out = PathBuf::from(std::env::var_os("TEKES_A2UI_CAPTURE_DIR").unwrap());
    let prompt = native_reply_prompt(16384).unwrap();
    let raw = split_reply(&prompt, true)
        .into_iter()
        .find_map(|part| match part {
            Part::A2ui(raw) if raw.contains("createSurface") => Some(raw),
            _ => None,
        })
        .expect("ticket example");
    let reply = format!(
        "请填写工单摘要，确认后提交。\n<a2ui-json>\n{raw}\n</a2ui-json>\n这份演示工单只在本地处理。"
    );
    let scope = RunScope::main("example", "ticket");
    let mut snapshot = scoped_snapshot(&scope, 1);
    snapshot
        .transcript
        .turns
        .push(make_turn("t1", "completed", Some(1_000.0), Some(2_000.0)));
    snapshot
        .transcript
        .items
        .push(make_item("a1", "t1", TranscriptItemKind::Assistant, &reply));
    for (w, h, mode) in [
        (840, 680, ResponsiveWidthMode::Expanded),
        (405, 760, ResponsiveWidthMode::Compact),
    ] {
        let mut surface = TranscriptSurface::localized(AgentLocale::ZhHans);
        surface.set_a2ui_scope(Some((scope.clone(), 1)));
        let mut local =
            LocalContainer::new("transcript", TranscriptSurface::build_content()).unwrap();
        local.with_host(&mut |host| surface.sync(host, &snapshot, &[], mode));
        let app =
            AppWindow::from_containers(vec![local.into()], PresentationOptions::new("transcript"))
                .unwrap();
        let pixels = render_app_to_rgba8(app, w, h).unwrap();
        let mut png = png::Encoder::new(
            File::create(out.join(format!("transcript-{w}.png"))).unwrap(),
            w,
            h,
        );
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
        assert!(surface.drain_a2ui_actions().is_empty());
    }
}
