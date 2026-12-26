//! AgentKit-owned streaming output paging policy.
//!
//! Positions the **first line of the assistant reply** (never the user prompt
//! bubble top) near `10%` from the top of the true readable height `H`, holds
//! the page origin rock-steady during intra-page streaming growth, and advances
//! by `~90%` of `H` (line-aligned when available) when the next line would cross
//! the readable bottom edge. Temporary trailing slack is cleared on turn
//! completion, abort, switch, or manual scroll takeover.

/// Fraction of readable height `H` kept above the reply's first line.
pub const ANCHOR_TOP_FRACTION: f32 = 0.10;
/// Fraction of readable height `H` advanced on each automatic page turn.
pub const PAGE_ADVANCE_FRACTION: f32 = 0.90;
/// Gap above a floating composer overlay when computing bottom inset.
pub const COMPOSER_CLEARANCE_GAP: f32 = 16.0;

const EPS: f32 = 0.5;

/// Snapshot passed from `TranscriptSurface` into `PagedOutputController::reconcile`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PagedOutputFrameInput {
    /// Current scroll offset `y` inside the transcript viewport (doc coords).
    pub scroll_y: f32,
    /// Total viewport height of the transcript `ScrollContent`.
    pub viewport_height: f32,
    /// Effective top document inset.
    pub top_inset: f32,
    /// Actual bottom occlusion caused by floating composer chrome (0 when non-floating).
    pub composer_occlusion: f32,
    /// Bottom of real transcript content (doc coords, excluding bottom inset & trailing slack).
    pub content_end: f32,
    /// Base document height including insets but excluding temporary trailing slack.
    pub base_document_height: f32,
    /// Whether `ScrollContent` is currently in `following == true` mode.
    pub following: bool,
    /// Stable key of the last mounted turn, if any.
    pub last_turn_key: Option<String>,
    /// Receipt/submission reconciliation IDs carried by the last mounted turn's user inputs.
    pub last_turn_reconciliation_ids: Vec<String>,
    /// Whether the last mounted turn is an optimistic/provisional local echo turn.
    pub last_turn_is_provisional: bool,
    /// Whether the session currently has an in-flight or queued user submission
    /// whose confirmed turn may not yet be mounted in the transcript.
    pub has_pending_submission: bool,
    /// Whether the last mounted turn is actively streaming/running (non-terminal).
    pub last_turn_is_live: bool,
    /// Document Y of the reply's anchor (assistant first line top, else thinking/activity top,
    /// else prompt bottom + gap). Never the user prompt bubble top.
    pub reply_anchor_doc_y: Option<f32>,
}

fn ids_overlap(a: &[String], b: &[String]) -> bool {
    !a.is_empty() && !b.is_empty() && a.iter().any(|id| b.iter().any(|other| other == id))
}

fn compute_trailing_slack(origin: f32, viewport_height: f32, base_document_height: f32) -> f32 {
    let raw_slack = origin + viewport_height - base_document_height;
    if origin <= EPS || raw_slack <= 0.0 {
        0.0
    } else {
        // Add 0.01pt guard so IEEE-754 f32 addition/subtraction rounding never
        // clamps `scroll_y` 1 ULP below `page_origin` between streaming frames.
        raw_slack + 0.01
    }
}

/// Decision emitted by `PagedOutputController::reconcile`.
#[derive(Clone, Debug, PartialEq)]
pub enum PagedOutputAction {
    /// Keep normal `ScrollContent` behavior unchanged.
    None,
    /// Maintain a pinned reading page origin and temporary trailing slack.
    Hold {
        page_origin: f32,
        trailing_slack: f32,
    },
    /// Turn ended/aborted: release slack and return to following real bottom.
    SettleToBottom,
    /// User manually scrolled (or context retired): clear slack/origin without pulling back.
    Release,
}

/// Diagnostics snapshot for unit tests and native verification JSON logs.
#[derive(Clone, Debug, PartialEq)]
pub struct PagedOutputDiagnostics {
    pub active_turn_key: Option<String>,
    pub armed_for_submit: bool,
    pub page_origin: Option<f32>,
    pub page_origins: Vec<f32>,
    pub advance_count: u32,
    pub readable_height: f32,
    pub anchor_doc_y: Option<f32>,
    pub trailing_slack: f32,
    pub scroll_y: f32,
    pub content_end: f32,
    pub base_document_height: f32,
    pub following: bool,
    pub user_owned_turn_key: Option<String>,
    pub unrevealed_tail: f32,
    pub has_unrevealed_tail: bool,
    pub jump_pill_mounted: bool,
    pub jump_pill_frame: Option<[f32; 4]>,
}

#[derive(Clone, Debug, Default)]
pub struct PagedOutputController {
    armed_for_submit: bool,
    pre_submit_turn_key: Option<String>,
    active_turn_key: Option<String>,
    active_reconciliation_ids: Vec<String>,
    active_is_provisional: bool,
    user_owned_turn_key: Option<String>,
    page_origin: Option<f32>,
    page_origins: Vec<f32>,
    advance_count: u32,
    last_readable_height: f32,
    last_anchor_doc_y: Option<f32>,
    last_trailing_slack: f32,
    last_scroll_y: f32,
    last_content_end: f32,
    last_base_document_height: f32,
    last_following: bool,
}

