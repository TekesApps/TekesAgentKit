//! Native A2UI v1.0 (`basic-core-v3`) surface mounting, lifecycle management,
//! and action isolation for Transcript replies.
//!
//! Each [`ReplySurfaces`] instance owns one isolated destination session and
//! mounts validated `createSurface` blocks directly into TekesUI's
//! [`DynamicRuntime`] via [`A2uiAdapter`]. Updates and deletes mutate only the
//! matching live surface generation in that session. Media, obscured/sensitive
//! inputs, approved SVG path icons, `openUrl`, and renderer/agent RPC envelopes
//! are rejected fail-closed.

mod widget;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::rc::Rc;

use tekes_ui_a2ui::{
    A2UI_PROTOCOL_VERSION, A2uiConfig, A2uiValidationMode, BASIC_CORE_V3_CATALOG_ID,
    BasicCatalogHostPorts, BasicCoreAssembly, ICON_PATH_CATALOG_ID, MEDIA_CATALOG_ID,
    SECURE_INPUT_CATALOG_ID, assemble_basic_core_v3, decode_envelope_json,
};
use tekes_ui_controls::composition::{ComponentId, Content};
use tekes_ui_dynamic::{ResourceQuota, SessionId, SurfaceGeneration};

use self::widget::{A2uiSurfaceWidget, PassiveA2uiSlot};

const MAX_ENVELOPE_BYTES: usize = 128 * 1024;
const MAX_OUTBOUND_SCAN_BYTES: usize = 1024 * 1024;
const MAX_EXPR_DEPTH: usize = 32;
const MAX_TREE_DEPTH: usize = 24;
const MAX_JSON_SCAN_DEPTH: usize = 64;
const MEASURE_HEIGHT_CEILING: f32 = 262_144.0;

#[derive(Clone, Debug)]
enum EnvelopeCommand {
    Create { surface_id: String },
    UpdateComponents { surface_id: String },
    UpdateDataModel { surface_id: String },
    Delete { surface_id: String },
}

#[derive(Clone, Debug)]
enum BlockOutcome {
    Created {
        surface_id: String,
        generation: SurfaceGeneration,
    },
    Updated {
        surface_id: String,
        generation: SurfaceGeneration,
    },
    Deleted,
}

#[derive(Clone, Debug)]
struct AppliedBlock {
    raw: String,
    outcome: BlockOutcome,
}

#[derive(Clone, Debug)]
struct LiveSurface {
    creator_key: String,
    generation: SurfaceGeneration,
    interactive: bool,
    active_widget_id: u64,
}

#[derive(Clone, Debug)]
struct QueuedAction {
    key: String,
    surface_id: String,
    generation: SurfaceGeneration,
    json: String,
}

#[derive(Debug)]
struct SurfacesInner {
    epoch: u64,
    next_widget_id: u64,
    session_id: SessionId,
    assembly: BasicCoreAssembly,
    blocks: BTreeMap<String, AppliedBlock>,
    live_surfaces: BTreeMap<String, LiveSurface>,
    pending_actions: Vec<QueuedAction>,
}

impl SurfacesInner {
    fn new(epoch: u64) -> Self {
        Self {
            epoch,
            next_widget_id: 1,
            session_id: SessionId(format!("reply-surfaces-{epoch}")),
            assembly: build_v3_assembly(),
            blocks: BTreeMap::new(),
            live_surfaces: BTreeMap::new(),
            pending_actions: Vec::new(),
        }
    }

    fn alloc_widget_id(&mut self) -> u64 {
        let id = self.next_widget_id;
        self.next_widget_id = self.next_widget_id.wrapping_add(1).max(1);
        id
    }

    fn is_live_generation(&self, surface_id: &str, generation: SurfaceGeneration) -> bool {
        self.live_surfaces
            .get(surface_id)
            .is_some_and(|live| live.generation == generation)
            && self
                .assembly
                .runtime
                .surface_instance(&self.session_id, surface_id)
                .is_some_and(|inst| inst.generation == generation)
    }

