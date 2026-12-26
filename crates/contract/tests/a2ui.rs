use serde_json::{Value, json};
use std::collections::BTreeSet;
use tekes_agent_contract::a2ui::{
    A2UI_BLOCK_CLOSE, A2UI_BLOCK_OPEN, KERNEL_A2UI_LAYER_ID, KERNEL_MAX_DUTY_BYTES,
    KERNEL_MAX_LAYERS, KERNEL_MAX_TEXT_BYTES, OFFICIAL_BASIC_CATALOG_ID, build_prompt,
    kernel_layer_version, prepare_preflight, prompt_digest, verify_resolution, with_kernel_prompt,
};
use tekes_agent_contract::{
    CreateSessionRequest, SessionPreset, SessionPresetDefaults, SessionPresetDescription,
    SessionPresetLayer, SessionPresetMcpReference, SessionPresetResolution,
};

const BASIC_CORE_V3_ID: &str = "https://tekes.app/a2ui/v1_0/catalogs/basic-core-v3/catalog.json";

/// Offline fixture mirroring TekesUI v0.6.0 `basic_core_v3_catalog_definition()`.
fn basic_core_v3_fixture() -> Value {
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": BASIC_CORE_V3_ID,
        "protocolVersion": "1.0",
        "catalogId": BASIC_CORE_V3_ID,
        "title": "TekesUI Basic Core v3",
        "instructions": "In a v3 Row or Column, a child can override its cross-axis alignment with @metadata.extensions.org_tekes_cross_axis_align. Use a literal start, center, end or stretch. Omit it to inherit the parent alignment.",
        "components": {
            "Text": {
                "type": "object",
                "properties": {
                    "component": { "const": "Text" },
                    "text": { "$ref": "common_types.json#/$defs/DynamicString" },
                    "variant": { "type": "string", "enum": ["h1", "h2", "h3", "caption", "body"] },
                    "weight": { "$ref": "#/$defs/Weight" }
                },
                "required": ["component", "text"]
            },
            "Image": {
                "type": "object",
                "properties": {
                    "component": { "const": "Image" },
                    "url": { "$ref": "common_types.json#/$defs/DynamicString" },
                    "description": { "$ref": "common_types.json#/$defs/DynamicString" },
                    "fit": { "type": "string", "enum": ["contain", "cover", "fill", "none", "scaleDown"] },
                    "variant": { "type": "string", "enum": ["icon", "avatar", "smallFeature", "mediumFeature", "largeFeature", "header"] },
                    "weight": { "$ref": "#/$defs/Weight" }
                },
                "required": ["component", "url"]
            },
            "Icon": {
                "type": "object",
                "properties": {
                    "component": { "const": "Icon" },
                    "name": {
                        "oneOf": [
                            { "type": "string", "enum": ["accountCircle", "add", "check", "close", "delete", "edit", "error", "search", "send", "settings", "warning", "info", "home"] },
                            { "$ref": "common_types.json#/$defs/DataBinding" }
                        ]
                    },
                    "weight": { "$ref": "#/$defs/Weight" }
                },
                "required": ["component", "name"]
            },
            "Row": {
                "type": "object",
                "properties": {
                    "component": { "const": "Row" },
                    "children": { "$ref": "common_types.json#/$defs/ChildList" },
                    "justify": { "type": "string", "enum": ["start", "center", "end", "spaceBetween", "spaceAround", "spaceEvenly", "stretch"] },
                    "align": { "type": "string", "enum": ["start", "center", "end", "stretch"] },
                    "weight": { "$ref": "#/$defs/Weight" }
                },
                "required": ["component", "children"]
            },
            "Column": {
                "type": "object",
                "properties": {
                    "component": { "const": "Column" },
                    "children": { "$ref": "common_types.json#/$defs/ChildList" },
                    "justify": { "type": "string", "enum": ["start", "center", "end", "spaceBetween", "spaceAround", "spaceEvenly", "stretch"] },
                    "align": { "type": "string", "enum": ["start", "center", "end", "stretch"] },
                    "weight": { "$ref": "#/$defs/Weight" }
                },
                "required": ["component", "children"]
            },
            "List": {
                "type": "object",
                "properties": {
                    "component": { "const": "List" },
                    "children": { "$ref": "common_types.json#/$defs/ChildList" },
                    "direction": { "type": "string", "enum": ["vertical", "horizontal"] },
                    "align": { "type": "string", "enum": ["start", "center", "end", "stretch"] },
                    "weight": { "$ref": "#/$defs/Weight" }
                },
                "required": ["component", "children"]
            },
            "Card": {
                "type": "object",
                "properties": {
                    "component": { "const": "Card" },
                    "child": { "$ref": "common_types.json#/$defs/Child" },
                    "weight": { "$ref": "#/$defs/Weight" }
                },
                "required": ["component", "child"]
            },
            "Tabs": {
                "type": "object",
                "properties": {
                    "component": { "const": "Tabs" },
                    "tabs": { "type": "array", "minItems": 1 },
                    "weight": { "$ref": "#/$defs/Weight" }
                },
                "required": ["component", "tabs"]
            },
            "Modal": {
                "type": "object",
                "properties": {
                    "component": { "const": "Modal" },
                    "trigger": { "$ref": "common_types.json#/$defs/Child" },
                    "content": { "$ref": "common_types.json#/$defs/Child" },
                    "weight": { "$ref": "#/$defs/Weight" }
                },
                "required": ["component", "trigger", "content"]
            },
            "Divider": {
                "type": "object",
                "properties": {
                    "component": { "const": "Divider" },
                    "axis": { "type": "string", "enum": ["horizontal", "vertical"] },
                    "weight": { "$ref": "#/$defs/Weight" }
                },
                "required": ["component"]
            },
            "Button": {
                "type": "object",
                "allOf": [
                    { "$ref": "common_types.json#/$defs/Checkable" },
                    {
                        "type": "object",
                        "properties": {
                            "component": { "const": "Button" },
                            "child": { "$ref": "common_types.json#/$defs/Child" },
                            "variant": { "type": "string", "enum": ["default", "primary", "borderless"] },
                            "action": { "$ref": "common_types.json#/$defs/Action" },
                            "weight": { "$ref": "#/$defs/Weight" }
                        },
                        "required": ["component", "child", "action"]
                    }
                ]
            },
            "TextField": {
                "type": "object",
                "allOf": [
                    { "$ref": "common_types.json#/$defs/Checkable" },
                    {
                        "type": "object",
                        "properties": {
                            "component": { "const": "TextField" },
                            "label": { "$ref": "common_types.json#/$defs/DynamicString" },
                            "value": { "$ref": "common_types.json#/$defs/DynamicString" },
                            "placeholder": { "$ref": "common_types.json#/$defs/DynamicString" },
                            "variant": { "type": "string", "enum": ["shortText", "longText", "number"] },
                            "weight": { "$ref": "#/$defs/Weight" }
                        },
                        "required": ["component", "label", "value"]
                    }
                ]
            },
            "CheckBox": {
                "type": "object",
                "allOf": [
                    { "$ref": "common_types.json#/$defs/Checkable" },
                    {
                        "type": "object",
                        "properties": {
                            "component": { "const": "CheckBox" },
                            "label": { "$ref": "common_types.json#/$defs/DynamicString" },
                            "value": { "$ref": "common_types.json#/$defs/DynamicBoolean" },
                            "weight": { "$ref": "#/$defs/Weight" }
                        },
                        "required": ["component", "label", "value"]
                    }
                ]
            },
            "ChoicePicker": {
                "type": "object",
                "allOf": [
                    { "$ref": "common_types.json#/$defs/Checkable" },
                    {
                        "type": "object",
                        "properties": {
                            "component": { "const": "ChoicePicker" },
                            "label": { "$ref": "common_types.json#/$defs/DynamicString" },
                            "variant": { "type": "string", "enum": ["multipleSelection", "mutuallyExclusive"] },
                            "options": { "type": "array" },
                            "value": { "$ref": "common_types.json#/$defs/DynamicStringList" },
                            "displayStyle": { "type": "string", "enum": ["checkbox", "chips"] },
                            "filterable": { "type": "boolean" },
                            "weight": { "$ref": "#/$defs/Weight" }
                        },
                        "required": ["component", "options", "value"]
                    }
                ]
            },
            "Slider": {
                "type": "object",
                "allOf": [
                    { "$ref": "common_types.json#/$defs/Checkable" },
                    {
                        "type": "object",
                        "properties": {
                            "component": { "const": "Slider" },
                            "label": { "$ref": "common_types.json#/$defs/DynamicString" },
                            "min": { "type": "number" },
                            "max": { "type": "number" },
                            "value": { "$ref": "common_types.json#/$defs/DynamicNumber" },
                            "steps": { "type": "integer", "minimum": 1 },
                            "weight": { "$ref": "#/$defs/Weight" }
                        },
                        "required": ["component", "value", "max"]
                    }
                ]
            },
            "DateTimeInput": {
                "type": "object",
                "allOf": [
                    { "$ref": "common_types.json#/$defs/Checkable" },
                    {
                        "type": "object",
                        "properties": {
                            "component": { "const": "DateTimeInput" },
                            "value": { "$ref": "common_types.json#/$defs/DynamicString" },
                            "enableDate": { "type": "boolean" },
                            "enableTime": { "type": "boolean" },
                            "min": { "$ref": "common_types.json#/$defs/DynamicString" },
                            "max": { "$ref": "common_types.json#/$defs/DynamicString" },
                            "label": { "$ref": "common_types.json#/$defs/DynamicString" },
                            "weight": { "$ref": "#/$defs/Weight" }
                        },
                        "required": ["component", "value"]
                    }
                ]
            }
        },
        "functions": {
            "required": {
                "type": "object",
                "returnType": "validationResult",
                "properties": { "@call": { "const": "required" }, "args": { "type": "object", "required": ["value"] } },
                "required": ["@call", "args"]
            },
            "length": {
                "type": "object",
                "returnType": "validationResult",
                "properties": { "@call": { "const": "length" }, "args": { "type": "object", "required": ["value"], "anyOf": [{ "required": ["min"] }, { "required": ["max"] }] } },
                "required": ["@call", "args"]
            },
            "openUrl": {
                "type": "object",
                "returnType": "void",
                "allowedCallers": "rendererOnly",
                "requiresUserActivation": true,
                "properties": { "@call": { "const": "openUrl" }, "args": { "type": "object", "required": ["url"] } },
                "required": ["@call", "args"]
            }
        }
    })
}

