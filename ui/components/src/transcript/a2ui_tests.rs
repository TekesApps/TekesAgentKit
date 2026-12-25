//! Targeted tests for A2UI 1.0 Transcript mounting, gating, replay safety, and regressions.

use super::*;
use crate::AgentLocale;
use crate::test_support::{base_snapshot, render_host};
use crate::ui_helpers::CenteredColumn;
use tekes_agent_presentation::{
    ConnectionPhase, RunPhase, RunScope, SelectionToken, TokenUsage, TranscriptItem,
    TranscriptItemKind, TranscriptToolCall, TranscriptTurn,
};
use tekes_ui_a2ui::{A2UI_PROTOCOL_VERSION, BASIC_CORE_V3_CATALOG_ID};
use tekes_ui_controls::ControlKey;
use tekes_ui_controls::composition::{
    BannerContent, Button, ComponentId, ContentActionKind, ContentEvent, ContentHost,
    ContentKeyEvent, InputModifiers, PanelContent, PointerButton, PointerEvent, PointerPhase,
    RichContent, ScrollContent, StackContent, TextFieldContent,
};
use tekes_ui_controls::extended::NoticeTone;
use tekes_ui_scene::Point;

fn scope_a() -> RunScope {
    RunScope::main("local", "sess-a")
}

