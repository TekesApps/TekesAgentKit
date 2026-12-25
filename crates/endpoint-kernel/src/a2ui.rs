//! Reusable Native Kernel A2UI preset composition and `session.presets.resolve` preflight.
//!
//! Pure data helpers live in [`tekes_agent_contract::a2ui`] and are re-exported here.
//! Callers run [`preflight_session_create`] (or [`prepare_preflight`] +
//! [`verify_resolution`] over their own `SessionRuntime`) and then dispatch their
//! existing single `session.create` call. This module deliberately exposes no
//! wrapper around `session.create`.

use std::fmt;
pub use tekes_agent_contract::a2ui::{KernelA2uiPrepared, prepare_preflight, verify_resolution};
use tekes_agent_contract::{CreateSessionRequest, Error, SessionEndpoint, SessionPresetResolution};

/// Verified result of `session.presets.resolve` ready for the caller's single `session.create`.
#[derive(Clone, Debug)]
pub struct KernelA2uiPreflight {
    pub request: CreateSessionRequest,
    pub resolution: SessionPresetResolution,
    pub layer_id: String,
    pub layer_version: String,
}

/// Structured reason why A2UI preset preflight did not approve injection.
#[derive(Debug)]
pub enum KernelA2uiPreflightError {
    Rejected(String),
    Unsupported(String),
    ResolveFailed(Error),
    VerificationFailed(String),
}

impl fmt::Display for KernelA2uiPreflightError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected(reason) => write!(f, "A2UI preset rejected: {reason}"),
            Self::Unsupported(reason) => write!(f, "A2UI preset unsupported: {reason}"),
            Self::ResolveFailed(err) => {
                write!(
                    f,
                    "session.presets.resolve failed: {}",
                    err.user_facing_message()
                )
            }
            Self::VerificationFailed(reason) => {
                write!(f, "A2UI preset resolution verification failed: {reason}")
            }
        }
    }
}

impl std::error::Error for KernelA2uiPreflightError {}

/// Composes an A2UI preset layer and verifies it via `session.presets.resolve`.
/// Never calls `session.create`.
pub async fn preflight_session_create<E: SessionEndpoint + ?Sized>(
    endpoint: &E,
    req: &CreateSessionRequest,
    prompt: &str,
    resolve_rpc_id: &str,
) -> std::result::Result<KernelA2uiPreflight, KernelA2uiPreflightError> {
    if resolve_rpc_id.is_empty() {
        return Err(KernelA2uiPreflightError::Rejected(
            "resolve_rpc_id must not be empty".to_owned(),
        ));
    }
    let prepared = prepare_preflight(req, prompt).map_err(KernelA2uiPreflightError::Rejected)?;
    if !endpoint.capabilities().supports("session.presets.resolve") {
        return Err(KernelA2uiPreflightError::Unsupported(
            "endpoint does not advertise session.presets.resolve".to_owned(),
        ));
    }
    let payload = serde_json::to_value(&prepared.preview)
        .map_err(|err| KernelA2uiPreflightError::Rejected(err.to_string()))?;
    let raw = endpoint
        .call("session.presets.resolve", payload, resolve_rpc_id)
        .await
        .map_err(KernelA2uiPreflightError::ResolveFailed)?;
    let resolution: SessionPresetResolution = serde_json::from_value(raw)
        .map_err(|err| KernelA2uiPreflightError::VerificationFailed(err.to_string()))?;
    verify_resolution(req, &prepared, &resolution)
        .map_err(KernelA2uiPreflightError::VerificationFailed)?;

    Ok(KernelA2uiPreflight {
        request: prepared.request,
        resolution,
        layer_id: prepared.layer_id,
        layer_version: prepared.layer_version,
    })
}
