//! Shared completed-turn action catalog for native and service consumers.
use crate::TranscriptSnapshot;
use crate::thread_actions::{
    ThreadActionDisabledReason, ThreadActionKind, fork_action_with_formatter, fork_disabled_reason,
};
use serde::{Deserialize, Serialize};
use tekes_agent_contract::EndpointCapabilities;
use tekes_agent_session::SessionProjection;

/// Language-neutral reason why a completed-turn fork action is disabled.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum TurnActionDisabledReason {
    EndpointNotConnected,
    UnsupportedByHarness,
    SessionBusy,
}

impl TurnActionDisabledReason {
    pub const fn code(self) -> &'static str {
        match self {
            Self::EndpointNotConnected => "endpoint-not-connected",
            Self::UnsupportedByHarness => "unsupported-by-harness",
            Self::SessionBusy => "session-busy",
        }
    }

    pub const fn default_message(self) -> &'static str {
        match self {
            Self::EndpointNotConnected => {
                ThreadActionDisabledReason::EndpointNotConnected.default_message()
            }
            Self::UnsupportedByHarness => {
                ThreadActionDisabledReason::UnsupportedByHarness.default_message()
            }
            Self::SessionBusy => ThreadActionDisabledReason::SessionBusy.default_message(),
        }
    }
}

impl From<TurnActionDisabledReason> for ThreadActionDisabledReason {
    fn from(reason: TurnActionDisabledReason) -> Self {
        match reason {
            TurnActionDisabledReason::EndpointNotConnected => Self::EndpointNotConnected,
            TurnActionDisabledReason::UnsupportedByHarness => Self::UnsupportedByHarness,
            TurnActionDisabledReason::SessionBusy => Self::SessionBusy,
        }
    }
}

/// Exactly the source activity used by thread actions; an idle renderer does
/// not override an open run, queued work, or an authoritative running summary.
pub fn session_has_active_work(session: &SessionProjection) -> bool {
    session.run_open
        || !session.queue.is_empty()
        || session.summary.as_ref().is_some_and(|summary| {
            summary["running"] == true
                || matches!(
                    summary["status"].as_str(),
                    Some("running" | "waitingForInput" | "cancelling")
                )
        })
}
pub struct TurnActionContext<'a> {
    pub capabilities: &'a EndpointCapabilities,
    pub ready: bool,
    pub running: bool,
}

pub fn turn_fork_disabled_reason(
    context: &TurnActionContext<'_>,
    is_stale: bool,
) -> Option<TurnActionDisabledReason> {
    match fork_disabled_reason(
        context.capabilities,
        context.ready && !is_stale,
        context.running,
    ) {
        Some(ThreadActionDisabledReason::EndpointNotConnected) => {
            Some(TurnActionDisabledReason::EndpointNotConnected)
        }
        Some(ThreadActionDisabledReason::UnsupportedByHarness) => {
            Some(TurnActionDisabledReason::UnsupportedByHarness)
        }
        Some(ThreadActionDisabledReason::SessionBusy) => {
            Some(TurnActionDisabledReason::SessionBusy)
        }
        _ => None,
    }
}

/// Rebuild only the supplied shared action definitions. Boundaries originate
/// from durable settlement records; no UI text, last-row or timestamp guessing.
pub fn present_turn_actions(context: &TurnActionContext<'_>, transcript: &mut TranscriptSnapshot) {
    present_turn_actions_with_formatter(context, transcript, "Fork from this turn", |reason| {
        reason.default_message().to_owned()
    });
}

