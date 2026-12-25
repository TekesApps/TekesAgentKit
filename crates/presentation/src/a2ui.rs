//! Shared A2UI 1.0 reply segmentation and bounded incremental streaming parser.
//!
//! Splits assistant text into raw Markdown segments and raw A2UI JSON payloads
//! delimited by standalone `<a2ui-json>` / `</a2ui-json>` lines. Never parses,
//! repairs, or re-serializes JSON payloads; malformed or duplicate-key closed
//! blocks are emitted verbatim so TekesUI can diagnose them downstream.
//!
//! Callers decide which messages are trusted assistant prose eligible for
//! segmentation.

use std::str::Utf8Error;

/// Standalone opening delimiter line for an A2UI 1.0 block.
pub const OPEN_TAG: &str = "<a2ui-json>";
/// Standalone closing delimiter line for an A2UI 1.0 block.
pub const CLOSE_TAG: &str = "</a2ui-json>";

/// Default maximum payload bytes inside one A2UI block (aligned with TekesUI
/// `A2uiConfig::default().max_envelope_bytes`).
pub const DEFAULT_MAX_BLOCK_BYTES: usize = 1024 * 1024;
/// Default maximum number of A2UI blocks emitted from a single reply.
pub const DEFAULT_MAX_BLOCKS: usize = 64;
/// Default maximum nesting depth of standalone `<a2ui-json>` tags inside a block.
pub const DEFAULT_MAX_TAG_NESTING: usize = 16;
/// Default maximum unresolved inline-code backtick tokens tracked per paragraph.
pub const DEFAULT_MAX_INLINE_CODE_TOKENS: usize = 128;

const MAX_TAG_LINE_BYTES: usize = 256;
const HOLD_BUF_SHRINK_THRESHOLD: usize = 64 * 1024;

/// Borrowed slice produced by [`split_reply`] or [`split_reply_with_limits`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part<'a> {
    Markdown(&'a str),
    A2ui(&'a str),
}

/// Logical kind of a [`PartSpan`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartKind {
    Markdown,
    A2ui,
}

/// Byte span pointing into the original reply string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartSpan {
    pub kind: PartKind,
    pub start: usize,
    pub end: usize,
}

impl PartSpan {
    /// Materialize this span as a zero-copy [`Part`] referencing `source`.
    pub fn slice<'a>(self, source: &'a str) -> Part<'a> {
        let slice = &source[self.start..self.end];
        match self.kind {
            PartKind::Markdown => Part::Markdown(slice),
            PartKind::A2ui => Part::A2ui(slice),
        }
    }
}

/// Owned representation of a segmented reply part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnedPart {
    Markdown(String),
    A2ui(String),
}

impl OwnedPart {
    /// Borrow this owned part as a [`Part`].
    pub fn as_part(&self) -> Part<'_> {
        match self {
            Self::Markdown(text) => Part::Markdown(text.as_str()),
            Self::A2ui(raw_json) => Part::A2ui(raw_json.as_str()),
        }
    }
}

/// Incremental output emitted by [`IncrementalSplitter`] and [`ReplyStream`].
///
/// Adjacent [`StreamEvent::Markdown`] chunks coalesce into one logical
/// [`Part::Markdown`]. Each [`StreamEvent::A2ui`] represents one complete,
/// closed block whose raw JSON bytes lie at `start..end` in the full input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamEvent {
    Markdown(String),
    A2ui {
        block_index: usize,
        start: usize,
        end: usize,
        raw_json: String,
    },
}

/// Bounds applied during segmentation and incremental streaming.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitLimits {
    pub max_block_bytes: usize,
    pub max_blocks: usize,
    pub max_tag_nesting: usize,
    pub max_inline_code_tokens: usize,
}

impl Default for SplitLimits {
    fn default() -> Self {
        Self {
            max_block_bytes: DEFAULT_MAX_BLOCK_BYTES,
            max_blocks: DEFAULT_MAX_BLOCKS,
            max_tag_nesting: DEFAULT_MAX_TAG_NESTING,
            max_inline_code_tokens: DEFAULT_MAX_INLINE_CODE_TOKENS,
        }
    }
}

/// First resource limit breached while parsing a reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitExceeded {
    MaxBlockBytes,
    MaxBlocks,
    MaxTagNesting,
    MaxInlineCodeTokens,
}

/// Result returned by [`ReplyStream::sync`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncStatus {
    pub revision: u64,
    pub rewritten: bool,
    pub changed: bool,
}

/// Segment `text` using [`SplitLimits::default()`].
///
/// When `settled` is `false`, trailing candidate tag prefixes, unclosed A2UI
/// blocks, and closing tags without a trailing newline are held back so live
/// streaming never exposes half-parsed controls. When `settled` is `true`, any
/// unclosed block or trailing prefix degrades to static [`Part::Markdown`].
pub fn split_reply(text: &str, settled: bool) -> Vec<Part<'_>> {
    split_reply_with_limits(text, settled, SplitLimits::default())
}

/// Segment `text` using explicit `limits`, returning zero-copy slices.
pub fn split_reply_with_limits(text: &str, settled: bool, limits: SplitLimits) -> Vec<Part<'_>> {
    split_spans(text, settled, limits)
        .into_iter()
        .map(|span| span.slice(text))
        .collect()
}

/// Segment `text` into byte spans referencing `text`.
pub fn split_spans(text: &str, settled: bool, limits: SplitLimits) -> Vec<PartSpan> {
    let mut parser = CoreParser::new(limits);
    let mut sink = SpanSink::default();
    parser.push_str(text, &mut sink);
    if settled {
        parser.finish(&mut sink);
    }
    sink.spans
}

/// Coalesce incremental [`StreamEvent`]s into logical [`OwnedPart`]s.
pub fn coalesce_events(events: impl IntoIterator<Item = StreamEvent>) -> Vec<OwnedPart> {
    let mut out = Vec::new();
    for event in events {
        push_event_into_parts(&mut out, event);
    }
    out
}

/// Bounded incremental splitter supporting arbitrary UTF-8 chunk boundaries.
///
/// Retains no emitted history; buffered memory is bounded by `max_block_bytes`
/// plus a tiny per-line prefix and 4-byte UTF-8 carry buffer.
#[derive(Clone, Debug)]
pub struct IncrementalSplitter {
    core: CoreParser,
    utf8_carry: [u8; 4],
    utf8_carry_len: usize,
}

impl Default for IncrementalSplitter {
    fn default() -> Self {
        Self::new()
    }
}

impl IncrementalSplitter {
    pub fn new() -> Self {
        Self::with_limits(SplitLimits::default())
    }

    pub fn with_limits(limits: SplitLimits) -> Self {
        Self {
            core: CoreParser::new(limits),
            utf8_carry: [0; 4],
            utf8_carry_len: 0,
        }
    }

