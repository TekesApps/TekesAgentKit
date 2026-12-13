//! Window-local sources. Only opaque IDs and display names enter the presentation store.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tekes_agent_contract::{AttachmentPolicy, Error, MAX_UPLOAD_BYTES, Result, require};
use tekes_agent_presentation::{
    ComposerArtifact, ComposerDestination, RunScope, StagedAttachmentResolver,
};
use tekes_agent_session::{ConnectionState, SessionRuntime};

pub enum LocalAttachment {
    File(PathBuf),
    Image { media_type: String, bytes: Vec<u8> },
    Rejected(String),
}

impl LocalAttachment {
    fn name(&self) -> String {
        match self {
            Self::File(path) => path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            Self::Image { media_type, .. } => format!(
                "Clipboard.{}",
                media_type.strip_prefix("image/").unwrap_or("image")
            ),
            Self::Rejected(_) => "Attachment".into(),
        }
    }

    fn read(&self) -> Result<PreparedInput> {
        let bytes = match self {
            Self::File(path) => {
                let fail = |err: std::io::Error| {
                    Error::Protocol(format!("Cannot read selected file ({})", err.kind()))
                };
                let meta = path.metadata().map_err(fail)?;
                require(meta.is_file(), "Choose a regular file")?;
                require(meta.len() <= MAX_UPLOAD_BYTES as u64, "File exceeds 8 MiB")?;
                let mut bytes = Vec::new();
                std::fs::File::open(path)
                    .map_err(fail)?
                    .take(MAX_UPLOAD_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(fail)?;
                bytes
            }
            Self::Image { bytes, .. } => bytes.clone(),
            Self::Rejected(message) => return Err(Error::Protocol(message.clone())),
        };
        require(
            !bytes.is_empty() && bytes.len() <= MAX_UPLOAD_BYTES,
            "Attachment must contain 1 byte to 8 MiB",
        )?;
        let format = image::guess_format(&bytes).ok();
        let media_type = match format {
            Some(image::ImageFormat::Png) => "image/png",
            Some(image::ImageFormat::Jpeg) => "image/jpeg",
            Some(image::ImageFormat::WebP) => "image/webp",
            Some(image::ImageFormat::Gif) => "image/gif",
            _ => "application/octet-stream",
        };
        if let Self::Image {
            media_type: claimed,
            ..
        } = self
        {
            require(
                media_type.starts_with("image/") && claimed == media_type,
                "Invalid pasted image",
            )?;
        }
        let name = self.name();
        let dimensions = if media_type.starts_with("image/") {
            let image = decode_image(&bytes)?;
            Some((image.width(), image.height()))
        } else {
            let ext = name
                .rsplit('.')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            require(
                !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp"),
                "Invalid image file",
            )?;
            None
        };
        Ok(PreparedInput {
            name,
            bytes,
            media_type,
            dimensions,
        })
    }
}

pub(crate) fn decode_image(bytes: &[u8]) -> Result<image::DynamicImage> {
    let invalid = || Error::Protocol("Invalid or oversized image".into());
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| invalid())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().map_err(|_| invalid())
}

struct PreparedInput {
    name: String,
    media_type: &'static str,
    bytes: Vec<u8>,
    dimensions: Option<(u32, u32)>,
}

impl PreparedInput {
    fn check_policy(&self, policy: &AttachmentPolicy) -> Result<()> {
        require(
            policy
                .max_attachment_bytes
                .is_none_or(|n| self.bytes.len() as u64 <= n),
            "Attachment exceeds endpoint limit",
        )?;
        if let Some((w, h)) = self.dimensions {
            require(
                policy
                    .inline_media_types
                    .iter()
                    .any(|t| t == self.media_type),
                "Image format not supported by this endpoint",
            )?;
            require(
                policy
                    .max_image_dimension
                    .is_none_or(|n| u64::from(w.max(h)) <= n)
                    && policy
                        .max_image_pixels
                        .is_none_or(|n| u64::from(w) * u64::from(h) <= n),
                "Image exceeds endpoint limits",
            )?;
        }
        Ok(())
    }
}