fn scope_b() -> RunScope {
    RunScope::main("local", "sess-b")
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

fn a2ui_ticket_block(surface_id: &str, action_name: &str, label: &str) -> String {
    let payload = serde_json::json!({
        "version": A2UI_PROTOCOL_VERSION,
        "createSurface": {
            "surfaceId": surface_id,
            "catalogId": BASIC_CORE_V3_CATALOG_ID,
            "dataModel": { "summary": "ticket-draft" },
            "components": [
                {
                    "id": "root",
                    "component": "Column",
                    "children": ["summary_input", "submit_btn"]
                },
                {
                    "id": "summary_input",
                    "component": "TextField",
                    "label": "工单摘要",
                    "value": { "@path": "/summary" }
                },
                {
                    "id": "submit_label",
                    "component": "Text",
                    "text": label
                },
                {
                    "id": "submit_btn",
                    "component": "Button",
                    "child": "submit_label",
                    "variant": "primary",
                    "action": {
                        "event": {
                            "name": action_name,
                            "context": {
                                "summary": { "@path": "/summary" }
                            }
                        }
                    }
                }
            ]
        }
    });
    format!("<a2ui-json>\n{payload}\n</a2ui-json>")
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

fn collect_subtree_ids(host: &ContentHost, id: ComponentId, out: &mut Vec<ComponentId>) {
    let Some(node) = host.get(id) else {
        return;
    };
    out.push(id);
    if let Some(stack) = node.component::<StackContent>() {
        for child in stack.children() {
            collect_subtree_ids(host, child.id(), out);
        }
    } else if let Some(panel) = node.component::<PanelContent>() {
        collect_subtree_ids(host, panel.child().id(), out);
    } else if let Some(scroll) = node.component::<ScrollContent>() {
        for child in scroll.children() {
            collect_subtree_ids(host, child.id(), out);
        }
    } else if let Some(column) = node.component::<CenteredColumn>() {
        for child in column.children() {
            collect_subtree_ids(host, child.id(), out);
        }
    } else if let Some(accent) = node.component::<crate::ui_helpers::AccentPanel>() {
        for child in accent.children() {
            collect_subtree_ids(host, child.id(), out);
        }
    } else if let Some(hover) = node.component::<HoverRevealContent>() {
        for child in hover.children() {
            collect_subtree_ids(host, child.id(), out);
        }
    } else if let Some(overlay) = node.component::<FloatingOverlayContent>() {
        for child in overlay.children() {
            collect_subtree_ids(host, child.id(), out);
        }
    } else if let Some(surface) = node.component::<FloatingSurface>() {
        collect_subtree_ids(host, surface.child().id(), out);
    }
}

fn collect_rich_texts(host: &ContentHost, root: ComponentId) -> Vec<String> {
    let mut ids = Vec::new();
    collect_subtree_ids(host, root, &mut ids);
    ids.into_iter()
        .filter_map(|id| host.get(id)?.component::<RichContent>())
        .map(|r| r.document().text().to_owned())
        .collect()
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

fn click_surface_button(
    surface: &mut TranscriptSurface,
    host: &mut ContentHost,
    surface_id: ComponentId,
) {
    let mut ids = Vec::new();
    collect_subtree_ids(host, surface_id, &mut ids);
    if let Some(btn_id) = ids.into_iter().find(|id| {
        host.get(*id)
            .and_then(|n| n.component::<Button>())
            .is_some()
    }) {
        let center = host.get(btn_id).unwrap().frame().center();
        pointer_click_at(host, center);
        return;
    }
    let frame = host.get(surface_id).expect("mounted A2UI surface").frame();
    let probe = Point::new(
        frame.min_x() + (frame.size.width * 0.5).min(24.0),
        frame.center().y,
    );
    pointer_click_at(host, probe);
    surface.harvest_pending_a2ui_actions();
    if !surface.pending_a2ui_actions.is_empty() {
        return;
    }
    pointer_click_at(host, frame.center());
}

#[test]
fn a2ui_disabled_by_default_and_mismatched_scope_or_epoch_stays_plain_text() {
    let scope = scope_a();
    let reply = format!(
        "请填写工单：\n{}",
        a2ui_ticket_block("ticket-1", "submitTicket", "提交工单")
    );
    let mut snapshot = scoped_snapshot(&scope, 1);
    snapshot
        .transcript
        .turns
        .push(make_turn("t1", "completed", Some(1_000.0), Some(2_000.0)));
    snapshot
        .transcript
        .items
        .push(make_item("a1", "t1", TranscriptItemKind::Assistant, &reply));

    let mut surface = TranscriptSurface::localized(AgentLocale::ZhHans);
    let mut host =
        ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");

    // 1. Disabled by default: raw tags stay as plain RichContent text.
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 920.0, 640.0);
    assert!(surface.a2ui_surface_ids_for_turn("t1").is_empty());
    let texts = collect_rich_texts(&host, TRANSCRIPT_ROOT_ID).join("\n");
    assert!(texts.contains("<a2ui-json>"));
    assert!(surface.drain_a2ui_actions().is_empty());

    // 2. Wrong scope.
    surface.set_a2ui_scope(Some((scope_b(), 1)));
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 920.0, 640.0);
    assert!(surface.a2ui_surface_ids_for_turn("t1").is_empty());

    // 3. Right scope, wrong epoch.
    surface.set_a2ui_scope(Some((scope.clone(), 2)));
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 920.0, 640.0);
    assert!(surface.a2ui_surface_ids_for_turn("t1").is_empty());

    // 4. Right scope & epoch, but NewThread selection.
    let mut new_thread = snapshot.clone();
    new_thread.selection = Some(SelectionToken {
        destination: ComposerDestination::NewThread {
            endpoint_id: "local".into(),
            workspace_id: "ws-1".into(),
        },
        generation: 2,
    });
    surface.set_a2ui_scope(Some((scope.clone(), 1)));
    surface.sync(&mut host, &new_thread, &[], ResponsiveWidthMode::Expanded);
    assert!(surface.a2ui_surface_ids_for_turn("t1").is_empty());

    // 5. Right scope & epoch, but run.connection_epoch mismatches snapshot.connection_epoch.
    let mut mismatched_run = snapshot.clone();
    mismatched_run.run.as_mut().unwrap().connection_epoch = 9;
    surface.sync(
        &mut host,
        &mismatched_run,
        &[],
        ResponsiveWidthMode::Expanded,
    );
    assert!(surface.a2ui_surface_ids_for_turn("t1").is_empty());
}