    pub fn push_str(&mut self, chunk: &str) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        self.push_str_into(chunk, &mut out);
        out
    }

    pub fn push_str_into(&mut self, chunk: &str, out: &mut Vec<StreamEvent>) {
        let mut sink = EventSink { events: out };
        self.core.push_str(chunk, &mut sink);
    }

    /// Push raw bytes, carrying incomplete UTF-8 sequences across calls.
    ///
    /// Invalid UTF-8 returns `Err` without partially mutating parser state.
    pub fn push_bytes(&mut self, bytes: &[u8]) -> Result<Vec<StreamEvent>, Utf8Error> {
        let mut out = Vec::new();
        self.push_bytes_internal(bytes, &mut out, None)?;
        Ok(out)
    }

    fn push_bytes_internal(
        &mut self,
        bytes: &[u8],
        out: &mut Vec<StreamEvent>,
        mut seen_text: Option<&mut String>,
    ) -> Result<(), Utf8Error> {
        if self.core.finished || bytes.is_empty() {
            return Ok(());
        }
        // Pre-validate so an invalid byte later in `bytes` leaves state untouched.
        validate_utf8_stream(&self.utf8_carry[..self.utf8_carry_len], bytes)?;

        let mut remaining = bytes;
        let mut sink = EventSink { events: out };

        if self.utf8_carry_len > 0 {
            let old_len = self.utf8_carry_len;
            let take = (4 - old_len).min(remaining.len());
            let mut combined = [0u8; 4];
            combined[..old_len].copy_from_slice(&self.utf8_carry[..old_len]);
            combined[old_len..old_len + take].copy_from_slice(&remaining[..take]);
            let total = old_len + take;

            match std::str::from_utf8(&combined[..total]) {
                Ok(text) => {
                    self.utf8_carry_len = 0;
                    if let Some(seen) = seen_text.as_mut() {
                        seen.push_str(text);
                    }
                    self.core.push_str(text, &mut sink);
                    remaining = &remaining[take..];
                }
                Err(err) => {
                    let valid = err.valid_up_to();
                    if valid == 0 {
                        self.utf8_carry[..total].copy_from_slice(&combined[..total]);
                        self.utf8_carry_len = total;
                        return Ok(());
                    }
                    if let Ok(text) = std::str::from_utf8(&combined[..valid]) {
                        if let Some(seen) = seen_text.as_mut() {
                            seen.push_str(text);
                        }
                        self.core.push_str(text, &mut sink);
                    }
                    self.utf8_carry_len = 0;
                    let consumed = valid.saturating_sub(old_len);
                    remaining = &remaining[consumed..];
                }
            }
        }

        if remaining.is_empty() {
            return Ok(());
        }

        match std::str::from_utf8(remaining) {
            Ok(text) => {
                if let Some(seen) = seen_text {
                    seen.push_str(text);
                }
                self.core.push_str(text, &mut sink);
            }
            Err(err) => {
                let valid = err.valid_up_to();
                if valid > 0
                    && let Ok(text) = std::str::from_utf8(&remaining[..valid])
                {
                    if let Some(seen) = seen_text {
                        seen.push_str(text);
                    }
                    self.core.push_str(text, &mut sink);
                }
                let tail = &remaining[valid..];
                self.utf8_carry[..tail.len()].copy_from_slice(tail);
                self.utf8_carry_len = tail.len();
            }
        }
        Ok(())
    }

    /// Finalize the stream (idempotent). Any unclosed tail becomes Markdown.
    pub fn finish(&mut self) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        let mut sink = EventSink { events: &mut out };
        self.core.finish(&mut sink);
        out
    }

    /// Finalize a byte-fed stream, rejecting truncated trailing UTF-8 bytes.
    pub fn finish_bytes(&mut self) -> Result<Vec<StreamEvent>, Utf8Error> {
        if self.utf8_carry_len > 0 {
            let _ = std::str::from_utf8(&self.utf8_carry[..self.utf8_carry_len])?;
        }
        Ok(self.finish())
    }

    /// Cancel an active stream, degrading any pending tail to static Markdown.
    pub fn cancel(&mut self) -> Vec<StreamEvent> {
        self.finish()
    }

    pub fn is_finished(&self) -> bool {
        self.core.finished
    }

    pub fn has_pending_tail(&self) -> bool {
        self.utf8_carry_len > 0 || self.core.has_pending_tail()
    }

    pub fn a2ui_block_count(&self) -> usize {
        self.core.a2ui_block_count
    }

    pub fn limit_exceeded(&self) -> Option<LimitExceeded> {
        self.core.limit_exceeded
    }

    /// Currently buffered bytes held internally (excluding emitted output).
    pub fn buffered_bytes(&self) -> usize {
        self.core.hold_buf.len() + self.core.line.prefix.len() + self.utf8_carry_len
    }
}

/// Per-message tracker keeping live deltas and settled snapshots consistent.
///
/// Monotonic appends reuse the active [`IncrementalSplitter`] at the current
/// `revision`. Rewrites, corrections, or mutations after settlement bump
/// `revision` and rebuild from the authoritative snapshot.
#[derive(Clone, Debug)]
pub struct ReplyStream {
    splitter: IncrementalSplitter,
    seen_text: String,
    parts: Vec<OwnedPart>,
    revision: u64,
    settled: bool,
}

impl Default for ReplyStream {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplyStream {
    pub fn new() -> Self {
        Self::with_limits(SplitLimits::default())
    }

    pub fn with_limits(limits: SplitLimits) -> Self {
        Self {
            splitter: IncrementalSplitter::with_limits(limits),
            seen_text: String::new(),
            parts: Vec::new(),
            revision: 0,
            settled: false,
        }
    }

    pub fn push_str(&mut self, delta: &str) -> Vec<StreamEvent> {
        if self.settled || delta.is_empty() {
            return Vec::new();
        }
        self.seen_text.push_str(delta);
        let events = self.splitter.push_str(delta);
        append_events_to_parts(&mut self.parts, &events);
        events
    }

    pub fn push_bytes(&mut self, bytes: &[u8]) -> Result<Vec<StreamEvent>, Utf8Error> {
        if self.settled || bytes.is_empty() {
            return Ok(Vec::new());
        }
        let mut events = Vec::new();
        self.splitter
            .push_bytes_internal(bytes, &mut events, Some(&mut self.seen_text))?;
        append_events_to_parts(&mut self.parts, &events);
        Ok(events)
    }

    pub fn finish(&mut self) -> Vec<StreamEvent> {
        if self.settled {
            return Vec::new();
        }
        let events = self.splitter.finish();
        append_events_to_parts(&mut self.parts, &events);
        self.settled = true;
        events
    }

    pub fn finish_bytes(&mut self) -> Result<Vec<StreamEvent>, Utf8Error> {
        if self.settled {
            return Ok(Vec::new());
        }
        let events = self.splitter.finish_bytes()?;
        append_events_to_parts(&mut self.parts, &events);
        self.settled = true;
        Ok(events)
    }

    pub fn cancel(&mut self) -> Vec<StreamEvent> {
        self.finish()
    }

    /// Synchronize with a full snapshot (streaming update or final rewrite).
    pub fn sync(&mut self, full_text: &str, settled: bool) -> SyncStatus {
        if full_text == self.seen_text && settled == self.settled {
            return SyncStatus {
                revision: self.revision,
                rewritten: false,
                changed: false,
            };
        }

        if !self.settled && full_text.starts_with(&self.seen_text) {
            let delta = &full_text[self.seen_text.len()..];
            if !delta.is_empty() {
                let events = self.splitter.push_str(delta);
                append_events_to_parts(&mut self.parts, &events);
                self.seen_text.push_str(delta);
            }
            if settled {
                let end_events = self.splitter.finish();
                append_events_to_parts(&mut self.parts, &end_events);
                self.settled = true;
            }
            return SyncStatus {
                revision: self.revision,
                rewritten: false,
                changed: true,
            };
        }

        self.revision = self.revision.saturating_add(1);
        let limits = self.splitter.core.limits;
        self.splitter = IncrementalSplitter::with_limits(limits);
        self.seen_text.clear();
        self.seen_text.push_str(full_text);
        self.parts.clear();
        self.settled = settled;

        let events = self.splitter.push_str(full_text);
        append_events_to_parts(&mut self.parts, &events);
        if settled {
            let end_events = self.splitter.finish();
            append_events_to_parts(&mut self.parts, &end_events);
        }
        SyncStatus {
            revision: self.revision,
            rewritten: true,
            changed: true,
        }
    }

    pub fn parts(&self) -> Vec<Part<'_>> {
        self.parts.iter().map(OwnedPart::as_part).collect()
    }

