use tekes_agent_presentation::a2ui::{
    CLOSE_TAG, DEFAULT_MAX_BLOCK_BYTES, IncrementalSplitter, LimitExceeded, OPEN_TAG, OwnedPart,
    Part, PartKind, ReplyStream, SplitLimits, StreamEvent, coalesce_events, split_reply,
    split_reply_with_limits, split_spans,
};

fn is_subslice(haystack: &str, needle: &str) -> bool {
    let base = haystack.as_ptr() as usize;
    let start = needle.as_ptr() as usize;
    let end = start + needle.len();
    start >= base && end <= base + haystack.len()
}

fn owned_parts(parts: Vec<Part<'_>>) -> Vec<OwnedPart> {
    parts
        .into_iter()
        .map(|part| match part {
            Part::Markdown(text) => OwnedPart::Markdown(text.to_owned()),
            Part::A2ui(raw_json) => OwnedPart::A2ui(raw_json.to_owned()),
        })
        .collect()
}

const TICKET_CREATE_JSON: &str = r#"{"version":"1.0","createSurface":{"surfaceId":"ticket_form_1","catalogId":"https://tekes.app/a2ui/v1_0/catalogs/basic-core-v1/catalog.json","sendDataModel":true,"dataModel":{"ticket":{"summary":"","priority":["normal"],"urgent":false}},"components":[{"id":"root","component":"Column","children":["summary_input","submit_btn"]},{"id":"summary_input","component":"TextField","label":"工单摘要","value":{"@path":"/ticket/summary"}},{"id":"submit_label","component":"Text","text":"提交工单"},{"id":"submit_btn","component":"Button","child":"submit_label","action":{"event":{"name":"submitTicket","context":{"summary":{"@path":"/ticket/summary"}}}}}]}}"#;

const TICKET_UPDATE_JSON: &str = r#"{"version":"1.0","updateDataModel":{"surfaceId":"ticket_form_1","path":"/ticket/priority","value":["high"]}}"#;

const TICKET_DELETE_JSON: &str =
    r#"{"version":"1.0","deleteSurface":{"surfaceId":"ticket_form_1"}}"#;

#[test]
fn empty_and_plain_markdown_replies() {
    assert!(split_reply("", false).is_empty());
    assert!(split_reply("", true).is_empty());

    let plain = "你好，这里只有普通 **Markdown** 回复。\n\n- 第一项\n- 第二项\n";
    let live = split_reply(plain, false);
    let settled = split_reply(plain, true);
    assert_eq!(live, vec![Part::Markdown(plain)]);
    assert_eq!(settled, vec![Part::Markdown(plain)]);
    let Part::Markdown(slice) = settled[0] else {
        panic!("expected markdown slice");
    };
    assert!(is_subslice(plain, slice));
}

#[test]
fn single_and_multi_block_with_prose_and_crlf() {
    let reply = format!(
        "请填写工单摘要：\r\n   {OPEN_TAG}  \t\r\n{TICKET_CREATE_JSON}\r\n {CLOSE_TAG}\t\r\n\
         {OPEN_TAG}\n{TICKET_UPDATE_JSON}\n{CLOSE_TAG}\n\n\
         {OPEN_TAG}\r\n{{\r\n  \"version\": \"1.0\",\r\n  \"deleteSurface\": {{\"surfaceId\": \"ticket_form_1\"}}\r\n}}\r\n{CLOSE_TAG}\r\n\
         提交后会继续回复。"
    );

    let parts = split_reply(&reply, true);
    assert_eq!(
        parts,
        vec![
            Part::Markdown("请填写工单摘要：\r\n"),
            Part::A2ui(TICKET_CREATE_JSON),
            Part::A2ui(TICKET_UPDATE_JSON),
            Part::Markdown("\n"),
            Part::A2ui(
                "{\r\n  \"version\": \"1.0\",\r\n  \"deleteSurface\": {\"surfaceId\": \"ticket_form_1\"}\r\n}"
            ),
            Part::Markdown("提交后会继续回复。"),
        ]
    );

    for part in parts {
        let slice = match part {
            Part::Markdown(s) | Part::A2ui(s) => s,
        };
        assert!(is_subslice(&reply, slice));
    }

    let simple = format!("{OPEN_TAG}\n{TICKET_DELETE_JSON}\n{CLOSE_TAG}");
    let spans = split_spans(&simple, true, SplitLimits::default());
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].kind, PartKind::A2ui);
    assert_eq!(spans[0].slice(&simple), Part::A2ui(TICKET_DELETE_JSON));
}