#[test]
fn set_a2ui_scope_same_value_preserves_surface_while_change_or_revoke_resets_and_refreshes() {
    let scope = scope_a();
    let reply = format!(
        "工单表单：\n{}",
        a2ui_button_block("ticket-1", "submitTicket", "提交")
    );
    let mut snapshot = scoped_snapshot(&scope, 3);
    snapshot
        .transcript
        .turns
        .push(make_turn("t1", "completed", Some(1_000.0), Some(2_000.0)));
    snapshot
        .transcript
        .items
        .push(make_item("a1", "t1", TranscriptItemKind::Assistant, &reply));

    let mut surface = TranscriptSurface::localized(AgentLocale::ZhHans);
    let mut host =
        ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");

    surface.set_a2ui_scope(Some((scope.clone(), 3)));
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 920.0, 640.0);

    let ids = surface.a2ui_surface_ids_for_turn("t1");
    assert_eq!(ids.len(), 1);
    let sid = ids[0];
    let mount_before = host
        .get(sid)
        .expect("mounted A2UI surface")
        .mount_identity();
    let gen_before = surface.a2ui_reset_generation;

    // Repeated same value must NOT reset or remount the surface.
    surface.set_a2ui_scope(Some((scope.clone(), 3)));
    assert_eq!(surface.a2ui_reset_generation, gen_before);
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    assert_eq!(host.get(sid).unwrap().mount_identity(), mount_before);

    // Changing epoch resets and refreshes.
    surface.set_a2ui_scope(Some((scope.clone(), 4)));
    assert!(surface.a2ui_reset_generation > gen_before);
    let mut epoch4 = snapshot.clone();
    epoch4.connection_epoch = 4;
    epoch4.run.as_mut().unwrap().connection_epoch = 4;
    surface.sync(&mut host, &epoch4, &[], ResponsiveWidthMode::Expanded);
    let mount_after = host.get(sid).expect("remounted surface").mount_identity();
    assert_ne!(mount_after, mount_before);

    // Revoking to None releases surfaces and reverts to plain Markdown text.
    surface.set_a2ui_scope(None);
    surface.sync(&mut host, &epoch4, &[], ResponsiveWidthMode::Expanded);
    assert!(surface.a2ui_surface_ids_for_turn("t1").is_empty());
    let texts = collect_rich_texts(&host, TRANSCRIPT_ROOT_ID).join("\n");
    assert!(texts.contains("<a2ui-json>"));
    assert!(surface.drain_a2ui_actions().is_empty());
}

