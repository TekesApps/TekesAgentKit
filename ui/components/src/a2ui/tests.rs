use std::rc::Rc;

use serde_json::{Value, json};
use tekes_ui_a2ui::{
    A2UI_PROTOCOL_VERSION, BASIC_CORE_V1_CATALOG_ID, BASIC_CORE_V2_CATALOG_ID,
    BASIC_CORE_V3_CATALOG_ID, ICON_PATH_CATALOG_ID, MEDIA_CATALOG_ID, SECURE_INPUT_CATALOG_ID,
};
use tekes_ui_controls::composition::{
    ComponentId, Content, ContentEvent, ContentHost, StackContent,
};
use tekes_ui_controls::{
    ButtonTextAlign, ButtonTextRenderer, ControlKey, TextSurfaceHost, TextSurfaceTextRenderer,
};
use tekes_ui_scene::{Point, Rect, Scene, Size};
use tekes_ui_text::{Line, Paragraph};
use tekes_ui_tokens::{Palette, Rgba, Theme, proposal};

use super::ReplySurfaces;

struct LayoutStub;

impl TextSurfaceTextRenderer for LayoutStub {
    fn push_visible(
        &mut self,
        _scene: &mut Scene,
        _paragraph: &Paragraph,
        _origin: Point,
        _color: Rgba,
        _clip: Rect,
    ) {
    }
}

impl TextSurfaceHost for LayoutStub {
    fn shape_surface(
        &mut self,
        text: &str,
        _role: proposal::TextRole,
        _width: Option<f32>,
    ) -> Rc<Paragraph> {
        let len = text.encode_utf16().count();
        let width = (len as f64 * 8.0).max(8.0);
        Rc::new(Paragraph {
            lines: vec![Line {
                index: 0,
                utf16: 0..len,
                bytes: 0..text.len(),
                ascent: 14.0,
                descent: 4.0,
                leading: 0.0,
                height: 20.0,
                top: 0.0,
                baseline_y: 14.0,
                width,
                width_trimmed: width,
                runs: Vec::new(),
                carets: (0..=len).map(|i| (i, i as f64 * 8.0)).collect(),
                graphemes: Vec::new(),
                has_newline: false,
            }],
            width,
            height: 20.0,
            default_line_height: 20.0,
            fonts: Vec::new(),
            utf16_len: len,
        })
    }
}

impl ButtonTextRenderer for LayoutStub {
    fn measure(&mut self, text: &str, _role: proposal::TextRole, max_width: f32) -> Size {
        Size::new((text.len() as f32 * 8.0).min(max_width).max(16.0), 20.0)
    }

    fn draw(
        &mut self,
        _scene: &mut Scene,
        _text: &str,
        _role: proposal::TextRole,
        _rect: Rect,
        _align: ButtonTextAlign,
        _color: Rgba,
    ) {
    }

    fn text_surface_host(&mut self) -> Option<&mut dyn TextSurfaceHost> {
        Some(self)
    }
}