enum InputState {
    Preparing,
    Failed(Arc<LocalAttachment>, String),
    Ready(Arc<PreparedInput>),
}
struct Item {
    owner: ComposerDestination,
    state: InputState,
    receipt: Option<(u64, String)>,
    upload_error: Option<String>,
}

#[derive(Clone, Default)]
pub(crate) struct Staging(Arc<Mutex<BTreeMap<String, Item>>>);

impl Staging {
    /// Edits made while creation was pending are moved along with the materialized draft.
    pub(crate) fn follow_creation(&self, owner: &ComposerDestination, scope: &RunScope) {
        for item in self
            .0
            .lock()
            .expect("staging")
            .values_mut()
            .filter(|item| &item.owner == owner)
        {
            item.owner = ComposerDestination::run(scope.clone());
        }
    }

    pub(crate) fn insert(
        &self,
        destination: &ComposerDestination,
        source: &LocalAttachment,
    ) -> ComposerArtifact {
        let name = source.name();
        let id = uuid::Uuid::new_v4().to_string();
        self.0.lock().expect("staging").insert(
            id.clone(),
            Item {
                owner: destination.clone(),
                state: InputState::Preparing,
                receipt: None,
                upload_error: None,
            },
        );
        ComposerArtifact::Attachment {
            id,
            name: name.clone(),
            content: json!({"type":"staged","name":name}),
            facts: None,
        }
    }

    pub(crate) fn read(&self, id: String, source: Arc<LocalAttachment>) {
        let outcome = source.read();
        if let Some(item) = self.0.lock().expect("staging").get_mut(&id) {
            item.state = match outcome {
                Ok(input) => InputState::Ready(Arc::new(input)),
                Err(err) => InputState::Failed(source, err.user_facing_message()),
            };
        }
    }

    pub(crate) fn remove(&self, id: &str) {
        self.0.lock().expect("staging").remove(id);
    }

    pub(crate) fn retry(
        &self,
        dest: &ComposerDestination,
        id: &str,
    ) -> Option<Arc<LocalAttachment>> {
        let mut items = self.0.lock().expect("staging");
        let item = items.get_mut(id)?;
        if &item.owner != dest {
            return None;
        }
        let InputState::Failed(source, _) = &item.state else {
            return None;
        };
        let source = Arc::clone(source);
        item.state = InputState::Preparing;
        Some(source)
    }

    pub(crate) fn statuses(
        &self,
        draft: &tekes_agent_presentation::ComposerDraft,
    ) -> BTreeMap<String, tekes_agent_components_ui::composer::AttachmentStatus> {
        use tekes_agent_components_ui::composer::AttachmentStatus;
        let items = self.0.lock().expect("staging");
        draft
            .artifacts
            .iter()
            .filter_map(|a| {
                let item = items.get(a.id())?;
                let status = match &item.state {
                    InputState::Preparing => AttachmentStatus::Preparing,
                    InputState::Failed(source, error) => AttachmentStatus::Failed {
                        message: error.clone(),
                        retryable: !matches!(source.as_ref(), LocalAttachment::Rejected(_)),
                    },
                    InputState::Ready(_) => {
                        AttachmentStatus::UploadFailed(item.upload_error.clone()?)
                    }
                };
                Some((a.id().to_owned(), status))
            })
            .collect()
    }

    pub(crate) fn batch(
        &self,
        dest: &ComposerDestination,
        draft: &tekes_agent_presentation::ComposerDraft,
        epoch: u64,
    ) -> Result<Option<Batch>> {
        let items = self.0.lock().expect("staging");
        let mut inputs = Vec::new();
        for a in &draft.artifacts {
            if let ComposerArtifact::Attachment { id, content, .. } = a
                && content["type"] == "staged"
            {
                let item = items
                    .get(id)
                    .ok_or_else(|| Error::Protocol("Attachment unavailable".into()))?;
                require(
                    item.owner == *dest,
                    "Attachment belongs to a different draft",
                )?;
                let InputState::Ready(input) = &item.state else {
                    return Err(Error::Protocol("Attachment not ready".into()));
                };
                inputs.push((id.clone(), Arc::clone(input)));
            }
        }
        Ok((!inputs.is_empty()).then(|| Batch {
            staging: self.clone(),
            epoch,
            inputs,
        }))
    }
}