#[test]
fn mixed_reply_multi_block_preserves_markdown_code_links_footnotes_copy_and_tools() {
    let scope = scope_a();
    let reply = format!(
        "前文带 **粗体** 和 [Tekes](https://example.com)。\n\n\
         ```text\n<a2ui-json>\n{{\"example\":true}}\n</a2ui-json>\n```\n\n\
         {}\n\n中段说明与行内 `<a2ui-json>` 示例。\n\n{}\n\n[文档](https://docs.example.com) 尾段说明。",
        a2ui_button_block("form-a", "confirmA", "确认 A"),
        a2ui_button_block("form-b", "confirmB", "确认 B"),
    );
    let mut snapshot = scoped_snapshot(&scope, 1);
    snapshot
        .transcript
        .turns
        .push(make_turn("t1", "completed", Some(1_000.0), Some(3_000.0)));
    snapshot
        .transcript
        .items
        .push(make_item("u1", "t1", TranscriptItemKind::User, "创建表单"));
    snapshot
        .transcript
        .tools
        .push(make_tool("tool-1", "t1", "shell"));
    snapshot
        .transcript
        .items
        .push(make_item("a1", "t1", TranscriptItemKind::Assistant, &reply));

    let mut surface = TranscriptSurface::localized(AgentLocale::ZhHans);
    let mut host =
        ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
    surface.set_a2ui_scope(Some((scope, 1)));
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 920.0, 900.0);

    let sids = surface.a2ui_surface_ids_for_turn("t1");
    let keys = surface.a2ui_keys_for_turn("t1");
    assert_eq!(sids.len(), 2, "expected two live A2UI blocks");
    assert_eq!(keys.len(), 2);
    assert_ne!(keys[0], keys[1]);

    // First block sits above middle text, second sits below middle text and above tail link.
    let rich_ids = &surface.turn_all_rich_ids["t1"];
    assert_eq!(rich_ids.len(), 3);
    assert!(
        host.get(rich_ids[0]).unwrap().frame().min_y() < host.get(sids[0]).unwrap().frame().min_y()
    );
    assert!(
        host.get(sids[0]).unwrap().frame().min_y() < host.get(rich_ids[1]).unwrap().frame().min_y()
    );
    assert!(
        host.get(rich_ids[1]).unwrap().frame().min_y() < host.get(sids[1]).unwrap().frame().min_y()
    );
    assert!(
        host.get(sids[1]).unwrap().frame().min_y() < host.get(rich_ids[2]).unwrap().frame().min_y()
    );

    // Fenced code and inline code stay literal text.
    let all_md = rich_ids
        .iter()
        .map(|id| {
            host.get(*id)
                .unwrap()
                .component::<RichContent>()
                .unwrap()
                .document()
                .text()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all_md.contains("前文带 粗体 和 Tekes"));
    assert!(all_md.contains("\"example\":true"));
    assert!(all_md.contains("<a2ui-json>"));
    assert!(all_md.contains("中段说明"));

    // Activity toggle for tool call remains present.
    assert!(surface.activity_toggle_id_for_turn_key("t1").is_some());

    // Links in both first and last Markdown parts drain via drain_link_actions.
    assert!(host.focus(Some(rich_ids[2]), true));
    let _ = host.event(&ContentEvent::KeyInput(ContentKeyEvent {
        key: Some(ControlKey::Enter),
        down: true,
        repeat: false,
        modifiers: InputModifiers {
            command: true,
            shift: false,
            control: false,
            alt: false,
            caps_lock: false,
            function: false,
        },
        native_code: 0,
        characters: String::new(),
        characters_ignoring_modifiers: String::new(),
    }));
    let link_intents = surface.drain_link_actions(&mut host);
    assert!(
        link_intents.iter().any(
            |i| matches!(i, TranscriptIntent::OpenLink(url) if url == "https://docs.example.com")
        ),
        "expected link from trailing Markdown segment, got {link_intents:?}"
    );

    // Footnote Copy preserves the full original assistant text.
    let copy_rec = ContentActionRecord {
        action: tekes_ui_controls::composition::ContentAction {
            target: TRANSCRIPT_COPY_BTN_ID,
            kind: ContentActionKind::Activate,
            source: tekes_ui_controls::composition::ContentActionSource::Pointer,
        },
        mount: host.get(TRANSCRIPT_COPY_BTN_ID).unwrap().mount_identity(),
        payload: None,
    };
    let intents = surface.handle_actions(&mut host, &snapshot, &[copy_rec]);
    assert_eq!(intents, vec![TranscriptIntent::CopyText(reply)]);
}