#[test]
fn raw_json_preserved_verbatim_and_invalid_closed_blocks_never_swallowed() {
    let duplicate_keys = r#"{"version":"1.0","version":"1.0","createSurface":{}}"#;
    let malformed = "{broken json";
    let unclosed_str = r#"{"text":"missing quote"#;
    let tricky_str = r#"{"code":"```md\n</a2ui-json>\n<a2ui-json>\n\"escaped\"\\slash"}"#;

    let reply = format!(
        "前文\n\
         {OPEN_TAG}\n{duplicate_keys}\n{CLOSE_TAG}\n\
         {OPEN_TAG}\n{malformed}\n{CLOSE_TAG}\n\
         {OPEN_TAG}\n{CLOSE_TAG}\n\
         {OPEN_TAG}\n   \t  \n{CLOSE_TAG}\n\
         {OPEN_TAG}\n{unclosed_str}\n{CLOSE_TAG}\n\
         {OPEN_TAG}\n{tricky_str}\n{CLOSE_TAG}\n\
         后文正常显示。"
    );

    let parts = split_reply(&reply, true);
    assert_eq!(
        parts,
        vec![
            Part::Markdown("前文\n"),
            Part::A2ui(duplicate_keys),
            Part::A2ui(malformed),
            Part::A2ui(""),
            Part::A2ui("   \t  "),
            Part::A2ui(unclosed_str),
            Part::A2ui(tricky_str),
            Part::Markdown("后文正常显示。"),
        ]
    );
}