fn extract_a2ui_blocks(prompt: &str) -> Vec<Value> {
    let mut blocks = Vec::new();
    let mut lines = prompt.lines();
    while let Some(line) = lines.next() {
        if line == A2UI_BLOCK_OPEN {
            let mut body = Vec::new();
            let mut closed = false;
            for inner in lines.by_ref() {
                if inner == A2UI_BLOCK_CLOSE {
                    closed = true;
                    break;
                }
                body.push(inner);
            }
            assert!(closed, "unclosed <a2ui-json> block in prompt:\n{prompt}");
            let raw = body.join("\n");
            let parsed: Value = serde_json::from_str(&raw)
                .unwrap_or_else(|err| panic!("invalid JSON inside <a2ui-json>: {err}\n{raw}"));
            blocks.push(parsed);
        }
    }
    blocks
}

fn catalog_component_names(catalog: &Value) -> BTreeSet<String> {
    catalog["components"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}

fn base_create_req() -> CreateSessionRequest {
    CreateSessionRequest {
        project_folders: Vec::new(),
        cwd: Some("/project".to_owned()),
        workspace_id: Some("ws-1".to_owned()),
        session_id: Some("sess-1".to_owned()),
        agent_preset: None,
        identity_profile: None,
        preset: None,
        execution: Some(json!({
            "cwd": "/project",
            "read_roots": ["/project"],
            "writable_roots": ["/project"],
            "toolchain_roots": [],
            "network": false,
            "allowed_tools": ["read", "write"],
            "mcp": []
        })),
    }
}

fn preset_description() -> SessionPresetDescription {
    serde_json::from_value(json!({
        "format": 1,
        "renderVersion": 1,
        "bases": [{ "id": "general" }],
        "kernelLayers": [{ "kind": "kernel", "id": "coding", "version": "1" }],
        "limits": {
            "maxLayers": KERNEL_MAX_LAYERS,
            "maxIdBytes": 64,
            "maxVersionBytes": 32,
            "maxIdentityBytes": 256,
            "maxDutyBytes": KERNEL_MAX_DUTY_BYTES,
            "maxTextBytes": KERNEL_MAX_TEXT_BYTES,
            "maxTools": 8,
            "maxMcpServers": 4,
            "maxMcpToolsPerServer": 16,
            "maxSkills": 8
        },
        "invalidReasons": [],
        "selectableTools": ["read", "write", "edit", "shell"]
    }))
    .unwrap()
}

#[test]
fn digest_and_layer_version_use_sha2() {
    assert_eq!(
        prompt_digest(""),
        "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        prompt_digest("abc"),
        "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let version = kernel_layer_version("hello");
    assert!(version.starts_with("v1-"));
    assert_eq!(version.len(), 11);
    assert!(version.bytes().all(|b| (0x21..=0x7e).contains(&b)));
}

#[test]
fn interactive_v3_prompt_covers_ticket_lifecycle_and_real_props() {
    let catalog = basic_core_v3_fixture();
    let allowed_comps = catalog_component_names(&catalog);
    let first = build_prompt(&catalog, 16 * 1024, true).unwrap();
    assert_eq!(first, build_prompt(&catalog, 16 * 1024, true).unwrap());
    assert!(first.len() <= 16 * 1024);
    assert!(first.contains(BASIC_CORE_V3_ID));
    assert!(first.contains("TextField: label:DynStr, value:DynStr"));
    assert!(first.contains("length(value,min|max)"));
    assert!(!first.contains("openUrl"));
    assert!(first.contains("org_tekes_cross_axis_align"));

    let blocks = extract_a2ui_blocks(&first);
    assert_eq!(blocks.len(), 4);
    assert!(blocks[0].get("createSurface").is_some());
    assert!(blocks[1].get("updateDataModel").is_some());
    assert!(blocks[2].get("updateComponents").is_some());
    assert!(blocks[3].get("deleteSurface").is_some());

    let create = &blocks[0]["createSurface"];
    assert_eq!(create["catalogId"], BASIC_CORE_V3_ID);
    assert!(create.get("sendDataModel").is_none());
    let comps = create["components"].as_array().unwrap();
    assert!(comps.iter().any(|c| c["id"] == "root"));
    let tf = comps
        .iter()
        .find(|c| c["component"] == "TextField")
        .unwrap();
    assert_eq!(tf["value"], json!({ "@path": "/ticket/summary" }));
    assert!(tf.get("text").is_none());
    let btn = comps.iter().find(|c| c["component"] == "Button").unwrap();
    assert_eq!(btn["child"], "submit_label");
    assert_eq!(btn["action"]["event"]["name"], "submitTicket");

    for block in &blocks {
        assert_eq!(block["version"], "1.0");
        if let Some(arr) = block
            .pointer("/createSurface/components")
            .or_else(|| block.pointer("/updateComponents/components"))
            .and_then(Value::as_array)
        {
            for comp in arr {
                let name = comp["component"].as_str().unwrap();
                assert!(allowed_comps.contains(name), "unauthorized '{name}'");
            }
        }
    }
}

#[test]
fn non_interactive_and_subset_catalogs_exclude_unlisted_controls() {
    let catalog = basic_core_v3_fixture();
    let display = build_prompt(&catalog, 16 * 1024, false).unwrap();
    for forbidden in [
        "Button",
        "TextField",
        "CheckBox",
        "ChoicePicker",
        "Slider",
        "DateTimeInput",
        "submitTicket",
    ] {
        assert!(!display.contains(forbidden), "leaked '{forbidden}'");
    }
    assert_eq!(extract_a2ui_blocks(&display).len(), 4);

    let subset = json!({
        "protocolVersion": "1.0",
        "catalogId": "https://tekes.app/a2ui/test/subset/catalog.json",
        "components": {
            "Column": {
                "type": "object",
                "properties": { "component": { "const": "Column" }, "children": { "$ref": "common_types.json#/$defs/ChildList" } },
                "required": ["component", "children"]
            },
            "Text": {
                "type": "object",
                "properties": { "component": { "const": "Text" }, "text": { "$ref": "common_types.json#/$defs/DynamicString" } },
                "required": ["component", "text"]
            },
            "TextField": {
                "type": "object",
                "allOf": [
                    { "$ref": "common_types.json#/$defs/Checkable" },
                    {
                        "type": "object",
                        "properties": { "component": { "const": "TextField" }, "label": { "$ref": "common_types.json#/$defs/DynamicString" }, "value": { "$ref": "common_types.json#/$defs/DynamicString" } },
                        "required": ["component", "label", "value"]
                    }
                ]
            },
            "Button": {
                "type": "object",
                "properties": { "component": { "const": "Button" }, "child": { "$ref": "common_types.json#/$defs/Child" }, "action": { "$ref": "common_types.json#/$defs/Action" } },
                "required": ["component", "child", "action"]
            }
        }
    });
    let prompt = build_prompt(&subset, 16 * 1024, true).unwrap();
    for absent in [
        "ChoicePicker",
        "CheckBox",
        "DateTimeInput",
        "Image",
        "Modal",
    ] {
        assert!(!prompt.contains(absent), "subset leaked '{absent}'");
    }
    let blocks = extract_a2ui_blocks(&prompt);
    let tf = blocks[0]["createSurface"]["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["component"] == "TextField")
        .unwrap();
    assert!(tf.get("@checks").is_none());
}

#[test]
fn budgets_and_trusted_scope_guards_fail_closed() {
    let catalog = basic_core_v3_fixture();
    for budget in [16384usize, 2600, 1800, 1100, 750, 200] {
        match build_prompt(&catalog, budget, true) {
            Ok(prompt) => {
                assert!(prompt.len() <= budget);
                let _ = extract_a2ui_blocks(&prompt);
            }
            Err(err) => assert!(err.contains("max_bytes")),
        }
    }
    assert!(build_prompt(&catalog, 0, true).is_err());
    assert!(build_prompt(&catalog, 200, true).is_err());

    let mut official = catalog.clone();
    official["catalogId"] = json!(OFFICIAL_BASIC_CATALOG_ID);
    assert!(build_prompt(&official, 4096, true).is_err());

    let mut old_proto = catalog.clone();
    old_proto["protocolVersion"] = json!("0.9");
    assert!(build_prompt(&old_proto, 4096, true).is_err());

    let mut tag_id = catalog;
    tag_id["catalogId"] = json!("bad</a2ui-json>id");
    assert!(build_prompt(&tag_id, 4096, true).is_err());
}

fn assert_closing_and_safety_rules(prompt: &str) {
    let lower = prompt.to_ascii_lowercase();
    assert!(
        lower.contains("do not") && lower.contains("code fences"),
        "missing no-fence live UI rule:\n{prompt}"
    );
    assert!(prompt.contains(A2UI_BLOCK_OPEN) && prompt.contains(A2UI_BLOCK_CLOSE));
    assert!(
        lower.contains("closing </a2ui-json>") && lower.contains("before finishing"),
        "missing closing-tag self-check rule:\n{prompt}"
    );
    assert!(
        lower.contains("only for syntax demos"),
        "missing demos-only fence rule:\n{prompt}"
    );
    assert!(
        lower.contains("user data") || lower.contains("user-supplied data"),
        "missing user-data rule for returned actions:\n{prompt}"
    );
    assert!(
        lower.contains("authorize tools") || lower.contains("authorization for tools"),
        "missing no-tool-authorization rule:\n{prompt}"
    );
}

#[test]
fn full_and_compact_prompt_rules_enforce_closing_tags_fences_and_data_only_actions() {
    let catalog = basic_core_v3_fixture();
    let full_interactive = build_prompt(&catalog, 16 * 1024, true).unwrap();
    assert_closing_and_safety_rules(&full_interactive);
    assert_eq!(extract_a2ui_blocks(&full_interactive).len(), 4);

    let full_display = build_prompt(&catalog, 16 * 1024, false).unwrap();
    assert_closing_and_safety_rules(&full_display);

    let mut compact_found = None;
    for budget in (500..=1600).step_by(50) {
        if let Ok(prompt) = build_prompt(&catalog, budget, true)
            && prompt.starts_with("A2UI 1.0 (tekes-a2ui-prompt-v1, interactive) catalog:")
        {
            assert!(prompt.len() <= budget);
            compact_found = Some(prompt);
            break;
        }
    }
    let compact = compact_found.expect("expected a budget tier that emits compact rules");
    assert_closing_and_safety_rules(&compact);
}

#[test]
fn with_kernel_prompt_preserves_semantics_and_enforces_preset_boundaries() {
    let prompt = "A2UI 1.0 test instructions";
    let desc = preset_description();

    // Auto and unknown/conflicting inputs are refused.
    assert!(with_kernel_prompt(&base_create_req(), prompt).is_err());
    for bad in ["", "auto", "reviewer"] {
        let mut req = base_create_req();
        req.identity_profile = Some(bad.to_owned());
        assert!(with_kernel_prompt(&req, prompt).is_err());
    }
    let mut conflict = base_create_req();
    conflict.identity_profile = Some("coding".to_owned());
    conflict.preset = Some(SessionPreset::default());
    assert!(with_kernel_prompt(&conflict, prompt).is_err());

    let mut coding = base_create_req();
    coding.identity_profile = Some("coding".to_owned());
    assert!(with_kernel_prompt(&coding, "").is_err());
    assert!(with_kernel_prompt(&coding, "a\0b").is_err());
    assert!(with_kernel_prompt(&coding, &"x".repeat(KERNEL_MAX_DUTY_BYTES + 1)).is_err());

    // General stays on general base without forcing coding.
    let mut general = base_create_req();
    general.identity_profile = Some("general".to_owned());
    let general_out = with_kernel_prompt(&general, prompt).unwrap();
    assert!(general_out.identity_profile.is_none());
    assert_eq!(general_out.execution, general.execution);
    let gp = general_out.preset.as_ref().unwrap();
    gp.validate_description(&desc).unwrap();
    assert_eq!(gp.layers.as_deref().unwrap().len(), 1);
    assert!(matches!(
        &gp.layers.as_deref().unwrap()[0],
        SessionPresetLayer::Inline { id, version, duty: Some(d), .. }
        if id == KERNEL_A2UI_LAYER_ID && version == &kernel_layer_version(prompt) && d == prompt
    ));

    // Coding preserves Kernel("coding") ahead of the inline layer.
    let coding_out = with_kernel_prompt(&coding, prompt).unwrap();
    let cp = coding_out.preset.as_ref().unwrap();
    cp.validate_description(&desc).unwrap();
    assert_eq!(
        cp.layers.as_deref().unwrap()[0],
        SessionPresetLayer::Kernel {
            id: "coding".to_owned()
        }
    );

    // Structured preset keeps existing layers, tools, MCP, skills, and defaults.
    let defaults = SessionPresetDefaults {
        provider: "configured".to_owned(),
        model: "flash".to_owned(),
        reasoning_effort: Some("low".to_owned()),
    };
    let mcp = vec![SessionPresetMcpReference {
        server: "docs".to_owned(),
        tools: vec!["search".to_owned()],
    }];
    let mut structured = base_create_req();
    structured.preset = Some(SessionPreset {
        layers: Some(vec![SessionPresetLayer::Inline {
            id: "team-role".to_owned(),
            version: "2".to_owned(),
            identity: Some("Helper".to_owned()),
            duty: Some("Follow repo rules".to_owned()),
            tools: None,
            mcp: None,
            skills: None,
            defaults: None,
        }]),
        tools: Some(vec!["read".to_owned(), "write".to_owned()]),
        mcp: Some(mcp.clone()),
        skills: Some(vec!["rust".to_owned()]),
        defaults: Some(defaults.clone()),
    });
    let structured_out = with_kernel_prompt(&structured, prompt).unwrap();
    let sp = structured_out.preset.as_ref().unwrap();
    sp.validate_description(&desc).unwrap();
    assert_eq!(
        sp.tools.as_deref(),
        Some(&["read".to_owned(), "write".to_owned()][..])
    );
    assert_eq!(sp.mcp.as_deref(), Some(mcp.as_slice()));
    assert_eq!(sp.skills.as_deref(), Some(&["rust".to_owned()][..]));
    assert_eq!(sp.defaults.as_ref(), Some(&defaults));
    assert!(with_kernel_prompt(&structured_out, prompt).is_err());

    // Layer count and combined inline text ceilings are enforced.
    let full_layers: Vec<SessionPresetLayer> = (0..KERNEL_MAX_LAYERS)
        .map(|i| SessionPresetLayer::Inline {
            id: format!("layer-{i}"),
            version: "1".to_owned(),
            identity: None,
            duty: Some("rule".to_owned()),
            tools: None,
            mcp: None,
            skills: None,
            defaults: None,
        })
        .collect();
    let mut full = base_create_req();
    full.preset = Some(SessionPreset {
        layers: Some(full_layers),
        ..SessionPreset::default()
    });
    assert!(with_kernel_prompt(&full, prompt).is_err());

    let mut heavy = base_create_req();
    heavy.preset = Some(SessionPreset {
        layers: Some(vec![
            SessionPresetLayer::Inline {
                id: "one".to_owned(),
                version: "1".to_owned(),
                identity: None,
                duty: Some("a".repeat(KERNEL_MAX_DUTY_BYTES)),
                tools: None,
                mcp: None,
                skills: None,
                defaults: None,
            },
            SessionPresetLayer::Inline {
                id: "two".to_owned(),
                version: "1".to_owned(),
                identity: None,
                duty: Some("b".repeat(KERNEL_MAX_DUTY_BYTES)),
                tools: None,
                mcp: None,
                skills: None,
                defaults: None,
            },
        ]),
        ..SessionPreset::default()
    });
    assert!(with_kernel_prompt(&heavy, prompt).is_err());
}

#[test]
fn contract_preflight_helpers_validate_general_and_coding_bases() {
    let prompt = "A2UI 1.0 contract preflight";
    let version = kernel_layer_version(prompt);

    let mut general = base_create_req();
    general.identity_profile = Some("general".to_owned());
    let g_prepared = prepare_preflight(&general, prompt).unwrap();
    let g_ok: SessionPresetResolution = serde_json::from_value(json!({
        "base": "general",
        "layers": [{ "kind": "inline", "id": KERNEL_A2UI_LAYER_ID, "version": version }],
        "presetText": prompt,
        "digest": "sha256:g"
    }))
    .unwrap();
    verify_resolution(&general, &g_prepared, &g_ok).unwrap();

    let mut g_bad_base = g_ok;
    g_bad_base.base = "coding".to_owned();
    assert!(verify_resolution(&general, &g_prepared, &g_bad_base).is_err());

    let mut coding = base_create_req();
    coding.identity_profile = Some("coding".to_owned());
    let c_prepared = prepare_preflight(&coding, prompt).unwrap();
    for allowed_base in ["general", "coding"] {
        let c_ok: SessionPresetResolution = serde_json::from_value(json!({
            "base": allowed_base,
            "layers": [
                { "kind": "kernel", "id": "coding", "version": "1" },
                { "kind": "inline", "id": KERNEL_A2UI_LAYER_ID, "version": version }
            ],
            "presetText": prompt,
            "digest": "sha256:c"
        }))
        .unwrap();
        verify_resolution(&coding, &c_prepared, &c_ok).unwrap();
    }
    let c_bad_base: SessionPresetResolution = serde_json::from_value(json!({
        "base": "other",
        "layers": [
            { "kind": "kernel", "id": "coding", "version": "1" },
            { "kind": "inline", "id": KERNEL_A2UI_LAYER_ID, "version": version }
        ],
        "presetText": prompt,
        "digest": "sha256:c"
    }))
    .unwrap();
    assert!(verify_resolution(&coding, &c_prepared, &c_bad_base).is_err());
}