#[test]
fn streaming_to_settled_and_final_rewrite_behavior() {
    let scope = scope_a();
    let mut snapshot = scoped_snapshot(&scope, 1);
    snapshot.run = Some(make_run(&scope, 1, RunPhase::Running));
    snapshot
        .transcript
        .turns
        .push(make_turn("t1", "running", Some(1_000.0), None));
    let mut streaming = make_item(
        "a1",
        "t1",
        TranscriptItemKind::Assistant,
        "准备表单：\n<a2ui-json>\n{\"version\":\"1.0\"",
    );
    streaming.is_final = false;
    streaming.is_provisional = true;
    snapshot.transcript.items.push(streaming);

    let mut surface = TranscriptSurface::new();
    let mut host =
        ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
    surface.set_a2ui_scope(Some((scope.clone(), 1)));

    // 1. Unclosed block while streaming must not mount any A2UI surface.
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 920.0, 640.0);
    assert!(surface.a2ui_surface_ids_for_turn("t1").is_empty());

    // 2a. Closing tag without a trailing newline while streaming is held back until newline or settle.
    let closed_v1_no_nl = format!(
        "准备表单：\n{}",
        a2ui_button_block("surf-1", "submitV1", "提交 V1")
    );
    snapshot.transcript.items[0].text = closed_v1_no_nl.clone();
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 920.0, 640.0);
    assert!(
        surface.a2ui_surface_ids_for_turn("t1").is_empty(),
        "streaming closing tag without trailing newline must be held back"
    );

    // 2b. Appending a trailing newline while streaming confirms the standalone closing tag and mounts block A.
    snapshot.transcript.items[0].text = format!("{closed_v1_no_nl}\n");
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 920.0, 640.0);
    let ids_v1 = surface.a2ui_surface_ids_for_turn("t1");
    assert_eq!(ids_v1.len(), 1);
    let sid_v1 = ids_v1[0];
    let mount_v1 = host.get(sid_v1).unwrap().mount_identity();
    let gen_v1 = surface.a2ui_reset_generation;

    // 3. Trailing Markdown streams after closed block -> monotonic sequence keeps surface alive.
    let with_tail = format!("{closed_v1_no_nl}\n\n请核对后点击。");
    snapshot.transcript.items[0].text = with_tail;
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    assert_eq!(surface.a2ui_reset_generation, gen_v1);
    assert_eq!(surface.a2ui_surface_ids_for_turn("t1"), vec![sid_v1]);

    // 4. Final rewrite (settled=true, no trailing newline) changes payload -> clean reset & remount.
    snapshot.transcript.turns[0].status = "completed".to_owned();
    snapshot.transcript.turns[0].ended_at = Some(2_000.0);
    snapshot.run = Some(make_run(&scope, 1, RunPhase::Idle));
    snapshot.transcript.items[0].is_provisional = false;
    snapshot.transcript.items[0].is_final = true;
    snapshot.transcript.items[0].text = format!(
        "已更正表单：\n{}",
        a2ui_button_block("surf-1", "submitV2", "提交 V2")
    );
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 920.0, 640.0);
    assert!(surface.a2ui_reset_generation > gen_v1);
    let ids_v2 = surface.a2ui_surface_ids_for_turn("t1");
    assert_eq!(ids_v2.len(), 1);
    assert_ne!(host.get(ids_v2[0]).unwrap().mount_identity(), mount_v1);
    assert!(surface.drain_a2ui_actions().is_empty());
}

#[test]
fn cross_message_tag_splicing_and_non_assistant_items_never_execute_a2ui() {
    let scope = scope_a();
    let payload = serde_json::json!({
        "version": A2UI_PROTOCOL_VERSION,
        "createSurface": {
            "surfaceId": "spliced",
            "catalogId": BASIC_CORE_V3_CATALOG_ID,
            "dataModel": {},
            "components": [
                { "id": "root", "component": "Text", "text": "Should not mount" }
            ]
        }
    });
    let mut snapshot = scoped_snapshot(&scope, 1);
    snapshot
        .transcript
        .turns
        .push(make_turn("t1", "completed", Some(1_000.0), Some(2_000.0)));
    snapshot.transcript.items.push(make_item(
        "u1",
        "t1",
        TranscriptItemKind::User,
        &a2ui_button_block("user-surf", "bad", "用户消息"),
    ));
    let mut notice = make_item(
        "n1",
        "t1",
        TranscriptItemKind::Notice,
        &a2ui_button_block("notice-surf", "bad", "通知"),
    );
    notice.is_final = false;
    snapshot.transcript.items.push(notice);
    let mut sys = make_item(
        "s1",
        "t1",
        TranscriptItemKind::System,
        &a2ui_button_block("sys-surf", "bad", "系统"),
    );
    sys.is_final = false;
    snapshot.transcript.items.push(sys);
    snapshot.transcript.items.push(make_item(
        "a1",
        "t1",
        TranscriptItemKind::Assistant,
        &format!("第一条\n<a2ui-json>\n{payload}"),
    ));
    snapshot.transcript.items.push(make_item(
        "a2",
        "t1",
        TranscriptItemKind::Assistant,
        "</a2ui-json>\n第二条",
    ));
    let mut hidden = make_item(
        "a3",
        "t1",
        TranscriptItemKind::Assistant,
        &a2ui_button_block("hidden-surf", "bad", "隐藏"),
    );
    hidden.metadata = serde_json::json!({ "hidden": true });
    snapshot.transcript.items.push(hidden);

    let mut surface = TranscriptSurface::new();
    let mut host =
        ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
    surface.set_a2ui_scope(Some((scope, 1)));
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 920.0, 640.0);

    assert!(
        surface.a2ui_surface_ids_for_turn("t1").is_empty(),
        "user/system/notice/hidden/cross-message tags must never mount A2UI"
    );
    assert!(surface.drain_a2ui_actions().is_empty());
}

