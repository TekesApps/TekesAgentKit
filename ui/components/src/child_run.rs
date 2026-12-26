//! Strictly read-only `ChildRunSurface` for bounded/subagent execution traces.
//! Never mounts a writable `Composer` or `TextFieldContent` editor.

use crate::AgentLocale;
use crate::ResponsiveWidthMode;
use crate::ids::*;
use crate::transcript::{TranscriptReader, format_transcript_body};
use crate::ui_helpers::{caption_text, icon_button, label_text};
use tekes_agent_presentation::{RunScope, RunSnapshot};
use tekes_ui_controls::{
    ButtonVariant,
    composition::{
        Button, Content, ContentActionKind, ContentActionRecord, ContentHost, StackContent,
        TextContent,
    },
};
use tekes_ui_tokens::{Spacing, proposal::layout::MainAxisDistribution};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChildRunSurfaceStatus {
    Loading,
    Ready,
    Missing(String),
}

#[derive(Clone, Debug)]
pub enum ChildRunIntent {
    LoadEarlier,
    Refresh,
}

#[derive(Debug, Default)]
pub struct ChildRunSurface {
    locale: AgentLocale,
    last_header: String,
    last_status: String,
}

impl ChildRunSurface {
    pub fn new() -> Self {
        Self::with_locale(AgentLocale::En)
    }

    pub fn with_locale(locale: AgentLocale) -> Self {
        Self {
            locale,
            last_header: String::new(),
            last_status: String::new(),
        }
    }

    pub fn set_locale(&mut self, locale: AgentLocale) {
        self.locale = locale;
    }

    pub fn build_content() -> Content {
        Self::build_content_with_locale(AgentLocale::En)
    }

    pub fn build_content_with_locale(locale: AgentLocale) -> Content {
        let header = Content::new(
            CHILD_RUN_HEADER_ID,
            label_text(locale.text("Subagent trace", "子智能体轨迹")),
        );
        let status = Content::new(
            CHILD_RUN_STATUS_ID,
            caption_text(locale.text("Loading…", "正在加载…")),
        );

        let mut earlier_btn = Button::new(locale.text("↑ Earlier", "↑ 更早记录"));
        earlier_btn.set_variant(ButtonVariant::Quiet);
        earlier_btn.set_disabled(true);
        let earlier = Content::new(CHILD_RUN_EARLIER_BTN_ID, earlier_btn);

        let refresh = Content::new(
            CHILD_RUN_REFRESH_BTN_ID,
            icon_button(
                CHILD_RUN_REFRESH_ICON_ID,
                "tekes-refresh",
                locale.text("Refresh trace", "刷新轨迹"),
            ),
        );

        let actions_row = Content::new(
            CHILD_RUN_ACTIONS_ROW_ID,
            StackContent::horizontal(Spacing::Tight.value(), vec![earlier, refresh]),
        );

        let header_row =
            StackContent::horizontal(Spacing::Tight.value(), vec![header, actions_row])
                .with_flexible_child(CHILD_RUN_HEADER_ID)
                .into_content_with_distribution(
                    CHILD_RUN_HEADER_ROW_ID,
                    MainAxisDistribution::SpaceBetween,
                );

        let reader = Content::new(CHILD_RUN_READER_ID, TranscriptReader::new());

        Content::new(
            CHILD_RUN_ROOT_ID,
            StackContent::vertical(Spacing::Regular.value(), vec![header_row, status, reader])
                .with_flexible_child(CHILD_RUN_READER_ID),
        )
        .with_surface("canvas")
        .expect("valid canvas surface")
    }