    fn deactivate_surface(&mut self, surface_id: &str, generation: SurfaceGeneration) {
        if !self.is_live_generation(surface_id, generation) {
            return;
        }
        if let Some(live) = self.live_surfaces.get_mut(surface_id) {
            live.interactive = false;
        }
        self.pending_actions
            .retain(|a| !(a.surface_id == surface_id && a.generation == generation));
        if let Some(host) = self
            .assembly
            .runtime
            .surface_host_mut(&self.session_id, surface_id)
        {
            host.cancel_pointer_capture();
            host.focus(None, false);
            host.set_window_active(false);
        }
    }

    fn purge_actions(&mut self, surface_id: &str, generation: SurfaceGeneration) {
        self.pending_actions
            .retain(|a| !(a.surface_id == surface_id && a.generation == generation));
    }

    fn revoke_owned_surface(&mut self, key: &str, surface_id: &str, generation: SurfaceGeneration) {
        let owned = self
            .live_surfaces
            .get(surface_id)
            .is_some_and(|live| live.creator_key == key && live.generation == generation);
        if !owned {
            return;
        }
        let delete_json = format!(
            r#"{{"version":"{}","deleteSurface":{{"surfaceId":"{}"}}}}"#,
            A2UI_PROTOCOL_VERSION,
            json_escape_string(surface_id)
        );
        let _ = self.assembly.adapter.process_json(
            &mut self.assembly.runtime,
            &self.session_id,
            &delete_json,
        );
        self.live_surfaces.remove(surface_id);
        self.purge_actions(surface_id, generation);
    }

    fn revoke_previous_block(&mut self, key: &str) {
        if let Some(previous) = self.blocks.remove(key)
            && let BlockOutcome::Created {
                surface_id,
                generation,
            } = previous.outcome
        {
            self.revoke_owned_surface(key, &surface_id, generation);
        }
    }

    fn push_outbound_frames(
        &mut self,
        surface_id: &str,
        generation: SurfaceGeneration,
        frames: Vec<String>,
    ) -> bool {
        let Some(live) = self
            .live_surfaces
            .get(surface_id)
            .filter(|live| live.generation == generation && live.interactive)
            .cloned()
        else {
            return false;
        };
        let mut emitted = false;
        for frame in frames {
            if is_outbound_action_frame(&frame) {
                self.pending_actions.push(QueuedAction {
                    key: live.creator_key.clone(),
                    surface_id: surface_id.to_owned(),
                    generation,
                    json: frame,
                });
                emitted = true;
            }
        }
        emitted
    }
}

/// Manages native A2UI 1.0 (`basic-core-v3`) surfaces for a single destination session.
#[derive(Debug)]
pub struct ReplySurfaces {
    inner: Rc<RefCell<SurfacesInner>>,
}

impl Default for ReplySurfaces {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplySurfaces {
    /// Create an empty surface manager bound to a fresh isolated session.
    pub fn new() -> Self {
        Self {
            inner: Rc::new(RefCell::new(SurfacesInner::new(1))),
        }
    }

    /// Tear down all live surfaces, clear queued actions, and fence all previously
    /// mounted widgets by advancing to a new isolated session epoch.
    pub fn reset(&mut self) {
        let mut inner = self.inner.borrow_mut();
        let next_epoch = inner.epoch.wrapping_add(1).max(1);
        *inner = SurfacesInner::new(next_epoch);
    }

