//! TekesUI `Component` wrappers mounting a live A2UI `ContentHost` inside an outer host.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::rc::Rc;
use std::sync::Arc;

use tekes_ui_controls::composition::{
    AccessibilityAction, Component, ComponentId, ContentEvent, ContentKeyEvent, ContentResponse,
    ContentRole, ContentSemantics, ContentTextInput, ContentTextLayout, ContentTheme,
    CurveGeometryContext, CurveSubtreeCapability, Lifecycle, PointerEvent, PointerPhase,
    SemanticPart,
};
use tekes_ui_controls::{ButtonTextRenderer, ControlKey, TextEditCommand};
use tekes_ui_dynamic::{NodeKey, SurfaceGeneration};
use tekes_ui_scene::{ClipShape, Rect, Scene, Size};
use tekes_ui_tokens::{Palette, Theme};

use super::{MEASURE_HEIGHT_CEILING, SurfacesInner};
use tekes_ui_controls::layout::MeasuredChild;

/// Zero-size inert placeholder returned for `update*`, `deleteSurface`, or superseded blocks.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PassiveA2uiSlot;

impl Component for PassiveA2uiSlot {
    fn curve_subtree_capability(&self) -> CurveSubtreeCapability {
        CurveSubtreeCapability::Local
    }

    fn rectangular_input_geometry(&self) -> bool {
        true
    }

    fn has_stable_hooks(&self) -> bool {
        true
    }

    fn supports_prepared_lifecycle(&self) -> bool {
        true
    }

    fn ignores_pointer_actions(&self) -> bool {
        true
    }

    fn semantic_hidden(&self) -> bool {
        true
    }

    fn interactive(&self) -> bool {
        false
    }

    fn focusable(&self) -> bool {
        false
    }

    fn measure(&mut self, _text: &mut dyn ButtonTextRenderer, _available: Size) -> MeasuredChild {
        MeasuredChild::new(Size::new(0.0, 0.0))
    }

    fn semantics(&self) -> ContentSemantics {
        ContentSemantics::new(ContentRole::Group, "")
    }
}

#[derive(Clone, Debug)]
struct FlattenedSemanticPart {
    part: SemanticPart,
    inner_id: ComponentId,
    inner_part: Option<usize>,
    parent_index: Option<usize>,
}

/// Embedded leaf component projecting one live A2UI `ContentHost` into an outer `ContentHost`.
#[derive(Debug)]
pub(super) struct A2uiSurfaceWidget {
    inner: Rc<RefCell<SurfacesInner>>,
    epoch: u64,
    widget_id: u64,
    key: String,
    surface_id: String,
    generation: SurfaceGeneration,
    frame: Rect,
    clip: Rect,
    focused: bool,
    window_active: bool,
    last_bubbled: Option<bool>,
    last_preserves_focus: bool,
    last_ax_focus_requested: bool,
    last_palette: Option<Palette>,
}

impl A2uiSurfaceWidget {
    pub(super) fn new(
        inner: Rc<RefCell<SurfacesInner>>,
        epoch: u64,
        widget_id: u64,
        key: String,
        surface_id: String,
        generation: SurfaceGeneration,
    ) -> Self {
        Self {
            inner,
            epoch,
            widget_id,
            key,
            surface_id,
            generation,
            frame: Rect::default(),
            clip: Rect::default(),
            focused: false,
            window_active: true,
            last_bubbled: None,
            last_preserves_focus: false,
            last_ax_focus_requested: false,
            last_palette: None,
        }
    }

    fn is_live_in(&self, inner: &SurfacesInner) -> bool {
        inner.epoch == self.epoch
            && inner
                .live_surfaces
                .get(&self.surface_id)
                .is_some_and(|live| {
                    live.generation == self.generation && live.creator_key == self.key
                })
            && inner
                .assembly
                .runtime
                .surface_instance(&inner.session_id, &self.surface_id)
                .is_some_and(|inst| inst.generation == self.generation)
    }

    fn is_interactive_in(&self, inner: &SurfacesInner) -> bool {
        self.is_live_in(inner)
            && inner
                .live_surfaces
                .get(&self.surface_id)
                .is_some_and(|live| live.interactive)
    }