fn ticket_create_json(surface_id: &str) -> String {
    json!({
        "version": A2UI_PROTOCOL_VERSION,
        "createSurface": {
            "surfaceId": surface_id,
            "catalogId": BASIC_CORE_V3_CATALOG_ID,
            "sendDataModel": true,
            "dataModel": {
                "ticket": {
                    "summary": "",
                    "priority": ["normal"],
                    "urgent": false,
                    "feedback": "填写摘要后即可提交。"
                }
            },
            "components": [
                {
                    "id": "root",
                    "component": "Column",
                    "children": [
                        "summary_input",
                        "priority_picker",
                        "urgent_check",
                        "submit_btn",
                        "submit_feedback"
                    ]
                },
                {
                    "id": "summary_input",
                    "component": "TextField",
                    "label": "工单摘要",
                    "placeholder": "简述问题现象",
                    "variant": "shortText",
                    "value": { "@path": "/ticket/summary" },
                    "@accessibility": {
                        "label": "工单摘要",
                        "description": "必填项，提交前会进行非空校验"
                    },
                    "@checks": [
                        {
                            "condition": {
                                "@call": "required",
                                "args": { "value": { "@path": "/ticket/summary" } }
                            },
                            "message": "请填写工单摘要。"
                        }
                    ]
                },
                {
                    "id": "priority_picker",
                    "component": "ChoicePicker",
                    "label": "优先级",
                    "variant": "mutuallyExclusive",
                    "displayStyle": "checkbox",
                    "options": [
                        { "label": "普通", "value": "normal" },
                        { "label": "高", "value": "high" }
                    ],
                    "value": { "@path": "/ticket/priority" }
                },
                {
                    "id": "urgent_check",
                    "component": "CheckBox",
                    "label": "标记为加急处理",
                    "value": { "@path": "/ticket/urgent" }
                },
                {
                    "id": "submit_label",
                    "component": "Text",
                    "text": "提交工单"
                },
                {
                    "id": "submit_btn",
                    "component": "Button",
                    "child": "submit_label",
                    "variant": "primary",
                    "action": {
                        "event": {
                            "name": "submitTicket",
                            "userMessage": "提交工单",
                            "context": {
                                "summary": { "@path": "/ticket/summary" },
                                "priority": { "@path": "/ticket/priority" },
                                "urgent": { "@path": "/ticket/urgent" }
                            }
                        }
                    },
                    "@checks": [
                        {
                            "condition": {
                                "@call": "required",
                                "args": { "value": { "@path": "/ticket/summary" } }
                            },
                            "message": "提交前需填写摘要。"
                        }
                    ]
                },
                {
                    "id": "submit_feedback",
                    "component": "Text",
                    "variant": "caption",
                    "text": { "@path": "/ticket/feedback" }
                }
            ]
        }
    })
    .to_string()
}

fn update_data_json(surface_id: &str, path: &str, value: Value) -> String {
    json!({
        "version": A2UI_PROTOCOL_VERSION,
        "updateDataModel": {
            "surfaceId": surface_id,
            "path": path,
            "value": value
        }
    })
    .to_string()
}

fn delete_surface_json(surface_id: &str) -> String {
    json!({
        "version": A2UI_PROTOCOL_VERSION,
        "deleteSurface": {
            "surfaceId": surface_id
        }
    })
    .to_string()
}

fn render_host(host: &mut ContentHost) {
    let mut text = LayoutStub;
    let frame = Rect::new(0.0, 0.0, 740.0, 600.0);
    host.render(
        &mut Scene::new(),
        &mut text,
        frame,
        frame,
        Palette::from(Theme::LIGHT),
    )
    .expect("outer ContentHost render");
}

fn build_host(child: Content) -> ContentHost {
    let mut host = ContentHost::with_actions(Content::new(
        ComponentId(1),
        StackContent::vertical(8.0, vec![child]),
    ))
    .expect("outer ContentHost");
    render_host(&mut host);
    host
}

fn find_part_center(host: &ContentHost, widget_id: ComponentId, label_substr: &str) -> Point {
    let node = host
        .semantics()
        .into_iter()
        .find(|n| n.id == widget_id)
        .expect("mounted widget semantics");
    let part = node
        .parts
        .iter()
        .find(|p| p.semantics.name.contains(label_substr))
        .unwrap_or_else(|| panic!("semantic part containing '{label_substr}' not found"));
    part.frame.center()
}

fn click_part(host: &mut ContentHost, widget_id: ComponentId, label_substr: &str) {
    let center = find_part_center(host, widget_id, label_substr);
    host.event(&ContentEvent::PointerDown(center));
    host.event(&ContentEvent::PointerUp(center));
}