pub(crate) struct Batch {
    staging: Staging,
    epoch: u64,
    inputs: Vec<(String, Arc<PreparedInput>)>,
}

impl Batch {
    fn check_policy(&self, policy: &AttachmentPolicy) -> Result<()> {
        let bytes = self
            .inputs
            .iter()
            .map(|(_, input)| input.bytes.len() as u64)
            .sum::<u64>();
        require(
            policy
                .max_attachments_per_message
                .is_none_or(|n| self.inputs.len() as u64 <= n)
                && policy
                    .max_message_attachment_bytes
                    .is_none_or(|n| bytes <= n),
            "Too many attachments or total bytes exceed endpoint limit",
        )?;
        for (_, input) in &self.inputs {
            input.check_policy(policy)?;
        }
        Ok(())
    }

    /// Copy ready local inputs only. Receipts and upload errors belong to the original endpoint.
    pub(crate) fn copy_to(
        &self,
        staging: &Staging,
        destination: &ComposerDestination,
        policy: &AttachmentPolicy,
        uploads: bool,
    ) -> Result<()> {
        self.check_policy(policy)?;
        require(
            uploads
                || self
                    .inputs
                    .iter()
                    .all(|(_, input)| input.dimensions.is_some()),
            "Target does not support file uploads",
        )?;
        let mut items = staging.0.lock().expect("staging");
        require(
            self.inputs.iter().all(|(id, _)| !items.contains_key(id)),
            "Attachment already belongs to target",
        )?;
        for (id, input) in &self.inputs {
            items.insert(
                id.clone(),
                Item {
                    owner: destination.clone(),
                    state: InputState::Ready(Arc::clone(input)),
                    receipt: None,
                    upload_error: None,
                },
            );
        }
        Ok(())
    }

    pub(crate) fn remove_from(&self, staging: &Staging) {
        for (id, _) in &self.inputs {
            staging.remove(id);
        }
    }
}

pub(crate) async fn dispatch(
    controller: &tekes_agent_presentation::RunController,
    ticket: tekes_agent_presentation::PreparedSubmission,
    create: Option<tekes_agent_contract::CreateSessionRequest>,
    prep: &dyn tekes_agent_presentation::SubmissionPreparation,
    batch: Option<&Batch>,
) -> Result<Value> {
    let Some(batch) = batch else {
        return controller.dispatch_with(ticket, create, prep).await;
    };
    let outcome = controller
        .dispatch_with_attachments(ticket, create, prep, Some(batch))
        .await;
    let mut items = batch.staging.0.lock().expect("staging");
    for (id, _) in &batch.inputs {
        if let Err(error) = &outcome {
            if let Some(item) = items.get_mut(id) {
                item.upload_error = Some(error.user_facing_message());
            }
        } else {
            items.remove(id);
        }
    }
    outcome
}

#[async_trait::async_trait]
impl StagedAttachmentResolver for Batch {
    fn materialized(&self, scope: &RunScope) {
        let mut items = self.staging.0.lock().expect("staging");
        for (id, _) in &self.inputs {
            if let Some(item) = items.get_mut(id) {
                item.owner = ComposerDestination::run(scope.clone());
            }
        }
    }