    fn owns_active_widget(&self, inner: &SurfacesInner) -> bool {
        inner
            .live_surfaces
            .get(&self.surface_id)
            .is_some_and(|live| {
                live.generation == self.generation && live.active_widget_id == self.widget_id
            })
    }

    fn flatten_semantics(&self, inner: &SurfacesInner) -> Vec<FlattenedSemanticPart> {
        if !self.is_live_in(inner) {
            return Vec::new();
        }
        let interactive = self.is_interactive_in(inner);
        let Some(host) = inner
            .assembly
            .runtime
            .surface_host(&inner.session_id, &self.surface_id)
        else {
            return Vec::new();
        };
        let nodes = host.semantics();
        let mut node_indices: BTreeMap<ComponentId, usize> = BTreeMap::new();
        let mut out: Vec<FlattenedSemanticPart> = Vec::new();

        for node in &nodes {
            let node_idx = out.len();
            node_indices.insert(node.id, node_idx);
            let parent_index = node.parent.and_then(|pid| node_indices.get(&pid).copied());
            let mut sem = node.semantics.clone();
            if !interactive {
                sem.disabled = true;
            }
            out.push(FlattenedSemanticPart {
                part: SemanticPart {
                    index: node_idx,
                    frame: node.frame,
                    focused: interactive && self.focused && node.focused,
                    semantics: sem,
                },
                inner_id: node.id,
                inner_part: None,
                parent_index,
            });

            if !node.parts.is_empty() {
                let mut part_indices: BTreeMap<usize, usize> = BTreeMap::new();
                for sub in &node.parts {
                    let flat_idx = out.len();
                    part_indices.insert(sub.index, flat_idx);
                    let mut sem = sub.semantics.clone();
                    if !interactive {
                        sem.disabled = true;
                    }
                    out.push(FlattenedSemanticPart {
                        part: SemanticPart {
                            index: flat_idx,
                            frame: sub.frame,
                            focused: interactive && self.focused && sub.focused,
                            semantics: sem,
                        },
                        inner_id: node.id,
                        inner_part: Some(sub.index),
                        parent_index: Some(node_idx),
                    });
                }
                for sub in &node.parts {
                    if let Some(raw_parent) = host.semantic_part_parent(node.id, sub.index)
                        && let Some(&parent_flat) = part_indices.get(&raw_parent)
                        && let Some(&flat_idx) = part_indices.get(&sub.index)
                    {
                        out[flat_idx].parent_index = Some(parent_flat);
                    }
                }
            }
        }
        out
    }