    /// Validate, apply (when new or changed), and mount a single A2UI 1.0 envelope.
    ///
    /// - `key` is the stable creator message + block identity.
    /// - Repeated calls with the same `(key, raw)` reuse the live surface and preserve
    ///   all local drafts, selection, and focus-related editor state.
    /// - `updateComponents`, `updateDataModel`, and `deleteSurface` mutate only the
    ///   matching live surface and return a zero-size passive slot so the original
    ///   `createSurface` block remains anchored in place.
    /// - When `interactive` is `false`, controls remain visible as read-only history
    ///   and never emit outbound actions; downgrading an active surface immediately
    ///   purges its pending actions and clears focus/capture.
    pub fn render(
        &mut self,
        key: &str,
        raw: &str,
        id: ComponentId,
        interactive: bool,
    ) -> Result<Content, String> {
        if key.trim().is_empty() {
            return Err("A2UI block key must not be empty".to_owned());
        }

        let mut inner = self.inner.borrow_mut();
        let epoch = inner.epoch;

        // Fast path: identical (key, raw) preserves live drafts and never replays updates.
        if let Some(existing) = inner.blocks.get(key).cloned()
            && existing.raw == raw
        {
            match existing.outcome {
                BlockOutcome::Created {
                    surface_id,
                    generation,
                } => {
                    if inner.is_live_generation(&surface_id, generation)
                        && inner
                            .live_surfaces
                            .get(&surface_id)
                            .is_some_and(|live| live.creator_key == key)
                    {
                        if let Some(live) = inner.live_surfaces.get_mut(&surface_id) {
                            live.interactive = interactive;
                        }
                        if !interactive {
                            inner.deactivate_surface(&surface_id, generation);
                        } else {
                            let session_id = inner.session_id.clone();
                            if let Some(host) = inner
                                .assembly
                                .runtime
                                .surface_host_mut(&session_id, &surface_id)
                            {
                                host.set_focus_wrap(false);
                                host.set_window_active(true);
                            }
                        }
                        let widget_id = inner.alloc_widget_id();
                        if let Some(live) = inner.live_surfaces.get_mut(&surface_id) {
                            live.active_widget_id = widget_id;
                        }
                        drop(inner);
                        let widget = A2uiSurfaceWidget::new(
                            Rc::clone(&self.inner),
                            epoch,
                            widget_id,
                            key.to_owned(),
                            surface_id,
                            generation,
                        );
                        return Ok(Content::new(id, widget));
                    }
                    return Ok(Content::new(id, PassiveA2uiSlot));
                }
                BlockOutcome::Updated {
                    surface_id,
                    generation,
                } => {
                    if !interactive {
                        inner.deactivate_surface(&surface_id, generation);
                    }
                    return Ok(Content::new(id, PassiveA2uiSlot));
                }
                BlockOutcome::Deleted => {
                    return Ok(Content::new(id, PassiveA2uiSlot));
                }
            }
        }

        // Validate syntax, duplicate keys, resource limits, and disabled capabilities
        // before modifying or revoking live state (except revoking the same rewritten key).
        let command = match inspect_and_validate_envelope(raw) {
            Ok(cmd) => cmd,
            Err(err) => {
                inner.revoke_previous_block(key);
                return Err(err);
            }
        };

        // Same key rewritten with a different valid payload revokes its prior projection.
        inner.revoke_previous_block(key);

        match command {
            EnvelopeCommand::Create { surface_id } => {
                if inner.live_surfaces.contains_key(&surface_id) {
                    return Err(format!(
                        "/createSurface/surfaceId: surface '{surface_id}' is already active"
                    ));
                }
                let session_id = inner.session_id.clone();
                let frames = {
                    let inner_ref = &mut *inner;
                    inner_ref.assembly.adapter.process_json(
                        &mut inner_ref.assembly.runtime,
                        &session_id,
                        raw,
                    )
                };
                if !frames.is_empty() {
                    return Err(format_adapter_error(&frames));
                }
                let Some(generation) = inner
                    .assembly
                    .runtime
                    .surface_instance(&session_id, &surface_id)
                    .map(|inst| inst.generation)
                else {
                    return Err(format!(
                        "/createSurface/surfaceId: surface '{surface_id}' failed to mount"
                    ));
                };
                if let Some(host) = inner
                    .assembly
                    .runtime
                    .surface_host_mut(&session_id, &surface_id)
                {
                    host.set_focus_wrap(false);
                    host.set_window_active(interactive);
                }
                let widget_id = inner.alloc_widget_id();
                inner.live_surfaces.insert(
                    surface_id.clone(),
                    LiveSurface {
                        creator_key: key.to_owned(),
                        generation,
                        interactive,
                        active_widget_id: widget_id,
                    },
                );
                inner.blocks.insert(
                    key.to_owned(),
                    AppliedBlock {
                        raw: raw.to_owned(),
                        outcome: BlockOutcome::Created {
                            surface_id: surface_id.clone(),
                            generation,
                        },
                    },
                );
                drop(inner);
                let widget = A2uiSurfaceWidget::new(
                    Rc::clone(&self.inner),
                    epoch,
                    widget_id,
                    key.to_owned(),
                    surface_id,
                    generation,
                );
                Ok(Content::new(id, widget))
            }
            EnvelopeCommand::UpdateComponents { surface_id }
            | EnvelopeCommand::UpdateDataModel { surface_id } => {
                let Some(generation) = inner
                    .live_surfaces
                    .get(&surface_id)
                    .map(|live| live.generation)
                    .filter(|&generation| inner.is_live_generation(&surface_id, generation))
                else {
                    return Err(format!(
                        "/surfaceId: unknown or inactive surface '{surface_id}'"
                    ));
                };
                let session_id = inner.session_id.clone();
                let frames = {
                    let inner_ref = &mut *inner;
                    inner_ref.assembly.adapter.process_json(
                        &mut inner_ref.assembly.runtime,
                        &session_id,
                        raw,
                    )
                };
                if !frames.is_empty() {
                    return Err(format_adapter_error(&frames));
                }
                if !interactive {
                    inner.deactivate_surface(&surface_id, generation);
                }
                inner.blocks.insert(
                    key.to_owned(),
                    AppliedBlock {
                        raw: raw.to_owned(),
                        outcome: BlockOutcome::Updated {
                            surface_id,
                            generation,
                        },
                    },
                );
                Ok(Content::new(id, PassiveA2uiSlot))
            }
            EnvelopeCommand::Delete { surface_id } => {
                let Some(generation) = inner
                    .live_surfaces
                    .get(&surface_id)
                    .map(|live| live.generation)
                    .filter(|&generation| inner.is_live_generation(&surface_id, generation))
                else {
                    return Err(format!(
                        "/deleteSurface/surfaceId: unknown or inactive surface '{surface_id}'"
                    ));
                };
                let session_id = inner.session_id.clone();
                let frames = {
                    let inner_ref = &mut *inner;
                    inner_ref.assembly.adapter.process_json(
                        &mut inner_ref.assembly.runtime,
                        &session_id,
                        raw,
                    )
                };
                if !frames.is_empty() {
                    return Err(format_adapter_error(&frames));
                }
                inner.live_surfaces.remove(&surface_id);
                inner.purge_actions(&surface_id, generation);
                inner.blocks.insert(
                    key.to_owned(),
                    AppliedBlock {
                        raw: raw.to_owned(),
                        outcome: BlockOutcome::Deleted,
                    },
                );
                Ok(Content::new(id, PassiveA2uiSlot))
            }
        }
    }

