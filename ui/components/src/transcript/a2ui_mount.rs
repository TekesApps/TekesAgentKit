//! A2UI 1.0 message-body splitting, scope gating, and error fallback helpers for `TranscriptSurface`.

use std::borrow::Cow;
use tekes_agent_presentation::a2ui::{Part, split_reply};
use tekes_agent_presentation::{
    ComposerDestination, ConnectionPhase, RunPhase, RunScope, RunSnapshot, TranscriptMessageKey,
};
use tekes_ui_controls::ScrollPolicy;
use tekes_ui_controls::composition::{
    BannerContent, ComponentId, Content, StackContent, TextFieldContent, TextViewport,
};
use tekes_ui_controls::extended::{Banner, NoticeTone};
use tekes_ui_controls::layout::Insets;
use tekes_ui_tokens::{Spacing, proposal};

use crate::ui_helpers::{caption_text, card_panel};

/// Disjoint ID space for secondary Markdown parts and A2UI error fallback widgets.
/// Far above `TRANSCRIPT_TOOL_DETAIL_BASE` (`1_000_000`) and below `TRANSCRIPT_A2UI_BLOCK_BASE`.
pub(super) const TRANSCRIPT_BODY_PART_BASE: u64 = 10_000_000;

/// Disjoint ID space for mounted A2UI reply surfaces (`4_096` IDs reserved per block slot),
/// kept far below TekesUI's internal composite allocator (`1 << 48`).
pub(super) const TRANSCRIPT_A2UI_BLOCK_BASE: u64 = 50_000_000;
pub(super) const TRANSCRIPT_A2UI_BLOCK_STRIDE: u64 = 4_096;

const A2UI_ERROR_SOURCE_MAX_CHARS: usize = 8_192;

/// Debug wrapper around `crate::a2ui::ReplySurfaces` without assuming `Debug` or `Default`.
pub(super) struct A2uiSurfaceStore(pub(super) crate::a2ui::ReplySurfaces);

impl A2uiSurfaceStore {
    pub(super) fn new() -> Self {
        Self(crate::a2ui::ReplySurfaces::new())
    }
}