#[test]
fn ticket_form_v3_interactive_edit_submit_update_and_delete() {
    let mut surfaces = ReplySurfaces::new();
    let widget_id = ComponentId(100);
    let create_raw = ticket_create_json("ticket_form_1");
    let widget = surfaces
        .render("msg-1:0", &create_raw, widget_id, true)
        .expect("createSurface v3");
    let mut host = build_host(widget);

    // Submit starts disabled because summary is required.
    click_part(&mut host, widget_id, "提交工单");
    assert!(surfaces.drain_actions().is_empty());

    // Enter summary and toggle urgent checkbox via real pointer events.
    click_part(&mut host, widget_id, "工单摘要");
    host.event(&ContentEvent::Commit {
        text: "滚动锚点异常".to_owned(),
        replacement: None,
    });
    render_host(&mut host);

    click_part(&mut host, widget_id, "标记为加急处理");
    render_host(&mut host);

    click_part(&mut host, widget_id, "提交工单");
    let actions = surfaces.drain_actions();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].0, "msg-1:0");

    let parsed: Value = serde_json::from_str(&actions[0].1).expect("action JSON");
    assert_eq!(parsed["version"], A2UI_PROTOCOL_VERSION);
    assert_eq!(parsed["action"]["name"], "submitTicket");
    assert_eq!(parsed["action"]["surfaceId"], "ticket_form_1");
    assert_eq!(parsed["action"]["context"]["summary"], "滚动锚点异常");
    assert_eq!(parsed["action"]["context"]["urgent"], true);
    assert!(parsed.get("a2uiRendererDataModel").is_none());

    // Update feedback text via updateDataModel and keep original surface anchored.
    let _ = surfaces
        .render(
            "msg-2:0",
            &update_data_json(
                "ticket_form_1",
                "/ticket/feedback",
                json!("已提交工单：滚动锚点异常"),
            ),
            ComponentId(101),
            true,
        )
        .expect("updateDataModel feedback");
    render_host(&mut host);
    let node = host
        .semantics()
        .into_iter()
        .find(|n| n.id == widget_id)
        .expect("widget still mounted");
    assert!(
        node.parts
            .iter()
            .any(|p| p.semantics.name.contains("已提交工单：滚动锚点异常"))
    );

    // Capture submit button bounds before deleteSurface hides the widget from semantics.
    let submit_center = find_part_center(&host, widget_id, "提交工单");

    // Delete surface: mounted widget becomes hidden/inert and rejects further actions.
    let _ = surfaces
        .render(
            "msg-3:0",
            &delete_surface_json("ticket_form_1"),
            ComponentId(102),
            true,
        )
        .expect("deleteSurface");
    assert!(
        host.semantics().into_iter().all(|n| n.id != widget_id),
        "deleted surface widget must be hidden from semantics"
    );
    host.event(&ContentEvent::PointerDown(submit_center));
    host.event(&ContentEvent::PointerUp(submit_center));
    assert!(surfaces.drain_actions().is_empty());
}

#[test]
fn rerender_preserves_user_draft_and_checkbox_state() {
    let mut surfaces = ReplySurfaces::new();
    let widget_id = ComponentId(200);
    let create_raw = ticket_create_json("ticket_draft");
    let widget = surfaces
        .render("msg-1:0", &create_raw, widget_id, true)
        .expect("createSurface");
    let mut host = build_host(widget);

    click_part(&mut host, widget_id, "工单摘要");
    host.event(&ContentEvent::Commit {
        text: "草稿内容".to_owned(),
        replacement: None,
    });
    render_host(&mut host);
    click_part(&mut host, widget_id, "标记为加急处理");
    render_host(&mut host);

    // Simulate transcript re-render with identical (key, raw) into a fresh ContentHost.
    let remounted = surfaces
        .render("msg-1:0", &create_raw, widget_id, true)
        .expect("re-render same key+raw");
    let mut host2 = build_host(remounted);

    click_part(&mut host2, widget_id, "提交工单");
    let actions = surfaces.drain_actions();
    assert_eq!(actions.len(), 1);
    let parsed: Value = serde_json::from_str(&actions[0].1).expect("action JSON");
    assert_eq!(parsed["action"]["context"]["summary"], "草稿内容");
    assert_eq!(parsed["action"]["context"]["urgent"], true);
}