#[test]
fn invalid_a2ui_payload_renders_readable_error_and_static_source_preserving_surrounding_text() {
    let scope = scope_a();
    let bad_json = r#"{"version":"1.0","createSurface":{"surfaceId":"bad","catalogId":"https://unknown.invalid/catalog.json","components":[]}}"#;
    let reply = format!("错误前说明。\n<a2ui-json>\n{bad_json}\n</a2ui-json>\n错误后说明。");

    let mut snapshot = scoped_snapshot(&scope, 1);
    snapshot
        .transcript
        .turns
        .push(make_turn("t1", "completed", Some(1_000.0), Some(2_000.0)));
    snapshot
        .transcript
        .items
        .push(make_item("a1", "t1", TranscriptItemKind::Assistant, &reply));

    let mut surface = TranscriptSurface::localized(AgentLocale::ZhHans);
    let mut host =
        ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
    surface.set_a2ui_scope(Some((scope, 1)));
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 920.0, 720.0);

    assert!(surface.a2ui_surface_ids_for_turn("t1").is_empty());
    let mut ids = Vec::new();
    collect_subtree_ids(&host, TRANSCRIPT_ROOT_ID, &mut ids);
    let banners: Vec<String> = ids
        .iter()
        .filter_map(|id| host.get(*id)?.component::<BannerContent>())
        .filter(|b| b.model().tone == NoticeTone::Error)
        .map(|b| b.model().message.clone())
        .collect();
    assert!(!banners.is_empty(), "expected inline error banner");
    assert!(banners.iter().any(|m| m.contains("无法渲染交互内容")));

    let sources: Vec<String> = ids
        .iter()
        .filter_map(|id| host.get(*id)?.component::<TextFieldContent>())
        .map(|f| f.text().to_owned())
        .collect();
    assert!(
        sources
            .iter()
            .any(|s| s.contains("https://unknown.invalid/catalog.json"))
    );

    let md = collect_rich_texts(&host, TRANSCRIPT_ROOT_ID).join("\n");
    assert!(md.contains("错误前说明。"));
    assert!(md.contains("错误后说明。"));
    assert!(surface.drain_a2ui_actions().is_empty());
}