#[test]
fn markdown_fences_and_nested_fences_suppress_a2ui() {
    let reply = format!(
        "````markdown\n\
         ```\n{OPEN_TAG}\n{{\"ignored\":1}}\n{CLOSE_TAG}\n```\n\
         ````\n\
         ~~~~text\n\
         ~~~\n{OPEN_TAG}\n{{\"ignored\":2}}\n{CLOSE_TAG}\n~~~\n\
         ~~~~\n\
         ```text\n\
         ```fake-close\n\
         {OPEN_TAG}\n{{\"ignored\":3}}\n{CLOSE_TAG}\n\
         ~~~\n\
         ```\n\
         ```inline``` 不是围栏\n\
         {OPEN_TAG}\n{{\"real\":1}}\n{CLOSE_TAG}\n\
         ```\n\
         {OPEN_TAG}\n{{\"unclosed_fence\":true}}\n{CLOSE_TAG}\n"
    );

    let parts = split_reply(&reply, true);
    assert_eq!(parts.len(), 3);
    assert!(matches!(parts[0], Part::Markdown(_)));
    assert_eq!(parts[1], Part::A2ui(r#"{"real":1}"#));
    assert!(matches!(
        parts[2],
        Part::Markdown(tail) if tail.contains("unclosed_fence")
    ));
}

#[test]
fn four_space_and_tab_indented_code_suppresses_a2ui() {
    let reply = format!(
        "    {OPEN_TAG}\n    {{\"ignored\":1}}\n    {CLOSE_TAG}\n\
         \t{OPEN_TAG}\n\t{{\"ignored\":2}}\n\t{CLOSE_TAG}\n\
          \t{OPEN_TAG}\n  \t{{\"ignored\":3}}\n  \t{CLOSE_TAG}\n\
         \n    ```\n    `unclosed inside indented code\n\n\
         {OPEN_TAG}\n{{\"after_indented\":true}}\n{CLOSE_TAG}\n"
    );

    let parts = split_reply(&reply, true);
    assert_eq!(parts.len(), 2);
    assert!(matches!(parts[0], Part::Markdown(_)));
    assert_eq!(parts[1], Part::A2ui(r#"{"after_indented":true}"#));
}

#[test]
fn inline_code_spans_single_multiline_and_nested() {
    let same_line_prefix = format!("示例 `{OPEN_TAG}` 保持文本。\n");
    let same_line = format!("{same_line_prefix}{OPEN_TAG}\n{{\"ok\":1}}\n{CLOSE_TAG}\n");
    assert_eq!(
        split_reply(&same_line, true),
        vec![Part::Markdown(&same_line_prefix), Part::A2ui(r#"{"ok":1}"#),]
    );

    let multiline_single = format!("`开始\n{OPEN_TAG}\n{{\"suppressed\":1}}\n{CLOSE_TAG}\n结束`\n");
    assert_eq!(
        split_reply(&multiline_single, true),
        vec![Part::Markdown(&multiline_single)]
    );
    let mut ms_stream = IncrementalSplitter::new();
    let mut ms_events = Vec::new();
    for ch in multiline_single.chars() {
        let mut buf = [0u8; 4];
        ms_stream.push_str_into(ch.encode_utf8(&mut buf), &mut ms_events);
        assert!(
            ms_events
                .iter()
                .all(|e| matches!(e, StreamEvent::Markdown(_)))
        );
    }
    ms_events.extend(ms_stream.finish());
    assert_eq!(
        coalesce_events(ms_events),
        vec![OwnedPart::Markdown(multiline_single.clone())]
    );

    let multiline_single_eof =
        format!("`开始\n{OPEN_TAG}\n{{\"suppressed\":1}}\n{CLOSE_TAG}\n结束`");
    assert_eq!(
        split_reply(&multiline_single_eof, true),
        vec![Part::Markdown(&multiline_single_eof)]
    );

    let multiline_double = format!(
        "``开始\n`\n{OPEN_TAG}\n{{\"suppressed\":2}}\n{CLOSE_TAG}\n`\n结束``\n{OPEN_TAG}\n{{\"ok\":2}}\n{CLOSE_TAG}\n"
    );
    let parts = split_reply(&multiline_double, true);
    assert_eq!(parts.len(), 2);
    assert!(matches!(parts[0], Part::Markdown(_)));
    assert_eq!(parts[1], Part::A2ui(r#"{"ok":2}"#));

    let nested_fallback =
        format!("``unclosed\n`\n{OPEN_TAG}\n{{\"suppressed\":3}}\n{CLOSE_TAG}\n`\n");
    assert_eq!(
        split_reply(&nested_fallback, true),
        vec![Part::Markdown(&nested_fallback)]
    );

    let blank_resets = format!("`unclosed\n{OPEN_TAG}\n{{\"ok\":3}}\n{CLOSE_TAG}\n\n继续");
    assert_eq!(
        split_reply(&blank_resets, true),
        vec![
            Part::Markdown("`unclosed\n"),
            Part::A2ui(r#"{"ok":3}"#),
            Part::Markdown("\n继续"),
        ]
    );

    let closed_inside_payload = format!("`open\n{OPEN_TAG}\n{{\"tick\":\"`\"}}\n{CLOSE_TAG}\n后文");
    assert_eq!(
        split_reply(&closed_inside_payload, true),
        vec![Part::Markdown(&closed_inside_payload)]
    );

    let crowded_closer =
        format!("`open\n{OPEN_TAG}\n{{\"suppressed\":4}}\n{CLOSE_TAG}\n` `a` `b` `c`\n");
    let crowded_limits = SplitLimits {
        max_inline_code_tokens: 4,
        ..SplitLimits::default()
    };
    assert_eq!(
        split_reply_with_limits(&crowded_closer, true, crowded_limits),
        vec![Part::Markdown(&crowded_closer)]
    );
}

#[test]
fn blockquotes_nested_lazy_continuation_and_fences() {
    let reply = format!(
        "> {OPEN_TAG}\n> {{\"quoted\":1}}\n> {CLOSE_TAG}\n\
         > > {OPEN_TAG}\n> > {{\"nested_quote\":1}}\n> > {CLOSE_TAG}\n\
         {OPEN_TAG}\n{{\"lazy\":1}}\n{CLOSE_TAG}\n\
         ---\n\
         {OPEN_TAG}\n{{\"after_hr\":1}}\n{CLOSE_TAG}\n\
         > 另一段\n\
         # 标题结束引用\n\
         {OPEN_TAG}\n{{\"after_heading\":1}}\n{CLOSE_TAG}\n\
         > ```\n> code\n\
         {OPEN_TAG}\n{{\"exit_bq_fence\":1}}\n{CLOSE_TAG}\n"
    );

    let parts = split_reply(&reply, true);
    let a2ui_items: Vec<&str> = parts
        .iter()
        .filter_map(|p| match p {
            Part::A2ui(raw) => Some(*raw),
            Part::Markdown(_) => None,
        })
        .collect();
    assert_eq!(
        a2ui_items,
        vec![
            r#"{"after_hr":1}"#,
            r#"{"after_heading":1}"#,
            r#"{"exit_bq_fence":1}"#,
        ]
    );
}

#[test]
fn escapes_nested_tags_lists_and_standalone_tag_rules() {
    let reply = format!(
        "\\{OPEN_TAG}\n\
         \\\\{OPEN_TAG}\n\
         \\`不是代码跨度\n\
         \\```\n\
         \\~~~\n\
         `a\\` 已闭合\n\
         {OPEN_TAG}\n{{\"after_escapes\":1}}\n{CLOSE_TAG}\n\
         {OPEN_TAG}\n{OPEN_TAG}\n{{\"nested\":1}}\n{CLOSE_TAG}\n{CLOSE_TAG}\n\
         - ```text\n  code\n{OPEN_TAG}\n{{\"after_list_fence\":1}}\n{CLOSE_TAG}\n\
         - 普通列表项\n\
         {OPEN_TAG}\n{{\"after_list\":1}}\n{CLOSE_TAG}\n\
         {OPEN_TAG}{{}}{CLOSE_TAG}\n\
         prefix {OPEN_TAG}\n\
         {CLOSE_TAG} extra\n\
         <A2UI-JSON>\n{{}}\n</A2UI-JSON>\n\
         {CLOSE_TAG}\n"
    );

    let nested_payload = format!("{OPEN_TAG}\n{{\"nested\":1}}\n{CLOSE_TAG}");
    let parts = split_reply(&reply, true);
    let a2ui_items: Vec<&str> = parts
        .iter()
        .filter_map(|p| match p {
            Part::A2ui(raw) => Some(*raw),
            Part::Markdown(_) => None,
        })
        .collect();
    assert_eq!(
        a2ui_items,
        vec![
            r#"{"after_escapes":1}"#,
            nested_payload.as_str(),
            r#"{"after_list_fence":1}"#,
            r#"{"after_list":1}"#,
        ]
    );

    let unbalanced_nested =
        format!("{OPEN_TAG}\n{OPEN_TAG}\n{{\"unbalanced\":1}}\n{CLOSE_TAG}\n后文");
    assert_eq!(
        split_reply(&unbalanced_nested, true),
        vec![Part::Markdown(&unbalanced_nested)]
    );
}

#[test]
fn streaming_tail_hold_and_cancellation() {
    let mut splitter = IncrementalSplitter::new();
    assert!(splitter.push_str("<a2ui").is_empty());
    assert!(splitter.has_pending_tail());
    assert!(splitter.push_str("-json>\n{\"a\":1}\n").is_empty());
    assert!(splitter.has_pending_tail());
    // Closing tag without trailing newline stays held until newline or finish().
    assert!(splitter.push_str("</a2ui-json>").is_empty());
    assert!(splitter.has_pending_tail());

    let done = splitter.finish();
    assert!(!splitter.has_pending_tail());
    assert!(splitter.is_finished());
    assert_eq!(
        coalesce_events(done),
        vec![OwnedPart::A2ui(r#"{"a":1}"#.into())]
    );

    let mut diverging = IncrementalSplitter::new();
    assert!(diverging.push_str("<a").is_empty());
    assert!(diverging.has_pending_tail());
    let released = diverging.push_str(" href=\"x\">link</a>");
    assert!(!diverging.has_pending_tail());
    assert_eq!(
        coalesce_events(released),
        vec![OwnedPart::Markdown("<a href=\"x\">link</a>".into())]
    );

    let mut cancelled = IncrementalSplitter::new();
    assert!(
        !cancelled
            .push_str("前文\n<a2ui-json>\n{\"half\":")
            .is_empty()
    );
    assert!(cancelled.has_pending_tail());
    let tail = cancelled.cancel();
    assert!(cancelled.is_finished());
    assert!(!cancelled.has_pending_tail());
    assert_eq!(
        coalesce_events(tail),
        vec![OwnedPart::Markdown("<a2ui-json>\n{\"half\":".into())]
    );
}

#[test]
fn incremental_streaming_equivalence_every_char_and_every_byte() {
    let corpus = format!(
        "你好😀！\r\n\
         {OPEN_TAG}\r\n{TICKET_CREATE_JSON}\r\n{CLOSE_TAG}\r\n\
         ````md\n```\n{OPEN_TAG}\n{{\"fenced\":true}}\n{CLOSE_TAG}\n```\n````\n\
             {OPEN_TAG}\n    {{\"indented\":true}}\n    {CLOSE_TAG}\n\
         `inline\n{OPEN_TAG}\n{{\"span\":true}}\n{CLOSE_TAG}\nend`\n\
         > {OPEN_TAG}\n> {{\"quoted\":true}}\n> {CLOSE_TAG}\n\
         ---\n\
         \\{OPEN_TAG}\n\
         {OPEN_TAG}\n{{\"dup\":1,\"dup\":2}}\n{CLOSE_TAG}\n\
         {OPEN_TAG}\n{{broken\n{CLOSE_TAG}\n\
         {OPEN_TAG}\n{OPEN_TAG}\n{{\"nest\":1}}\n{CLOSE_TAG}\n{CLOSE_TAG}\n\
         尾部正常中文😀。\r\n\
         {OPEN_TAG}\n{{\"tail_unclosed\":true}}"
    );

    let mut char_splitter = IncrementalSplitter::new();
    let mut char_events = Vec::new();
    for (idx, ch) in corpus.char_indices() {
        let mut buf = [0u8; 4];
        let seg = ch.encode_utf8(&mut buf);
        char_splitter.push_str_into(seg, &mut char_events);
        let end = idx + seg.len();
        assert_eq!(
            coalesce_events(char_events.clone()),
            owned_parts(split_reply(&corpus[..end], false)),
            "mismatch at char boundary {end}"
        );
    }
    char_events.extend(char_splitter.finish());
    let expected_settled = owned_parts(split_reply(&corpus, true));
    assert_eq!(coalesce_events(char_events), expected_settled);

    for step in [1usize, 2, 3, 7] {
        let mut byte_splitter = IncrementalSplitter::new();
        let mut byte_events = Vec::new();
        for chunk in corpus.as_bytes().chunks(step) {
            byte_events.extend(byte_splitter.push_bytes(chunk).unwrap());
        }
        byte_events.extend(byte_splitter.finish_bytes().unwrap());
        assert_eq!(
            coalesce_events(byte_events),
            expected_settled,
            "byte chunk step {step} mismatch"
        );
    }

    let mut bad_utf8 = IncrementalSplitter::new();
    assert!(bad_utf8.push_bytes(&[0xE4, 0xB8, 0xFF]).is_err());

    let mut truncated_utf8 = IncrementalSplitter::new();
    assert!(truncated_utf8.push_bytes(&[0xF0, 0x9F]).unwrap().is_empty());
    assert!(truncated_utf8.finish_bytes().is_err());
}

#[test]
fn reply_stream_monotonic_sync_and_settled_rewrite() {
    let part1 = format!("前文\n{OPEN_TAG}\n");
    let part2 = format!("{TICKET_CREATE_JSON}\n{CLOSE_TAG}\n");
    let full = format!("{part1}{part2}完成");

    let mut stream = ReplyStream::new();
    let s1 = stream.sync(&part1, false);
    assert!(s1.changed);
    assert!(!s1.rewritten);
    assert_eq!(s1.revision, 0);

    let same = stream.sync(&part1, false);
    assert!(!same.changed);
    assert!(!same.rewritten);
    assert_eq!(same.revision, 0);

    let s2 = stream.sync(&full, true);
    assert!(s2.changed);
    assert!(!s2.rewritten);
    assert_eq!(s2.revision, 0);
    assert!(stream.is_settled());
    assert_eq!(stream.parts(), split_reply(&full, true));

    let corrected = format!("已更正\n{OPEN_TAG}\n{TICKET_DELETE_JSON}\n{CLOSE_TAG}");
    let rewrite = stream.sync(&corrected, true);
    assert!(rewrite.changed);
    assert!(rewrite.rewritten);
    assert_eq!(rewrite.revision, 1);
    assert_eq!(stream.parts(), split_reply(&corrected, true));

    let reopened = stream.sync(&corrected, false);
    assert!(reopened.changed);
    assert!(reopened.rewritten);
    assert_eq!(reopened.revision, 2);
}

#[test]
fn bounded_limits_and_constant_memory_under_overflow() {
    let exact_limits = SplitLimits {
        max_block_bytes: 5,
        max_blocks: 2,
        max_tag_nesting: 2,
        max_inline_code_tokens: 4,
    };

    let exact_fit = format!("{OPEN_TAG}\n12345\n{CLOSE_TAG}");
    let mut exact = IncrementalSplitter::with_limits(exact_limits);
    let mut events = Vec::new();
    for b in exact_fit.as_bytes() {
        events.extend(exact.push_bytes(std::slice::from_ref(b)).unwrap());
    }
    events.extend(exact.finish_bytes().unwrap());
    assert_eq!(
        coalesce_events(events),
        vec![OwnedPart::A2ui("12345".into())]
    );
    assert_eq!(exact.limit_exceeded(), None);

    let big_body = "x".repeat(50_000);
    let overflow_reply =
        format!("{OPEN_TAG}\n{big_body}\n{CLOSE_TAG}\n{OPEN_TAG}\n12345\n{CLOSE_TAG}\n");
    let mut bounded = IncrementalSplitter::with_limits(exact_limits);
    let mut out = Vec::new();
    let mut max_buffered = 0usize;
    for chunk in overflow_reply.as_bytes().chunks(257) {
        out.extend(bounded.push_bytes(chunk).unwrap());
        max_buffered = max_buffered.max(bounded.buffered_bytes());
    }
    out.extend(bounded.finish_bytes().unwrap());
    assert_eq!(bounded.limit_exceeded(), Some(LimitExceeded::MaxBlockBytes));
    assert!(max_buffered < 2_048);
    assert_eq!(
        coalesce_events(out)
            .into_iter()
            .filter(|p| matches!(p, OwnedPart::A2ui(_)))
            .collect::<Vec<_>>(),
        vec![OwnedPart::A2ui("12345".into())]
    );

    let two_blocks = format!("{OPEN_TAG}\n1\n{CLOSE_TAG}\n{OPEN_TAG}\n2\n{CLOSE_TAG}\n");
    let mut two = IncrementalSplitter::with_limits(exact_limits);
    let _ = two.push_str(&two_blocks);
    let _ = two.finish();
    assert_eq!(two.a2ui_block_count(), 2);
    assert_eq!(two.limit_exceeded(), None);

    let three_blocks = format!("{two_blocks}{OPEN_TAG}\n3\n{CLOSE_TAG}\n");
    let mut three = IncrementalSplitter::with_limits(exact_limits);
    let mut three_events = three.push_str(&three_blocks);
    three_events.extend(three.finish());
    assert_eq!(three.a2ui_block_count(), 2);
    assert_eq!(three.limit_exceeded(), Some(LimitExceeded::MaxBlocks));

    let zero_limits = SplitLimits {
        max_blocks: 0,
        ..SplitLimits::default()
    };
    let sample = format!("{OPEN_TAG}\n{{}}\n{CLOSE_TAG}");
    assert_eq!(
        split_reply_with_limits(&sample, true, zero_limits),
        vec![Part::Markdown(&sample)]
    );

    let nested_too_deep =
        format!("{OPEN_TAG}\n{OPEN_TAG}\n{OPEN_TAG}\n1\n{CLOSE_TAG}\n{CLOSE_TAG}\n{CLOSE_TAG}");
    let mut nesting = IncrementalSplitter::with_limits(SplitLimits {
        max_block_bytes: DEFAULT_MAX_BLOCK_BYTES,
        max_blocks: 4,
        max_tag_nesting: 2,
        max_inline_code_tokens: 8,
    });
    let mut nest_events = nesting.push_str(&nested_too_deep);
    nest_events.extend(nesting.finish());
    assert_eq!(nesting.limit_exceeded(), Some(LimitExceeded::MaxTagNesting));
    assert_eq!(
        coalesce_events(nest_events),
        vec![OwnedPart::Markdown(nested_too_deep)]
    );

    let closed_spans = "`a` ".repeat(200);
    let after_closed = format!("{closed_spans}\n{OPEN_TAG}\n1\n{CLOSE_TAG}\n");
    let mut closed_ok = IncrementalSplitter::with_limits(exact_limits);
    let mut closed_events = closed_ok.push_str(&after_closed);
    closed_events.extend(closed_ok.finish());
    assert_eq!(closed_ok.limit_exceeded(), None);
    assert_eq!(closed_ok.a2ui_block_count(), 1);

    let unclosed_many = "` `` ``` ```` `````".to_owned();
    let recover = format!("{unclosed_many}\n\n{OPEN_TAG}\n1\n{CLOSE_TAG}\n");
    let mut rec = IncrementalSplitter::with_limits(exact_limits);
    let mut rec_events = rec.push_str(&recover);
    rec_events.extend(rec.finish());
    assert_eq!(
        rec.limit_exceeded(),
        Some(LimitExceeded::MaxInlineCodeTokens)
    );
    assert_eq!(rec.a2ui_block_count(), 1);
}