#[test]
fn static_history_renders_but_never_submits_and_revocation_blocks_actions() {
    let mut surfaces = ReplySurfaces::new();
    let widget_id = ComponentId(300);
    let raw = ticket_create_json("ticket_static");
    let widget = surfaces
        .render("hist-1:0", &raw, widget_id, false)
        .expect("static history render");
    let mut host = build_host(widget);

    assert!(!host.semantics().is_empty());
    click_part(&mut host, widget_id, "工单摘要");
    host.event(&ContentEvent::Commit {
        text: "不应写入".to_owned(),
        replacement: None,
    });
    click_part(&mut host, widget_id, "提交工单");
    assert!(surfaces.drain_actions().is_empty());

    // Static update and delete replay cleanly.
    surfaces
        .render(
            "hist-2:0",
            &update_data_json("ticket_static", "/ticket/feedback", json!("历史回执")),
            ComponentId(301),
            false,
        )
        .expect("static updateDataModel");
    surfaces
        .render(
            "hist-3:0",
            &delete_surface_json("ticket_static"),
            ComponentId(302),
            false,
        )
        .expect("static deleteSurface");

    // Revocation: interactive true -> false clears pending actions and blocks further submits.
    let live_raw = ticket_create_json("ticket_revoke");
    let live_id = ComponentId(310);
    let live_widget = surfaces
        .render("live-1:0", &live_raw, live_id, true)
        .expect("live create");
    let mut live_host = build_host(live_widget);
    click_part(&mut live_host, live_id, "工单摘要");
    live_host.event(&ContentEvent::Commit {
        text: "待撤销工单".to_owned(),
        replacement: None,
    });
    render_host(&mut live_host);
    click_part(&mut live_host, live_id, "提交工单");
    let old_submit_center = find_part_center(&live_host, live_id, "提交工单");

    // Downgrade before draining actions.
    let revoked_widget = surfaces
        .render("live-1:0", &live_raw, live_id, false)
        .expect("revoke surface");
    assert!(surfaces.drain_actions().is_empty());

    // Old mounted widget cannot emit actions after revocation.
    live_host.event(&ContentEvent::PointerDown(old_submit_center));
    live_host.event(&ContentEvent::PointerUp(old_submit_center));
    assert!(surfaces.drain_actions().is_empty());

    let mut revoked_host = build_host(revoked_widget);
    click_part(&mut revoked_host, live_id, "提交工单");
    assert!(surfaces.drain_actions().is_empty());
}

