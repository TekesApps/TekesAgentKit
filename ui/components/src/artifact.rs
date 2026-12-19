//! Artifact Viewer surface aligned with Tekes: compact breadcrumb/path header with
//! transparent icon actions (Quote / Attach / Reload), hairline separator, and borderless
//! code, Markdown, image, or diagnostic preview.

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
        Self {
            last_render_sig: String::new(),
            pending_image_request: None,
            last_image_identity: None,
        }
    }

    pub fn build_content() -> Content {
        let quote_btn = icon_button(
            ARTIFACT_QUOTE_ICON_ID,
            "tekes-quote",
            "Quote selection to conversation",
        );
        let attach_btn = icon_button(
            ARTIFACT_ATTACH_ICON_ID,
            "tekes-attach",
            "Attach file to conversation",
        );
        let reload_btn = icon_button(ARTIFACT_RELOAD_ICON_ID, "tekes-refresh", "Reload file");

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
                Content::new(ARTIFACT_HEADER_ID, label_text("Artifact")),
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
                    secondary_text("Select a file from Files or Summary to preview."),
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
                header.set_text("Artifact");
            } else {
                header.set_text(format!("{}{badge}", model.path));
            }
        }

        let sig = match &model.kind {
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
                let bounded =
                    bounded_truncated_preview(preview_text, MAX_TRUNCATED_PREVIEW_DISPLAY_BYTES);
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
                        secondary_text("Select a file from Files or Summary to preview."),
                    )],
                    ArtifactViewKind::Loading => vec![Content::new(
                        ARTIFACT_DIAG_TEXT_ID,
                        secondary_text(format!("Loading {}…", model.path)),
                    )],
                    ArtifactViewKind::CodeText { text, .. } => {
                        let mut field = TextFieldContent::read_only_content(
                            "Source preview",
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
                            ImageSemantics::Alternative(format!("Image preview: {}", model.path)),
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
                        secondary_text(format!(
                            "Binary file cannot be previewed ({} bytes).",
                            size
                        )),
                    )],
                    ArtifactViewKind::Truncated { preview_text, size } => {
                        let snippet = bounded_truncated_preview(
                            preview_text,
                            MAX_TRUNCATED_PREVIEW_DISPLAY_BYTES,
                        );
                        let display_text = if preview_text.len() > snippet.len() {
                            format!(
                                "Preview truncated ({size} bytes total; showing first {} bytes)\n\n{snippet}\n\n…",
                                snippet.len()
                            )
                        } else {
                            format!("Preview truncated ({size} bytes total)\n\n{snippet}")
                        };
                        let mut field = TextFieldContent::read_only_content(
                            "Truncated preview",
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
                        secondary_text(format!("Failed to load artifact: {err}")),
                    )],
                    ArtifactViewKind::CustomHandled { summary_label } => {
                        vec![Content::new(
                            ARTIFACT_DIAG_TEXT_ID,
                            secondary_text(summary_label.clone()),
                        )]
                    }
                };
                if !model.path.is_empty() && model.transfer != ArtifactTransferStatus::None {
                    let bar = build_transfer_bar(&model.transfer);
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

fn build_transfer_bar(status: &ArtifactTransferStatus) -> Content {
    let mut row_children = Vec::new();
    match status {
        ArtifactTransferStatus::None | ArtifactTransferStatus::Available => {
            row_children.push(Content::new(
                ARTIFACT_TRANSFER_TEXT_ID,
                secondary_text(
                    "Bounded preview shown — download complete file via isolated worker",
                ),
            ));
            let mut btn = Button::new("Download Full File");
            btn.set_variant(ButtonVariant::Secondary);
            row_children.push(Content::new(ARTIFACT_TRANSFER_PRIMARY_BTN_ID, btn));
        }
        ArtifactTransferStatus::InProgress => {
            row_children.push(Content::new(
                ARTIFACT_TRANSFER_TEXT_ID,
                secondary_text("Downloading complete file in isolated worker…"),
            ));
            let mut btn = Button::new("Cancel Download");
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
                secondary_text(format!(
                    "Complete download ready ({size} bytes, sha256:{short_rev}…) -> {file_path}"
                )),
            ));
            let mut release_btn = Button::new("Release Cache");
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
            let mut retry_btn = Button::new("Retry Download");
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
}