    fn dispatch_inner_event(&mut self, event: &ContentEvent) -> ContentResponse {
        let mut inner = self.inner.borrow_mut();
        if !self.is_live_in(&inner) {
            self.last_bubbled = Some(true);
            self.last_preserves_focus = false;
            self.last_ax_focus_requested = false;
            return ContentResponse::default();
        }
        let session_id = inner.session_id.clone();

        if matches!(event, ContentEvent::Cancel) {
            if !self.owns_active_widget(&inner) {
                return ContentResponse::default();
            }
            let was_composing = inner
                .assembly
                .runtime
                .capture_composing_snapshot(&session_id, &self.surface_id);
            let response = {
                let Some(host) = inner
                    .assembly
                    .runtime
                    .surface_host_mut(&session_id, &self.surface_id)
                else {
                    return ContentResponse::default();
                };
                host.event(event)
            };
            let inner_ref = &mut *inner;
            let _ = inner_ref.assembly.adapter.sync_borrowed_host_json(
                &mut inner_ref.assembly.runtime,
                &session_id,
                &self.surface_id,
                &was_composing,
                true,
                Vec::new(),
            );
            self.last_bubbled = Some(false);
            self.last_preserves_focus = false;
            self.last_ax_focus_requested = false;
            return ContentResponse {
                activated: false,
                ..response
            };
        }

        if !self.is_interactive_in(&inner) {
            self.last_bubbled = Some(true);
            self.last_preserves_focus = false;
            self.last_ax_focus_requested = false;
            return ContentResponse::default();
        }

        let is_cancel_comp = is_cancel_composition_event(event);
        let is_primary_down = is_primary_pointer_down(event);
        let is_enter = is_enter_event(event);

        let was_composing = inner
            .assembly
            .runtime
            .capture_composing_snapshot(&session_id, &self.surface_id);
        let (mut response, had_focus_before, inner_bubbled, pointer_focus_req, inner_dirty) = {
            let Some(host) = inner
                .assembly
                .runtime
                .surface_host_mut(&session_id, &self.surface_id)
            else {
                return ContentResponse::default();
            };
            host.set_focus_wrap(false);
            host.set_window_active(self.window_active);
            let had_focus_before = host.focused().is_some();
            let response = host.event(event);
            (
                response,
                had_focus_before,
                host.event_bubbled(),
                host.pointer_focus_requested(),
                host.has_visual_changes(),
            )
        };

        let frames = {
            let inner_ref = &mut *inner;
            inner_ref.assembly.adapter.sync_borrowed_host_json(
                &mut inner_ref.assembly.runtime,
                &session_id,
                &self.surface_id,
                &was_composing,
                is_cancel_comp,
                Vec::new(),
            )
        };
        let emitted = inner.push_outbound_frames(&self.surface_id, self.generation, frames);

        response.activated = false;
        response.changed |= emitted || inner_dirty;
        self.last_ax_focus_requested = false;
        if is_primary_down {
            self.last_preserves_focus = !pointer_focus_req;
        } else {
            self.last_preserves_focus = false;
        }

        // Prevent Enter inside a focused A2UI surface from leaking to Composer.
        if is_enter && (self.focused || had_focus_before) {
            response.consumed = true;
            self.last_bubbled = Some(false);
        } else {
            self.last_bubbled = Some(inner_bubbled);
        }
        response
    }
}

impl Component for A2uiSurfaceWidget {
    fn curve_subtree_capability(&self) -> CurveSubtreeCapability {
        CurveSubtreeCapability::Local
    }

    fn rectangular_input_geometry(&self) -> bool {
        true
    }

    fn has_stable_hooks(&self) -> bool {
        true
    }

    fn supports_prepared_lifecycle(&self) -> bool {
        true
    }

    fn set_curve_geometry_context(&mut self, context: Option<CurveGeometryContext>) {
        let mut inner = self.inner.borrow_mut();
        if !self.is_live_in(&inner) {
            return;
        }
        let session_id = inner.session_id.clone();
        if let Some(host) = inner
            .assembly
            .runtime
            .surface_host_mut(&session_id, &self.surface_id)
        {
            match context {
                Some(ctx)
                    if ctx.generation() > 0
                        && !ctx.shapes().is_empty()
                        && ctx.shapes().len() <= 256 =>
                {
                    let shapes: Arc<[ClipShape]> = Arc::from(ctx.shapes());
                    let _ = host.set_external_curve_chain(Some(ctx.generation()), shapes);
                }
                _ => {
                    let _ = host.set_external_curve_chain(None, Arc::from([]));
                }
            }
        }
    }

    fn measure(&mut self, text: &mut dyn ButtonTextRenderer, available: Size) -> MeasuredChild {
        let mut inner = self.inner.borrow_mut();
        if !self.is_live_in(&inner) {
            return MeasuredChild::new(Size::new(0.0, 0.0));
        }
        let session_id = inner.session_id.clone();
        let Some(root_id) = inner.assembly.runtime.node_component_id(
            &session_id,
            &self.surface_id,
            &NodeKey::from("root"),
        ) else {
            return MeasuredChild::new(Size::new(0.0, 0.0));
        };
        let constraint = Size::new(
            available.width,
            if available.height.is_finite() {
                available.height.min(MEASURE_HEIGHT_CEILING)
            } else {
                MEASURE_HEIGHT_CEILING
            },
        );
        let measured = inner
            .assembly
            .runtime
            .surface_host_mut(&session_id, &self.surface_id)
            .and_then(|host| host.get_mut(root_id))
            .map(|root| root.measure(text, constraint))
            .unwrap_or_else(|| MeasuredChild::new(Size::new(0.0, 0.0)));
        let width = if available.width.is_finite() {
            available.width.max(0.0)
        } else {
            measured.size.width
        };
        MeasuredChild::new(Size::new(width, measured.size.height))
    }