    /// Drain validated outbound `action` frames as `(creator_key, action_json)`.
    ///
    /// Actions whose surface has been deleted, replaced, reset, or downgraded to
    /// non-interactive are dropped before returning.
    pub fn drain_actions(&mut self) -> Vec<(String, String)> {
        let mut inner = self.inner.borrow_mut();
        let queued = std::mem::take(&mut inner.pending_actions);
        let mut out = Vec::new();
        for item in queued {
            let valid = inner
                .live_surfaces
                .get(&item.surface_id)
                .is_some_and(|live| {
                    live.interactive
                        && live.generation == item.generation
                        && live.creator_key == item.key
                })
                && inner.is_live_generation(&item.surface_id, item.generation);
            if valid {
                out.push((item.key, item.json));
            }
        }
        out
    }
}

fn build_v3_assembly() -> BasicCoreAssembly {
    let config = A2uiConfig {
        validation_mode: A2uiValidationMode::Strict,
        max_envelope_bytes: MAX_ENVELOPE_BYTES,
        max_expr_depth: MAX_EXPR_DEPTH,
        max_tree_depth: MAX_TREE_DEPTH,
        allow_svg_path: false,
        locale: "en-US".to_owned(),
        timestamp_override: None,
    };
    let quota = ResourceQuota {
        max_surfaces_per_session: 16,
        max_nodes_per_surface: 256,
        max_tree_depth: MAX_TREE_DEPTH,
        max_expr_depth: MAX_EXPR_DEPTH,
        max_data_bytes: 256 * 1024,
        max_data_depth: 16,
        max_template_items: 100,
        max_in_flight_rpcs_per_surface: 0,
    };
    assemble_basic_core_v3(config, quota, BasicCatalogHostPorts::default())
        .expect("built-in basic-core-v3 assembly")
}

// Keep `serde_json` unnamed outside dev-dependencies by scanning via inferred Value methods.
macro_rules! scan_component_slice {
    ($components:expr, $base_pointer:expr) => {{
        for (idx, comp) in $components.iter().enumerate() {
            let comp_path = format!("{}/{idx}", $base_pointer);
            let Some(obj) = comp.as_object() else {
                continue;
            };
            if let Some(cat_val) = obj.get("@catalogId") {
                let cat_id = cat_val.as_str().ok_or_else(|| {
                    format!("{comp_path}/@catalogId: '@catalogId' must be a string")
                })?;
                validate_allowed_catalog(cat_id, &format!("{comp_path}/@catalogId"))?;
            }
            if let Some(comp_type) = obj.get("component").and_then(|v| v.as_str()) {
                match comp_type {
                    "Image" | "Video" | "AudioPlayer" => {
                        return Err(format!(
                            "{comp_path}/component: media component '{comp_type}' is disabled in transcript surfaces"
                        ));
                    }
                    "TextField" => {
                        if obj.get("variant").and_then(|v| v.as_str()) == Some("obscured") {
                            return Err(format!(
                                "{comp_path}/variant: sensitive obscured TextField is disabled in transcript surfaces"
                            ));
                        }
                    }
                    "Icon" => {
                        if obj
                            .get("name")
                            .and_then(|v| v.as_object())
                            .is_some_and(|name_obj| name_obj.contains_key("svgPath"))
                        {
                            return Err(format!(
                                "{comp_path}/name/svgPath: custom SVG icon paths are disabled in transcript surfaces"
                            ));
                        }
                    }
                    _ => {}
                }
            }
            let mut stack = vec![(comp, comp_path, 0usize)];
            while let Some((node, path, depth)) = stack.pop() {
                if depth > MAX_JSON_SCAN_DEPTH {
                    return Err(format!(
                        "{path}: component nesting depth exceeds limit {MAX_JSON_SCAN_DEPTH}"
                    ));
                }
                if let Some(map) = node.as_object() {
                    if map.get("@call").and_then(|v| v.as_str()) == Some("openUrl") {
                        return Err(format!(
                            "{path}/@call: unauthorized URL function 'openUrl' is disabled in transcript surfaces"
                        ));
                    }
                    if let Some(cat_id) = map.get("catalogId").and_then(|v| v.as_str()) {
                        validate_allowed_catalog(cat_id, &format!("{path}/catalogId"))?;
                    }
                    for (k, v) in map {
                        stack.push((v, format!("{path}/{k}"), depth + 1));
                    }
                } else if let Some(arr) = node.as_array() {
                    for (i, v) in arr.iter().enumerate() {
                        stack.push((v, format!("{path}/{i}"), depth + 1));
                    }
                }
            }
        }
        Ok::<(), String>(())
    }};
}

fn inspect_and_validate_envelope(raw: &str) -> Result<EnvelopeCommand, String> {
    let value = decode_envelope_json(raw, MAX_ENVELOPE_BYTES).map_err(|err| format!("/: {err}"))?;
    let root = value
        .as_object()
        .ok_or_else(|| "/: A2UI v1.0 message envelope must be a JSON object".to_owned())?;

    for legacy in [
        "server_to_client",
        "beginRendering",
        "surfaceUpdate",
        "dataModelUpdate",
    ] {
        if root.contains_key(legacy) {
            return Err(format!(
                "/{legacy}: deprecated pre-v1.0 envelope key '{legacy}' is not supported"
            ));
        }
    }

    let version = root
        .get("version")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "/version: missing required field 'version': '1.0'".to_owned())?;
    if version != A2UI_PROTOCOL_VERSION {
        return Err(format!(
            "/version: unsupported A2UI protocol version '{version}'; expected '1.0'"
        ));
    }