#[test]
fn update_and_delete_target_only_live_surfaces_and_isolate_generations() {
    let mut surfaces = ReplySurfaces::new();
    let id_a = ComponentId(400);
    let id_b = ComponentId(401);

    // Updating or deleting an unknown surface fails.
    assert!(
        surfaces
            .render(
                "u-miss:0",
                &update_data_json("missing", "/ticket/summary", json!("x")),
                ComponentId(402),
                true,
            )
            .is_err()
    );
    assert!(
        surfaces
            .render(
                "d-miss:0",
                &delete_surface_json("missing"),
                ComponentId(403),
                true,
            )
            .is_err()
    );

    let a_raw = ticket_create_json("surface_a");
    let b_raw = ticket_create_json("surface_b");
    let a = surfaces
        .render("msg-a:0", &a_raw, id_a, true)
        .expect("create A");
    let b = surfaces
        .render("msg-b:0", &b_raw, id_b, true)
        .expect("create B");
    let mut host = ContentHost::with_actions(Content::new(
        ComponentId(1),
        StackContent::vertical(12.0, vec![a, b]),
    ))
    .expect("two-surface host");
    render_host(&mut host);

    // Edit and submit A and B independently; actions keep creator keys.
    click_part(&mut host, id_a, "工单摘要");
    host.event(&ContentEvent::Commit {
        text: "工单A".to_owned(),
        replacement: None,
    });
    render_host(&mut host);
    click_part(&mut host, id_b, "工单摘要");
    host.event(&ContentEvent::Commit {
        text: "工单B".to_owned(),
        replacement: None,
    });
    render_host(&mut host);

    click_part(&mut host, id_a, "提交工单");
    click_part(&mut host, id_b, "提交工单");
    let actions = surfaces.drain_actions();
    assert_eq!(actions.len(), 2);
    assert_eq!(actions[0].0, "msg-a:0");
    assert_eq!(actions[1].0, "msg-b:0");

    // Duplicate createSurface on an active surfaceId is rejected without altering A.
    assert!(
        surfaces
            .render("dup-a:0", &a_raw, ComponentId(404), true)
            .is_err()
    );

    // Invalid update leaves A's live state untouched.
    let bad_update = json!({
        "version": A2UI_PROTOCOL_VERSION,
        "updateComponents": {
            "surfaceId": "surface_a",
            "components": [{ "id": "submit_label", "component": "Text", "text": 42 }]
        }
    })
    .to_string();
    assert!(
        surfaces
            .render("bad-u:0", &bad_update, ComponentId(405), true)
            .is_err()
    );

    // Capture old widget's submit center before deleting surface_a.
    let old_a_submit = find_part_center(&host, id_a, "提交工单");

    // Delete A and recreate surface_a with a new creator key/generation.
    surfaces
        .render(
            "del-a:0",
            &delete_surface_json("surface_a"),
            ComponentId(406),
            true,
        )
        .expect("delete A");
    let a_new = surfaces
        .render("msg-a-new:0", &a_raw, ComponentId(407), true)
        .expect("recreate surface_a");
    let mut host_new = build_host(a_new);

    // Old widget from previous generation cannot emit actions against recreated surface_a.
    host.event(&ContentEvent::PointerDown(old_a_submit));
    host.event(&ContentEvent::PointerUp(old_a_submit));
    assert!(surfaces.drain_actions().is_empty());

    // New generation emits under new creator key.
    click_part(&mut host_new, ComponentId(407), "工单摘要");
    host_new.event(&ContentEvent::Commit {
        text: "新代次A".to_owned(),
        replacement: None,
    });
    render_host(&mut host_new);
    click_part(&mut host_new, ComponentId(407), "提交工单");
    let new_actions = surfaces.drain_actions();
    assert_eq!(new_actions.len(), 1);
    assert_eq!(new_actions[0].0, "msg-a-new:0");
}

#[test]
fn reset_fences_old_session_widgets_and_clears_pending_actions() {
    let mut surfaces = ReplySurfaces::new();
    let id = ComponentId(500);
    let raw = ticket_create_json("ticket_reset");
    let widget = surfaces
        .render("msg-1:0", &raw, id, true)
        .expect("createSurface");
    let mut host = build_host(widget);

    click_part(&mut host, id, "工单摘要");
    host.event(&ContentEvent::Commit {
        text: "reset前草稿".to_owned(),
        replacement: None,
    });
    render_host(&mut host);
    click_part(&mut host, id, "提交工单");
    let old_submit = find_part_center(&host, id, "提交工单");

    surfaces.reset();
    assert!(surfaces.drain_actions().is_empty());

    // Old widget stays fenced after reset.
    assert!(host.semantics().into_iter().all(|n| n.id != id));
    host.event(&ContentEvent::PointerDown(old_submit));
    host.event(&ContentEvent::PointerUp(old_submit));
    assert!(surfaces.drain_actions().is_empty());

    // Same surfaceId can be cleanly recreated in the new session.
    let fresh = surfaces
        .render("msg-1:0", &raw, ComponentId(501), true)
        .expect("recreate after reset");
    let mut fresh_host = build_host(fresh);
    click_part(&mut fresh_host, ComponentId(501), "工单摘要");
    fresh_host.event(&ContentEvent::Commit {
        text: "reset后".to_owned(),
        replacement: None,
    });
    render_host(&mut fresh_host);
    click_part(&mut fresh_host, ComponentId(501), "提交工单");
    let actions = surfaces.drain_actions();
    assert_eq!(actions.len(), 1);
    let parsed: Value = serde_json::from_str(&actions[0].1).expect("action JSON");
    assert_eq!(parsed["action"]["context"]["summary"], "reset后");
}