    async fn resolve(
        &self,
        runtime: &SessionRuntime,
        scope: &RunScope,
        ids: &[&str],
    ) -> Result<Vec<Value>> {
        require(
            ids.iter()
                .copied()
                .eq(self.inputs.iter().map(|(id, _)| id.as_str())),
            "Attachment selection changed",
        )?;
        require(
            scope.session_id == scope.thread_id,
            "Attachments require a main session",
        )?;
        let sid = &scope.session_id;
        let policy: AttachmentPolicy = serde_json::from_value(
            runtime
                .call_optional_at_epoch_with_validation(
                    self.epoch,
                    "attachments.policy",
                    json!({"sessionId":sid}),
                    &format!("policy-{}", uuid::Uuid::new_v4()),
                    || Ok(()),
                )
                .await?,
        )?;
        self.check_policy(&policy)?;
        let mut content = Vec::new();
        for (id, input) in &self.inputs {
            if input.dimensions.is_some() {
                content.push(json!({"type":"image","mediaType":input.media_type,"name":input.name,"data":STANDARD.encode(&input.bytes)}));
            } else {
                let cached = self
                    .staging
                    .0
                    .lock()
                    .expect("staging")
                    .get(id)
                    .and_then(|item| item.receipt.as_ref())
                    .filter(|(epoch, _)| *epoch == self.epoch)
                    .map(|(_, s)| s.clone());
                let receipt = if let Some(receipt) = cached {
                    receipt
                } else {
                    let r = runtime
                        .upload_bytes_at_epoch(
                            self.epoch,
                            sid,
                            &input.name,
                            input.media_type,
                            &input.bytes,
                            &format!("upload-{}", uuid::Uuid::new_v4()),
                        )
                        .await?;
                    if let Some(item) = self.staging.0.lock().expect("staging").get_mut(id) {
                        item.receipt = Some((self.epoch, r.receipt_id.clone()));
                    }
                    r.receipt_id
                };
                content.push(json!({"type":"file","receiptId":receipt}));
            }
        }
        Ok(content)
    }

    fn validate_dispatch(&self, runtime: &SessionRuntime) -> Result<()> {
        require(
            runtime.inspect(|s| {
                s.connection == ConnectionState::Ready && s.connection_epoch == self.epoch
            }),
            "Attachment connection changed",
        )
    }
}

use tekes_agent_components_ui::transcript::{AttachmentKey, AttachmentPreview};
use tekes_agent_presentation::{RunSnapshot, TranscriptAttachmentDisplayItem, TranscriptItemKind};

pub struct PreviewBitmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}
#[derive(Clone)]
pub struct HistoryPreview {
    pub key: AttachmentKey,
    pub state: AttachmentPreview,
    pub bitmap: Option<Arc<PreviewBitmap>>,
}
struct Request {
    scope: RunScope,
    epoch: u64,
    id: uuid::Uuid,
    preview: HistoryPreview,
}
#[derive(Default, Clone)]
pub(crate) struct PreviewSlot(Arc<Mutex<Option<Request>>>);

impl PreviewSlot {
    pub(crate) fn current(&self, snapshot: &RunSnapshot) -> Option<HistoryPreview> {
        let guard = self.0.lock().expect("attachment preview");
        let request = guard.as_ref()?;
        let scope = &snapshot.run.as_ref()?.scope;
        (scope == &request.scope && request.epoch == snapshot.connection_epoch)
            .then(|| request.preview.clone())
    }

    pub(crate) fn toggle(&self, snapshot: &RunSnapshot, key: &AttachmentKey) -> Option<uuid::Uuid> {
        let scope = &snapshot.run.as_ref()?.scope;
        let epoch = snapshot.connection_epoch;
        let id = uuid::Uuid::new_v4();
        {
            let mut slot = self.0.lock().expect("attachment preview");
            if slot.as_ref().is_some_and(|r| {
                r.scope == *scope
                    && r.epoch == epoch
                    && &r.preview.key == key
                    && !matches!(r.preview.state, AttachmentPreview::Failed(_))
            }) {
                *slot = None;
                return None;
            }
            *slot = Some(Request {
                scope: scope.clone(),
                epoch,
                id,
                preview: HistoryPreview {
                    key: key.clone(),
                    state: AttachmentPreview::Loading,
                    bitmap: None,
                },
            });
        }
        Some(id)
    }

    pub(crate) async fn load(
        &self,
        id: uuid::Uuid,
        runtime: &SessionRuntime,
        snapshot: Arc<RunSnapshot>,
        key: AttachmentKey,
    ) {
        let scope = &snapshot
            .run
            .as_ref()
            .expect("preview requires selected run")
            .scope;
        let result = read_preview(runtime, &snapshot, &key, scope, snapshot.connection_epoch).await;
        let mut slot = self.0.lock().expect("attachment preview");
        if let Some(request) = slot.as_mut().filter(|r| r.id == id) {
            match result {
                Ok((state, bitmap)) => {
                    request.preview.state = state;
                    request.preview.bitmap = bitmap;
                }
                Err(e) => {
                    request.preview.state = AttachmentPreview::Failed(e.user_facing_message())
                }
            }
        }
    }
}