    pub fn owned_parts(&self) -> &[OwnedPart] {
        &self.parts
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_settled(&self) -> bool {
        self.settled
    }

    pub fn has_pending_tail(&self) -> bool {
        self.splitter.has_pending_tail()
    }

    pub fn a2ui_block_count(&self) -> usize {
        self.splitter.a2ui_block_count()
    }

    pub fn limit_exceeded(&self) -> Option<LimitExceeded> {
        self.splitter.limit_exceeded()
    }
}

fn validate_utf8_stream(carry: &[u8], bytes: &[u8]) -> Result<(), Utf8Error> {
    let mut remaining = bytes;
    if !carry.is_empty() {
        let take = (4 - carry.len()).min(remaining.len());
        let mut combined = [0u8; 4];
        combined[..carry.len()].copy_from_slice(carry);
        combined[carry.len()..carry.len() + take].copy_from_slice(&remaining[..take]);
        let total = carry.len() + take;

        match std::str::from_utf8(&combined[..total]) {
            Ok(_) => remaining = &remaining[take..],
            Err(err) if err.error_len().is_some() => return Err(err),
            Err(err) => {
                let valid = err.valid_up_to();
                if valid == 0 {
                    return Ok(());
                }
                remaining = &remaining[valid.saturating_sub(carry.len())..];
            }
        }
    }
    if remaining.is_empty() {
        return Ok(());
    }
    match std::str::from_utf8(remaining) {
        Ok(_) => Ok(()),
        Err(err) if err.error_len().is_none() => Ok(()),
        Err(err) => Err(err),
    }
}

fn append_events_to_parts(parts: &mut Vec<OwnedPart>, events: &[StreamEvent]) {
    for event in events {
        match event {
            StreamEvent::Markdown(text) => push_markdown_into_parts(parts, text),
            StreamEvent::A2ui { raw_json, .. } => {
                parts.push(OwnedPart::A2ui(raw_json.clone()));
            }
        }
    }
}

fn push_event_into_parts(parts: &mut Vec<OwnedPart>, event: StreamEvent) {
    match event {
        StreamEvent::Markdown(text) => push_markdown_into_parts(parts, &text),
        StreamEvent::A2ui { raw_json, .. } => parts.push(OwnedPart::A2ui(raw_json)),
    }
}

fn push_markdown_into_parts(parts: &mut Vec<OwnedPart>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(OwnedPart::Markdown(existing)) = parts.last_mut() {
        existing.push_str(text);
    } else {
        parts.push(OwnedPart::Markdown(text.to_owned()));
    }
}

trait EmitSink {
    fn markdown(&mut self, start: usize, end: usize, text: &str);
    fn a2ui(&mut self, block_index: usize, start: usize, end: usize, raw_json: &str);
}

#[derive(Default)]
struct SpanSink {
    spans: Vec<PartSpan>,
}

impl EmitSink for SpanSink {
    fn markdown(&mut self, start: usize, end: usize, _text: &str) {
        if start == end {
            return;
        }
        if let Some(last) = self.spans.last_mut()
            && last.kind == PartKind::Markdown
            && last.end == start
        {
            last.end = end;
        } else {
            self.spans.push(PartSpan {
                kind: PartKind::Markdown,
                start,
                end,
            });
        }
    }

    fn a2ui(&mut self, _block_index: usize, start: usize, end: usize, _raw_json: &str) {
        self.spans.push(PartSpan {
            kind: PartKind::A2ui,
            start,
            end,
        });
    }
}

struct EventSink<'a> {
    events: &'a mut Vec<StreamEvent>,
}

impl EmitSink for EventSink<'_> {
    fn markdown(&mut self, _start: usize, _end: usize, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(StreamEvent::Markdown(existing)) = self.events.last_mut() {
            existing.push_str(text);
        } else {
            self.events.push(StreamEvent::Markdown(text.to_owned()));
        }
    }

    fn a2ui(&mut self, block_index: usize, start: usize, end: usize, raw_json: &str) {
        self.events.push(StreamEvent::A2ui {
            block_index,
            start,
            end,
            raw_json: raw_json.to_owned(),
        });
    }
}

#[derive(Clone, Copy, Debug)]
struct FenceState {
    bq_depth: usize,
    min_indent: usize,
    ch: u8,
    len: usize,
}

#[derive(Clone, Copy, Debug)]
struct BacktickToken {
    open_len: usize,
    raw_len: usize,
    pos: usize,
}

#[derive(Clone, Debug, Default)]
struct LineBacktickScanner {
    prev_backslashes: usize,
    run_len: usize,
    run_start_pos: usize,
    run_escaped: bool,
    tokens: Vec<BacktickToken>,
    overflowed: bool,
}

impl LineBacktickScanner {
    fn reset(&mut self) {
        self.prev_backslashes = 0;
        self.run_len = 0;
        self.run_start_pos = 0;
        self.run_escaped = false;
        self.tokens.clear();
        self.overflowed = false;
    }

    fn feed(&mut self, seg: &str, base_para_pos: usize, max_tokens: usize, allow_compact: bool) {
        if self.overflowed {
            return;
        }
        for (rel_idx, byte) in seg.bytes().enumerate() {
            if byte == b'`' {
                if self.run_len == 0 {
                    self.run_start_pos = base_para_pos + rel_idx;
                    self.run_escaped = !self.prev_backslashes.is_multiple_of(2);
                    self.prev_backslashes = 0;
                }
                self.run_len += 1;
            } else {
                if self.run_len > 0 {
                    self.flush_run(max_tokens, allow_compact);
                    if self.overflowed {
                        return;
                    }
                }
                if byte == b'\\' {
                    self.prev_backslashes += 1;
                } else {
                    self.prev_backslashes = 0;
                }
            }
        }
    }

    fn finish_line(&mut self, max_tokens: usize, allow_compact: bool) {
        if !self.overflowed && self.run_len > 0 {
            self.flush_run(max_tokens, allow_compact);
        }
        self.prev_backslashes = 0;
    }

    fn flush_run(&mut self, max_tokens: usize, allow_compact: bool) {
        let open_len = if self.run_escaped {
            self.run_len.saturating_sub(1)
        } else {
            self.run_len
        };
        let token = BacktickToken {
            open_len,
            raw_len: self.run_len,
            pos: self.run_start_pos,
        };
        self.run_len = 0;
        self.run_escaped = false;

        if self.tokens.len() >= max_tokens {
            if allow_compact {
                compact_backtick_tokens(&mut self.tokens);
            }
            if self.tokens.len() >= max_tokens {
                self.overflowed = true;
                self.tokens.clear();
                return;
            }
        }
        self.tokens.push(token);
    }
}

#[derive(Clone, Debug, Default)]
struct MarkdownContext {
    fence: Option<FenceState>,
    in_blockquote_paragraph: bool,
    in_paragraph: bool,
    paragraph_tokens: Vec<BacktickToken>,
    paragraph_offset: usize,
    paragraph_tokens_overflowed: bool,
}

impl MarkdownContext {
    fn reset_paragraph(&mut self) {
        self.in_paragraph = false;
        self.paragraph_tokens.clear();
        self.paragraph_offset = 0;
        self.paragraph_tokens_overflowed = false;
    }

    fn append_tokens(
        &mut self,
        tokens: &[BacktickToken],
        max_tokens: usize,
        compact: bool,
    ) -> bool {
        if self.paragraph_tokens_overflowed {
            return false;
        }
        for &token in tokens {
            if self.paragraph_tokens.len() >= max_tokens {
                if compact {
                    compact_backtick_tokens(&mut self.paragraph_tokens);
                }
                if self.paragraph_tokens.len() >= max_tokens {
                    self.paragraph_tokens_overflowed = true;
                    self.paragraph_tokens.clear();
                    return false;
                }
            }
            self.paragraph_tokens.push(token);
        }
        if compact {
            compact_backtick_tokens(&mut self.paragraph_tokens);
        }
        true
    }
}

#[derive(Clone, Debug)]
struct MarkdownLineState {
    line_start_offset: usize,
    line_len: usize,
    prefix: String,
    rest_all_ws: bool,
    rest_has_backtick: bool,
    holding_candidate_tag: bool,
    backticks: LineBacktickScanner,
}

impl MarkdownLineState {
    fn new(start_offset: usize, can_hold: bool) -> Self {
        Self {
            line_start_offset: start_offset,
            line_len: 0,
            prefix: String::new(),
            rest_all_ws: true,
            rest_has_backtick: false,
            holding_candidate_tag: can_hold,
            backticks: LineBacktickScanner::default(),
        }
    }

    fn reset(&mut self, start_offset: usize, can_hold: bool) {
        self.line_start_offset = start_offset;
        self.line_len = 0;
        self.prefix.clear();
        self.rest_all_ws = true;
        self.rest_has_backtick = false;
        self.holding_candidate_tag = can_hold;
        self.backticks.reset();
    }

    fn push_segment(&mut self, seg: &str) {
        let remaining_cap = MAX_TAG_LINE_BYTES.saturating_sub(self.prefix.len());
        if remaining_cap > 0 {
            let take = floor_char_boundary(seg, remaining_cap);
            self.prefix.push_str(&seg[..take]);
            let rest = &seg[take..];
            if !rest.is_empty() {
                update_rest_flags(rest, &mut self.rest_all_ws, &mut self.rest_has_backtick);
            }
        } else {
            update_rest_flags(seg, &mut self.rest_all_ws, &mut self.rest_has_backtick);
        }
        self.line_len += seg.len();
    }
}

fn update_rest_flags(rest: &str, rest_all_ws: &mut bool, rest_has_backtick: &mut bool) {
    if *rest_all_ws && rest.bytes().any(|b| !is_horiz_ws(b)) {
        *rest_all_ws = false;
    }
    if !*rest_has_backtick && rest.as_bytes().contains(&b'`') {
        *rest_has_backtick = true;
    }
}

fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    if max_bytes >= s.len() {
        return s.len();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    end
}