    fn arrange(&mut self, text: &mut dyn ButtonTextRenderer, frame: Rect, clip: Rect) {
        self.frame = frame;
        self.clip = clip;
        let mut inner = self.inner.borrow_mut();
        if !self.is_live_in(&inner) {
            return;
        }
        let interactive = self.is_interactive_in(&inner);
        let session_id = inner.session_id.clone();
        let palette = self
            .last_palette
            .unwrap_or_else(|| Palette::from(Theme::LIGHT));
        if let Some(host) = inner
            .assembly
            .runtime
            .surface_host_mut(&session_id, &self.surface_id)
        {
            host.set_focus_wrap(false);
            host.set_window_active(interactive && self.window_active);
            host.set_layout_direction(text.layout_direction());
            host.set_reduce_transparency(text.reduce_transparency());
            let _ = host.render(&mut Scene::new(), text, frame, clip, palette);
        }
    }

    fn paint(
        &mut self,
        scene: &mut Scene,
        text: &mut dyn ButtonTextRenderer,
        frame: Rect,
        clip: Rect,
        theme: ContentTheme,
    ) {
        self.frame = frame;
        self.clip = clip;
        let mut inner = self.inner.borrow_mut();
        if !self.is_live_in(&inner) {
            return;
        }
        let interactive = self.is_interactive_in(&inner);
        let session_id = inner.session_id.clone();
        let palette = theme.palette();
        let mut request_frame = false;
        if let Some(host) = inner
            .assembly
            .runtime
            .surface_host_mut(&session_id, &self.surface_id)
        {
            host.set_focus_wrap(false);
            host.set_window_active(interactive && self.window_active);
            host.set_layout_direction(theme.layout_direction());
            host.set_reduce_transparency(theme.reduce_transparency());
            let _ = host.set_inherited_surface(theme.surface());
            let can_repaint = self.last_palette == Some(palette)
                && host.can_repaint_current()
                && host.last_layout_allocation() == Some((frame, clip));
            if can_repaint {
                if host
                    .repaint_current(scene, text, frame, clip, palette)
                    .is_err()
                {
                    let _ = host.render(scene, text, frame, clip, palette);
                }
            } else {
                let _ = host.render(scene, text, frame, clip, palette);
            }
            request_frame = host.animation_frame_requested();
        }
        self.last_palette = Some(palette);
        if request_frame && text.animation_frames_allowed() {
            text.request_animation_frame();
        }
    }

    fn interactive(&self) -> bool {
        let inner = self.inner.borrow();
        self.is_interactive_in(&inner)
    }

    fn focusable(&self) -> bool {
        let inner = self.inner.borrow();
        if !self.is_interactive_in(&inner) {
            return false;
        }
        inner
            .assembly
            .runtime
            .surface_host(&inner.session_id, &self.surface_id)
            .is_some_and(|host| !host.focus_targets().is_empty())
    }

    fn set_focus(&mut self, focused: bool, visible: bool) {
        self.focused = focused;
        let mut inner = self.inner.borrow_mut();
        if !self.is_live_in(&inner) {
            return;
        }
        let interactive = self.is_interactive_in(&inner);
        let owns_widget = self.owns_active_widget(&inner);
        let session_id = inner.session_id.clone();
        if let Some(host) = inner
            .assembly
            .runtime
            .surface_host_mut(&session_id, &self.surface_id)
        {
            host.set_focus_wrap(false);
            if focused && interactive {
                if host.focused().is_none()
                    && let Some((first_id, _)) = host.focus_targets().into_iter().next()
                {
                    host.focus(Some(first_id), visible);
                }
            } else if !focused && owns_widget {
                host.focus(None, false);
            }
        }
    }