#[test]
fn rejects_forbidden_media_sensitive_capabilities_duplicate_keys_and_auto_reply() {
    let mut surfaces = ReplySurfaces::new();
    let mut next_id = 600u64;

    // Duplicate JSON key preserves line/column diagnostics.
    let dup = r#"{"version":"1.0","version":"1.0","deleteSurface":{"surfaceId":"x"}}"#;
    let dup_err = surfaces
        .render("dup-key:0", dup, ComponentId(next_id), true)
        .expect_err("duplicate key must fail");
    next_id += 1;
    assert!(
        dup_err.contains("duplicate") && dup_err.contains("line"),
        "{dup_err}"
    );

    let mut check_err = |key: &str, raw: &str| {
        let res = surfaces.render(key, raw, ComponentId(next_id), true);
        next_id += 1;
        assert!(res.is_err(), "expected error for {key}: {raw}");
    };

    // Non-v3 catalogs rejected.
    for cat in [
        BASIC_CORE_V1_CATALOG_ID,
        BASIC_CORE_V2_CATALOG_ID,
        MEDIA_CATALOG_ID,
        SECURE_INPUT_CATALOG_ID,
        ICON_PATH_CATALOG_ID,
        "https://example.com/unknown/catalog.json",
    ] {
        let raw = json!({
            "version": A2UI_PROTOCOL_VERSION,
            "createSurface": {
                "surfaceId": "bad_cat",
                "catalogId": cat,
                "components": [{ "id": "root", "component": "Text", "text": "x" }]
            }
        })
        .to_string();
        check_err("bad-cat", &raw);
    }

    // Media components rejected.
    for media in ["Image", "Video", "AudioPlayer"] {
        let raw = json!({
            "version": A2UI_PROTOCOL_VERSION,
            "createSurface": {
                "surfaceId": "bad_media",
                "catalogId": BASIC_CORE_V3_CATALOG_ID,
                "components": [{ "id": "root", "component": media, "url": "https://example.com/a.png" }]
            }
        })
        .to_string();
        check_err("bad-media", &raw);
    }

    // Obscured sensitive input rejected.
    let obscured = json!({
        "version": A2UI_PROTOCOL_VERSION,
        "createSurface": {
            "surfaceId": "bad_obscured",
            "catalogId": BASIC_CORE_V3_CATALOG_ID,
            "components": [{
                "id": "root",
                "component": "TextField",
                "label": "Password",
                "value": "",
                "variant": "obscured"
            }]
        }
    })
    .to_string();
    check_err("bad-obscured", &obscured);

    // Custom SVG icon path rejected.
    let svg_icon = json!({
        "version": A2UI_PROTOCOL_VERSION,
        "createSurface": {
            "surfaceId": "bad_svg",
            "catalogId": BASIC_CORE_V3_CATALOG_ID,
            "components": [{
                "id": "root",
                "component": "Icon",
                "name": { "svgPath": "M0 0 L10 10" }
            }]
        }
    })
    .to_string();
    check_err("bad-svg", &svg_icon);

    // openUrl function call rejected.
    let open_url = json!({
        "version": A2UI_PROTOCOL_VERSION,
        "createSurface": {
            "surfaceId": "bad_open_url",
            "catalogId": BASIC_CORE_V3_CATALOG_ID,
            "components": [
                {
                    "id": "root",
                    "component": "Button",
                    "child": "lbl",
                    "action": {
                        "functionCall": {
                            "@call": "openUrl",
                            "args": { "url": "https://example.com" }
                        }
                    }
                },
                { "id": "lbl", "component": "Text", "text": "Open" }
            ]
        }
    })
    .to_string();
    check_err("bad-open-url", &open_url);

    // RPC envelopes and legacy v0.8 keys rejected.
    let rpc = json!({
        "version": A2UI_PROTOCOL_VERSION,
        "callRendererFunction": {
            "functionCallId": "f1",
            "callFunction": { "@call": "required", "args": { "value": "x" } }
        }
    })
    .to_string();
    check_err("bad-rpc", &rpc);

    let agent_fn = json!({
        "version": A2UI_PROTOCOL_VERSION,
        "agentFunctionResponse": {
            "functionCallId": "f1",
            "value": true
        }
    })
    .to_string();
    check_err("bad-fn-resp", &agent_fn);

    let legacy = json!({
        "beginRendering": { "surfaceId": "legacy" }
    })
    .to_string();
    check_err("bad-legacy", &legacy);

    // Invalid property type rejected by A2uiAdapter.
    let bad_type = json!({
        "version": A2UI_PROTOCOL_VERSION,
        "createSurface": {
            "surfaceId": "bad_type",
            "catalogId": BASIC_CORE_V3_CATALOG_ID,
            "components": [{ "id": "root", "component": "Text", "text": 42 }]
        }
    })
    .to_string();
    check_err("bad-type", &bad_type);

    assert!(surfaces.drain_actions().is_empty());
}