    pub fn sync(
        &mut self,
        host: &mut ContentHost,
        child_scope: &RunScope,
        status: &ChildRunSurfaceStatus,
        snapshot: &RunSnapshot,
        can_load_earlier: bool,
        _mode: ResponsiveWidthMode,
    ) {
        let header_text = format!(
            "{} · {}",
            self.locale.text("Subagent", "子智能体"),
            child_scope.session_id
        );
        if self.last_header != header_text {
            self.last_header = header_text.clone();
            if let Some(node) = host.get_mut(CHILD_RUN_HEADER_ID)
                && let Some(txt) = node.component_mut::<TextContent>()
            {
                txt.set_text(header_text);
            }
        }

        let status_text = match status {
            ChildRunSurfaceStatus::Loading => self
                .locale
                .text("Loading subagent trace…", "正在加载子智能体轨迹…")
                .to_owned(),
            ChildRunSurfaceStatus::Ready => self.locale.text("Read-only", "只读").to_owned(),
            ChildRunSurfaceStatus::Missing(reason) => {
                format!("{} · {reason}", self.locale.text("Missing", "不可用"))
            }
        };
        if self.last_status != status_text {
            self.last_status = status_text.clone();
            if let Some(node) = host.get_mut(CHILD_RUN_STATUS_ID)
                && let Some(txt) = node.component_mut::<TextContent>()
            {
                txt.set_text(status_text);
            }
        }

        if let Some(node) = host.get_mut(CHILD_RUN_EARLIER_BTN_ID)
            && let Some(btn) = node.component_mut::<Button>()
        {
            let lbl = self.locale.text("↑ Earlier", "↑ 更早记录");
            if btn.label() != lbl {
                btn.set_label(lbl);
            }
            btn.set_disabled(!(can_load_earlier && matches!(status, ChildRunSurfaceStatus::Ready)));
        }

        let body = match status {
            ChildRunSurfaceStatus::Missing(reason) => format!(
                "{}\n{reason}",
                self.locale
                    .text("Subagent trace unavailable:", "子智能体轨迹不可用：")
            ),
            ChildRunSurfaceStatus::Loading if snapshot.transcript.turns.is_empty() => self
                .locale
                .text(
                    "Loading subagent execution history…",
                    "正在加载子智能体执行历史…",
                )
                .to_owned(),
            _ => format_transcript_body(snapshot),
        };

        if let Some(node) = host.get_mut(CHILD_RUN_READER_ID)
            && let Some(reader) = node.component_mut::<TranscriptReader>()
        {
            reader.set_or_update(&child_scope.session_id, &body);
        }
    }

    pub fn handle_actions(&self, records: &[ContentActionRecord]) -> Vec<ChildRunIntent> {
        let mut intents = Vec::new();
        for rec in records {
            if !matches!(rec.action.kind, ContentActionKind::Activate) {
                continue;
            }
            if rec.action.target == CHILD_RUN_EARLIER_BTN_ID {
                intents.push(ChildRunIntent::LoadEarlier);
            } else if rec.action.target == CHILD_RUN_REFRESH_BTN_ID {
                intents.push(ChildRunIntent::Refresh);
            }
        }
        intents
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::base_snapshot;

    #[test]
    fn issue_154_child_run_zh_localizes_chrome_and_preserves_session_id() {
        let mut host = ContentHost::new(ChildRunSurface::build_content_with_locale(
            AgentLocale::ZhHans,
        ))
        .unwrap();
        let mut surface = ChildRunSurface::with_locale(AgentLocale::ZhHans);
        let scope = RunScope::main("ep-1", "subagent-xyz");
        let snap = base_snapshot();
        surface.sync(
            &mut host,
            &scope,
            &ChildRunSurfaceStatus::Ready,
            &snap,
            true,
            ResponsiveWidthMode::Expanded,
        );
        assert_eq!(
            host.get(CHILD_RUN_HEADER_ID)
                .unwrap()
                .component::<TextContent>()
                .unwrap()
                .text(),
            "子智能体 · subagent-xyz"
        );
        assert_eq!(
            host.get(CHILD_RUN_STATUS_ID)
                .unwrap()
                .component::<TextContent>()
                .unwrap()
                .text(),
            "只读"
        );
        assert_eq!(
            host.get(CHILD_RUN_EARLIER_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .label(),
            "↑ 更早记录"
        );
    }
}