/// Rebuild completed-turn actions with consumer-supplied localized copy.
pub fn present_turn_actions_with_formatter(
    context: &TurnActionContext<'_>,
    transcript: &mut TranscriptSnapshot,
    fork_label: &str,
    format_reason: impl Fn(TurnActionDisabledReason) -> String,
) {
    // A reconnect changes admission, not the known completed-turn catalog.
    // Keep its disabled readout mounted so transient staleness does not shrink
    // footnotes and discard a reader's item-local position. ClientKit likewise
    // separates the displayed completed-turn control from action admission.
    let fork = fork_action_with_formatter(
        context.capabilities,
        context.ready && !transcript.is_stale,
        context.running,
        &|kind| match kind {
            ThreadActionKind::Fork => fork_label.to_owned(),
            other => other.default_label().to_owned(),
        },
        &|reason| match reason {
            ThreadActionDisabledReason::EndpointNotConnected => {
                format_reason(TurnActionDisabledReason::EndpointNotConnected)
            }
            ThreadActionDisabledReason::UnsupportedByHarness => {
                format_reason(TurnActionDisabledReason::UnsupportedByHarness)
            }
            ThreadActionDisabledReason::SessionBusy => {
                format_reason(TurnActionDisabledReason::SessionBusy)
            }
            other => other.default_message().to_owned(),
        },
    );
    for turn in &mut transcript.turns {
        turn.footnote_actions.clear();
        if context.capabilities.can_fork_completed_turn
            && turn.fork_boundary.is_some()
            && !matches!(turn.status.as_str(), "running" | "waitingForInput")
        {
            let mut action = fork.clone();
            action.id = format!("forkTurn:{}", turn.id);
            action.label = fork_label.to_owned();
            turn.footnote_actions.push(action);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TokenUsage, TranscriptTurn};
    use serde_json::json;
    fn transcript() -> TranscriptSnapshot {
        TranscriptSnapshot {
            turns: vec![TranscriptTurn {
                id: "selected".into(),
                status: "completed".into(),
                input: String::new(),
                started_at: None,
                ended_at: None,
                usage: TokenUsage::default(),
                fork_boundary: Some(json!({"atSeq":2})),
                footnote_actions: vec![],
                live_usage: None,
                reported_usage: None,
            }],
            ..Default::default()
        }
    }
    #[test]
    fn turn_catalog_preserves_durable_boundary_and_shared_disabled_policy() {
        let mut caps = EndpointCapabilities::methods(&["session.fork"]);
        caps.can_fork_completed_turn = true;
        for (ready, running, enabled) in [
            (true, false, true),
            (false, false, false),
            (true, true, false),
        ] {
            let mut transcript = transcript();
            present_turn_actions(
                &TurnActionContext {
                    capabilities: &caps,
                    ready,
                    running,
                },
                &mut transcript,
            );
            let turn = &transcript.turns[0];
            assert_eq!(turn.fork_boundary, Some(json!({"atSeq":2})));
            assert_eq!(turn.footnote_actions[0].id, "forkTurn:selected");
            assert_eq!(turn.footnote_actions[0].label, "Fork from this turn");
            assert_eq!(turn.footnote_actions[0].enabled, enabled);
            assert_eq!(
                turn.footnote_actions[0].disabled_reason,
                fork_disabled_reason(&caps, ready, running)
                    .map(|reason| reason.default_message().to_owned())
            );
        }
        let mut stale = transcript();
        stale.is_stale = true;
        let stale_ctx = TurnActionContext {
            capabilities: &caps,
            ready: true,
            running: false,
        };
        present_turn_actions(&stale_ctx, &mut stale);
        assert_eq!(stale.turns[0].footnote_actions.len(), 1);
        assert!(!stale.turns[0].footnote_actions[0].enabled);
        assert_eq!(
            turn_fork_disabled_reason(&stale_ctx, stale.is_stale),
            Some(TurnActionDisabledReason::EndpointNotConnected)
        );
        assert_eq!(
            stale.turns[0].footnote_actions[0]
                .disabled_reason
                .as_deref(),
            Some(TurnActionDisabledReason::EndpointNotConnected.default_message())
        );
        for invalid in 1..4 {
            let mut transcript = transcript();
            let mut caps = caps.clone();
            match invalid {
                1 => transcript.turns[0].fork_boundary = None,
                2 => transcript.turns[0].status = "running".into(),
                _ => caps.can_fork_completed_turn = false,
            };
            present_turn_actions(
                &TurnActionContext {
                    capabilities: &caps,
                    ready: true,
                    running: false,
                },
                &mut transcript,
            );
            assert!(transcript.turns[0].footnote_actions.is_empty());
        }
    }
    #[test]
    fn active_work_includes_queue_and_authoritative_summary() {
        let mut session = SessionProjection::default();
        assert!(!session_has_active_work(&session));
        session.queue.push(json!({}));
        assert!(session_has_active_work(&session));
        session.queue.clear();
        for status in ["running", "waitingForInput", "cancelling"] {
            session.summary = Some(json!({"status":status}));
            assert!(session_has_active_work(&session));
        }
        session.summary = Some(json!({"status":"idle"}));
        assert!(!session_has_active_work(&session));
        session.run_open = true;
        assert!(session_has_active_work(&session));
    }
}