    if root.contains_key("callRendererFunction") {
        return Err(
            "/callRendererFunction: renderer function calls are disabled in transcript surfaces"
                .to_owned(),
        );
    }
    if root.contains_key("agentFunctionResponse") {
        return Err(
            "/agentFunctionResponse: agent function responses are disabled in transcript surfaces"
                .to_owned(),
        );
    }

    const ALLOWED_VARIANTS: [&str; 4] = [
        "createSurface",
        "updateComponents",
        "updateDataModel",
        "deleteSurface",
    ];
    let present: Vec<&str> = ALLOWED_VARIANTS
        .iter()
        .copied()
        .filter(|key| root.contains_key(*key))
        .collect();
    if present.len() != 1 {
        return Err(format!(
            "/: envelope must contain exactly one supported v1.0 message key, found {}",
            present.len()
        ));
    }
    let variant = present[0];
    for key in root.keys() {
        if key != "version" && key != variant {
            return Err(format!(
                "/{key}: unexpected field '{key}' in A2UI v1.0 envelope"
            ));
        }
    }

    let body = root
        .get(variant)
        .and_then(|v| v.as_object())
        .ok_or_else(|| format!("/{variant}: '{variant}' must be a JSON object"))?;
    let surface_id = body
        .get("surfaceId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("/{variant}/surfaceId: requires non-empty string 'surfaceId'"))?
        .to_owned();

    match variant {
        "createSurface" => {
            if let Some(catalog_val) = body.get("catalogId") {
                let catalog_id = catalog_val.as_str().ok_or_else(|| {
                    "/createSurface/catalogId: 'catalogId' must be a string".to_owned()
                })?;
                validate_allowed_catalog(catalog_id, "/createSurface/catalogId")?;
            }
            if let Some(components_val) = body.get("components") {
                let components = components_val.as_array().ok_or_else(|| {
                    "/createSurface/components: 'components' must be a non-empty array".to_owned()
                })?;
                scan_component_slice!(components, "/createSurface/components")?;
            }
            Ok(EnvelopeCommand::Create { surface_id })
        }
        "updateComponents" => {
            if let Some(components_val) = body.get("components") {
                let components = components_val.as_array().ok_or_else(|| {
                    "/updateComponents/components: 'components' must be a non-empty array"
                        .to_owned()
                })?;
                scan_component_slice!(components, "/updateComponents/components")?;
            }
            Ok(EnvelopeCommand::UpdateComponents { surface_id })
        }
        "updateDataModel" => Ok(EnvelopeCommand::UpdateDataModel { surface_id }),
        "deleteSurface" => Ok(EnvelopeCommand::Delete { surface_id }),
        _ => unreachable!(),
    }
}

fn validate_allowed_catalog(catalog_id: &str, path: &str) -> Result<(), String> {
    if catalog_id == BASIC_CORE_V3_CATALOG_ID {
        return Ok(());
    }
    let reason = if catalog_id == MEDIA_CATALOG_ID {
        "media catalog is disabled in transcript surfaces"
    } else if catalog_id == SECURE_INPUT_CATALOG_ID {
        "secure input catalog is disabled in transcript surfaces"
    } else if catalog_id == ICON_PATH_CATALOG_ID {
        "approved SVG icon path catalog is disabled in transcript surfaces"
    } else {
        "only basic-core-v3 catalog is enabled in transcript surfaces"
    };
    Err(format!(
        "{path}: catalog '{catalog_id}' rejected ({reason})"
    ))
}

fn is_outbound_action_frame(frame: &str) -> bool {
    let Ok(value) = decode_envelope_json(frame, MAX_OUTBOUND_SCAN_BYTES) else {
        return false;
    };
    value.as_object().is_some_and(|root| {
        root.get("version").and_then(|v| v.as_str()) == Some(A2UI_PROTOCOL_VERSION)
            && root.get("action").is_some_and(|action| action.is_object())
    })
}

fn format_adapter_error(frames: &[String]) -> String {
    let mut parts = Vec::with_capacity(frames.len());
    for frame in frames {
        if let Ok(value) = decode_envelope_json(frame, MAX_OUTBOUND_SCAN_BYTES)
            && let Some(err) = value
                .as_object()
                .and_then(|r| r.get("error"))
                .and_then(|e| e.as_object())
        {
            let code = err.get("code").and_then(|v| v.as_str()).unwrap_or("ERROR");
            let message = err
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("A2UI validation failed");
            if let Some(path) = err.get("path").and_then(|v| v.as_str()) {
                parts.push(format!("{code} at {path}: {message}"));
            } else {
                parts.push(format!("{code}: {message}"));
            }
        } else {
            parts.push(frame.clone());
        }
    }
    if parts.is_empty() {
        "A2UI validation failed".to_owned()
    } else {
        parts.join("; ")
    }
}

fn json_escape_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}