#[derive(Clone, Copy, Debug)]
struct A2uiBlockState {
    open_line_start: usize,
    payload_start: usize,
    open_line_len: usize,
    tag_depth: usize,
    current_line_buf_start: usize,
    prev_line_eol_len: usize,
}

#[derive(Clone, Copy, Debug)]
struct InlineHoldState {
    hold_start_offset: usize,
    target_paragraph_pos: usize,
    line_start_in_hold: usize,
}

#[derive(Clone, Debug, Default)]
struct TagLineMatcher {
    buf: String,
    len: usize,
    overflowed: bool,
}

impl TagLineMatcher {
    fn feed(&mut self, seg: &str) {
        self.len = self.len.saturating_add(seg.len());
        if self.overflowed {
            return;
        }
        if self.len > MAX_TAG_LINE_BYTES {
            self.overflowed = true;
            self.buf.clear();
            return;
        }
        self.buf.push_str(seg);
        if !is_tag_line_prefix(&self.buf, OPEN_TAG) && !is_tag_line_prefix(&self.buf, CLOSE_TAG) {
            self.overflowed = true;
            self.buf.clear();
        }
    }

    fn matches(&self, tag: &str) -> bool {
        !self.overflowed && self.len <= MAX_TAG_LINE_BYTES && is_standalone_tag_line(&self.buf, tag)
    }

    fn reset(&mut self) {
        self.buf.clear();
        self.len = 0;
        self.overflowed = false;
    }
}

#[derive(Clone, Debug)]
enum Mode {
    Markdown,
    InA2ui(A2uiBlockState),
    InlineCodeHold(InlineHoldState),
    OverflowingA2ui {
        tag_depth: usize,
        line_matcher: TagLineMatcher,
    },
    LimitReached,
}

#[derive(Clone, Debug)]
struct CoreParser {
    limits: SplitLimits,
    mode: Mode,
    md: MarkdownContext,
    line: MarkdownLineState,
    hold_buf: String,
    cursor: usize,
    pending_cr: bool,
    a2ui_block_count: usize,
    limit_exceeded: Option<LimitExceeded>,
    finished: bool,
}

impl CoreParser {
    fn new(limits: SplitLimits) -> Self {
        let initial_mode = if limits.max_blocks == 0 {
            Mode::LimitReached
        } else {
            Mode::Markdown
        };
        let can_hold = matches!(initial_mode, Mode::Markdown);
        Self {
            limits,
            mode: initial_mode,
            md: MarkdownContext::default(),
            line: MarkdownLineState::new(0, can_hold),
            hold_buf: String::new(),
            cursor: 0,
            pending_cr: false,
            a2ui_block_count: 0,
            limit_exceeded: None,
            finished: false,
        }
    }

    fn has_pending_tail(&self) -> bool {
        self.pending_cr
            || matches!(self.mode, Mode::InA2ui(_) | Mode::InlineCodeHold(_))
            || (matches!(self.mode, Mode::Markdown)
                && self.line.holding_candidate_tag
                && self.line.line_len > 0)
    }

    fn can_start_tag_hold(&self) -> bool {
        if self.a2ui_block_count >= self.limits.max_blocks
            || self.md.in_blockquote_paragraph
            || self.md.paragraph_tokens_overflowed
        {
            return false;
        }
        !matches!(self.md.fence, Some(f) if f.bq_depth == 0 && f.min_indent == 0)
    }

    fn push_str(&mut self, mut chunk: &str, sink: &mut impl EmitSink) {
        if self.finished || chunk.is_empty() {
            return;
        }
        if self.pending_cr {
            self.pending_cr = false;
            if let Some(rest) = chunk.strip_prefix('\n') {
                self.finish_line("\r\n", sink);
                chunk = rest;
            } else {
                self.finish_line("\r", sink);
            }
        }
        while !chunk.is_empty() {
            let Some(pos) = chunk.bytes().position(|b| b == b'\r' || b == b'\n') else {
                self.feed_partial(chunk, sink);
                break;
            };
            if pos > 0 {
                self.feed_partial(&chunk[..pos], sink);
            }
            let bytes = chunk.as_bytes();
            if bytes[pos] == b'\n' {
                self.finish_line("\n", sink);
                chunk = &chunk[pos + 1..];
            } else if pos + 1 == bytes.len() {
                self.pending_cr = true;
                break;
            } else if bytes[pos + 1] == b'\n' {
                self.finish_line("\r\n", sink);
                chunk = &chunk[pos + 2..];
            } else {
                self.finish_line("\r", sink);
                chunk = &chunk[pos + 1..];
            }
        }
    }

    fn finish(&mut self, sink: &mut impl EmitSink) {
        if self.finished {
            return;
        }
        if self.pending_cr {
            self.pending_cr = false;
            self.finish_line("\r", sink);
        }
        self.finish_eof(sink);
        self.finished = true;
    }

    fn feed_partial(&mut self, seg: &str, sink: &mut impl EmitSink) {
        if seg.is_empty() {
            return;
        }
        match self.mode {
            Mode::Markdown => self.feed_markdown_partial(seg, sink),
            Mode::InA2ui(_) => self.feed_a2ui_partial(seg, sink),
            Mode::InlineCodeHold(_) => self.feed_inline_hold_partial(seg, sink),
            Mode::OverflowingA2ui { .. } => self.feed_overflowing_partial(seg, sink),
            Mode::LimitReached => {
                let start = self.cursor;
                self.cursor += seg.len();
                sink.markdown(start, self.cursor, seg);
            }
        }
    }

    fn finish_line(&mut self, eol: &str, sink: &mut impl EmitSink) {
        match self.mode {
            Mode::Markdown => self.finish_markdown_line(eol, sink),
            Mode::InA2ui(_) => self.finish_a2ui_line(eol, sink),
            Mode::InlineCodeHold(_) => self.finish_inline_hold_line(eol, sink),
            Mode::OverflowingA2ui { .. } => self.finish_overflowing_line(eol, sink),
            Mode::LimitReached => {
                let start = self.cursor;
                self.cursor += eol.len();
                sink.markdown(start, self.cursor, eol);
            }
        }
    }

    fn feed_markdown_partial(&mut self, seg: &str, sink: &mut impl EmitSink) {
        let prev_len = self.line.line_len;
        let seg_start = self.cursor;
        if !self.md.paragraph_tokens_overflowed {
            let base_para_pos = self.md.paragraph_offset + prev_len;
            let allow_compact = self.md.paragraph_tokens.is_empty();
            self.line.backticks.feed(
                seg,
                base_para_pos,
                self.limits.max_inline_code_tokens,
                allow_compact,
            );
        }
        self.line.push_segment(seg);
        self.cursor += seg.len();

        if self.line.holding_candidate_tag {
            let fence_allows_exit = match self.md.fence {
                Some(f) if f.bq_depth == 0 && f.min_indent > 0 => {
                    leading_indent_cols(&self.line.prefix) < f.min_indent
                }
                Some(f) if f.bq_depth == 0 => false,
                _ => true,
            };
            let still_candidate = fence_allows_exit
                && self.line.line_len <= MAX_TAG_LINE_BYTES
                && is_tag_line_prefix(&self.line.prefix, OPEN_TAG);
            if !still_candidate {
                self.line.holding_candidate_tag = false;
                if prev_len > 0 {
                    sink.markdown(
                        self.line.line_start_offset,
                        seg_start,
                        &self.line.prefix[..prev_len],
                    );
                }
                sink.markdown(seg_start, self.cursor, seg);
            }
        } else {
            sink.markdown(seg_start, self.cursor, seg);
        }
    }