#[test]
fn ime_composition_and_enter_do_not_penetrate_outer_host() {
    let mut surfaces = ReplySurfaces::new();
    let widget_id = ComponentId(700);
    let widget = surfaces
        .render(
            "ime-1:0",
            &ticket_create_json("ticket_ime"),
            widget_id,
            true,
        )
        .expect("createSurface");
    let mut host = build_host(widget);

    click_part(&mut host, widget_id, "工单摘要");
    host.event(&ContentEvent::Preedit {
        text: "nihao".to_owned(),
        selection: 5..5,
        clauses: std::iter::once(0..5).collect(),
        replacement: None,
    });
    assert!(host.is_composing());
    assert!(
        host.text_input_snapshot()
            .is_some_and(|s| s.marked.is_some())
    );

    // Enter while composing must not bubble to outer Composer or submit an action.
    let enter_comp = host.event(&ContentEvent::Key {
        key: ControlKey::Enter,
        down: true,
    });
    assert!(enter_comp.consumed);
    assert!(!host.event_bubbled());
    assert!(surfaces.drain_actions().is_empty());

    host.event(&ContentEvent::Commit {
        text: "你好".to_owned(),
        replacement: None,
    });
    assert!(!host.is_composing());

    // Enter while focused inside the form must not penetrate to Composer either.
    let enter_focused = host.event(&ContentEvent::Key {
        key: ControlKey::Enter,
        down: true,
    });
    assert!(enter_focused.consumed);
    assert!(!host.event_bubbled());
}

#[test]
fn same_key_rewrite_revokes_previous_projection() {
    let mut surfaces = ReplySurfaces::new();
    let id = ComponentId(800);
    let raw1 = ticket_create_json("surface_rw");
    let widget1 = surfaces
        .render("rw:0", &raw1, id, true)
        .expect("initial create");
    let mut host1 = build_host(widget1);

    let old_summary = find_part_center(&host1, id, "工单摘要");
    let old_submit = find_part_center(&host1, id, "提交工单");

    // Rewrite same key with different valid payload: previous generation is revoked.
    let raw2 = json!({
        "version": A2UI_PROTOCOL_VERSION,
        "createSurface": {
            "surfaceId": "surface_rw_v2",
            "catalogId": BASIC_CORE_V3_CATALOG_ID,
            "components": [{ "id": "root", "component": "Text", "text": "已替换" }]
        }
    })
    .to_string();
    let _widget2 = surfaces
        .render("rw:0", &raw2, ComponentId(801), true)
        .expect("rewrite create");
    assert!(host1.semantics().into_iter().all(|n| n.id != id));
    host1.event(&ContentEvent::PointerDown(old_summary));
    host1.event(&ContentEvent::PointerUp(old_summary));
    host1.event(&ContentEvent::Commit {
        text: "旧代次".to_owned(),
        replacement: None,
    });
    host1.event(&ContentEvent::PointerDown(old_submit));
    host1.event(&ContentEvent::PointerUp(old_submit));
    assert!(surfaces.drain_actions().is_empty());

    // Rewrite same key with invalid payload: revokes surface_rw_v2 and returns Err.
    assert!(
        surfaces
            .render("rw:0", "{not json", ComponentId(802), true)
            .is_err()
    );
    assert!(
        surfaces
            .render(
                "u-revoked:0",
                &update_data_json("surface_rw_v2", "/x", json!(1)),
                ComponentId(803),
                true,
            )
            .is_err()
    );
}