    fn set_focus_from_traversal(&mut self, reverse: bool) {
        self.focused = true;
        let mut inner = self.inner.borrow_mut();
        if !self.is_interactive_in(&inner) {
            return;
        }
        let session_id = inner.session_id.clone();
        if let Some(host) = inner
            .assembly
            .runtime
            .surface_host_mut(&session_id, &self.surface_id)
        {
            host.set_focus_wrap(false);
            let _ = host.enter_focus(reverse);
        }
    }

    fn lifecycle(&mut self, event: Lifecycle) {
        match event {
            Lifecycle::Mounted => {
                let mut inner = self.inner.borrow_mut();
                if self.is_live_in(&inner)
                    && let Some(live) = inner.live_surfaces.get_mut(&self.surface_id)
                {
                    live.active_widget_id = self.widget_id;
                }
            }
            Lifecycle::Unmounted => {
                // Keep the live surface in DynamicRuntime so re-renders preserve drafts.
                self.focused = false;
                self.last_bubbled = None;
                self.last_preserves_focus = false;
                self.last_ax_focus_requested = false;
            }
        }
    }

    fn window_active_changed(&mut self, active: bool) {
        self.window_active = active;
        let mut inner = self.inner.borrow_mut();
        if !self.is_live_in(&inner) {
            return;
        }
        let interactive = self.is_interactive_in(&inner);
        let session_id = inner.session_id.clone();
        if let Some(host) = inner
            .assembly
            .runtime
            .surface_host_mut(&session_id, &self.surface_id)
        {
            host.set_window_active(interactive && active);
        }
    }

    fn composing(&self) -> bool {
        let inner = self.inner.borrow();
        if !self.is_interactive_in(&inner) {
            return false;
        }
        inner
            .assembly
            .runtime
            .surface_host(&inner.session_id, &self.surface_id)
            .is_some_and(tekes_ui_controls::composition::ContentHost::is_composing)
    }

    fn delegates_text_keys(&self) -> bool {
        if !self.focused {
            return false;
        }
        let inner = self.inner.borrow();
        self.is_interactive_in(&inner)
    }

    fn native_key_binding(&self) -> Option<Vec<u8>> {
        let inner = self.inner.borrow();
        if !self.is_interactive_in(&inner) {
            return None;
        }
        inner
            .assembly
            .runtime
            .surface_host(&inner.session_id, &self.surface_id)
            .and_then(tekes_ui_controls::composition::ContentHost::native_key_binding)
    }

    fn text_input_snapshot(&self) -> Option<ContentTextInput> {
        let inner = self.inner.borrow();
        if !self.is_interactive_in(&inner) {
            return None;
        }
        inner
            .assembly
            .runtime
            .surface_host(&inner.session_id, &self.surface_id)
            .and_then(tekes_ui_controls::composition::ContentHost::text_input_snapshot)
    }

    fn semantic_text_layout(&self) -> Option<ContentTextLayout> {
        let inner = self.inner.borrow();
        if !self.is_live_in(&inner) {
            return None;
        }
        let host = inner
            .assembly
            .runtime
            .surface_host(&inner.session_id, &self.surface_id)?;
        let focused = host.focused()?;
        host.semantic_text_layout_snapshot(focused, None)
    }

    fn prepare_text_input(&mut self, text: &mut dyn ButtonTextRenderer, _frame: Rect, _clip: Rect) {
        let mut inner = self.inner.borrow_mut();
        if !self.is_interactive_in(&inner) {
            return;
        }
        let session_id = inner.session_id.clone();
        if let Some(host) = inner
            .assembly
            .runtime
            .surface_host_mut(&session_id, &self.surface_id)
        {
            let _ = host.with_text_input(text, |_| ());
        }
    }

    fn requires_text_services(&self) -> bool {
        let inner = self.inner.borrow();
        if !self.is_live_in(&inner) {
            return false;
        }
        let Some(host) = inner
            .assembly
            .runtime
            .surface_host(&inner.session_id, &self.surface_id)
        else {
            return false;
        };
        host.semantics()
            .iter()
            .any(|node| host.text_surface(node.id).is_some())
    }