    fn finish_markdown_line(&mut self, eol: &str, sink: &mut impl EmitSink) {
        let eol_start = self.cursor;
        self.cursor += eol.len();
        if !self.md.paragraph_tokens_overflowed {
            let allow_compact = self.md.paragraph_tokens.is_empty();
            self.line
                .backticks
                .finish_line(self.limits.max_inline_code_tokens, allow_compact);
        }

        let is_open_tag = self.line.line_len <= MAX_TAG_LINE_BYTES
            && is_standalone_tag_line(&self.line.prefix, OPEN_TAG);
        let fence_allows_open = match self.md.fence {
            Some(f) if f.bq_depth == 0 && f.min_indent > 0 => {
                leading_indent_cols(&self.line.prefix) < f.min_indent
            }
            Some(f) if f.bq_depth == 0 => false,
            _ => true,
        };

        if self.line.holding_candidate_tag && is_open_tag && fence_allows_open {
            compact_backtick_tokens(&mut self.md.paragraph_tokens);
            if self.md.paragraph_tokens.is_empty() {
                self.hold_buf.clear();
                self.hold_buf.push_str(&self.line.prefix);
                self.hold_buf.push_str(eol);
                let open_line_start = self.line.line_start_offset;
                let open_line_len = self.hold_buf.len();
                let payload_start = self.cursor;
                self.md = MarkdownContext::default();
                self.line.reset(self.cursor, false);
                self.mode = Mode::InA2ui(A2uiBlockState {
                    open_line_start,
                    payload_start,
                    open_line_len,
                    tag_depth: 1,
                    current_line_buf_start: open_line_len,
                    prev_line_eol_len: 0,
                });
                return;
            }

            let target_paragraph_pos = self.md.paragraph_offset;
            self.md.paragraph_offset += self.line.line_len + eol.len();
            self.hold_buf.clear();
            self.hold_buf.push_str(&self.line.prefix);
            self.hold_buf.push_str(eol);
            let hold_start_offset = self.line.line_start_offset;
            let line_start_in_hold = self.hold_buf.len();
            self.line.reset(self.cursor, false);
            self.mode = Mode::InlineCodeHold(InlineHoldState {
                hold_start_offset,
                target_paragraph_pos,
                line_start_in_hold,
            });
            return;
        }

        if self.line.holding_candidate_tag && self.line.line_len > 0 {
            sink.markdown(self.line.line_start_offset, eol_start, &self.line.prefix);
        }
        if !eol.is_empty() {
            sink.markdown(eol_start, self.cursor, eol);
        }

        if self.a2ui_block_count >= self.limits.max_blocks
            && is_open_tag
            && fence_allows_open
            && !self.md.in_blockquote_paragraph
            && !self.md.paragraph_tokens_overflowed
        {
            compact_backtick_tokens(&mut self.md.paragraph_tokens);
            if self.md.paragraph_tokens.is_empty() {
                self.limit_exceeded.get_or_insert(LimitExceeded::MaxBlocks);
                self.mode = Mode::LimitReached;
                self.line.reset(self.cursor, false);
                return;
            }
        }

        self.update_markdown_context(eol.len());
        let can_hold = self.can_start_tag_hold();
        self.line.reset(self.cursor, can_hold);
    }

    fn update_markdown_context(&mut self, eol_len: usize) {
        let rest_all_ws = self.line.rest_all_ws;
        let rest_has_backtick = self.line.rest_has_backtick;
        let line_total_len = self.line.line_len + eol_len;

        if let Some(fence) = self.md.fence {
            if fence.bq_depth > 0 {
                let bq_count = count_blockquote_markers(&self.line.prefix);
                if bq_count >= fence.bq_depth {
                    let inner = strip_blockquote_prefix(&self.line.prefix, fence.bq_depth);
                    if is_closing_fence(inner, rest_all_ws, fence.ch, fence.len) {
                        self.md.fence = None;
                        self.md.in_blockquote_paragraph = false;
                    }
                    return;
                }
                self.md.fence = None;
                self.md.in_blockquote_paragraph = false;
            } else if fence.min_indent > 0 {
                if is_blank_line(&self.line.prefix, rest_all_ws) {
                    return;
                }
                if leading_indent_cols(&self.line.prefix) < fence.min_indent {
                    self.md.fence = None;
                } else {
                    let inner = strip_indent_cols(&self.line.prefix, fence.min_indent);
                    if is_closing_fence(inner, rest_all_ws, fence.ch, fence.len) {
                        self.md.fence = None;
                    }
                    return;
                }
            } else {
                if is_closing_fence(&self.line.prefix, rest_all_ws, fence.ch, fence.len) {
                    self.md.fence = None;
                }
                return;
            }
        }

        if is_blank_line(&self.line.prefix, rest_all_ws) {
            self.md.in_blockquote_paragraph = false;
            self.md.reset_paragraph();
            return;
        }

        if let Some((bq_depth, inner)) = parse_blockquote_prefix(&self.line.prefix) {
            self.md.reset_paragraph();
            if is_blank_line(inner, rest_all_ws) {
                self.md.in_blockquote_paragraph = false;
                return;
            }
            if let Some((ch, len)) = parse_fence_open(inner, rest_has_backtick) {
                self.md.fence = Some(FenceState {
                    bq_depth,
                    min_indent: 0,
                    ch,
                    len,
                });
                self.md.in_blockquote_paragraph = false;
                return;
            }
            if is_atx_heading(inner)
                || is_thematic_break(inner, rest_all_ws)
                || (!self.md.in_blockquote_paragraph && is_indented_code_line(inner))
            {
                self.md.in_blockquote_paragraph = false;
                return;
            }
            self.md.in_blockquote_paragraph = true;
            return;
        }

        if let Some((ch, len)) = parse_fence_open(&self.line.prefix, rest_has_backtick) {
            self.md.fence = Some(FenceState {
                bq_depth: 0,
                min_indent: 0,
                ch,
                len,
            });
            self.md.in_blockquote_paragraph = false;
            self.md.reset_paragraph();
            return;
        }

        if let Some((min_indent, ch, len)) =
            parse_list_fence_open(&self.line.prefix, rest_has_backtick)
        {
            self.md.fence = Some(FenceState {
                bq_depth: 0,
                min_indent,
                ch,
                len,
            });
            self.md.in_blockquote_paragraph = false;
            self.md.reset_paragraph();
            return;
        }

        if is_atx_heading(&self.line.prefix) || is_thematic_break(&self.line.prefix, rest_all_ws) {
            self.md.in_blockquote_paragraph = false;
            self.md.reset_paragraph();
            return;
        }

        if !self.md.in_paragraph
            && !self.md.in_blockquote_paragraph
            && is_indented_code_line(&self.line.prefix)
        {
            self.md.reset_paragraph();
            return;
        }

        if is_list_item_start(&self.line.prefix) {
            self.md.in_blockquote_paragraph = false;
        } else if self.md.in_blockquote_paragraph {
            return;
        }

        self.md.in_paragraph = true;
        if !self.md.paragraph_tokens_overflowed {
            if self.line.backticks.overflowed {
                self.md.paragraph_tokens_overflowed = true;
                self.md.paragraph_tokens.clear();
                self.limit_exceeded
                    .get_or_insert(LimitExceeded::MaxInlineCodeTokens);
            } else {
                let mut added = Vec::new();
                std::mem::swap(&mut added, &mut self.line.backticks.tokens);
                if !self
                    .md
                    .append_tokens(&added, self.limits.max_inline_code_tokens, true)
                {
                    self.limit_exceeded
                        .get_or_insert(LimitExceeded::MaxInlineCodeTokens);
                }
            }
        }
        self.md.paragraph_offset += line_total_len;
    }

    fn feed_a2ui_partial(&mut self, seg: &str, sink: &mut impl EmitSink) {
        let Mode::InA2ui(state) = self.mode else {
            return;
        };
        let cur_line_existing = &self.hold_buf[state.current_line_buf_start..];
        let could_be_final_close = state.tag_depth == 1
            && cur_line_existing.len() + seg.len() <= MAX_TAG_LINE_BYTES
            && is_concat_tag_line_prefix(cur_line_existing, seg, CLOSE_TAG);
        let projected_payload =
            (self.hold_buf.len() + seg.len()).saturating_sub(state.open_line_len);
        if !could_be_final_close && projected_payload > self.limits.max_block_bytes {
            self.limit_exceeded
                .get_or_insert(LimitExceeded::MaxBlockBytes);
            sink.markdown(state.open_line_start, self.cursor, &self.hold_buf);
            let mut line_matcher = TagLineMatcher::default();
            line_matcher.feed(&self.hold_buf[state.current_line_buf_start..]);
            clear_hold_buf(&mut self.hold_buf);
            self.mode = Mode::OverflowingA2ui {
                tag_depth: state.tag_depth,
                line_matcher,
            };
            self.feed_overflowing_partial(seg, sink);
            return;
        }
        self.hold_buf.push_str(seg);
        self.cursor += seg.len();
    }