async fn read_preview(
    runtime: &SessionRuntime,
    snapshot: &RunSnapshot,
    key: &AttachmentKey,
    scope: &RunScope,
    epoch: u64,
) -> Result<(AttachmentPreview, Option<Arc<PreviewBitmap>>)> {
    let missing = || Error::Protocol("Attachment no longer available".into());
    let item = snapshot
        .transcript
        .items
        .iter()
        .find(|i| {
            i.kind == TranscriptItemKind::User
                && i.is_visible
                && !i.is_provisional
                && i.id == key.item_id
        })
        .ok_or_else(missing)?;
    let (image, attachment_id, size, inline) = match key.location {
        TranscriptAttachmentDisplayItem::AdmittedFile { file_index } => {
            let file = item
                .admitted_file_attachments()
                .into_iter()
                .nth(file_index)
                .ok_or_else(missing)?
                .file;
            (false, Some(file.attachment_id), Some(file.bytes), None)
        }
        TranscriptAttachmentDisplayItem::MessageAttachment { attachment_index } => {
            let part = item.attachments.get(attachment_index).ok_or_else(missing)?;
            let image = part["type"] == "image";
            require(
                image || part["type"] == "file",
                "Unsupported attachment preview",
            )?;
            let meta = &part["attachment"];
            (
                image,
                tekes_agent_presentation::message_attachment_id(part),
                meta["bytes"].as_u64(),
                part["data"].as_str().filter(|_| image),
            )
        }
    };
    require(
        attachment_id == key.attachment_id && size.is_none_or(|n| n <= MAX_UPLOAD_BYTES as u64),
        "Attachment identity or size mismatch",
    )?;
    let response;
    let encoded = if let Some(inline) = inline {
        inline
    } else {
        let id = attachment_id.ok_or_else(missing)?;
        let method = if image {
            "session.attachment"
        } else {
            "session.fileAttachment"
        };
        response = runtime
            .call_optional_at_epoch_with_validation(
                epoch,
                method,
                json!({"sessionId":scope.session_id,"attachmentId":id}),
                &format!("preview-{}", uuid::Uuid::new_v4()),
                || Ok(()),
            )
            .await?;
        require(
            response["attachment"]["attachmentId"] == id,
            "Wrong attachment returned",
        )?;
        response["data"].as_str().ok_or_else(missing)?
    };
    require(
        encoded.len() <= MAX_UPLOAD_BYTES.div_ceil(3) * 4,
        "Attachment exceeds preview limit",
    )?;
    let encoded = encoded.to_owned();
    tokio::task::spawn_blocking(move || {
        let bytes = STANDARD
            .decode(encoded)
            .map_err(|_| Error::Protocol("Invalid attachment data".into()))?;
        require(
            !bytes.is_empty()
                && bytes.len() <= MAX_UPLOAD_BYTES
                && size.is_none_or(|n| n == bytes.len() as u64),
            "Attachment byte count mismatch",
        )?;
        if !image {
            let text = std::str::from_utf8(&bytes)
                .ok()
                .filter(|s| !s.contains('\0'))
                .ok_or_else(|| Error::Protocol("No text preview for binary file".into()))?;
            let mut snippet: String = text.chars().take(1024).collect();
            if snippet.len() < text.len() {
                snippet.push('…');
            }
            return Ok((AttachmentPreview::Text(snippet), None));
        }
        let decoded = decode_image(&bytes)?;
        let image = if decoded.width() > 960 || decoded.height() > 640 {
            decoded.thumbnail(960, 640)
        } else {
            decoded
        };
        let (width, height) = (image.width(), image.height());
        let mut pixels = image.into_rgba8().into_raw();
        for pixel in pixels.chunks_exact_mut(4) {
            let alpha = u16::from(pixel[3]);
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
            }
        }
        Ok((
            AttachmentPreview::Image { width, height },
            Some(Arc::new(PreviewBitmap {
                width,
                height,
                pixels,
            })),
        ))
    })
    .await
    .map_err(|e| Error::Protocol(e.to_string()))?
}