#[test]
fn history_replay_emits_no_auto_actions_and_click_emits_scoped_action_once_while_readonly_blocks() {
    let scope = scope_a();
    let reply = format!(
        "请确认：\n{}",
        a2ui_button_block("confirm-1", "confirmAction", "确认提交")
    );
    let mut snapshot = scoped_snapshot(&scope, 7);
    snapshot
        .transcript
        .turns
        .push(make_turn("t1", "completed", Some(1_000.0), Some(2_000.0)));
    snapshot
        .transcript
        .items
        .push(make_item("a1", "t1", TranscriptItemKind::Assistant, &reply));

    let mut surface = TranscriptSurface::localized(AgentLocale::ZhHans);
    let mut host =
        ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
    surface.set_a2ui_scope(Some((scope.clone(), 7)));
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 920.0, 640.0);

    // Initial replay must never emit automatic actions.
    assert!(surface.drain_a2ui_actions().is_empty());

    let sid = surface.a2ui_surface_ids_for_turn("t1")[0];
    let expected_key = surface.a2ui_keys_for_turn("t1")[0].clone();

    // Real pointer click produces exactly one scoped action with matching epoch & block key.
    click_surface_button(&mut surface, &mut host, sid);
    let actions = surface.drain_a2ui_actions();
    assert_eq!(
        actions.len(),
        1,
        "expected 1 action after button click, got {actions:?}"
    );
    let (act_scope, act_epoch, act_key, act_json) = &actions[0];
    assert_eq!(act_scope, &scope);
    assert_eq!(*act_epoch, 7);
    assert_eq!(act_key, &expected_key);
    let parsed: serde_json::Value = serde_json::from_str(act_json).expect("valid action JSON");
    assert_eq!(parsed["action"]["name"], "confirmAction");
    assert!(
        surface.drain_a2ui_actions().is_empty(),
        "drain must consume actions once"
    );

    // Switching to read-only connection discards pending actions and blocks future clicks.
    let mut ro = snapshot.clone();
    ro.connection.phase = ConnectionPhase::Degraded;
    ro.connection.can_submit = false;
    ro.can_submit = false;
    surface.sync(&mut host, &ro, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 920.0, 640.0);
    click_surface_button(&mut surface, &mut host, sid);
    assert!(surface.drain_a2ui_actions().is_empty());

    // Errored/aborted turn blocks actions even while session is connected.
    let mut errored = snapshot.clone();
    errored.transcript.turns[0].status = "aborted".to_owned();
    surface.sync(&mut host, &errored, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 920.0, 640.0);
    let err_sid = surface.a2ui_surface_ids_for_turn("t1")[0];
    click_surface_button(&mut surface, &mut host, err_sid);
    assert!(surface.drain_a2ui_actions().is_empty());
}

#[test]
fn scroll_anchor_and_composer_focus_preserved_across_streaming_a2ui() {
    let scope = scope_a();
    let mut snapshot = scoped_snapshot(&scope, 1);
    for i in 0..16 {
        let tid = format!("t{i}");
        snapshot.transcript.turns.push(make_turn(
            &tid,
            "completed",
            Some(1_000.0 + i as f64),
            Some(2_000.0 + i as f64),
        ));
        snapshot.transcript.items.push(make_item(
            &format!("u{i}"),
            &tid,
            TranscriptItemKind::User,
            "问题",
        ));
        snapshot.transcript.items.push(make_item(
            &format!("a{i}"),
            &tid,
            TranscriptItemKind::Assistant,
            "历史长回复\n\n第二段内容\n\n第三段内容",
        ));
    }
    snapshot.run = Some(make_run(&scope, 1, RunPhase::Running));
    snapshot
        .transcript
        .turns
        .push(make_turn("t-live", "running", Some(9_000.0), None));
    let mut live = make_item(
        "a-live",
        "t-live",
        TranscriptItemKind::Assistant,
        "流式开始……",
    );
    live.is_final = false;
    live.is_provisional = true;
    snapshot.transcript.items.push(live);

    let mut composer = TextFieldContent::new("输入消息", "");
    composer.set_placeholder(Some("Compose…".to_owned()));
    let root = Content::new(
        ComponentId(99_000),
        StackContent::vertical(
            8.0,
            vec![
                TranscriptSurface::build_content(),
                Content::new(COMPOSER_EDITOR_ID, composer),
            ],
        )
        .with_flexible_child(TRANSCRIPT_ROOT_ID),
    );
    let mut surface = TranscriptSurface::localized(AgentLocale::ZhHans);
    let mut host = ContentHost::with_actions(root).expect("combined host");
    surface.set_a2ui_scope(Some((scope, 1)));

    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 800.0, 360.0);

    TranscriptSurface::stop_following(&mut host);
    if let Some(scroll) = host
        .get_mut(TRANSCRIPT_SCROLL_ID)
        .and_then(|n| n.component_mut::<ScrollContent>())
    {
        scroll.scroll_to(0.0, 120.0);
    }
    render_host(&mut host, 800.0, 360.0);
    let offset_before = TranscriptSurface::scroll_offset(&host).unwrap();
    assert!(host.focus(Some(COMPOSER_EDITOR_ID), true));
    assert_eq!(host.focused(), Some(COMPOSER_EDITOR_ID));

    // Streaming closing tag without trailing newline is held back; focus & scroll stay intact.
    let live_no_nl = format!(
        "流式开始：\n{}",
        a2ui_ticket_block("live-ticket", "submitTicket", "提交工单")
    );
    snapshot.transcript.items.last_mut().unwrap().text = live_no_nl.clone();
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 800.0, 360.0);
    assert!(
        surface.a2ui_surface_ids_for_turn("t-live").is_empty(),
        "streaming closing tag without trailing newline must be held back"
    );
    assert_eq!(host.focused(), Some(COMPOSER_EDITOR_ID));

    // Trailing newline confirms closing tag during streaming -> mounts while keeping focus & scroll anchor.
    snapshot.transcript.items.last_mut().unwrap().text = format!("{live_no_nl}\n");
    surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
    render_host(&mut host, 800.0, 360.0);

    assert_eq!(surface.a2ui_surface_ids_for_turn("t-live").len(), 1);
    assert_eq!(host.focused(), Some(COMPOSER_EDITOR_ID));
    let offset_after = TranscriptSurface::scroll_offset(&host).unwrap();
    assert!(
        (offset_after - offset_before).abs() < 2.0,
        "streaming A2UI mount must not jump reading scroll offset: before={offset_before}, after={offset_after}"
    );
}