    fn text_cursor_regions(&self) -> Vec<Rect> {
        let inner = self.inner.borrow();
        if !self.is_interactive_in(&inner) {
            return Vec::new();
        }
        inner
            .assembly
            .runtime
            .surface_host(&inner.session_id, &self.surface_id)
            .map(tekes_ui_controls::composition::ContentHost::text_cursor_regions)
            .unwrap_or_default()
    }

    fn pointer_hand_cursor_regions(&self) -> Vec<Rect> {
        let inner = self.inner.borrow();
        if !self.is_interactive_in(&inner) {
            return Vec::new();
        }
        inner
            .assembly
            .runtime
            .surface_host(&inner.session_id, &self.surface_id)
            .map(tekes_ui_controls::composition::ContentHost::pointer_hand_cursor_regions)
            .unwrap_or_default()
    }

    fn pointer_capture_current(&self) -> bool {
        let inner = self.inner.borrow();
        if !self.is_interactive_in(&inner) {
            return false;
        }
        inner
            .assembly
            .runtime
            .surface_host(&inner.session_id, &self.surface_id)
            .is_some_and(|host| host.pointer_capture().is_some())
    }

    fn cancel_pointer(&mut self) -> ContentResponse {
        let mut inner = self.inner.borrow_mut();
        if !self.is_live_in(&inner) || !self.owns_active_widget(&inner) {
            return ContentResponse::default();
        }
        let session_id = inner.session_id.clone();
        let changed = inner
            .assembly
            .runtime
            .surface_host_mut(&session_id, &self.surface_id)
            .is_some_and(tekes_ui_controls::composition::ContentHost::cancel_pointer_capture);
        ContentResponse::consumed(changed)
    }

    fn preserves_activation_focus(&self) -> bool {
        self.last_preserves_focus
    }

    fn accessibility_focus_requested(&self) -> bool {
        self.last_ax_focus_requested
    }

    fn blocks_event_bubbling(&self, event: &ContentEvent) -> bool {
        self.last_bubbled == Some(false) || (self.focused && is_enter_event(event))
    }

    fn bubble_handled_event(&self, _event: &ContentEvent) -> bool {
        self.last_bubbled == Some(true)
    }

    fn pointer_event(&mut self, pointer: &PointerEvent) -> ContentResponse {
        self.dispatch_inner_event(&ContentEvent::Pointer(*pointer))
    }

    fn pointer_event_in_region(&mut self, event: &ContentEvent, _inside: bool) -> ContentResponse {
        self.dispatch_inner_event(event)
    }

    fn key_event(&mut self, key: &ContentKeyEvent) -> ContentResponse {
        self.dispatch_inner_event(&ContentEvent::KeyInput(key.clone()))
    }

    fn event(&mut self, event: &ContentEvent) -> ContentResponse {
        self.dispatch_inner_event(event)
    }

    fn semantic_hidden(&self) -> bool {
        let inner = self.inner.borrow();
        !self.is_live_in(&inner)
    }

    fn semantics(&self) -> ContentSemantics {
        let inner = self.inner.borrow();
        let interactive = self.is_interactive_in(&inner);
        let label = if interactive {
            "Interactive form"
        } else {
            "Interactive form (read-only)"
        };
        let mut sem = ContentSemantics::new(ContentRole::Group, label);
        sem.disabled = !interactive;
        sem
    }

    fn semantic_parts(&self) -> Vec<SemanticPart> {
        let inner = self.inner.borrow();
        self.flatten_semantics(&inner)
            .into_iter()
            .map(|entry| entry.part)
            .collect()
    }

    fn semantic_part_parent(&self, part: usize) -> Option<usize> {
        let inner = self.inner.borrow();
        self.flatten_semantics(&inner)
            .get(part)
            .and_then(|entry| entry.parent_index)
    }

    fn semantic_part_text_layout(&self, part: usize) -> Option<ContentTextLayout> {
        let inner = self.inner.borrow();
        let flat = self.flatten_semantics(&inner);
        let target = flat.get(part)?;
        inner
            .assembly
            .runtime
            .surface_host(&inner.session_id, &self.surface_id)?
            .semantic_text_layout_snapshot(target.inner_id, target.inner_part)
    }

