//! Renderer-independent Run, Transcript, Composer and connection state.
//! Harness facts come exclusively from the public session projection; local intent never gains authority.
mod annotations;
mod feedback;
pub use feedback::*;
mod attachment_transfer;
pub use attachment_transfer::*;
mod composer;
pub mod shortcut_catalog;
mod shortcuts;
pub use annotations::*;
pub use shortcuts::*;
mod thread_actions;
mod turn_actions;
pub use thread_actions::*;
pub use turn_actions::*;
mod controller;
mod run;
mod scope;
mod tool_card;
pub use tool_card::*;
mod tool_row;
pub use tool_row::*;
mod tool_header;
pub use tool_header::*;
mod tool_run;
mod tool_url;
pub use tool_run::*;
mod tool_report;
pub use tool_report::*;
mod tool_details;
pub use tool_details::*;
mod tool_title;
mod tool_view;
mod transcript;
mod transcript_files;
pub use composer::*;
pub use controller::*;
pub use run::*;
pub use scope::*;
pub use transcript::*;
pub use transcript_files::{
    TranscriptAdmittedFile, TranscriptAdmittedFileInfo, TranscriptAttachmentDisplayItem,
};

mod child;
mod sidechat;
mod summary;
mod task;
pub use child::*;
pub use sidechat::*;
pub use summary::*;
pub use task::*;

mod bounded_history;

mod thread_preferences;
pub use thread_preferences::*;

mod thread_activity;
pub use thread_activity::*;
mod actionable;
pub use actionable::*;

mod transcript_document;
pub use transcript_document::*;

mod transcript_thinking;
pub use transcript_thinking::*;
mod transcript_thinking_sources;
pub use transcript_thinking_sources::*;

mod transcript_order;
pub use transcript_order::*;

mod transcript_content;
pub use transcript_content::{TranscriptBlockContent, TranscriptContentBlock};

mod sidebar_search;
pub use sidebar_search::*;

mod sidebar_names;
pub use sidebar_names::*;

mod sidebar_identity;
pub use sidebar_identity::*;

mod sidebar_multi_search;
pub use sidebar_multi_search::*;

mod sidebar_observer;
pub use sidebar_observer::*;

mod sidebar_preferences;
pub use sidebar_preferences::*;

mod sidebar_folders;
pub use sidebar_folders::*;

mod sidebar_projection;
pub use sidebar_projection::*;

mod goal;
pub use goal::*;

mod transcript_planes;
pub use transcript_planes::*;
mod transcript_narration;
pub use transcript_narration::*;
pub mod a2ui;