    fn finish_a2ui_line(&mut self, eol: &str, sink: &mut impl EmitSink) {
        let Mode::InA2ui(mut state) = self.mode else {
            return;
        };
        let is_open =
            is_standalone_tag_line(&self.hold_buf[state.current_line_buf_start..], OPEN_TAG);
        let is_close = !is_open
            && is_standalone_tag_line(&self.hold_buf[state.current_line_buf_start..], CLOSE_TAG);

        if is_open {
            state.tag_depth += 1;
            self.hold_buf.push_str(eol);
            self.cursor += eol.len();
            if state.tag_depth > self.limits.max_tag_nesting {
                self.limit_exceeded
                    .get_or_insert(LimitExceeded::MaxTagNesting);
                sink.markdown(state.open_line_start, self.cursor, &self.hold_buf);
                clear_hold_buf(&mut self.hold_buf);
                self.mode = Mode::OverflowingA2ui {
                    tag_depth: state.tag_depth,
                    line_matcher: TagLineMatcher::default(),
                };
                return;
            }
            let payload_len = self
                .hold_buf
                .len()
                .saturating_sub(state.open_line_len)
                .saturating_sub(eol.len());
            if payload_len > self.limits.max_block_bytes {
                self.limit_exceeded
                    .get_or_insert(LimitExceeded::MaxBlockBytes);
                sink.markdown(state.open_line_start, self.cursor, &self.hold_buf);
                clear_hold_buf(&mut self.hold_buf);
                self.mode = Mode::OverflowingA2ui {
                    tag_depth: state.tag_depth,
                    line_matcher: TagLineMatcher::default(),
                };
                return;
            }
            state.prev_line_eol_len = eol.len();
            state.current_line_buf_start = self.hold_buf.len();
            self.mode = Mode::InA2ui(state);
            return;
        }

        if is_close {
            state.tag_depth -= 1;
            if state.tag_depth == 0 {
                let buf_payload_start = state.open_line_len;
                let buf_payload_end = state
                    .current_line_buf_start
                    .saturating_sub(state.prev_line_eol_len);
                let payload = &self.hold_buf[buf_payload_start..buf_payload_end];
                let start = state.payload_start;
                let end = start + payload.len();
                let block_index = self.a2ui_block_count;
                sink.a2ui(block_index, start, end, payload);
                self.a2ui_block_count += 1;
                self.cursor += eol.len();
                clear_hold_buf(&mut self.hold_buf);
                self.md = MarkdownContext::default();
                self.mode = Mode::Markdown;
                let can_hold = self.can_start_tag_hold();
                self.line.reset(self.cursor, can_hold);
                return;
            }
            self.hold_buf.push_str(eol);
            self.cursor += eol.len();
            let payload_len = self
                .hold_buf
                .len()
                .saturating_sub(state.open_line_len)
                .saturating_sub(eol.len());
            if payload_len > self.limits.max_block_bytes {
                self.limit_exceeded
                    .get_or_insert(LimitExceeded::MaxBlockBytes);
                sink.markdown(state.open_line_start, self.cursor, &self.hold_buf);
                clear_hold_buf(&mut self.hold_buf);
                self.mode = Mode::OverflowingA2ui {
                    tag_depth: state.tag_depth,
                    line_matcher: TagLineMatcher::default(),
                };
                return;
            }
            state.prev_line_eol_len = eol.len();
            state.current_line_buf_start = self.hold_buf.len();
            self.mode = Mode::InA2ui(state);
            return;
        }

        self.hold_buf.push_str(eol);
        self.cursor += eol.len();
        let payload_len = self
            .hold_buf
            .len()
            .saturating_sub(state.open_line_len)
            .saturating_sub(eol.len());
        if payload_len > self.limits.max_block_bytes {
            self.limit_exceeded
                .get_or_insert(LimitExceeded::MaxBlockBytes);
            sink.markdown(state.open_line_start, self.cursor, &self.hold_buf);
            clear_hold_buf(&mut self.hold_buf);
            self.mode = Mode::OverflowingA2ui {
                tag_depth: state.tag_depth,
                line_matcher: TagLineMatcher::default(),
            };
            return;
        }
        state.prev_line_eol_len = eol.len();
        state.current_line_buf_start = self.hold_buf.len();
        self.mode = Mode::InA2ui(state);
    }

    fn feed_inline_hold_partial(&mut self, seg: &str, sink: &mut impl EmitSink) {
        let Mode::InlineCodeHold(state) = self.mode else {
            return;
        };
        if self.hold_buf.len() + seg.len() > self.limits.max_block_bytes {
            self.limit_exceeded
                .get_or_insert(LimitExceeded::MaxBlockBytes);
            sink.markdown(state.hold_start_offset, self.cursor, &self.hold_buf);
            let tail = self.hold_buf[state.line_start_in_hold..].to_owned();
            clear_hold_buf(&mut self.hold_buf);
            self.line.reset(self.cursor - tail.len(), false);
            self.line.push_segment(&tail);
            self.md.paragraph_tokens_overflowed = true;
            self.md.paragraph_tokens.clear();
            self.mode = Mode::Markdown;
            self.feed_markdown_partial(seg, sink);
            return;
        }
        self.hold_buf.push_str(seg);
        self.cursor += seg.len();
    }

    fn finish_inline_hold_line(&mut self, eol: &str, sink: &mut impl EmitSink) {
        let Mode::InlineCodeHold(mut state) = self.mode else {
            return;
        };
        let line_start = state.line_start_in_hold;
        let line_without_eol = &self.hold_buf[line_start..];
        let interrupts = line_interrupts_paragraph(line_without_eol);

        if interrupts {
            self.hold_buf.push_str(eol);
            self.cursor += eol.len();
            match check_inline_code_cover(
                &self.md.paragraph_tokens,
                state.target_paragraph_pos,
                true,
            ) {
                CoverStatus::CoveredUntil(close_end) => {
                    let rel = close_end.saturating_sub(state.target_paragraph_pos);
                    let split_pos = line_end_at_or_after(&self.hold_buf, rel).min(line_start);
                    let split_abs = state.hold_start_offset + split_pos;
                    if split_pos > 0 {
                        sink.markdown(
                            state.hold_start_offset,
                            split_abs,
                            &self.hold_buf[..split_pos],
                        );
                    }
                    let split_para_pos = state.target_paragraph_pos + split_pos;
                    let mut initial_md = MarkdownContext::default();
                    if split_pos < line_start {
                        initial_md.in_paragraph = true;
                        initial_md.paragraph_offset = split_para_pos;
                        initial_md.paragraph_tokens = self
                            .md
                            .paragraph_tokens
                            .iter()
                            .copied()
                            .filter(|t| t.pos >= close_end && t.pos < split_para_pos)
                            .collect();
                        compact_backtick_tokens(&mut initial_md.paragraph_tokens);
                    }
                    let replayed = self.hold_buf[split_pos..].to_owned();
                    self.replay_slice(&replayed, split_abs, initial_md, false, sink);
                }
                CoverStatus::NotCovered | CoverStatus::Pending => {
                    let replayed = std::mem::take(&mut self.hold_buf);
                    clear_hold_buf(&mut self.hold_buf);
                    self.replay_slice(
                        &replayed,
                        state.hold_start_offset,
                        MarkdownContext::default(),
                        false,
                        sink,
                    );
                }
            }
            return;
        }

        let mut scanner = LineBacktickScanner::default();
        scanner.feed(
            line_without_eol,
            self.md.paragraph_offset,
            self.limits.max_inline_code_tokens,
            false,
        );
        scanner.finish_line(self.limits.max_inline_code_tokens, false);
        self.hold_buf.push_str(eol);
        self.cursor += eol.len();
        self.md.paragraph_offset += self.hold_buf.len() - line_start;
        state.line_start_in_hold = self.hold_buf.len();

        if scanner.overflowed
            || !self
                .md
                .append_tokens(&scanner.tokens, self.limits.max_inline_code_tokens, false)
        {
            self.limit_exceeded
                .get_or_insert(LimitExceeded::MaxInlineCodeTokens);
            sink.markdown(state.hold_start_offset, self.cursor, &self.hold_buf);
            clear_hold_buf(&mut self.hold_buf);
            self.md.paragraph_tokens_overflowed = true;
            self.md.paragraph_tokens.clear();
            self.md.in_paragraph = true;
            self.mode = Mode::Markdown;
            self.line.reset(self.cursor, false);
            return;
        }

        match check_inline_code_cover(&self.md.paragraph_tokens, state.target_paragraph_pos, false)
        {
            CoverStatus::CoveredUntil(close_end) => {
                sink.markdown(state.hold_start_offset, self.cursor, &self.hold_buf);
                clear_hold_buf(&mut self.hold_buf);
                self.md.paragraph_tokens.retain(|t| t.pos >= close_end);
                compact_backtick_tokens(&mut self.md.paragraph_tokens);
                self.md.in_paragraph = true;
                self.mode = Mode::Markdown;
                let can_hold = self.can_start_tag_hold();
                self.line.reset(self.cursor, can_hold);
            }
            CoverStatus::NotCovered => {
                let replayed = std::mem::take(&mut self.hold_buf);
                clear_hold_buf(&mut self.hold_buf);
                self.replay_slice(
                    &replayed,
                    state.hold_start_offset,
                    MarkdownContext::default(),
                    false,
                    sink,
                );
            }
            CoverStatus::Pending => {
                self.mode = Mode::InlineCodeHold(state);
            }
        }
    }

