//! Bounded per-segment `TextRevealState` tracking for live assistant prose in `TranscriptSurface`.
//!
//! AgentKit owns only live-delta eligibility, stable segment identity, and reset/baseline
//! boundaries. Timing, opacity curves, diffing, reduced-motion handling, and painting belong
//! strictly to TekesUI (`tekes_ui_controls::TextRevealState` + `RichContent::with_text_reveal`).
//!
//! Only active/live turns (including a recovering mid-stream tail and the not-yet-superseded
//! latest turn while its final batch settles) retain a `TextRevealState`. Static historical
//! turns and superseded completed turns are never stored here.

use std::collections::{BTreeMap, BTreeSet};
use tekes_agent_presentation::{
    ComposerDestination, ConnectionPhase, RunPhase, RunSnapshot, SubmissionPhase,
};
use tekes_ui_controls::TextRevealState;
use tekes_ui_controls::composition::{ComponentId, ContentHost, RichContent};

/// Stable assistant prose identity within the current reading document:
/// `(turn_key, preceding_a2ui_count)`.
///
/// Plain Markdown and the Markdown segment preceding the first A2UI block both map to `0`;
/// Markdown following the N-th A2UI block maps to `N`. This remains invariant across
/// single-Markdown <-> mixed A2UI splits, `echo-turn` -> durable `turn` adoption, and
/// `Stream` -> `NativeEntry` settlement.
pub(super) type RevealSegmentKey = (String, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TurnRevealContext {
    pub(super) allow_live_reveal: bool,
    pub(super) force_baseline: bool,
}

impl TurnRevealContext {
    pub(super) const fn baseline() -> Self {
        Self {
            allow_live_reveal: false,
            force_baseline: true,
        }
    }

    pub(super) const fn live() -> Self {
        Self {
            allow_live_reveal: true,
            force_baseline: false,
        }
    }

    pub(super) const fn passive() -> Self {
        Self {
            allow_live_reveal: false,
            force_baseline: false,
        }
    }
}

pub(super) struct SwitchedRevealPlan {
    fresh_connected: bool,
    is_materialized: bool,
    materialized_explicit: bool,
}

impl SwitchedRevealPlan {
    pub(super) fn context_for_turn(&self, is_live: bool, desired_len: usize) -> TurnRevealContext {
        if self.fresh_connected
            && self.is_materialized
            && (is_live || (self.materialized_explicit && desired_len == 1))
        {
            TurnRevealContext::live()
        } else {
            TurnRevealContext::baseline()
        }
    }
}

pub(super) enum SameDocRevealPlan {
    NonFresh,
    AuthChanged,
    SnapshotBoundary,
    Live {
        consuming_materialized: bool,
        had_durable_turns: bool,
        tail_anchor_pos: Option<usize>,
        desired_len: usize,
    },
}

pub(super) fn is_fresh_connected(snapshot: &RunSnapshot) -> bool {
    if snapshot.connection.phase != ConnectionPhase::Connected
        || snapshot.connection.history_is_stale
        || snapshot.transcript.is_stale
    {
        return false;
    }
    if let Some(run) = &snapshot.run
        && (run.connection.phase != ConnectionPhase::Connected
            || run.connection.history_is_stale
            || run.connection_epoch != snapshot.connection_epoch
            || matches!(
                run.phase,
                RunPhase::Loading | RunPhase::Unavailable | RunPhase::Archived
            ))
    {
        return false;
    }
    true
}

#[derive(Debug, Default)]
pub(super) struct TranscriptTextRevealTracker {
    segments: BTreeMap<RevealSegmentKey, TextRevealState>,
    last_destination: Option<ComposerDestination>,
    last_fresh_epoch: Option<u64>,
    snapshot_ready: bool,
    armed_draft_submit: bool,
    pending_materialized: Option<(String, u64)>,
    pending_auth_change: bool,
    deferred_force_baseline: BTreeSet<String>,
}

impl TranscriptTextRevealTracker {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    pub(super) fn on_user_submit(&mut self) {
        if self.last_destination.is_none()
            || matches!(
                self.last_destination,
                Some(ComposerDestination::NewThread { .. })
            )
        {
            self.armed_draft_submit = true;
        }
    }

    pub(super) fn adopt_turn_identity(&mut self, old_key: &str, new_key: &str) {
        if old_key == new_key {
            return;
        }
        let keys_to_move: Vec<RevealSegmentKey> = self
            .segments
            .keys()
            .filter(|(turn_key, _)| turn_key == old_key)
            .cloned()
            .collect();
        for key in keys_to_move {
            if let Some(state) = self.segments.remove(&key) {
                self.segments
                    .entry((new_key.to_owned(), key.1))
                    .or_insert(state);
            }
        }
        if self.deferred_force_baseline.remove(old_key) {
            self.deferred_force_baseline.insert(new_key.to_owned());
        }
    }

    pub(super) fn remove_turn(&mut self, turn_key: &str) {
        if !self.segments.is_empty() {
            self.segments.retain(|(k, _), _| k != turn_key);
        }
        self.deferred_force_baseline.remove(turn_key);
    }

    pub(super) fn prune_turn_segments(&mut self, turn_key: &str, active_indices: &BTreeSet<usize>) {
        if self.segments.is_empty() {
            return;
        }
        self.segments
            .retain(|(k, idx), _| k != turn_key || active_indices.contains(idx));
    }

    pub(super) fn prune_non_live_turns(&mut self, turn_is_live: impl Fn(&str) -> bool) {
        if self.segments.is_empty() {
            return;
        }
        self.segments.retain(|(k, _), _| turn_is_live(k));
    }

    pub(super) fn prune_superseded_turns(
        &mut self,
        desired_keys: &[String],
        turn_is_live: impl Fn(&str) -> bool,
    ) {
        if self.segments.is_empty() {
            return;
        }
        let last_key = desired_keys.last().map(String::as_str);
        self.segments
            .retain(|(k, _), _| turn_is_live(k) || last_key == Some(k.as_str()));
    }

    pub(super) fn rebaseline_mounted_segments(
        &self,
        host: &ContentHost,
        turn_all_rich_ids: &BTreeMap<String, Vec<ComponentId>>,
    ) {
        if self.segments.is_empty() {
            return;
        }
        let mut visited_turns = BTreeSet::new();
        for (turn_key, _) in self.segments.keys() {
            if !visited_turns.insert(turn_key.as_str()) {
                continue;
            }
            if let Some(rich_ids) = turn_all_rich_ids.get(turn_key) {
                for &rich_id in rich_ids {
                    if let Some(rich) = host
                        .get(rich_id)
                        .and_then(|node| node.component::<RichContent>())
                        && let Some(reveal) = rich.text_reveal()
                    {
                        reveal.set_baseline(rich.document().text());
                    }
                }
            }
        }
    }

    pub(super) fn mark_auth_changed(&mut self) {
        self.pending_auth_change = true;
    }

    pub(super) fn commit_destination(&mut self, current_dest: Option<&ComposerDestination>) {
        self.last_destination = current_dest.cloned();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn begin_switched_document(
        &mut self,
        reading_key: &str,
        search_query: &str,
        snapshot: &RunSnapshot,
        current_dest: Option<&ComposerDestination>,
        migrated_echo_slot: Option<&str>,
        desired_keys: &[String],
        turn_is_live: impl Fn(&str) -> bool,
        turn_has_assistant: impl Fn(&str) -> bool,
    ) -> SwitchedRevealPlan {
        match migrated_echo_slot {
            Some(echo_key) => self.segments.retain(|(k, _), _| k == echo_key),
            None => self.segments.clear(),
        }
        self.deferred_force_baseline.clear();
        self.pending_auth_change = false;

        let fresh_connected = is_fresh_connected(snapshot);
        let has_materialized_submission = matches!(
            (&self.last_destination, current_dest),
            (
                Some(old_dest @ ComposerDestination::NewThread { .. }),
                Some(ComposerDestination::Run { scope }),
            ) if snapshot.submissions.iter().any(|s| {
                s.destination == *old_dest
                    && s.resolved_scope.as_ref() == Some(scope)
                    && !matches!(s.phase, SubmissionPhase::Failed | SubmissionPhase::Unknown)
            })
        );
        let materialized_explicit = search_query.is_empty()
            && matches!(current_dest, Some(ComposerDestination::Run { .. }))
            && (migrated_echo_slot.is_some() || has_materialized_submission);
        let materialized_via_armed_submit = search_query.is_empty()
            && (self.last_destination.is_none()
                || matches!(
                    self.last_destination,
                    Some(ComposerDestination::NewThread { .. })
                ))
            && self.armed_draft_submit
            && current_dest.is_some()
            && desired_keys.len() <= 1
            && desired_keys
                .iter()
                .all(|k| turn_is_live(k) || !turn_has_assistant(k));
        let is_materialized = materialized_explicit || materialized_via_armed_submit;

        if !matches!(current_dest, Some(ComposerDestination::NewThread { .. })) {
            self.armed_draft_submit = false;
        }
        if fresh_connected {
            self.pending_materialized = None;
            self.snapshot_ready = true;
            self.last_fresh_epoch = Some(snapshot.connection_epoch);
        } else {
            self.pending_materialized =
                is_materialized.then(|| (reading_key.to_owned(), snapshot.connection_epoch));
            self.snapshot_ready = false;
            self.last_fresh_epoch = None;
        }

        SwitchedRevealPlan {
            fresh_connected,
            is_materialized,
            materialized_explicit,
        }
    }

    pub(super) fn begin_same_document(
        &mut self,
        reading_key: &str,
        snapshot: &RunSnapshot,
        auth_changed: bool,
        mounted_turn_order: &[String],
        desired_keys: &[String],
    ) -> SameDocRevealPlan {
        let pending_auth_change = std::mem::take(&mut self.pending_auth_change);
        let auth_changed = auth_changed || pending_auth_change;
        let fresh_connected = is_fresh_connected(snapshot);
        let epoch = snapshot.connection_epoch;
        if !fresh_connected {
            self.snapshot_ready = false;
            if self
                .pending_materialized
                .as_ref()
                .is_some_and(|(k, e)| k != reading_key || *e != epoch)
            {
                self.pending_materialized = None;
            }
            return SameDocRevealPlan::NonFresh;
        }

        let epoch_changed = self.last_fresh_epoch != Some(epoch);
        let became_fresh = !self.snapshot_ready;
        let consuming_materialized = became_fresh
            && self
                .pending_materialized
                .as_ref()
                .is_some_and(|(k, e)| k == reading_key && *e == epoch);
        if consuming_materialized {
            self.pending_materialized = None;
        }
        let is_reconnect_or_initial_snapshot =
            (epoch_changed || became_fresh) && !consuming_materialized;
        self.snapshot_ready = true;
        self.last_fresh_epoch = Some(epoch);

        if is_reconnect_or_initial_snapshot {
            return SameDocRevealPlan::SnapshotBoundary;
        }
        if auth_changed {
            return SameDocRevealPlan::AuthChanged;
        }

        let had_durable_turns = mounted_turn_order
            .iter()
            .any(|k| !k.starts_with("echo-turn:"));
        let tail_anchor_pos = mounted_turn_order
            .iter()
            .rev()
            .find_map(|old| desired_keys.iter().position(|k| k == old));
        SameDocRevealPlan::Live {
            consuming_materialized,
            had_durable_turns,
            tail_anchor_pos,
            desired_len: desired_keys.len(),
        }
    }

    pub(super) fn mark_deferred_on_boundary(
        &mut self,
        plan: &SameDocRevealPlan,
        deferred_keys: &BTreeSet<String>,
    ) {
        if matches!(
            plan,
            SameDocRevealPlan::SnapshotBoundary
                | SameDocRevealPlan::AuthChanged
                | SameDocRevealPlan::NonFresh
        ) {
            self.deferred_force_baseline
                .extend(deferred_keys.iter().cloned());
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn context_for_same_doc_turn(
        &mut self,
        plan: &SameDocRevealPlan,
        idx: usize,
        turn_key: &str,
        prev_was_live: Option<bool>,
        prev_had_assistant: Option<bool>,
        next_is_live: bool,
    ) -> TurnRevealContext {
        if self.deferred_force_baseline.remove(turn_key) {
            return TurnRevealContext::baseline();
        }
        match plan {
            SameDocRevealPlan::NonFresh
            | SameDocRevealPlan::AuthChanged
            | SameDocRevealPlan::SnapshotBoundary => TurnRevealContext::baseline(),
            SameDocRevealPlan::Live {
                consuming_materialized,
                had_durable_turns,
                tail_anchor_pos,
                desired_len,
            } => {
                if *consuming_materialized {
                    if next_is_live || *desired_len == 1 {
                        TurnRevealContext::live()
                    } else {
                        TurnRevealContext::baseline()
                    }
                } else if let (Some(was_live), Some(had_assistant)) =
                    (prev_was_live, prev_had_assistant)
                {
                    let is_at_or_after_tail = tail_anchor_pos.is_none_or(|anchor| idx >= anchor);
                    if next_is_live || was_live || (!had_assistant && is_at_or_after_tail) {
                        TurnRevealContext::live()
                    } else {
                        TurnRevealContext::passive()
                    }
                } else {
                    let is_tail_append = match tail_anchor_pos {
                        Some(anchor) => idx > *anchor,
                        None => !*had_durable_turns,
                    };
                    if is_tail_append {
                        TurnRevealContext::live()
                    } else {
                        TurnRevealContext::baseline()
                    }
                }
            }
        }
    }

    pub(super) fn resolve_segment(
        &mut self,
        turn_key: &str,
        segment_idx: usize,
        display_text: &str,
        is_assistant_prose: bool,
        is_live_turn: bool,
        ctx: TurnRevealContext,
    ) -> Option<TextRevealState> {
        if !is_assistant_prose {
            if !self.segments.is_empty() {
                self.segments.remove(&(turn_key.to_owned(), segment_idx));
            }
            return None;
        }
        if ctx.force_baseline {
            if is_live_turn {
                let key = (turn_key.to_owned(), segment_idx);
                if let Some(state) = self.segments.get(&key) {
                    state.set_baseline(display_text);
                } else {
                    self.segments
                        .insert(key, TextRevealState::with_baseline(display_text));
                }
            } else if !self.segments.is_empty() {
                self.segments.remove(&(turn_key.to_owned(), segment_idx));
            }
            return None;
        }
        if !ctx.allow_live_reveal {
            if self.segments.is_empty() {
                return None;
            }
            return self
                .segments
                .get(&(turn_key.to_owned(), segment_idx))
                .cloned();
        }
        let key = (turn_key.to_owned(), segment_idx);
        Some(self.segments.entry(key).or_default().clone())
    }

    #[cfg(test)]
    pub(super) fn tracked_segment_count(&self) -> usize {
        self.segments.len()
    }

    #[cfg(test)]
    pub(super) fn has_segment(&self, turn_key: &str, segment_idx: usize) -> bool {
        self.segments
            .contains_key(&(turn_key.to_owned(), segment_idx))
    }
}