    fn semantic_part_value_range(&self, part: usize) -> Option<RangeInclusive<f64>> {
        let inner = self.inner.borrow();
        let flat = self.flatten_semantics(&inner);
        let target = flat.get(part)?;
        inner
            .assembly
            .runtime
            .surface_host(&inner.session_id, &self.surface_id)?
            .semantic_value_range(target.inner_id, target.inner_part)
    }

    fn accessibility_action(
        &mut self,
        part: Option<usize>,
        action: &AccessibilityAction,
    ) -> ContentResponse {
        let mut inner = self.inner.borrow_mut();
        if !self.is_interactive_in(&inner) {
            self.last_ax_focus_requested = false;
            return ContentResponse::default();
        }
        let target = match part {
            Some(index) => {
                let flat = self.flatten_semantics(&inner);
                let Some(entry) = flat.get(index) else {
                    self.last_ax_focus_requested = false;
                    return ContentResponse::default();
                };
                Some((entry.inner_id, entry.inner_part))
            }
            None => None,
        };
        let session_id = inner.session_id.clone();
        let was_composing = inner
            .assembly
            .runtime
            .capture_composing_snapshot(&session_id, &self.surface_id);
        let (mut response, inner_dirty, ax_focus) = {
            let Some(host) = inner
                .assembly
                .runtime
                .surface_host_mut(&session_id, &self.surface_id)
            else {
                self.last_ax_focus_requested = false;
                return ContentResponse::default();
            };
            host.set_focus_wrap(false);
            host.set_window_active(self.window_active);
            let (inner_id, inner_part) = match target {
                Some(pair) => pair,
                None => {
                    if let Some(id) = host
                        .focused()
                        .or_else(|| host.focus_targets().into_iter().next().map(|(id, _)| id))
                    {
                        (id, None)
                    } else {
                        self.last_ax_focus_requested = false;
                        return ContentResponse::default();
                    }
                }
            };
            let focused_before = host.focused();
            let response = host.accessibility_action(inner_id, inner_part, action.clone());
            let ax_focus = host.focused().is_some()
                && (host.focused() != focused_before
                    || matches!(action, AccessibilityAction::Focus));
            (response, host.has_visual_changes(), ax_focus)
        };
        let frames = {
            let inner_ref = &mut *inner;
            inner_ref.assembly.adapter.sync_borrowed_host_json(
                &mut inner_ref.assembly.runtime,
                &session_id,
                &self.surface_id,
                &was_composing,
                false,
                Vec::new(),
            )
        };
        let emitted = inner.push_outbound_frames(&self.surface_id, self.generation, frames);
        response.activated = false;
        response.changed |= emitted || inner_dirty;
        self.last_ax_focus_requested = ax_focus;
        if ax_focus {
            self.focused = true;
        }
        response
    }
}

fn is_enter_event(event: &ContentEvent) -> bool {
    matches!(
        event,
        ContentEvent::Key {
            key: ControlKey::Enter,
            ..
        } | ContentEvent::TextCommand(
            TextEditCommand::InsertNewline
                | TextEditCommand::InsertLineBreak
                | TextEditCommand::InsertNewlineIgnoringFieldEditor
        )
    ) || matches!(
        event,
        ContentEvent::KeyInput(key) if key.key == Some(ControlKey::Enter)
    )
}

fn is_primary_pointer_down(event: &ContentEvent) -> bool {
    matches!(event, ContentEvent::PointerDown(_))
        || matches!(
            event,
            ContentEvent::Pointer(pointer)
                if pointer.phase == PointerPhase::Down && pointer.is_primary()
        )
}

fn is_cancel_composition_event(event: &ContentEvent) -> bool {
    matches!(
        event,
        ContentEvent::Key {
            key: ControlKey::Escape,
            down: true,
        } | ContentEvent::TextCommand(TextEditCommand::CancelOperation)
    ) || matches!(
        event,
        ContentEvent::KeyInput(key) if key.down && key.key == Some(ControlKey::Escape)
    ) || matches!(
        event,
        ContentEvent::Preedit {
            text,
            replacement: None,
            ..
        } if text.is_empty()
    )
}
