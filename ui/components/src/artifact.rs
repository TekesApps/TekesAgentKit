//! Artifact Viewer surface aligned with Tekes: compact breadcrumb/path header with
//! transparent icon actions (Quote / Attach / Reload), hairline separator, and borderless
//! code, Markdown, image, or diagnostic preview.

use crate::AgentLocale;
use crate::ResponsiveWidthMode;
use crate::ids::*;
use crate::ui_helpers::{card_panel, icon_button, label_text, secondary_text};
use std::ops::Range;
use tekes_ui_controls::{
    ButtonVariant, ScrollArea,
    composition::{
        Button, Content, ContentActionKind, ContentActionRecord, ContentHost, ImageContent,
        ImageLoadOutcome, ImageLoadRequest, ImageLoadStatus, ImageSemantics, RichContent,
        RichDocument, ScrollContent, SeparatorContent, StackContent, TextContent, TextFieldContent,
        TextViewport,
    },
    layout::Insets,
};
use tekes_ui_scene::Size;
use tekes_ui_tokens::{Spacing, proposal::layout::MainAxisDistribution};

const MAX_TRUNCATED_PREVIEW_DISPLAY_BYTES: usize = 4 * 1024;

fn bounded_truncated_preview(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ArtifactTransferStatus {
    #[default]
    None,
    Available,
    InProgress,
    Completed {
        file_path: String,
        size: u64,
        revision: String,
    },
    Cancelled(String),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ArtifactViewKind {
    Empty,
    Loading,
    CodeText { text: String, language: String },
    Markdown(String),
    Image { width: u32, height: u32 },
    Binary { size: u64 },
    Truncated { preview_text: String, size: u64 },
    Error(String),
    CustomHandled { summary_label: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArtifactViewModel {
    pub connection_id: String,
    pub workspace_id: String,
    pub path: String,
    pub revision: String,
    pub quote_status_badge: Option<String>,
    pub kind: ArtifactViewKind,
    pub transfer: ArtifactTransferStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArtifactIntent {
    QuoteSelection {
        path: String,
        revision: String,
        utf16_start: u64,
        utf16_len: u64,
        field_text: String,
    },
    AttachFile(String),
    Reload(String),
    DownloadFullFile(String),
    CancelDownload(String),
    ReleaseTransfer(String),
}

pub struct ArtifactViewerSurface {
    locale: AgentLocale,
    last_render_sig: String,
    pending_image_request: Option<ImageLoadRequest>,
    last_image_identity: Option<(String, u64)>,
}

impl std::fmt::Debug for ArtifactViewerSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArtifactViewerSurface")
            .field("last_render_sig", &self.last_render_sig)
            .finish_non_exhaustive()
    }
}

impl Default for ArtifactViewerSurface {
    fn default() -> Self {
        Self::new()
    }
}

impl ArtifactViewerSurface {
    pub fn new() -> Self {
        Self::with_locale(AgentLocale::En)
    }

    pub fn with_locale(locale: AgentLocale) -> Self {
        Self {
            locale,
            last_render_sig: String::new(),
            pending_image_request: None,
            last_image_identity: None,
        }
    }

    pub fn set_locale(&mut self, locale: AgentLocale) {
        self.locale = locale;
    }

    pub fn build_content() -> Content {
        Self::build_content_with_locale(AgentLocale::En)
    }

    pub fn build_content_with_locale(locale: AgentLocale) -> Content {
        let quote_btn = icon_button(
            ARTIFACT_QUOTE_ICON_ID,
            "tekes-quote",
            locale.text("Quote selection to conversation", "引用选中内容到对话"),
        );
        let attach_btn = icon_button(
            ARTIFACT_ATTACH_ICON_ID,
            "tekes-attach",
            locale.text("Attach file to conversation", "将文件添加为附件"),
        );
        let reload_btn = icon_button(
            ARTIFACT_RELOAD_ICON_ID,
            "tekes-refresh",
            locale.text("Reload file", "重新加载文件"),
        );

        let actions = Content::new(
            ARTIFACT_ACTIONS_ROW_ID,
            StackContent::horizontal(
                Spacing::Micro.value(),
                vec![
                    Content::new(ARTIFACT_QUOTE_BTN_ID, quote_btn),
                    Content::new(ARTIFACT_ATTACH_BTN_ID, attach_btn),
                    Content::new(ARTIFACT_RELOAD_BTN_ID, reload_btn),
                ],
            ),
        );

        let header_row = StackContent::horizontal(
            Spacing::Tight.value(),
            vec![
                Content::new(
                    ARTIFACT_HEADER_ID,
                    label_text(locale.text("Artifact", "产物")),
                ),
                actions,
            ],
        )
        .with_flexible_child(ARTIFACT_HEADER_ID)
        .into_content_with_distribution(ARTIFACT_HEADER_ROW_ID, MainAxisDistribution::SpaceBetween);

        let body_slot = Content::new(
            ARTIFACT_BODY_SLOT_ID,
            StackContent::vertical(
                Spacing::Regular.value(),
                vec![Content::new(
                    ARTIFACT_DIAG_TEXT_ID,
                    secondary_text(locale.text(
                        "Select a file from Files or Summary to preview.",
                        "从文件或摘要中选择一个文件进行预览。",
                    )),
                )],
            )
            .with_flexible_child(ARTIFACT_BODY_SCROLL_ID),
        );

        Content::new(
            ARTIFACT_ROOT_ID,
            StackContent::vertical(
                Spacing::Regular.value(),
                vec![
                    header_row,
                    Content::new(ARTIFACT_SEP_ID, SeparatorContent::default()),
                    body_slot,
                ],
            )
            .with_flexible_child(ARTIFACT_BODY_SLOT_ID),
        )
        .with_surface("canvas")
        .expect("valid canvas surface")
    }

    pub fn sync_with_custom_body(
        &mut self,
        host: &mut ContentHost,
        model: &ArtifactViewModel,
        custom_body: Option<Content>,
        _width_mode: ResponsiveWidthMode,
    ) {
        if let Some(header) = host
            .get_mut(ARTIFACT_HEADER_ID)
            .and_then(|c| c.component_mut::<TextContent>())
        {
            let badge = model
                .quote_status_badge
                .as_deref()
                .map(|b| format!(" · {b}"))
                .unwrap_or_default();
            if model.path.is_empty() {
                header.set_text(self.locale.text("Artifact", "产物"));
            } else {
                header.set_text(format!("{}{badge}", model.path));
            }
        }

        let sig = format!("{:?}|", self.locale)
            + &match &model.kind {
                ArtifactViewKind::Empty => {
                    format!("empty:{}:{}", model.connection_id, model.workspace_id)
                }
                ArtifactViewKind::Loading => {
                    format!(
                        "loading:{}:{}:{}:{:?}",
                        model.connection_id, model.workspace_id, model.path, model.transfer
                    )
                }
                ArtifactViewKind::CodeText { text, language } => {
                    format!(
                        "code:{}:{}:{}:{}:{language}:{}:{}:{:?}",
                        model.connection_id,
                        model.workspace_id,
                        model.path,
                        model.revision,
                        text.len(),
                        text,
                        model.transfer
                    )
                }
                ArtifactViewKind::Markdown(md) => {
                    format!(
                        "md:{}:{}:{}:{}:{}:{}:{:?}",
                        model.connection_id,
                        model.workspace_id,
                        model.path,
                        model.revision,
                        md.len(),
                        md,
                        model.transfer
                    )
                }
                ArtifactViewKind::Image { width, height } => {
                    format!(
                        "img:{}:{}:{}:{}:{width}x{height}:{:?}",
                        model.connection_id,
                        model.workspace_id,
                        model.path,
                        model.revision,
                        model.transfer
                    )
                }
                ArtifactViewKind::Binary { size } => {
                    format!(
                        "bin:{}:{}:{}:{}:{size}:{:?}",
                        model.connection_id,
                        model.workspace_id,
                        model.path,
                        model.revision,
                        model.transfer
                    )
                }
                ArtifactViewKind::Truncated { size, preview_text } => {
                    let bounded = bounded_truncated_preview(
                        preview_text,
                        MAX_TRUNCATED_PREVIEW_DISPLAY_BYTES,
                    );
                    format!(
                        "trunc:{}:{}:{}:{}:{size}:{}:{}:{:?}",
                        model.connection_id,
                        model.workspace_id,
                        model.path,
                        model.revision,
                        preview_text.len(),
                        bounded,
                        model.transfer
                    )
                }
                ArtifactViewKind::Error(err) => {
                    format!(
                        "err:{}:{}:{}:{err}:{:?}",
                        model.connection_id, model.workspace_id, model.path, model.transfer
                    )
                }
                ArtifactViewKind::CustomHandled { summary_label } => {
                    format!(
                        "custom:{}:{}:{}:{}:{summary_label}:{:?}",
                        model.connection_id,
                        model.workspace_id,
                        model.path,
                        model.revision,
                        model.transfer
                    )
                }
            };

        if sig != self.last_render_sig {
            self.last_render_sig = sig;
            self.pending_image_request = None;
            self.last_image_identity = None;

            if let Some(custom) = custom_body {
                let scroll = Content::new(
                    ARTIFACT_BODY_SCROLL_ID,
                    ScrollContent::new(ScrollArea::default(), custom).scrollbar(true),
                );
                replace_stack_children(host, ARTIFACT_BODY_SLOT_ID, vec![scroll]);
            } else {
                let mut body_children = match &model.kind {
                    ArtifactViewKind::Empty => vec![Content::new(
                        ARTIFACT_DIAG_TEXT_ID,
                        secondary_text(self.locale.text(
                            "Select a file from Files or Summary to preview.",
                            "从文件或摘要中选择一个文件进行预览。",
                        )),
                    )],
                    ArtifactViewKind::Loading => vec![Content::new(
                        ARTIFACT_DIAG_TEXT_ID,
                        secondary_text(match self.locale {
                            AgentLocale::En => format!("Loading {}…", model.path),
                            AgentLocale::ZhHans => format!("正在加载 {}…", model.path),
                        }),
                    )],
                    ArtifactViewKind::CodeText { text, .. } => {
                        let mut field = TextFieldContent::read_only_content(
                            self.locale.text("Source preview", "源码预览"),
                            text,
                            tekes_ui_tokens::proposal::TextRole::Code,
                        );
                        field.show_metadata = false;
                        field.viewport = TextViewport::Fill;
                        vec![Content::new(
                            ARTIFACT_BODY_SCROLL_ID,
                            ScrollContent::new(
                                ScrollArea::default(),
                                Content::new(ARTIFACT_CODE_EDITOR_ID, field),
                            )
                            .scrollbar(true),
                        )]
                    }
                    ArtifactViewKind::Markdown(md) => {
                        let doc = RichDocument::from_styled_markdown(md);
                        let rich = RichContent::new(format!("artifact-md-{}", model.path), 1, doc)
                            .expect("valid artifact markdown RichContent")
                            .with_markdown_preferences();
                        vec![Content::new(
                            ARTIFACT_BODY_SCROLL_ID,
                            ScrollContent::new(
                                ScrollArea::default(),
                                Content::new(ARTIFACT_MARKDOWN_RICH_ID, rich),
                            )
                            .scrollbar(true),
                        )]
                    }
                    ArtifactViewKind::Image { width, height } => {
                        let w = (*width).max(1) as f32;
                        let h = (*height).max(1) as f32;
                        let mut img = ImageContent::loading(
                            Size::new(w, h),
                            ImageSemantics::Alternative(match self.locale {
                                AgentLocale::En => format!("Image preview: {}", model.path),
                                AgentLocale::ZhHans => format!("图片预览：{}", model.path),
                            }),
                        )
                        .expect("valid ImageContent size");
                        self.pending_image_request = img.begin_load().ok();
                        vec![Content::new(
                            ARTIFACT_BODY_SCROLL_ID,
                            ScrollContent::new(
                                ScrollArea::default(),
                                Content::new(ARTIFACT_IMAGE_ID, img),
                            ),
                        )]
                    }
                    ArtifactViewKind::Binary { size } => vec![Content::new(
                        ARTIFACT_DIAG_TEXT_ID,
                        secondary_text(match self.locale {
                            AgentLocale::En => {
                                format!("Binary file cannot be previewed ({size} bytes).")
                            }
                            AgentLocale::ZhHans => {
                                format!("二进制文件无法预览（{size} 字节）。")
                            }
                        }),
                    )],
                    ArtifactViewKind::Truncated { preview_text, size } => {
                        let snippet = bounded_truncated_preview(
                            preview_text,
                            MAX_TRUNCATED_PREVIEW_DISPLAY_BYTES,
                        );
                        let display_text = if preview_text.len() > snippet.len() {
                            match self.locale {
                                AgentLocale::En => format!(
                                    "Preview truncated ({size} bytes total; showing first {} bytes)\n\n{snippet}\n\n…",
                                    snippet.len()
                                ),
                                AgentLocale::ZhHans => format!(
                                    "预览已截断（共 {size} 字节，显示前 {} 字节）\n\n{snippet}\n\n…",
                                    snippet.len()
                                ),
                            }
                        } else {
                            match self.locale {
                                AgentLocale::En => {
                                    format!("Preview truncated ({size} bytes total)\n\n{snippet}")
                                }
                                AgentLocale::ZhHans => {
                                    format!("预览已截断（共 {size} 字节）\n\n{snippet}")
                                }
                            }
                        };
                        let mut field = TextFieldContent::read_only_content(
                            self.locale.text("Truncated preview", "截断预览"),
                            &display_text,
                            tekes_ui_tokens::proposal::TextRole::Code,
                        );
                        field.show_metadata = false;
                        field.viewport = TextViewport::Fill;
                        vec![Content::new(
                            ARTIFACT_BODY_SCROLL_ID,
                            ScrollContent::new(
                                ScrollArea::default(),
                                Content::new(ARTIFACT_CODE_EDITOR_ID, field),
                            )
                            .scrollbar(true),
                        )]
                    }
                    ArtifactViewKind::Error(err) => vec![Content::new(
                        ARTIFACT_DIAG_TEXT_ID,
                        secondary_text(match self.locale {
                            AgentLocale::En => format!("Failed to load artifact: {err}"),
                            AgentLocale::ZhHans => format!("加载产物失败：{err}"),
                        }),
                    )],
                    ArtifactViewKind::CustomHandled { summary_label } => {
                        vec![Content::new(
                            ARTIFACT_DIAG_TEXT_ID,
                            secondary_text(summary_label.clone()),
                        )]
                    }
                };
                if !model.path.is_empty() && model.transfer != ArtifactTransferStatus::None {
                    let bar = build_transfer_bar(&model.transfer, self.locale);
                    body_children.insert(0, bar);
                }
                replace_stack_children(host, ARTIFACT_BODY_SLOT_ID, body_children);
            }
        }

        let quotable = matches!(
            model.kind,
            ArtifactViewKind::CodeText { .. }
                | ArtifactViewKind::Markdown(_)
                | ArtifactViewKind::CustomHandled { .. }
        ) && !model.path.is_empty();
        if let Some(btn) = host
            .get_mut(ARTIFACT_QUOTE_BTN_ID)
            .and_then(|c| c.component_mut::<Button>())
        {
            btn.set_disabled(!quotable);
        }
        for id in [ARTIFACT_ATTACH_BTN_ID, ARTIFACT_RELOAD_BTN_ID] {
            if let Some(btn) = host.get_mut(id).and_then(|c| c.component_mut::<Button>()) {
                btn.set_disabled(model.path.is_empty());
            }
        }
    }

    pub fn needs_bitmap_upload(
        &self,
        host: &ContentHost,
        renderer_id: u64,
        revision: &str,
    ) -> bool {
        let Some(img) = host
            .get(ARTIFACT_IMAGE_ID)
            .and_then(|c| c.component::<ImageContent>())
        else {
            return false;
        };
        img.status() == ImageLoadStatus::Loading
            || self.last_image_identity.as_ref() != Some(&(revision.to_owned(), renderer_id))
    }

    pub fn complete_bitmap_upload(
        &mut self,
        host: &mut ContentHost,
        renderer_id: u64,
        revision: &str,
        outcome: ImageLoadOutcome,
    ) -> bool {
        let Some(img) = host
            .get_mut(ARTIFACT_IMAGE_ID)
            .and_then(|c| c.component_mut::<ImageContent>())
        else {
            return false;
        };
        let req = match self.pending_image_request.take() {
            Some(r) => r,
            None => match img.begin_load() {
                Ok(r) => r,
                Err(_) => return false,
            },
        };
        if img.complete(req, outcome).unwrap_or(false) {
            self.last_image_identity = Some((revision.to_owned(), renderer_id));
            true
        } else {
            false
        }
    }

    pub fn current_utf16_selection(host: &ContentHost) -> Option<Range<usize>> {
        host.get(ARTIFACT_CODE_EDITOR_ID)
            .and_then(|c| c.component::<TextFieldContent>())
            .map(|f| f.input().selection())
    }

    pub fn handle_actions(
        &self,
        host: &ContentHost,
        model: &ArtifactViewModel,
        records: &[ContentActionRecord],
    ) -> Vec<ArtifactIntent> {
        let mut out = Vec::new();
        for record in records {
            if !matches!(record.action.kind, ContentActionKind::Activate) {
                continue;
            }
            match record.action.target {
                id if id == ARTIFACT_QUOTE_BTN_ID && !model.path.is_empty() => {
                    let full_text = match &model.kind {
                        ArtifactViewKind::CodeText { text, .. } => Some(text.clone()),
                        ArtifactViewKind::Markdown(md) => Some(md.clone()),
                        ArtifactViewKind::CustomHandled { summary_label } => {
                            Some(summary_label.clone())
                        }
                        _ => None,
                    };
                    if let Some(field_text) = full_text {
                        let total_utf16 = field_text.encode_utf16().count();
                        let sel = Self::current_utf16_selection(host)
                            .filter(|r| !r.is_empty() && r.end <= total_utf16)
                            .unwrap_or_else(|| 0..total_utf16.min(120));
                        if !sel.is_empty() {
                            out.push(ArtifactIntent::QuoteSelection {
                                path: model.path.clone(),
                                revision: model.revision.clone(),
                                utf16_start: sel.start as u64,
                                utf16_len: (sel.end - sel.start) as u64,
                                field_text,
                            });
                        }
                    }
                }
                id if id == ARTIFACT_ATTACH_BTN_ID && !model.path.is_empty() => {
                    out.push(ArtifactIntent::AttachFile(model.path.clone()));
                }
                id if id == ARTIFACT_RELOAD_BTN_ID && !model.path.is_empty() => {
                    out.push(ArtifactIntent::Reload(model.path.clone()));
                }
                id if id == ARTIFACT_TRANSFER_PRIMARY_BTN_ID && !model.path.is_empty() => {
                    if matches!(model.transfer, ArtifactTransferStatus::InProgress) {
                        out.push(ArtifactIntent::CancelDownload(model.path.clone()));
                    } else {
                        out.push(ArtifactIntent::DownloadFullFile(model.path.clone()));
                    }
                }
                id if id == ARTIFACT_TRANSFER_SECONDARY_BTN_ID && !model.path.is_empty() => {
                    out.push(ArtifactIntent::ReleaseTransfer(model.path.clone()));
                }
                _ => {}
            }
        }
        out
    }
}

fn build_transfer_bar(status: &ArtifactTransferStatus, locale: AgentLocale) -> Content {
    let mut row_children = Vec::new();
    match status {
        ArtifactTransferStatus::None | ArtifactTransferStatus::Available => {
            row_children.push(Content::new(
                ARTIFACT_TRANSFER_TEXT_ID,
                secondary_text(locale.text(
                    "Bounded preview shown — download complete file via isolated worker",
                    "当前为分段预览，可通过隔离进程下载完整文件。",
                )),
            ));
            let mut btn = Button::new(locale.text("Download Full File", "下载完整文件"));
            btn.set_variant(ButtonVariant::Secondary);
            row_children.push(Content::new(ARTIFACT_TRANSFER_PRIMARY_BTN_ID, btn));
        }
        ArtifactTransferStatus::InProgress => {
            row_children.push(Content::new(
                ARTIFACT_TRANSFER_TEXT_ID,
                secondary_text(locale.text(
                    "Downloading complete file in isolated worker…",
                    "正在隔离进程中下载完整文件…",
                )),
            ));
            let mut btn = Button::new(locale.text("Cancel Download", "取消下载"));
            btn.set_variant(ButtonVariant::Secondary);
            row_children.push(Content::new(ARTIFACT_TRANSFER_PRIMARY_BTN_ID, btn));
        }
        ArtifactTransferStatus::Completed {
            file_path,
            size,
            revision,
        } => {
            let short_rev: String = revision.chars().take(12).collect();
            row_children.push(Content::new(
                ARTIFACT_TRANSFER_TEXT_ID,
                secondary_text(match locale {
                    AgentLocale::En => format!(
                        "Complete download ready ({size} bytes, sha256:{short_rev}…) -> {file_path}"
                    ),
                    AgentLocale::ZhHans => format!(
                        "完整文件已下载就绪（{size} 字节，sha256:{short_rev}…） -> {file_path}"
                    ),
                }),
            ));
            let mut release_btn = Button::new(locale.text("Release Cache", "释放缓存"));
            release_btn.set_variant(ButtonVariant::Secondary);
            row_children.push(Content::new(
                ARTIFACT_TRANSFER_SECONDARY_BTN_ID,
                release_btn,
            ));
        }
        ArtifactTransferStatus::Cancelled(msg) | ArtifactTransferStatus::Failed(msg) => {
            row_children.push(Content::new(
                ARTIFACT_TRANSFER_TEXT_ID,
                secondary_text(msg.clone()),
            ));
            let mut retry_btn = Button::new(locale.text("Retry Download", "重试下载"));
            retry_btn.set_variant(ButtonVariant::Secondary);
            row_children.push(Content::new(ARTIFACT_TRANSFER_PRIMARY_BTN_ID, retry_btn));
        }
    }
    card_panel(
        ARTIFACT_TRANSFER_BAR_ID,
        Content::new(
            ARTIFACT_TRANSFER_ROW_ID,
            StackContent::vertical(Spacing::Tight.value(), row_children),
        ),
        Insets::new(8.0, 10.0, 8.0, 10.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_preview_is_bounded_and_transfer_bar_renders_actions() {
        assert_eq!(bounded_truncated_preview("abcédef", 4), "abc");

        let preview = "X".repeat(262_144);
        let mut host = ContentHost::new(ArtifactViewerSurface::build_content())
            .expect("artifact ContentHost valid");
        let mut surface = ArtifactViewerSurface::new();

        let make_model = |transfer: ArtifactTransferStatus| ArtifactViewModel {
            connection_id: "local-wse:ep".to_owned(),
            workspace_id: "ws-a".to_owned(),
            path: "large.txt".to_owned(),
            revision: "rev-1".to_owned(),
            quote_status_badge: None,
            kind: ArtifactViewKind::Truncated {
                preview_text: preview.clone(),
                size: 600_000,
            },
            transfer,
        };

        surface.sync_with_custom_body(
            &mut host,
            &make_model(ArtifactTransferStatus::Available),
            None,
            ResponsiveWidthMode::Compact,
        );
        let editor = host
            .get(ARTIFACT_CODE_EDITOR_ID)
            .and_then(|c| c.component::<TextFieldContent>())
            .expect("truncated preview TextFieldContent should mount");
        assert!(
            editor.text().len() < 5 * 1024,
            "rendered truncated preview exceeded 5 KiB: {}",
            editor.text().len()
        );
        assert!(editor.text().contains("Preview truncated"));
        let primary_label = host
            .get(ARTIFACT_TRANSFER_PRIMARY_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .map(|b| b.label().to_owned());
        assert_eq!(primary_label.as_deref(), Some("Download Full File"));

        surface.sync_with_custom_body(
            &mut host,
            &make_model(ArtifactTransferStatus::InProgress),
            None,
            ResponsiveWidthMode::Compact,
        );
        let in_progress_label = host
            .get(ARTIFACT_TRANSFER_PRIMARY_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .map(|b| b.label().to_owned());
        assert_eq!(in_progress_label.as_deref(), Some("Cancel Download"));

        surface.sync_with_custom_body(
            &mut host,
            &make_model(ArtifactTransferStatus::Completed {
                file_path: "/tmp/large.txt".to_owned(),
                size: 600_000,
                revision: "abcdef1234567890".to_owned(),
            }),
            None,
            ResponsiveWidthMode::Compact,
        );
        let release_label = host
            .get(ARTIFACT_TRANSFER_SECONDARY_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .map(|b| b.label().to_owned());
        assert_eq!(release_label.as_deref(), Some("Release Cache"));

        surface.sync_with_custom_body(
            &mut host,
            &make_model(ArtifactTransferStatus::Cancelled("Cancelled".to_owned())),
            None,
            ResponsiveWidthMode::Compact,
        );
        let retry_label = host
            .get(ARTIFACT_TRANSFER_PRIMARY_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .map(|b| b.label().to_owned());
        assert_eq!(retry_label.as_deref(), Some("Retry Download"));
    }

    #[test]
    fn issue_154_artifact_zh_localizes_transfer_actions_and_preserves_paths() {
        let mut host = ContentHost::new(ArtifactViewerSurface::build_content_with_locale(
            AgentLocale::ZhHans,
        ))
        .expect("artifact zh ContentHost valid");
        let mut surface = ArtifactViewerSurface::with_locale(AgentLocale::ZhHans);
        let model = ArtifactViewModel {
            connection_id: "local:ep".to_owned(),
            workspace_id: "ws-1".to_owned(),
            path: "src/main.rs".to_owned(),
            revision: "rev-1".to_owned(),
            kind: ArtifactViewKind::Truncated {
                size: 1024,
                preview_text: "fn main() {}".to_owned(),
            },
            quote_status_badge: None,
            transfer: ArtifactTransferStatus::Available,
        };
        surface.sync_with_custom_body(&mut host, &model, None, ResponsiveWidthMode::Expanded);
        assert_eq!(
            host.get(ARTIFACT_HEADER_ID)
                .unwrap()
                .component::<TextContent>()
                .unwrap()
                .text(),
            "src/main.rs"
        );
        assert_eq!(
            host.get(ARTIFACT_TRANSFER_PRIMARY_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .label(),
            "下载完整文件"
        );
    }
}