    fn feed_overflowing_partial(&mut self, seg: &str, sink: &mut impl EmitSink) {
        let start = self.cursor;
        self.cursor += seg.len();
        sink.markdown(start, self.cursor, seg);
        if let Mode::OverflowingA2ui { line_matcher, .. } = &mut self.mode {
            line_matcher.feed(seg);
        }
    }

    fn finish_overflowing_line(&mut self, eol: &str, sink: &mut impl EmitSink) {
        let start = self.cursor;
        self.cursor += eol.len();
        if !eol.is_empty() {
            sink.markdown(start, self.cursor, eol);
        }
        let exit_to_markdown = if let Mode::OverflowingA2ui {
            tag_depth,
            line_matcher,
        } = &mut self.mode
        {
            if line_matcher.matches(OPEN_TAG) {
                *tag_depth = tag_depth.saturating_add(1);
            } else if line_matcher.matches(CLOSE_TAG) {
                *tag_depth = tag_depth.saturating_sub(1);
            }
            line_matcher.reset();
            *tag_depth == 0
        } else {
            false
        };
        if exit_to_markdown {
            self.md = MarkdownContext::default();
            self.mode = Mode::Markdown;
            let can_hold = self.can_start_tag_hold();
            self.line.reset(self.cursor, can_hold);
        }
    }

    fn finish_eof(&mut self, sink: &mut impl EmitSink) {
        match self.mode {
            Mode::Markdown => {
                if self.line.holding_candidate_tag && self.line.line_len > 0 {
                    sink.markdown(self.line.line_start_offset, self.cursor, &self.line.prefix);
                }
                self.line.reset(self.cursor, false);
            }
            Mode::InA2ui(state) => {
                let line_without_eol = &self.hold_buf[state.current_line_buf_start..];
                if state.tag_depth == 1 && is_standalone_tag_line(line_without_eol, CLOSE_TAG) {
                    self.finish_a2ui_line("", sink);
                } else {
                    sink.markdown(state.open_line_start, self.cursor, &self.hold_buf);
                    clear_hold_buf(&mut self.hold_buf);
                    self.mode = Mode::Markdown;
                    self.line.reset(self.cursor, false);
                }
            }
            Mode::InlineCodeHold(state) => {
                let line_start = state.line_start_in_hold;
                let line_without_eol = &self.hold_buf[line_start..];
                if !line_without_eol.is_empty() && !line_interrupts_paragraph(line_without_eol) {
                    let mut scanner = LineBacktickScanner::default();
                    scanner.feed(
                        line_without_eol,
                        self.md.paragraph_offset,
                        self.limits.max_inline_code_tokens,
                        false,
                    );
                    scanner.finish_line(self.limits.max_inline_code_tokens, false);
                    if scanner.overflowed
                        || !self.md.append_tokens(
                            &scanner.tokens,
                            self.limits.max_inline_code_tokens,
                            false,
                        )
                    {
                        self.limit_exceeded
                            .get_or_insert(LimitExceeded::MaxInlineCodeTokens);
                        sink.markdown(state.hold_start_offset, self.cursor, &self.hold_buf);
                        clear_hold_buf(&mut self.hold_buf);
                        self.md.paragraph_tokens_overflowed = true;
                        self.md.paragraph_tokens.clear();
                        self.md.in_paragraph = true;
                        self.mode = Mode::Markdown;
                        self.line.reset(self.cursor, false);
                        return;
                    }
                }
                match check_inline_code_cover(
                    &self.md.paragraph_tokens,
                    state.target_paragraph_pos,
                    true,
                ) {
                    CoverStatus::CoveredUntil(close_end) => {
                        let rel = close_end.saturating_sub(state.target_paragraph_pos);
                        let split_pos =
                            line_end_at_or_after(&self.hold_buf, rel).min(self.hold_buf.len());
                        let split_abs = state.hold_start_offset + split_pos;
                        if split_pos > 0 {
                            sink.markdown(
                                state.hold_start_offset,
                                split_abs,
                                &self.hold_buf[..split_pos],
                            );
                        }
                        if split_pos < self.hold_buf.len() {
                            let split_para_pos = state.target_paragraph_pos + split_pos;
                            let mut initial_md = MarkdownContext::default();
                            if split_pos < line_start {
                                initial_md.in_paragraph = true;
                                initial_md.paragraph_offset = split_para_pos;
                                initial_md.paragraph_tokens = self
                                    .md
                                    .paragraph_tokens
                                    .iter()
                                    .copied()
                                    .filter(|t| t.pos >= close_end && t.pos < split_para_pos)
                                    .collect();
                                compact_backtick_tokens(&mut initial_md.paragraph_tokens);
                            }
                            let replayed = self.hold_buf[split_pos..].to_owned();
                            self.replay_slice(&replayed, split_abs, initial_md, true, sink);
                        } else {
                            clear_hold_buf(&mut self.hold_buf);
                            self.md = MarkdownContext::default();
                            self.mode = Mode::Markdown;
                            self.line.reset(self.cursor, false);
                        }
                    }
                    CoverStatus::NotCovered | CoverStatus::Pending => {
                        let replayed = std::mem::take(&mut self.hold_buf);
                        clear_hold_buf(&mut self.hold_buf);
                        self.replay_slice(
                            &replayed,
                            state.hold_start_offset,
                            MarkdownContext::default(),
                            true,
                            sink,
                        );
                    }
                }
            }
            Mode::OverflowingA2ui { .. } | Mode::LimitReached => {}
        }
    }

    fn replay_slice(
        &mut self,
        replayed: &str,
        start_offset: usize,
        initial_md: MarkdownContext,
        finish_after: bool,
        sink: &mut impl EmitSink,
    ) {
        let expected_end = self.cursor;
        clear_hold_buf(&mut self.hold_buf);
        self.md = initial_md;
        self.cursor = start_offset;
        self.pending_cr = false;
        self.mode = if self.limits.max_blocks == 0 {
            Mode::LimitReached
        } else {
            Mode::Markdown
        };
        let can_hold = matches!(self.mode, Mode::Markdown) && self.can_start_tag_hold();
        self.line.reset(start_offset, can_hold);
        self.push_str(replayed, sink);
        if finish_after {
            if self.pending_cr {
                self.pending_cr = false;
                self.finish_line("\r", sink);
            }
            self.finish_eof(sink);
        }
        debug_assert_eq!(self.cursor, expected_end);
    }
}

fn clear_hold_buf(buf: &mut String) {
    buf.clear();
    if buf.capacity() > HOLD_BUF_SHRINK_THRESHOLD {
        buf.shrink_to(0);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CoverStatus {
    CoveredUntil(usize),
    NotCovered,
    Pending,
}

fn compact_backtick_tokens(tokens: &mut Vec<BacktickToken>) {
    let mut i = 0;
    while i < tokens.len() {
        let open_len = tokens[i].open_len;
        if open_len == 0 {
            i += 1;
            continue;
        }
        if let Some(rel) = tokens[i + 1..].iter().position(|t| t.raw_len == open_len) {
            i += 1 + rel + 1;
        } else {
            break;
        }
    }
    if i > 0 {
        tokens.drain(0..i);
    }
}

fn check_inline_code_cover(
    tokens: &[BacktickToken],
    target_pos: usize,
    paragraph_ended: bool,
) -> CoverStatus {
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i].pos >= target_pos {
            return CoverStatus::NotCovered;
        }
        let open_len = tokens[i].open_len;
        if open_len == 0 {
            i += 1;
            continue;
        }
        if let Some(rel) = tokens[i + 1..].iter().position(|t| t.raw_len == open_len) {
            let closer = tokens[i + 1 + rel];
            let close_end = closer.pos + closer.raw_len;
            if close_end > target_pos {
                return CoverStatus::CoveredUntil(close_end);
            }
            i += 1 + rel + 1;
        } else if paragraph_ended {
            i += 1;
        } else {
            return CoverStatus::Pending;
        }
    }
    CoverStatus::NotCovered
}