impl std::fmt::Debug for A2uiSurfaceStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ReplySurfaces(..)")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TurnOutputMessage {
    pub(super) message_key: String,
    pub(super) text: String,
    pub(super) is_assistant: bool,
    pub(super) is_provisional: bool,
    pub(super) allow_a2ui: bool,
    pub(super) settled: bool,
    pub(super) aborted_or_errored: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TurnA2uiSig {
    pub(super) scope: RunScope,
    pub(super) epoch: u64,
    pub(super) interactive: bool,
    pub(super) reset_generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ParsedBodyPart {
    Markdown {
        text: String,
        is_assistant: bool,
    },
    A2ui {
        key: String,
        raw: String,
        interactive: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ParsedTurnBody {
    pub(super) has_a2ui: bool,
    pub(super) parts: Vec<ParsedBodyPart>,
    pub(super) single_markdown: Option<String>,
    pub(super) single_markdown_is_assistant: bool,
}

pub(super) fn message_key_from_doc(key: TranscriptMessageKey<'_>) -> String {
    match key {
        TranscriptMessageKey::NativeEntry(id) => format!("native:{id}"),
        TranscriptMessageKey::Stream(id) => format!("stream:{id}"),
        TranscriptMessageKey::Submission(id) => format!("submission:{id}"),
        TranscriptMessageKey::Item(id) => format!("item:{id}"),
    }
}

pub(super) fn a2ui_block_key(turn_key: &str, message_key: &str, block_index: usize) -> String {
    serde_json::json!([turn_key, message_key, block_index]).to_string()
}

pub(super) fn authorized_a2ui_scope(
    requested: Option<&(RunScope, u64)>,
    snapshot: &RunSnapshot,
) -> Option<(RunScope, u64)> {
    let (auth_scope, auth_epoch) = requested?;
    if auth_scope.validate().is_err() {
        return None;
    }
    let Some(ComposerDestination::Run { scope }) =
        snapshot.selection.as_ref().map(|s| &s.destination)
    else {
        return None;
    };
    if scope != auth_scope || snapshot.connection_epoch != *auth_epoch {
        return None;
    }
    if let Some(run) = &snapshot.run
        && (&run.scope != auth_scope || run.connection_epoch != *auth_epoch)
    {
        return None;
    }
    Some((auth_scope.clone(), *auth_epoch))
}

pub(super) fn is_a2ui_interactive(snapshot: &RunSnapshot) -> bool {
    if snapshot.connection.phase != ConnectionPhase::Connected
        || !snapshot.connection.can_submit
        || snapshot.connection.history_is_stale
        || snapshot.connection.read_only_reason.is_some()
        || snapshot.transcript.is_stale
        || !snapshot.can_submit
    {
        return false;
    }
    snapshot.run.as_ref().is_none_or(|run| {
        run.can_submit
            && run.connection.phase == ConnectionPhase::Connected
            && !run.connection.history_is_stale
            && run.read_only_reason.is_none()
            && !matches!(
                run.phase,
                RunPhase::Archived | RunPhase::Unavailable | RunPhase::Loading
            )
    })
}

/// Parses each message independently so tags can never splice across message boundaries.
pub(super) fn parse_turn_body(
    turn_key: &str,
    messages: &[TurnOutputMessage],
    session_interactive: bool,
) -> ParsedTurnBody {
    let mut has_a2ui = false;
    let mut parts = Vec::new();
    let mut all_msg_markdowns = Vec::new();
    let mut pending_md = String::new();
    let mut pending_md_msg_idx: Option<usize> = None;
    let mut pending_md_has_assistant = false;
    let mut any_assistant_markdown = false;

    let flush_md = |pending: &mut String,
                    pending_idx: &mut Option<usize>,
                    pending_has_assistant: &mut bool,
                    out: &mut Vec<ParsedBodyPart>| {
        if !pending.is_empty() {
            let trimmed = pending.trim_matches(['\r', '\n']);
            if !trimmed.trim().is_empty() {
                out.push(ParsedBodyPart::Markdown {
                    text: trimmed.to_owned(),
                    is_assistant: *pending_has_assistant,
                });
            }
            pending.clear();
        }
        *pending_idx = None;
        *pending_has_assistant = false;
    };

    for (msg_idx, msg) in messages.iter().enumerate() {
        let mut msg_md = String::new();
        if !msg.allow_a2ui {
            if !msg.text.is_empty() {
                msg_md.push_str(&msg.text);
                if pending_md_msg_idx.is_some_and(|prev| prev != msg_idx) {
                    if pending_md.trim().is_empty() {
                        pending_md.clear();
                    } else if !msg.text.trim().is_empty() {
                        pending_md.push_str("\n\n");
                    }
                }
                pending_md.push_str(&msg.text);
                if !msg.text.trim().is_empty() {
                    pending_md_has_assistant |= msg.is_assistant;
                }
                pending_md_msg_idx = Some(msg_idx);
            }
            if !msg_md.trim().is_empty() {
                any_assistant_markdown |= msg.is_assistant;
                all_msg_markdowns.push(msg_md);
            }
            continue;
        }

        let mut block_index = 0usize;
        let block_interactive = session_interactive && !msg.aborted_or_errored;
        for part in split_reply(&msg.text, msg.settled) {
            match part {
                Part::Markdown(md) => {
                    if !md.is_empty() {
                        msg_md.push_str(md);
                        if pending_md_msg_idx.is_some_and(|prev| prev != msg_idx) {
                            if pending_md.trim().is_empty() {
                                pending_md.clear();
                            } else if !md.trim().is_empty() {
                                pending_md.push_str("\n\n");
                            }
                        }
                        pending_md.push_str(md);
                        if !md.trim().is_empty() {
                            pending_md_has_assistant |= msg.is_assistant;
                        }
                        pending_md_msg_idx = Some(msg_idx);
                    }
                }
                Part::A2ui(raw) => {
                    has_a2ui = true;
                    flush_md(
                        &mut pending_md,
                        &mut pending_md_msg_idx,
                        &mut pending_md_has_assistant,
                        &mut parts,
                    );
                    parts.push(ParsedBodyPart::A2ui {
                        key: a2ui_block_key(turn_key, &msg.message_key, block_index),
                        raw: raw.to_owned(),
                        interactive: block_interactive,
                    });
                    block_index = block_index.saturating_add(1);
                }
            }
        }
        if !msg_md.trim().is_empty() {
            any_assistant_markdown |= msg.is_assistant;
            all_msg_markdowns.push(msg_md);
        }
    }

    if !has_a2ui {
        let joined = all_msg_markdowns.join("\n\n");
        let has_text = !joined.trim().is_empty();
        return ParsedTurnBody {
            has_a2ui: false,
            parts: Vec::new(),
            single_markdown: has_text.then_some(joined),
            single_markdown_is_assistant: has_text && any_assistant_markdown,
        };
    }

    flush_md(
        &mut pending_md,
        &mut pending_md_msg_idx,
        &mut pending_md_has_assistant,
        &mut parts,
    );
    ParsedTurnBody {
        has_a2ui: true,
        parts,
        single_markdown: None,
        single_markdown_is_assistant: false,
    }
}

pub(super) fn is_monotonic_a2ui_sequence(
    prev: &[(String, String)],
    next: &[(String, String)],
) -> bool {
    next.starts_with(prev)
}

fn truncate_error_source(raw: &str, max_chars: usize) -> Cow<'_, str> {
    if raw.chars().count() <= max_chars {
        return Cow::Borrowed(raw);
    }
    let mut out: String = raw.chars().take(max_chars).collect();
    out.push_str("\n…");
    Cow::Owned(out)
}

/// Renders a non-interactive inline error banner and static raw source preview.
/// `BannerContent` is kept directly in the outer `StackContent` (never inside `PanelContent`)
/// because `BannerContent` reports `CurveSubtreeCapability::Unsupported`.
pub(super) fn build_a2ui_error_content(
    locale: crate::AgentLocale,
    error: &str,
    raw: &str,
    alloc_id: &mut impl FnMut() -> ComponentId,
) -> Content {
    let trimmed_error = error.trim();
    let message = if trimmed_error.is_empty() {
        locale
            .text(
                "Unable to render interactive content.",
                "无法渲染交互内容。",
            )
            .to_owned()
    } else {
        match locale {
            crate::AgentLocale::En => {
                format!("Unable to render interactive content: {trimmed_error}")
            }
            crate::AgentLocale::ZhHans => format!("无法渲染交互内容：{trimmed_error}"),
        }
    };
    let banner = BannerContent::new(
        locale.text("Interactive block error", "交互块错误"),
        Banner {
            message,
            tone: NoticeTone::Error,
            dismissible: false,
            visible: true,
        },
        alloc_id(),
    )
    .expect("valid A2UI error BannerContent");
    let mut children = vec![Content::new(alloc_id(), banner)];

    if !raw.trim().is_empty() {
        let preview = truncate_error_source(raw, A2UI_ERROR_SOURCE_MAX_CHARS);
        let mut source_field = TextFieldContent::read_only_content(
            locale.text("Raw A2UI source", "A2UI 原始源文"),
            &preview,
            proposal::TextRole::UiSecondary,
        )
        .with_viewport(TextViewport::Grow {
            min: 0.0,
            max: 180.0,
        });
        source_field.set_scroll_policy(ScrollPolicy::Disabled, ScrollPolicy::Auto);
        source_field.set_scrollbar_visibility(false, true);

        let inner_stack = Content::new(
            alloc_id(),
            StackContent::vertical(
                Spacing::Micro.value(),
                vec![
                    Content::new(
                        alloc_id(),
                        caption_text(locale.text("Static source", "静态源文")),
                    ),
                    Content::new(alloc_id(), source_field),
                ],
            ),
        );
        children.push(card_panel(
            alloc_id(),
            inner_stack,
            Insets::new(8.0, 10.0, 8.0, 10.0),
        ));
    }

    Content::new(
        alloc_id(),
        StackContent::vertical(Spacing::Tight.value(), children),
    )
}