#[test]
fn pure_helpers_collision_free_keys_monotonic_sequence_and_fallback_duplicate_ids() {
    // Delimiter characters inside IDs never collide under JSON framing.
    let k1 = a2ui_block_key("a:b", "c", 0);
    let k2 = a2ui_block_key("a", "b:c", 0);
    assert_ne!(k1, k2);
    assert_ne!(a2ui_block_key("t", "m", 0), a2ui_block_key("t", "m", 1));

    // Monotonic prefix checks.
    let b0 = ("k0".to_owned(), "r0".to_owned());
    let b1 = ("k1".to_owned(), "r1".to_owned());
    let b1_alt = ("k1".to_owned(), "r1-changed".to_owned());
    assert!(is_monotonic_a2ui_sequence(&[], std::slice::from_ref(&b0)));
    assert!(is_monotonic_a2ui_sequence(
        std::slice::from_ref(&b0),
        &[b0.clone(), b1.clone()]
    ));
    assert!(!is_monotonic_a2ui_sequence(
        &[b0.clone(), b1.clone()],
        std::slice::from_ref(&b0)
    ));
    assert!(!is_monotonic_a2ui_sequence(
        &[b0.clone(), b1],
        &[b0.clone(), b1_alt]
    ));
    assert!(!is_monotonic_a2ui_sequence(
        std::slice::from_ref(&b0),
        &[("k-prepend".to_owned(), "rp".to_owned()), b0.clone()]
    ));

    // Fallback path (`TranscriptDocument::read` fails on duplicate item.id) keeps unique message keys.
    let scope = scope_a();
    let mut snapshot = scoped_snapshot(&scope, 1);
    snapshot.transcript.items.push(make_item(
        "dup-id",
        "t1",
        TranscriptItemKind::Assistant,
        &a2ui_button_block("s1", "act1", "按钮 1"),
    ));
    snapshot.transcript.items.push(make_item(
        "dup-id",
        "t1",
        TranscriptItemKind::Assistant,
        &a2ui_button_block("s2", "act2", "按钮 2"),
    ));
    let models = collect_turn_models(&snapshot, "", true, None, AgentLocale::ZhHans);
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].output_messages.len(), 2);
    assert_ne!(
        models[0].output_messages[0].message_key,
        models[0].output_messages[1].message_key
    );
}