fn line_end_at_or_after(buf: &str, min_pos: usize) -> usize {
    if min_pos >= buf.len() {
        return buf.len();
    }
    let bytes = buf.as_bytes();
    let mut i = min_pos;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            return i + 1;
        }
        if bytes[i] == b'\r' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                return i + 2;
            }
            return i + 1;
        }
        i += 1;
    }
    buf.len()
}

fn is_horiz_ws(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

fn is_blank_line(prefix: &str, rest_all_ws: bool) -> bool {
    rest_all_ws && prefix.bytes().all(is_horiz_ws)
}

fn leading_spaces_up_to(s: &str, max: usize) -> usize {
    s.bytes().take(max).take_while(|&b| b == b' ').count()
}

fn leading_indent_cols(s: &str) -> usize {
    let mut col = 0;
    for b in s.bytes() {
        match b {
            b' ' => col += 1,
            b'\t' => col += 4 - (col % 4),
            _ => break,
        }
    }
    col
}

fn strip_indent_cols(s: &str, target_cols: usize) -> &str {
    let mut col = 0;
    let bytes = s.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() && col < target_cols {
        match bytes[idx] {
            b' ' => col += 1,
            b'\t' => col += 4 - (col % 4),
            _ => break,
        }
        idx += 1;
    }
    &s[idx..]
}

fn is_standalone_tag_line(line_without_eol: &str, tag: &str) -> bool {
    if line_without_eol.len() > MAX_TAG_LINE_BYTES {
        return false;
    }
    let spaces = leading_spaces_up_to(line_without_eol, 3);
    let rest = &line_without_eol[spaces..];
    rest.strip_prefix(tag)
        .is_some_and(|after| after.bytes().all(is_horiz_ws))
}

fn is_tag_line_prefix(partial: &str, tag: &str) -> bool {
    if partial.len() > MAX_TAG_LINE_BYTES {
        return false;
    }
    let spaces = leading_spaces_up_to(partial, 3);
    let rest = &partial[spaces..];
    if rest.is_empty() {
        return true;
    }
    if rest.len() <= tag.len() {
        tag.starts_with(rest)
    } else {
        rest.strip_prefix(tag)
            .is_some_and(|after| after.bytes().all(is_horiz_ws))
    }
}

fn is_concat_tag_line_prefix(a: &str, b: &str, tag: &str) -> bool {
    let total = a.len() + b.len();
    if total > MAX_TAG_LINE_BYTES {
        return false;
    }
    let mut scratch = String::with_capacity(total);
    scratch.push_str(a);
    scratch.push_str(b);
    is_tag_line_prefix(&scratch, tag)
}

fn parse_fence_open(line: &str, rest_has_backtick: bool) -> Option<(u8, usize)> {
    let spaces = leading_spaces_up_to(line, 3);
    let rest = &line[spaces..];
    let bytes = rest.as_bytes();
    let &ch = bytes.first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = bytes.iter().take_while(|&&b| b == ch).count();
    if len < 3 {
        return None;
    }
    if ch == b'`' && (rest_has_backtick || bytes[len..].contains(&b'`')) {
        return None;
    }
    Some((ch, len))
}

fn is_closing_fence(line: &str, rest_all_ws: bool, fence_ch: u8, min_len: usize) -> bool {
    if !rest_all_ws {
        return false;
    }
    let spaces = leading_spaces_up_to(line, 3);
    let rest = &line[spaces..];
    let bytes = rest.as_bytes();
    let len = bytes.iter().take_while(|&&b| b == fence_ch).count();
    len >= min_len && bytes[len..].iter().all(|&b| is_horiz_ws(b))
}

fn count_blockquote_markers(line: &str) -> usize {
    let mut count = 0;
    let mut rest = line;
    loop {
        let spaces = leading_spaces_up_to(rest, 3);
        let after_spaces = &rest[spaces..];
        let Some(after_gt) = after_spaces.strip_prefix('>') else {
            break;
        };
        count += 1;
        rest = after_gt
            .strip_prefix(' ')
            .or_else(|| after_gt.strip_prefix('\t'))
            .unwrap_or(after_gt);
    }
    count
}

fn strip_blockquote_prefix(line: &str, depth: usize) -> &str {
    let mut rest = line;
    for _ in 0..depth {
        let spaces = leading_spaces_up_to(rest, 3);
        let after_spaces = &rest[spaces..];
        let Some(after_gt) = after_spaces.strip_prefix('>') else {
            return rest;
        };
        rest = after_gt
            .strip_prefix(' ')
            .or_else(|| after_gt.strip_prefix('\t'))
            .unwrap_or(after_gt);
    }
    rest
}

fn parse_blockquote_prefix(line: &str) -> Option<(usize, &str)> {
    let depth = count_blockquote_markers(line);
    if depth == 0 {
        None
    } else {
        Some((depth, strip_blockquote_prefix(line, depth)))
    }
}

fn parse_list_marker_content(line: &str) -> Option<(usize, &str)> {
    let bytes = line.as_bytes();
    let mut idx = 0;
    let mut col = 0;
    while idx < bytes.len() && idx < 3 && bytes[idx] == b' ' {
        idx += 1;
        col += 1;
    }
    if idx >= bytes.len() {
        return None;
    }

    match bytes[idx] {
        b'-' | b'+' | b'*' => {
            idx += 1;
            col += 1;
        }
        b'0'..=b'9' => {
            let start = idx;
            while idx < bytes.len() && bytes[idx].is_ascii_digit() && idx - start < 9 {
                idx += 1;
                col += 1;
            }
            if idx >= bytes.len() || (bytes[idx] != b'.' && bytes[idx] != b')') {
                return None;
            }
            idx += 1;
            col += 1;
        }
        _ => return None,
    }

    if idx >= bytes.len() || !is_horiz_ws(bytes[idx]) {
        return None;
    }
    while idx < bytes.len() && is_horiz_ws(bytes[idx]) {
        if bytes[idx] == b' ' {
            col += 1;
        } else {
            col += 4 - (col % 4);
        }
        idx += 1;
    }
    Some((col, &line[idx..]))
}

fn parse_list_fence_open(line: &str, rest_has_backtick: bool) -> Option<(usize, u8, usize)> {
    let (content_col, after_marker) = parse_list_marker_content(line)?;
    let (ch, len) = parse_fence_open(after_marker, rest_has_backtick)?;
    Some((content_col, ch, len))
}

fn is_list_item_start(line: &str) -> bool {
    parse_list_marker_content(line).is_some()
}

fn is_atx_heading(line: &str) -> bool {
    let spaces = leading_spaces_up_to(line, 3);
    let rest = &line[spaces..];
    let bytes = rest.as_bytes();
    let hashes = bytes.iter().take_while(|&&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return false;
    }
    bytes.get(hashes).is_none_or(|&b| is_horiz_ws(b))
}

fn is_thematic_break(line: &str, rest_all_ws: bool) -> bool {
    if !rest_all_ws {
        return false;
    }
    let spaces = leading_spaces_up_to(line, 3);
    let rest = &line[spaces..];
    let mut marker: Option<u8> = None;
    let mut count = 0usize;
    for b in rest.bytes() {
        if is_horiz_ws(b) {
            continue;
        }
        if b != b'-' && b != b'_' && b != b'*' {
            return false;
        }
        match marker {
            None => {
                marker = Some(b);
                count = 1;
            }
            Some(m) if m == b => count += 1,
            Some(_) => return false,
        }
    }
    count >= 3
}

fn is_indented_code_line(line: &str) -> bool {
    leading_indent_cols(line) >= 4
}

fn line_interrupts_paragraph(line_without_eol: &str) -> bool {
    if line_without_eol.bytes().all(is_horiz_ws) {
        return true;
    }
    if parse_blockquote_prefix(line_without_eol).is_some() {
        return true;
    }
    let check_len = floor_char_boundary(line_without_eol, MAX_TAG_LINE_BYTES);
    let prefix = &line_without_eol[..check_len];
    let rest = &line_without_eol[check_len..];
    let rest_all_ws = rest.bytes().all(is_horiz_ws);
    let rest_has_backtick = rest.as_bytes().contains(&b'`');
    parse_fence_open(prefix, rest_has_backtick).is_some()
        || parse_list_fence_open(prefix, rest_has_backtick).is_some()
        || is_atx_heading(prefix)
        || is_thematic_break(prefix, rest_all_ws)
}