impl PagedOutputController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.page_origin.is_some()
    }

    pub fn active_turn_key(&self) -> Option<&str> {
        self.active_turn_key.as_deref()
    }

    pub fn page_origin(&self) -> Option<f32> {
        self.page_origin
    }

    pub fn advance_count(&self) -> u32 {
        self.advance_count
    }

    fn clear_active_turn(&mut self) {
        self.active_turn_key = None;
        self.active_reconciliation_ids.clear();
        self.active_is_provisional = false;
        self.pre_submit_turn_key = None;
        self.page_origin = None;
        self.page_origins.clear();
        self.last_trailing_slack = 0.0;
    }

    /// Arm paging for an explicit user send from the composer.
    pub fn on_user_submit(&mut self, current_last_turn_key: Option<String>) {
        self.user_owned_turn_key = None;
        self.clear_active_turn();
        self.armed_for_submit = true;
        self.pre_submit_turn_key = current_last_turn_key;
        self.advance_count = 0;
        self.last_anchor_doc_y = None;
    }

    /// Clear manual ownership when the user explicitly clicks Jump-to-Latest.
    /// If a live turn is currently streaming, allow it to continue paging from
    /// its current position instead of sticking word-by-word to the bottom.
    pub fn on_jump_to_latest(&mut self, current_live_turn_key: Option<String>) {
        self.user_owned_turn_key = None;
        self.clear_active_turn();
        if current_live_turn_key.is_some() {
            self.armed_for_submit = true;
            self.pre_submit_turn_key = None;
        }
    }

    /// Reset paging state when switching documents.
    ///
    /// Preserves `armed_for_submit` ONLY when moving from a draft/empty view
    /// into the newly created session right after an explicit user submit.
    pub fn on_document_switched(&mut self, from_draft_or_empty: bool) {
        let keep_armed = self.armed_for_submit && from_draft_or_empty;
        self.user_owned_turn_key = None;
        self.clear_active_turn();
        self.advance_count = 0;
        self.last_anchor_doc_y = None;
        self.armed_for_submit = keep_armed;
    }

    /// Keep diagnostics synchronized with the post-clamp `scroll_y` observed
    /// immediately after mutating `ScrollContent` in the same frame.
    pub fn sync_observed_scroll_y(&mut self, scroll_y: f32) {
        self.last_scroll_y = scroll_y;
    }

    pub fn diagnostics(&self) -> PagedOutputDiagnostics {
        PagedOutputDiagnostics {
            active_turn_key: self.active_turn_key.clone(),
            armed_for_submit: self.armed_for_submit,
            page_origin: self.page_origin,
            page_origins: self.page_origins.clone(),
            advance_count: self.advance_count,
            readable_height: self.last_readable_height,
            anchor_doc_y: self.last_anchor_doc_y,
            trailing_slack: self.last_trailing_slack,
            scroll_y: self.last_scroll_y,
            content_end: self.last_content_end,
            base_document_height: self.last_base_document_height,
            following: self.last_following,
            user_owned_turn_key: self.user_owned_turn_key.clone(),
            unrevealed_tail: 0.0,
            has_unrevealed_tail: false,
            jump_pill_mounted: false,
            jump_pill_frame: None,
        }
    }

    /// Advance the paging state machine for the current laid-out frame.
    ///
    /// `align_line_top(target_doc_y, min_doc_y)` optionally snaps a page boundary
    /// to the top of a text line so advancing never slices a line vertically.
    pub fn reconcile<F>(
        &mut self,
        input: &PagedOutputFrameInput,
        mut align_line_top: F,
    ) -> PagedOutputAction
    where
        F: FnMut(f32, f32) -> Option<f32>,
    {
        let h = (input.viewport_height - input.top_inset - input.composer_occlusion).max(0.0);
        self.last_readable_height = h;
        self.last_scroll_y = input.scroll_y;
        self.last_content_end = input.content_end;
        self.last_base_document_height = input.base_document_height;
        self.last_following = input.following;

        // Manual scroll immediately wins and stays owned for this live turn.
        if !input.following {
            let had_state = self.page_origin.is_some()
                || self.armed_for_submit
                || self.active_turn_key.is_some();
            if input.last_turn_is_live {
                self.user_owned_turn_key = input.last_turn_key.clone();
            }
            self.armed_for_submit = false;
            self.clear_active_turn();
            return if had_state {
                PagedOutputAction::Release
            } else {
                PagedOutputAction::None
            };
        }

        // Terminal turn retires temporary blank page and settles to real bottom.
        // When an optimistic `echo-turn:<id>` transitions into the Kernel-confirmed
        // `turn:<n>` (or briefly regresses to `pre_submit_turn_key` during a
        // `run.queue` gap while the submission is still pending), hand off ownership
        // seamlessly so `page_origin` is never overwritten back to the bottom.
        if let Some(active_key) = self.active_turn_key.clone() {
            let turn_changed = input.last_turn_key.as_deref() != Some(active_key.as_str());
            let mut hold_across_queue_gap = false;
            if turn_changed {
                let queue_gap_regression = self.active_is_provisional
                    && input.last_turn_key.as_deref() == self.pre_submit_turn_key.as_deref()
                    && input.has_pending_submission;
                if let Some(new_key) = input.last_turn_key.as_deref() {
                    let rec_match = ids_overlap(
                        &self.active_reconciliation_ids,
                        &input.last_turn_reconciliation_ids,
                    );
                    let unattributed_provisional_handoff = self.active_is_provisional
                        && input.last_turn_is_live
                        && self.pre_submit_turn_key.as_deref() != Some(new_key)
                        && input.last_turn_reconciliation_ids.is_empty();
                    if rec_match || unattributed_provisional_handoff {
                        self.active_turn_key = Some(new_key.to_owned());
                        if !input.last_turn_reconciliation_ids.is_empty() {
                            self.active_reconciliation_ids =
                                input.last_turn_reconciliation_ids.clone();
                        }
                        self.active_is_provisional = input.last_turn_is_provisional;
                        if !input.last_turn_is_provisional
                            && !input.last_turn_reconciliation_ids.is_empty()
                        {
                            self.pre_submit_turn_key = None;
                        }
                    } else if queue_gap_regression {
                        hold_across_queue_gap = true;
                    }
                } else if queue_gap_regression {
                    hold_across_queue_gap = true;
                }
            }
            if hold_across_queue_gap {
                if let Some(origin) = self.page_origin {
                    // Recompute trailing slack from the CURRENT base document height so
                    // ScrollContent::limit().y remains >= origin if the echo turn vanished.
                    let trailing_slack = compute_trailing_slack(
                        origin,
                        input.viewport_height,
                        input.base_document_height,
                    );
                    self.last_trailing_slack = trailing_slack;
                    return PagedOutputAction::Hold {
                        page_origin: origin,
                        trailing_slack,
                    };
                }
                return PagedOutputAction::None;
            }
            let still_same_turn = input.last_turn_key.as_deref() == self.active_turn_key.as_deref();
            if !input.last_turn_is_live || !still_same_turn {
                let ended_old = !input.last_turn_is_live;
                self.clear_active_turn();
                if ended_old && still_same_turn {
                    self.armed_for_submit = false;
                    return PagedOutputAction::SettleToBottom;
                }
                if !self.armed_for_submit {
                    return PagedOutputAction::Release;
                }
            }
        }

        if h <= 1.0 || input.viewport_height <= 1.0 {
            return PagedOutputAction::None;
        }

        // Begin paging once a live post-submit turn is mounted with valid geometry.
        if self.page_origin.is_none() {
            let Some(turn_key) = input.last_turn_key.as_ref() else {
                return PagedOutputAction::None;
            };
            let is_new_after_submit =
                self.armed_for_submit && self.pre_submit_turn_key.as_deref() != Some(turn_key);
            if !is_new_after_submit
                || !input.last_turn_is_live
                || self.user_owned_turn_key.as_deref() == Some(turn_key)
            {
                return PagedOutputAction::None;
            }
            let Some(anchor_y) = input.reply_anchor_doc_y else {
                return PagedOutputAction::None;
            };
            let proposed = (anchor_y - input.top_inset - h * ANCHOR_TOP_FRACTION).max(0.0);
            // Push content UP only: even when real content has not yet filled the
            // viewport, anchor a low reply first line at 10% using temporary slack;
            // when anchor is already at/above 10% (proposed <= scroll_y), never pull down.
            let origin = if proposed <= input.scroll_y + EPS {
                input.scroll_y.max(0.0)
            } else {
                proposed
            };
            let keep_pre_submit = input
                .last_turn_is_provisional
                .then(|| self.pre_submit_turn_key.clone())
                .flatten();
            self.armed_for_submit = false;
            self.pre_submit_turn_key = keep_pre_submit;
            self.active_turn_key = Some(turn_key.clone());
            self.active_reconciliation_ids = input.last_turn_reconciliation_ids.clone();
            self.active_is_provisional = input.last_turn_is_provisional;
            self.page_origin = Some(origin);
            self.page_origins = vec![origin];
            self.advance_count = 0;
            self.last_anchor_doc_y = Some(anchor_y);
        }

        let Some(mut origin) = self.page_origin else {
            return PagedOutputAction::None;
        };

        // Handle reflow/collapse shrinking content back onto an earlier page.
        while self.page_origins.len() > 1 {
            let prev_origin = self.page_origins[self.page_origins.len() - 2];
            if input.content_end < prev_origin + input.top_inset + h - EPS {
                self.page_origins.pop();
                origin = prev_origin;
            } else {
                break;
            }
        }

        // Advance ~90% of readable height when next output crosses readable bottom edge.
        let mut guard = 0usize;
        while input.content_end > origin + input.top_inset + h + EPS && guard < 128 {
            let raw_next = origin + h * PAGE_ADVANCE_FRACTION;
            let min_aligned = origin + h * 0.70;
            let max_aligned = origin + h * 0.98;
            let next =
                match align_line_top(raw_next + input.top_inset, min_aligned + input.top_inset) {
                    Some(aligned_doc_y) => {
                        let candidate = (aligned_doc_y - input.top_inset).max(0.0);
                        if candidate >= min_aligned && candidate <= max_aligned {
                            candidate
                        } else {
                            raw_next
                        }
                    }
                    None => raw_next,
                };
            if next <= origin + 0.5 {
                break;
            }
            origin = next;
            self.page_origins.push(origin);
            self.advance_count = self.advance_count.saturating_add(1);
            guard += 1;
        }

        self.page_origin = Some(origin);
        let trailing_slack =
            compute_trailing_slack(origin, input.viewport_height, input.base_document_height);
        self.last_trailing_slack = trailing_slack;
        PagedOutputAction::Hold {
            page_origin: origin,
            trailing_slack,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_input(scroll_y: f32, content_end: f32, anchor: Option<f32>) -> PagedOutputFrameInput {
        let viewport_height = 600.0;
        let top_inset = 12.0;
        let composer_occlusion = 100.0; // H = 488.0
        let bottom_inset = composer_occlusion + COMPOSER_CLEARANCE_GAP;
        PagedOutputFrameInput {
            scroll_y,
            viewport_height,
            top_inset,
            composer_occlusion,
            content_end,
            base_document_height: content_end + bottom_inset,
            following: true,
            last_turn_key: Some("t2".to_owned()),
            last_turn_reconciliation_ids: Vec::new(),
            last_turn_is_provisional: false,
            has_pending_submission: false,
            last_turn_is_live: true,
            reply_anchor_doc_y: anchor,
        }
    }

    #[test]
    fn anchors_first_line_at_ten_percent_and_holds_steady_intra_page() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("t1".to_owned()));

        // Long history (content_end=1500, H=488, top=12).
        // Anchor is reply first line at 1460 (NOT user bubble top at 1380).
        // proposed = 1460 - 12 - 0.10*488 = 1399.2
        let f1 = base_input(1016.0, 1500.0, Some(1460.0));
        let a1 = ctrl.reconcile(&f1, |_, _| None);
        let (origin, slack) = match a1 {
            PagedOutputAction::Hold {
                page_origin,
                trailing_slack,
            } => (page_origin, trailing_slack),
            other => panic!("expected Hold, got {other:?}"),
        };
        assert!((origin - 1399.2).abs() < 0.01);
        assert!(
            slack > 300.0,
            "must reserve trailing slack for first line near 10%"
        );
        assert_eq!(ctrl.advance_count(), 0);

        // Multiple streaming deltas inside page [origin, origin + top + H] keep origin rock-steady.
        for end in [1560.0, 1650.0, 1780.0, 1899.0] {
            let f = base_input(origin, end, Some(1460.0));
            let act = ctrl.reconcile(&f, |_, _| None);
            assert!(
                matches!(act, PagedOutputAction::Hold { page_origin, .. } if (page_origin - origin).abs() < 0.01)
            );
            assert_eq!(ctrl.advance_count(), 0);
        }
    }

    #[test]
    fn advances_by_ninety_percent_line_aligned_and_handles_large_chunks() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("t1".to_owned()));
        let f0 = base_input(1000.0, 1480.0, Some(1450.0));
        let PagedOutputAction::Hold {
            page_origin: p0, ..
        } = ctrl.reconcile(&f0, |_, _| None)
        else {
            panic!("expected Hold");
        };
        let h = 488.0_f32;
        let step = h * 0.90;

        // Crossing bottom edge triggers line-aligned ~90% advance #1.
        let line1_doc = p0 + step + 12.0 - 6.0; // snap slightly up to avoid cutting a line
        let f1 = base_input(p0, p0 + 12.0 + h + 20.0, Some(1450.0));
        let PagedOutputAction::Hold {
            page_origin: p1, ..
        } = ctrl.reconcile(&f1, |_, _| Some(line1_doc))
        else {
            panic!("expected Hold advance 1");
        };
        assert!((p1 - (line1_doc - 12.0)).abs() < 0.01);
        assert_eq!(ctrl.advance_count(), 1);

        // Crossing again triggers advance #2.
        let f2 = base_input(p1, p1 + 12.0 + h + 25.0, Some(1450.0));
        let PagedOutputAction::Hold {
            page_origin: p2, ..
        } = ctrl.reconcile(&f2, |_, _| None)
        else {
            panic!("expected Hold advance 2");
        };
        assert!((p2 - (p1 + step)).abs() < 0.01);
        assert_eq!(ctrl.advance_count(), 2);

        // Huge chunk jumps multiple pages in one reconcile without slow chasing.
        let f3 = base_input(p2, p2 + 12.0 + h * 3.1, Some(1450.0));
        let PagedOutputAction::Hold {
            page_origin: p3, ..
        } = ctrl.reconcile(&f3, |_, _| None)
        else {
            panic!("expected multi-page jump");
        };
        assert!(p3 >= p2 + step * 2.0);
        assert!(ctrl.advance_count() >= 4);
    }

    #[test]
    fn short_history_pushes_low_first_line_to_ten_percent_and_never_pulls_down_high_anchor() {
        // Case A: real content has not filled viewport (336 <= 600), yet reply first line
        // sits at anchor_y=180 (34% down readable height H=488). Temporary slack must push
        // it UP to ~10% (proposed = 180 - 12 - 48.8 = 119.2).
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(None);
        let f_low = PagedOutputFrameInput {
            scroll_y: 0.0,
            viewport_height: 600.0,
            top_inset: 12.0,
            composer_occlusion: 100.0,
            content_end: 220.0,
            base_document_height: 336.0,
            following: true,
            last_turn_key: Some("t1".to_owned()),
            last_turn_is_live: true,
            reply_anchor_doc_y: Some(180.0),
            ..Default::default()
        };
        let PagedOutputAction::Hold {
            page_origin,
            trailing_slack,
        } = ctrl.reconcile(&f_low, |_, _| None)
        else {
            panic!("expected Hold");
        };
        assert!(
            (page_origin - 119.2).abs() < 0.01,
            "expected 119.2, got {page_origin}"
        );
        assert!(
            trailing_slack > 300.0,
            "must add temporary slack so 119.2 is reachable"
        );

        // Case B: anchor already above/at 10% (anchor_y=50 <= 12 + 48.8 = 60.8) -> stay at 0.0, 0 slack.
        let mut ctrl_high = PagedOutputController::new();
        ctrl_high.on_user_submit(None);
        let f_high = PagedOutputFrameInput {
            reply_anchor_doc_y: Some(50.0),
            ..f_low
        };
        let PagedOutputAction::Hold {
            page_origin: p_high,
            trailing_slack: s_high,
        } = ctrl_high.reconcile(&f_high, |_, _| None)
        else {
            panic!("expected Hold");
        };
        assert_eq!(p_high, 0.0);
        assert_eq!(s_high, 0.0);
    }

    #[test]
    fn align_line_top_rejects_excessive_retreat_and_over_100_percent_skip() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("t1".to_owned()));
        let f0 = base_input(1000.0, 1480.0, Some(1450.0));
        let PagedOutputAction::Hold {
            page_origin: p0, ..
        } = ctrl.reconcile(&f0, |_, _| None)
        else {
            panic!("expected Hold");
        };
        let h = 488.0_f32;
        let f_cross = base_input(p0, p0 + 12.0 + h + 20.0, Some(1450.0));
        // Over-retreat candidate (< origin + 0.70*H) falls back to raw 90%
        let PagedOutputAction::Hold {
            page_origin: p_ret, ..
        } = ctrl.reconcile(&f_cross, |_, _| Some(p0 + h * 0.40 + 12.0))
        else {
            panic!("expected Hold");
        };
        assert!((p_ret - (p0 + h * 0.90)).abs() < 0.01);

        // Skip-past-100% candidate (> origin + 0.98*H) falls back to raw 90%
        let mut ctrl2 = PagedOutputController::new();
        ctrl2.on_user_submit(Some("t1".to_owned()));
        let _ = ctrl2.reconcile(&f0, |_, _| None);
        let PagedOutputAction::Hold {
            page_origin: p_skip,
            ..
        } = ctrl2.reconcile(&f_cross, |_, _| Some(p0 + h * 1.05 + 12.0))
        else {
            panic!("expected Hold");
        };
        assert!((p_skip - (p0 + h * 0.90)).abs() < 0.01);
    }

    #[test]
    fn jump_to_latest_during_live_turn_resumes_paging_instead_of_sticky_bottom() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("t1".to_owned()));
        let f0 = base_input(1000.0, 1500.0, Some(1460.0));
        let _ = ctrl.reconcile(&f0, |_, _| None);
        let mut f_manual = base_input(800.0, 1650.0, Some(1460.0));
        f_manual.following = false;
        assert_eq!(
            ctrl.reconcile(&f_manual, |_, _| None),
            PagedOutputAction::Release
        );

        // User clicks Jump-to-Latest while t2 is still streaming.
        ctrl.on_jump_to_latest(Some("t2".to_owned()));
        let f_resume = base_input(1200.0, 1700.0, Some(1660.0));
        let PagedOutputAction::Hold {
            page_origin: p0, ..
        } = ctrl.reconcile(&f_resume, |_, _| None)
        else {
            panic!("expected Jump-to-Latest to re-enter paged mode for live turn");
        };
        let f_grow = base_input(p0, p0 + 12.0 + 200.0, Some(1660.0));
        let PagedOutputAction::Hold {
            page_origin: p1, ..
        } = ctrl.reconcile(&f_grow, |_, _| None)
        else {
            panic!("expected steady hold after Jump-to-Latest");
        };
        assert!(
            (p1 - p0).abs() < 0.01,
            "must hold page origin instead of tracking every token"
        );
    }

    #[test]
    fn manual_scroll_wins_and_completion_cleans_slack() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("t1".to_owned()));
        let f0 = base_input(1000.0, 1500.0, Some(1460.0));
        assert!(matches!(
            ctrl.reconcile(&f0, |_, _| None),
            PagedOutputAction::Hold { .. }
        ));

        // User scrolls up manually -> immediate Release, no snap-back on subsequent deltas.
        let mut f_manual = base_input(800.0, 1650.0, Some(1460.0));
        f_manual.following = false;
        assert_eq!(
            ctrl.reconcile(&f_manual, |_, _| None),
            PagedOutputAction::Release
        );
        assert_eq!(ctrl.diagnostics().page_origin, None);
        assert_eq!(ctrl.diagnostics().trailing_slack, 0.0);

        let f_more = base_input(800.0, 1900.0, Some(1460.0));
        assert_eq!(
            ctrl.reconcile(&f_more, |_, _| None),
            PagedOutputAction::None,
            "user-owned turn must not re-engage even if following flips without Jump/Submit"
        );

        // Next user submit starts cleanly and settles to bottom with zero slack on completion.
        ctrl.on_user_submit(Some("t2".to_owned()));
        let mut f_next = base_input(1200.0, 1800.0, Some(1760.0));
        f_next.last_turn_key = Some("t3".to_owned());
        assert!(matches!(
            ctrl.reconcile(&f_next, |_, _| None),
            PagedOutputAction::Hold { .. }
        ));

        let mut f_done = base_input(1700.0, 1880.0, Some(1760.0));
        f_done.last_turn_key = Some("t3".to_owned());
        f_done.last_turn_is_live = false;
        assert_eq!(
            ctrl.reconcile(&f_done, |_, _| None),
            PagedOutputAction::SettleToBottom
        );
        assert_eq!(ctrl.diagnostics().trailing_slack, 0.0);
        assert_eq!(ctrl.diagnostics().page_origin, None);
    }

    #[test]
    fn switching_sessions_and_history_loads_do_not_trigger_paging() {
        let mut ctrl = PagedOutputController::new();
        // Existing live turn without prior user submit must not trigger paging.
        let f = base_input(1000.0, 1500.0, Some(1460.0));
        assert_eq!(ctrl.reconcile(&f, |_, _| None), PagedOutputAction::None);

        // Draft submit keeps armed across draft -> created session transition only.
        ctrl.on_user_submit(None);
        ctrl.on_document_switched(true);
        assert!(ctrl.diagnostics().armed_for_submit);
        ctrl.on_document_switched(false);
        assert!(!ctrl.diagnostics().armed_for_submit);
    }

    #[test]
    fn same_turn_multi_block_does_not_reanchor() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("t1".to_owned()));
        let f0 = base_input(1000.0, 1500.0, Some(1460.0));
        let PagedOutputAction::Hold {
            page_origin: p0, ..
        } = ctrl.reconcile(&f0, |_, _| None)
        else {
            panic!("expected Hold");
        };
        // Tool/Markdown block mounts later in same turn, changing anchor_doc_y.
        let f1 = base_input(p0, 1580.0, Some(1520.0));
        let PagedOutputAction::Hold {
            page_origin: p1, ..
        } = ctrl.reconcile(&f1, |_, _| None)
        else {
            panic!("expected Hold");
        };
        assert!((p1 - p0).abs() < 0.01, "same turn must not re-anchor");
    }

    #[test]
    fn composer_height_growth_reduces_readable_height_and_advances() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("t1".to_owned()));
        let f0 = base_input(1000.0, 1500.0, Some(1460.0));
        let PagedOutputAction::Hold {
            page_origin: p0, ..
        } = ctrl.reconcile(&f0, |_, _| None)
        else {
            panic!("expected Hold");
        };
        let mut f_tall = base_input(p0, p0 + 12.0 + 420.0, Some(1460.0));
        f_tall.composer_occlusion = 200.0; // H drops from 488 to 388
        let PagedOutputAction::Hold {
            page_origin: p1, ..
        } = ctrl.reconcile(&f_tall, |_, _| None)
        else {
            panic!("expected Hold");
        };
        assert!(
            p1 > p0,
            "taller composer shrinking H must advance to keep latest line readable"
        );
        assert_eq!(ctrl.diagnostics().readable_height, 388.0);
    }

    #[test]
    fn trailing_slack_includes_ulp_guard_and_syncs_observed_scroll_y() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("t1".to_owned()));
        let f0 = base_input(1461.8, 1547.8, Some(1532.8));
        let PagedOutputAction::Hold {
            page_origin: p0,
            trailing_slack: s0,
        } = ctrl.reconcile(&f0, |_, _| None)
        else {
            panic!("expected Hold");
        };
        let raw = p0 + f0.viewport_height - f0.base_document_height;
        assert!(
            s0 >= raw + 0.009,
            "expected +0.01pt ULP guard: raw={raw} s0={s0}"
        );
        ctrl.sync_observed_scroll_y(p0);
        assert_eq!(ctrl.diagnostics().scroll_y, p0);

        // Manual scroll immediately releases slack and stays steady on subsequent chunk.
        let mut f_man = base_input(p0 - 200.0, 1600.0, Some(1532.8));
        f_man.following = false;
        assert_eq!(
            ctrl.reconcile(&f_man, |_, _| None),
            PagedOutputAction::Release
        );
        assert_eq!(ctrl.diagnostics().trailing_slack, 0.0);

        let mut f_next = base_input(p0 - 200.0, 1800.0, Some(1532.8));
        f_next.following = false;
        assert_eq!(
            ctrl.reconcile(&f_next, |_, _| None),
            PagedOutputAction::None
        );
        assert_eq!(ctrl.diagnostics().trailing_slack, 0.0);
        assert_eq!(ctrl.diagnostics().scroll_y, p0 - 200.0);
    }

    #[test]
    fn p15_echo_turn_handoff_to_confirmed_turn_preserves_page_origin() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("scope:turn:1".to_owned()));

        // Frame 1: optimistic echo-turn mounts and anchors Thinking/reply line near 10%.
        let mut f_echo = base_input(1016.0, 1500.0, Some(1460.0));
        f_echo.last_turn_key = Some("echo-turn:sub-1".to_owned());
        f_echo.last_turn_reconciliation_ids = vec!["sub-1".to_owned()];
        f_echo.last_turn_is_provisional = true;
        let PagedOutputAction::Hold {
            page_origin: p0,
            trailing_slack: s0,
        } = ctrl.reconcile(&f_echo, |_, _| None)
        else {
            panic!("expected Hold on optimistic echo-turn");
        };
        assert!((p0 - 1399.2).abs() < 0.01);
        assert!(s0 > 300.0);

        // Frame 2: Kernel confirms turn:2 replacing echo-turn:sub-1 with matching reconciliation_id.
        let mut f_confirmed = base_input(p0, 1510.0, Some(1464.0));
        f_confirmed.last_turn_key = Some("scope:turn:2".to_owned());
        f_confirmed.last_turn_reconciliation_ids = vec!["sub-1".to_owned()];
        f_confirmed.last_turn_is_provisional = false;
        let act = ctrl.reconcile(&f_confirmed, |_, _| None);
        assert!(
            matches!(act, PagedOutputAction::Hold { page_origin, .. } if (page_origin - p0).abs() < 0.01),
            "expected seamless Hold across echo-turn -> confirmed turn, got {act:?}"
        );
        assert_eq!(ctrl.active_turn_key(), Some("scope:turn:2"));

        // Streaming fills page 1 and advances ~90% twice cleanly.
        let h = 488.0_f32;
        let mut f_p1 = base_input(p0, p0 + 12.0 + h + 18.0, Some(1464.0));
        f_p1.last_turn_key = Some("scope:turn:2".to_owned());
        f_p1.last_turn_reconciliation_ids = vec!["sub-1".to_owned()];
        let PagedOutputAction::Hold {
            page_origin: p1, ..
        } = ctrl.reconcile(&f_p1, |_, _| None)
        else {
            panic!("expected Hold advance 1");
        };
        assert!((p1 - (p0 + h * 0.90)).abs() < 0.01);
        let mut f_p2 = base_input(p1, p1 + 12.0 + h + 18.0, Some(1464.0));
        f_p2.last_turn_key = Some("scope:turn:2".to_owned());
        f_p2.last_turn_reconciliation_ids = vec!["sub-1".to_owned()];
        let PagedOutputAction::Hold {
            page_origin: p2, ..
        } = ctrl.reconcile(&f_p2, |_, _| None)
        else {
            panic!("expected Hold advance 2");
        };
        assert!((p2 - (p1 + h * 0.90)).abs() < 0.01);
        assert_eq!(ctrl.advance_count(), 2);

        // Turn completion cleans trailing slack and settles to real bottom.
        let mut f_done = base_input(p2, p2 + 12.0 + h + 18.0, Some(1464.0));
        f_done.last_turn_key = Some("scope:turn:2".to_owned());
        f_done.last_turn_reconciliation_ids = vec!["sub-1".to_owned()];
        f_done.last_turn_is_live = false;
        assert_eq!(
            ctrl.reconcile(&f_done, |_, _| None),
            PagedOutputAction::SettleToBottom
        );
        assert_eq!(ctrl.diagnostics().trailing_slack, 0.0);
        assert_eq!(ctrl.diagnostics().page_origin, None);
    }

    #[test]
    fn p15_echo_turn_reconciled_into_queue_gap_holds_until_confirmed_turn() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("scope:turn:1".to_owned()));

        let mut f_echo = base_input(1016.0, 1500.0, Some(1460.0));
        f_echo.last_turn_key = Some("echo-turn:sub-q".to_owned());
        f_echo.last_turn_reconciliation_ids = vec!["sub-q".to_owned()];
        f_echo.last_turn_is_provisional = true;
        let PagedOutputAction::Hold {
            page_origin: p0,
            trailing_slack: s0,
        } = ctrl.reconcile(&f_echo, |_, _| None)
        else {
            panic!("expected Hold on echo-turn");
        };

        // Intermediate snapshot: run.queue reconciled echo-turn before turn:2 mounted,
        // so last_turn_key momentarily regresses to scope:turn:1 (not live) and document shrinks by 100pt.
        // Trailing slack MUST be recomputed against the shorter base_document_height so
        // ScrollContent::limit().y stays >= p0 (never clamping scroll_y down by 100pt).
        let mut f_gap = base_input(p0, 1400.0, Some(1000.0));
        f_gap.last_turn_key = Some("scope:turn:1".to_owned());
        f_gap.last_turn_is_live = false;
        f_gap.has_pending_submission = true;
        let PagedOutputAction::Hold {
            page_origin: p_gap,
            trailing_slack: s_gap,
        } = ctrl.reconcile(&f_gap, |_, _| None)
        else {
            panic!("expected Hold across queue gap");
        };
        assert!((p_gap - p0).abs() < 0.01);
        assert!(
            s_gap >= s0 + 99.9,
            "expected slack to grow for 100pt shorter gap doc: s0={s0}, s_gap={s_gap}"
        );
        let reachable_limit = f_gap.base_document_height + s_gap - f_gap.viewport_height;
        assert!(
            reachable_limit >= p0,
            "scroll limit during gap ({reachable_limit}) must stay >= p0 ({p0})"
        );

        // Confirmed turn:2 arrives and inherits the held origin cleanly.
        let mut f_confirmed = base_input(p0, 1510.0, Some(1462.0));
        f_confirmed.last_turn_key = Some("scope:turn:2".to_owned());
        f_confirmed.last_turn_reconciliation_ids = vec!["sub-q".to_owned()];
        let act_confirmed = ctrl.reconcile(&f_confirmed, |_, _| None);
        assert!(
            matches!(act_confirmed, PagedOutputAction::Hold { page_origin, .. } if (page_origin - p0).abs() < 0.01)
        );
        assert_eq!(ctrl.active_turn_key(), Some("scope:turn:2"));
    }

    #[test]
    fn p15_echo_turn_handoff_across_turn_start_without_reconciliation_id() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("scope:turn:1".to_owned()));

        let mut f_echo = base_input(1016.0, 1500.0, Some(1460.0));
        f_echo.last_turn_key = Some("echo-turn:sub-2".to_owned());
        f_echo.last_turn_reconciliation_ids = vec!["sub-2".to_owned()];
        f_echo.last_turn_is_provisional = true;
        let PagedOutputAction::Hold {
            page_origin: p0, ..
        } = ctrl.reconcile(&f_echo, |_, _| None)
        else {
            panic!("expected Hold");
        };

        // turn/start arrives before user/message (empty reconciliation_ids).
        let mut f_start = base_input(p0, 1505.0, Some(1460.0));
        f_start.last_turn_key = Some("scope:turn:2".to_owned());
        f_start.last_turn_reconciliation_ids = Vec::new();
        f_start.last_turn_is_provisional = false;
        assert!(matches!(
            ctrl.reconcile(&f_start, |_, _| None),
            PagedOutputAction::Hold { page_origin, .. } if (page_origin - p0).abs() < 0.01
        ));

        // user/message arrives with matching reconciliation_id -> confirms ownership.
        let mut f_msg = base_input(p0, 1515.0, Some(1462.0));
        f_msg.last_turn_key = Some("scope:turn:2".to_owned());
        f_msg.last_turn_reconciliation_ids = vec!["sub-2".to_owned()];
        assert!(matches!(
            ctrl.reconcile(&f_msg, |_, _| None),
            PagedOutputAction::Hold { page_origin, .. } if (page_origin - p0).abs() < 0.01
        ));
    }

    #[test]
    fn p15_manual_scroll_during_echo_turn_survives_kernel_confirmation() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("scope:turn:1".to_owned()));

        let mut f_echo = base_input(1016.0, 1500.0, Some(1460.0));
        f_echo.last_turn_key = Some("echo-turn:sub-m".to_owned());
        f_echo.last_turn_reconciliation_ids = vec!["sub-m".to_owned()];
        f_echo.last_turn_is_provisional = true;
        assert!(matches!(
            ctrl.reconcile(&f_echo, |_, _| None),
            PagedOutputAction::Hold { .. }
        ));

        // User scrolls up during optimistic echo.
        let mut f_manual = f_echo.clone();
        f_manual.scroll_y = 700.0;
        f_manual.following = false;
        assert_eq!(
            ctrl.reconcile(&f_manual, |_, _| None),
            PagedOutputAction::Release
        );

        // Even if Kernel confirms turn:2 and following somehow flips true without Jump/Submit,
        // manual ownership stays attached to the reconciled turn.
        let mut f_confirmed = base_input(700.0, 1600.0, Some(1462.0));
        f_confirmed.last_turn_key = Some("scope:turn:2".to_owned());
        f_confirmed.last_turn_reconciliation_ids = vec!["sub-m".to_owned()];
        assert_eq!(
            ctrl.reconcile(&f_confirmed, |_, _| None),
            PagedOutputAction::None
        );
    }

    #[test]
    fn p15_failed_submission_in_queue_gap_and_mismatched_turn_release() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("scope:turn:1".to_owned()));

        let mut f_echo = base_input(1016.0, 1500.0, Some(1460.0));
        f_echo.last_turn_key = Some("echo-turn:sub-f".to_owned());
        f_echo.last_turn_reconciliation_ids = vec!["sub-f".to_owned()];
        f_echo.last_turn_is_provisional = true;
        let PagedOutputAction::Hold {
            page_origin: p0, ..
        } = ctrl.reconcile(&f_echo, |_, _| None)
        else {
            panic!("expected Hold");
        };

        // Pending submission disappears without creating a new turn -> clean Release.
        let mut f_aborted = base_input(p0, 1400.0, Some(1000.0));
        f_aborted.last_turn_key = Some("scope:turn:1".to_owned());
        f_aborted.last_turn_is_live = false;
        f_aborted.has_pending_submission = false;
        assert_eq!(
            ctrl.reconcile(&f_aborted, |_, _| None),
            PagedOutputAction::Release
        );
        assert_eq!(ctrl.diagnostics().trailing_slack, 0.0);

        // Mismatched reconciliation_id must NOT be falsely adopted.
        ctrl.on_user_submit(Some("scope:turn:1".to_owned()));
        assert!(matches!(
            ctrl.reconcile(&f_echo, |_, _| None),
            PagedOutputAction::Hold { .. }
        ));
        let mut f_other = base_input(p0, 1510.0, Some(1460.0));
        f_other.last_turn_key = Some("scope:turn:99".to_owned());
        f_other.last_turn_reconciliation_ids = vec!["different-sub".to_owned()];
        assert_eq!(
            ctrl.reconcile(&f_other, |_, _| None),
            PagedOutputAction::Release
        );
    }

    #[test]
    fn p15_fast_short_reply_on_confirmed_turn_settles_to_bottom() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("scope:turn:1".to_owned()));

        let mut f_echo = base_input(1016.0, 1500.0, Some(1460.0));
        f_echo.last_turn_key = Some("echo-turn:sub-s".to_owned());
        f_echo.last_turn_reconciliation_ids = vec!["sub-s".to_owned()];
        f_echo.last_turn_is_provisional = true;
        assert!(matches!(
            ctrl.reconcile(&f_echo, |_, _| None),
            PagedOutputAction::Hold { .. }
        ));

        // Short reply completes immediately in the same snapshot as confirmation.
        let mut f_done = base_input(1399.2, 1540.0, Some(1460.0));
        f_done.last_turn_key = Some("scope:turn:2".to_owned());
        f_done.last_turn_reconciliation_ids = vec!["sub-s".to_owned()];
        f_done.last_turn_is_live = false;
        assert_eq!(
            ctrl.reconcile(&f_done, |_, _| None),
            PagedOutputAction::SettleToBottom
        );
        assert_eq!(ctrl.diagnostics().trailing_slack, 0.0);
    }

    #[test]
    fn p15_direct_confirmed_turn_without_echo_anchors_at_ten_percent() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("scope:turn:1".to_owned()));

        // No echo-turn is ever rendered; confirmed turn:2 arrives directly.
        let mut f_confirmed = base_input(1016.0, 1500.0, Some(1460.0));
        f_confirmed.last_turn_key = Some("scope:turn:2".to_owned());
        f_confirmed.last_turn_reconciliation_ids = vec!["sub-direct".to_owned()];
        f_confirmed.last_turn_is_provisional = false;
        let PagedOutputAction::Hold {
            page_origin: p0,
            trailing_slack: s0,
        } = ctrl.reconcile(&f_confirmed, |_, _| None)
        else {
            panic!("expected Hold on direct confirmed turn");
        };
        assert!((p0 - 1399.2).abs() < 0.01);
        assert!(s0 > 300.0);
        assert_eq!(ctrl.active_turn_key(), Some("scope:turn:2"));
    }

    #[test]
    fn p15_session_switch_and_cancel_clear_provisional_state() {
        let mut ctrl = PagedOutputController::new();
        ctrl.on_user_submit(Some("s1:turn:1".to_owned()));

        let mut f_echo = base_input(1016.0, 1500.0, Some(1460.0));
        f_echo.last_turn_key = Some("echo-turn:sub-sw".to_owned());
        f_echo.last_turn_reconciliation_ids = vec!["sub-sw".to_owned()];
        f_echo.last_turn_is_provisional = true;
        assert!(matches!(
            ctrl.reconcile(&f_echo, |_, _| None),
            PagedOutputAction::Hold { .. }
        ));

        // Switching to a different existing session must completely clear provisional state.
        ctrl.on_document_switched(false);
        assert_eq!(ctrl.active_turn_key(), None);
        assert_eq!(ctrl.page_origin(), None);
        assert!(!ctrl.diagnostics().armed_for_submit);

        // A live turn in the other session must NOT be adopted by the old provisional state.
        let mut f_other = base_input(900.0, 1400.0, Some(1350.0));
        f_other.last_turn_key = Some("s2:turn:1".to_owned());
        f_other.last_turn_is_live = true;
        assert_eq!(
            ctrl.reconcile(&f_other, |_, _| None),
            PagedOutputAction::None
        );
    }

    #[test]
    fn p15_empty_session_first_turn_queue_gap_holds_until_confirmed_turn() {
        let mut ctrl = PagedOutputController::new();
        // Brand-new empty session: pre_submit_turn_key is None.
        ctrl.on_user_submit(None);

        let f_echo = PagedOutputFrameInput {
            scroll_y: 0.0,
            viewport_height: 758.0,
            top_inset: 12.0,
            composer_occlusion: 76.0,
            content_end: 78.0,
            base_document_height: 170.0,
            following: true,
            last_turn_key: Some("echo-turn:sub-first".to_owned()),
            last_turn_reconciliation_ids: vec!["sub-first".to_owned()],
            last_turn_is_provisional: true,
            has_pending_submission: true,
            last_turn_is_live: true,
            reply_anchor_doc_y: Some(88.0),
        };
        let PagedOutputAction::Hold {
            page_origin: p0,
            trailing_slack: s0,
        } = ctrl.reconcile(&f_echo, |_, _| None)
        else {
            panic!("expected Hold on empty-session echo-turn");
        };
        assert!((p0 - 9.0).abs() < 0.01);
        assert!(s0 > 590.0);

        // Queue gap on empty session: last_turn_key momentarily becomes None while pending.
        let f_gap = PagedOutputFrameInput {
            scroll_y: p0,
            viewport_height: 758.0,
            top_inset: 12.0,
            composer_occlusion: 112.0,
            content_end: 12.0,
            base_document_height: 104.0,
            following: true,
            last_turn_key: None,
            last_turn_reconciliation_ids: Vec::new(),
            last_turn_is_provisional: false,
            has_pending_submission: true,
            last_turn_is_live: false,
            reply_anchor_doc_y: None,
        };
        let PagedOutputAction::Hold {
            page_origin: p_gap,
            trailing_slack: s_gap,
        } = ctrl.reconcile(&f_gap, |_, _| None)
        else {
            panic!("expected Hold across empty-session queue gap");
        };
        assert!((p_gap - p0).abs() < 0.01);
        assert!(f_gap.base_document_height + s_gap - f_gap.viewport_height >= p0);

        // Confirmed first turn mounts and inherits p0 seamlessly.
        let f_confirmed = PagedOutputFrameInput {
            scroll_y: p0,
            viewport_height: 758.0,
            top_inset: 12.0,
            composer_occlusion: 76.0,
            content_end: 103.0,
            base_document_height: 195.0,
            following: true,
            last_turn_key: Some("session:turn:1".to_owned()),
            last_turn_reconciliation_ids: vec!["sub-first".to_owned()],
            last_turn_is_provisional: false,
            has_pending_submission: false,
            last_turn_is_live: true,
            reply_anchor_doc_y: Some(88.0),
        };
        assert!(matches!(
            ctrl.reconcile(&f_confirmed, |_, _| None),
            PagedOutputAction::Hold { page_origin, .. } if (page_origin - p0).abs() < 0.01
        ));
        assert_eq!(ctrl.active_turn_key(), Some("session:turn:1"));

        // If submission instead failed/disappeared without a new turn -> clean Release.
        let mut ctrl2 = PagedOutputController::new();
        ctrl2.on_user_submit(None);
        assert!(matches!(
            ctrl2.reconcile(&f_echo, |_, _| None),
            PagedOutputAction::Hold { .. }
        ));
        let mut f_aborted = f_gap.clone();
        f_aborted.has_pending_submission = false;
        assert_eq!(
            ctrl2.reconcile(&f_aborted, |_, _| None),
            PagedOutputAction::Release
        );
        assert_eq!(ctrl2.diagnostics().trailing_slack, 0.0);
    }
}
