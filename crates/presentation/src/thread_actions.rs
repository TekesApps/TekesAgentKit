//! Native ClientKit sidebar policy projected for every renderer, in one place.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use tekes_agent_contract::*;

/// Language-neutral identifier for a thread menu action.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum ThreadActionKind {
    Pin,
    Unpin,
    Rename,
    Fork,
    CopySessionId,
    Archive,
    Unarchive,
}

impl ThreadActionKind {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Pin => "pin",
            Self::Unpin => "unpin",
            Self::Rename => "rename",
            Self::Fork => "fork",
            Self::CopySessionId => "copySessionId",
            Self::Archive => "archive",
            Self::Unarchive => "unarchive",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "pin" => Some(Self::Pin),
            "unpin" => Some(Self::Unpin),
            "rename" => Some(Self::Rename),
            "fork" => Some(Self::Fork),
            "copySessionId" => Some(Self::CopySessionId),
            "archive" => Some(Self::Archive),
            "unarchive" => Some(Self::Unarchive),
            _ => None,
        }
    }

    pub const fn icon(self) -> &'static str {
        match self {
            Self::Pin => "pin",
            Self::Unpin => "unpin",
            Self::Rename => "rename",
            Self::Fork => "fork",
            Self::CopySessionId => "copy",
            Self::Archive => "archive",
            Self::Unarchive => "unarchive",
        }
    }

    pub const fn interaction(self) -> &'static str {
        match self {
            Self::Rename => "rename",
            Self::CopySessionId => "copy",
            Self::Pin | Self::Unpin | Self::Fork | Self::Archive | Self::Unarchive => "execute",
        }
    }

    pub const fn default_label(self) -> &'static str {
        match self {
            Self::Pin => "Pin",
            Self::Unpin => "Unpin",
            Self::Rename => "Rename",
            Self::Fork => "Fork thread",
            Self::CopySessionId => "Copy session ID",
            Self::Archive => "Archive thread",
            Self::Unarchive => "Unarchive thread",
        }
    }
}

/// Language-neutral reason why a thread menu action is disabled.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum ThreadActionDisabledReason {
    EndpointNotConnected,
    UnsupportedByHarness,
    SessionBusy,
    PinUnsupported,
    ArchiveStoreUnavailable,
    ArchivedInSourceHarness,
}

impl ThreadActionDisabledReason {
    pub const fn code(self) -> &'static str {
        match self {
            Self::EndpointNotConnected => "endpoint-not-connected",
            Self::UnsupportedByHarness => "unsupported-by-harness",
            Self::SessionBusy => "session-busy",
            Self::PinUnsupported => "pin-unsupported",
            Self::ArchiveStoreUnavailable => "archive-store-unavailable",
            Self::ArchivedInSourceHarness => "archived-in-source-harness",
        }
    }

    pub const fn default_message(self) -> &'static str {
        match self {
            Self::EndpointNotConnected => "Agent is not connected",
            Self::UnsupportedByHarness => "This Harness does not support this action",
            Self::SessionBusy => "This session has running or queued tasks",
            Self::PinUnsupported => "Pinning is not available on this connection",
            Self::ArchiveStoreUnavailable => {
                "This host does not provide application archive storage"
            }
            Self::ArchivedInSourceHarness => {
                "This session is archived in its source Harness; restore it there"
            }
        }
    }
}

/// Structured, language-neutral thread action item for native/Rust UI consumers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadActionItem {
    pub kind: ThreadActionKind,
    pub enabled: bool,
    pub disabled_reason: Option<ThreadActionDisabledReason>,
    pub copy_text: Option<String>,
}

pub struct ThreadActionContext<'a> {
    pub endpoint: &'a str,
    pub session_id: &'a str,
    pub kind: &'a str,
    pub url_scheme: &'a str,
    pub capabilities: &'a EndpointCapabilities,
    pub ready: bool,
    pub running: bool,
    /// Original Harness archive fact; never populated from application organization.
    pub archived: bool,
    pub application_archive: Option<&'a ApplicationArchiveState>,
    pub pin: Option<&'a ThreadPinState>,
    pub host_methods: &'a BTreeSet<String>,
}
fn format_action_definition(
    item: &ThreadActionItem,
    format_label: &impl Fn(ThreadActionKind) -> String,
    format_reason: &impl Fn(ThreadActionDisabledReason) -> String,
) -> ThreadActionDefinition {
    ThreadActionDefinition {
        id: item.kind.id().into(),
        label: format_label(item.kind),
        icon: item.kind.icon().into(),
        interaction: item.kind.interaction().into(),
        enabled: item.enabled,
        disabled_reason: item.disabled_reason.map(format_reason),
        copy_text: item.copy_text.clone(),
    }
}
pub(crate) fn fork_disabled_reason(
    capabilities: &EndpointCapabilities,
    ready: bool,
    running: bool,
) -> Option<ThreadActionDisabledReason> {
    if !ready {
        Some(ThreadActionDisabledReason::EndpointNotConnected)
    } else if !capabilities.supports("session.fork") {
        Some(ThreadActionDisabledReason::UnsupportedByHarness)
    } else if running {
        Some(ThreadActionDisabledReason::SessionBusy)
    } else {
        None
    }
}
pub(crate) fn fork_action_with_formatter(
    capabilities: &EndpointCapabilities,
    ready: bool,
    running: bool,
    format_label: &impl Fn(ThreadActionKind) -> String,
    format_reason: &impl Fn(ThreadActionDisabledReason) -> String,
) -> ThreadActionDefinition {
    let reason = fork_disabled_reason(capabilities, ready, running);
    let item = ThreadActionItem {
        kind: ThreadActionKind::Fork,
        enabled: reason.is_none(),
        disabled_reason: reason,
        copy_text: None,
    };
    format_action_definition(&item, format_label, format_reason)
}
pub fn thread_action_items(context: &ThreadActionContext<'_>) -> Vec<ThreadActionItem> {
    let c = context;
    let unavailable = (!c.ready).then_some(ThreadActionDisabledReason::EndpointNotConnected);
    let pin_support = (c.pin.is_none() || !c.host_methods.contains("thread.setPinned"))
        .then_some(ThreadActionDisabledReason::PinUnsupported);
    let pinned = c.pin.is_some_and(|p| p.pinned);
    let mut items = vec![ThreadActionItem {
        kind: if pinned {
            ThreadActionKind::Unpin
        } else {
            ThreadActionKind::Pin
        },
        enabled: pin_support.is_none(),
        disabled_reason: pin_support,
        copy_text: None,
    }];
    if c.capabilities.supports("session.rename") {
        items.push(ThreadActionItem {
            kind: ThreadActionKind::Rename,
            enabled: unavailable.is_none(),
            disabled_reason: unavailable,
            copy_text: None,
        });
    }
    let fork_reason = fork_disabled_reason(c.capabilities, c.ready, c.running);
    items.push(ThreadActionItem {
        kind: ThreadActionKind::Fork,
        enabled: fork_reason.is_none(),
        disabled_reason: fork_reason,
        copy_text: None,
    });
    let raw = if c.kind == "dsh" {
        c.session_id
            .strip_prefix("dsh:thread:")
            .unwrap_or(c.session_id)
    } else {
        c.session_id
    };
    let backend = if c.kind == "pi" {
        "pi-stdio-rpc"
    } else {
        c.kind
    };
    items.push(ThreadActionItem {
        kind: ThreadActionKind::CopySessionId,
        enabled: true,
        disabled_reason: None,
        copy_text: Some(format!("{}://{backend}/{raw}", c.url_scheme)),
    });
    let local_archive = c.application_archive.is_some_and(|state| state.archived);
    let local_unavailable = (c.application_archive.is_none()
        || !c.host_methods.contains("thread.setArchived"))
    .then_some(ThreadActionDisabledReason::ArchiveStoreUnavailable);
    if c.archived {
        items.push(ThreadActionItem {
            kind: ThreadActionKind::Unarchive,
            enabled: false,
            disabled_reason: Some(ThreadActionDisabledReason::ArchivedInSourceHarness),
            copy_text: None,
        });
    } else if local_archive {
        items.push(ThreadActionItem {
            kind: ThreadActionKind::Unarchive,
            enabled: local_unavailable.is_none(),
            disabled_reason: local_unavailable,
            copy_text: None,
        });
    } else {
        // Application organization never stops or mutates a Harness run.
        items.push(ThreadActionItem {
            kind: ThreadActionKind::Archive,
            enabled: local_unavailable.is_none(),
            disabled_reason: local_unavailable,
            copy_text: None,
        });
    }
    items
}
pub fn thread_actions(context: &ThreadActionContext<'_>) -> ThreadActionsPresentation {
    thread_actions_with_formatter(
        context,
        "Thread actions",
        |kind| kind.default_label().to_owned(),
        |reason| reason.default_message().to_owned(),
    )
}
pub fn thread_actions_with_formatter(
    context: &ThreadActionContext<'_>,
    menu_label: &str,
    format_label: impl Fn(ThreadActionKind) -> String,
    format_reason: impl Fn(ThreadActionDisabledReason) -> String,
) -> ThreadActionsPresentation {
    let items = thread_action_items(context)
        .iter()
        .map(|item| format_action_definition(item, &format_label, &format_reason))
        .collect();
    ThreadActionsPresentation {
        endpoint: context.endpoint.into(),
        session_id: context.session_id.into(),
        label: menu_label.into(),
        items,
    }
}

pub enum ThreadActionCommand {
    Rename(String),
    Fork,
    Archive,
    Unarchive,
    Host,
}
pub fn increased_fork_title(title: &str) -> String {
    for (opening, closing) in [('(', ')'), ('（', '）')] {
        if let Some(stripped) = title.strip_suffix(closing)
            && let Some((prefix, digits)) = stripped.rsplit_once(opening)
            && !digits.is_empty()
            && digits.bytes().all(|c| c.is_ascii_digit())
        {
            let mut digits = digits.trim_start_matches('0').as_bytes().to_vec();
            if digits.is_empty() {
                digits.push(b'0');
            }
            let mut carry = true;
            for digit in digits.iter_mut().rev() {
                if *digit == b'9' {
                    *digit = b'0';
                } else {
                    *digit += 1;
                    carry = false;
                    break;
                }
            }
            if carry {
                digits.insert(0, b'1');
            }
            return format!(
                "{prefix}{opening}{}{closing}",
                String::from_utf8(digits).expect("ASCII digits")
            );
        }
    }
    format!("{title} (1)")
}
pub fn thread_action_command(
    presentation: &ThreadActionsPresentation,
    request: &ThreadActionRequest,
) -> Result<ThreadActionCommand> {
    require(
        presentation.session_id == request.session_id,
        "thread action target mismatch",
    )?;
    let action = presentation
        .items
        .iter()
        .find(|a| a.id == request.action_id)
        .ok_or_else(|| Error::Unsupported("unknown thread action".into()))?;
    require(
        action.enabled,
        action
            .disabled_reason
            .as_deref()
            .unwrap_or("thread action unavailable"),
    )?;
    Ok(match action.id.as_str() {
        "rename" => {
            let title = request.title.as_deref().unwrap_or("").trim();
            require(
                !title.is_empty() && title.chars().count() <= 300,
                "invalid thread title",
            )?;
            ThreadActionCommand::Rename(title.into())
        }
        "fork" => ThreadActionCommand::Fork,
        "archive" => ThreadActionCommand::Archive,
        "unarchive" => ThreadActionCommand::Unarchive,
        "pin" | "unpin" => ThreadActionCommand::Host,
        _ => {
            return Err(Error::Unsupported(
                "thread action requires a client gesture".into(),
            ));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn caps() -> EndpointCapabilities {
        let mut caps = EndpointCapabilities::methods(&[
            "session.rename",
            "session.fork",
            "session.archive",
            "session.unarchive",
        ]);
        caps.supports_archive_session = true;
        caps.supports_unarchive_session = true;
        caps
    }
    #[test]
    fn native_menu_order_and_clipboard_identity_are_shared() {
        let capabilities = caps();
        let methods = BTreeSet::new();
        let context = ThreadActionContext {
            endpoint: "dsh",
            session_id: "dsh:thread:123",
            kind: "dsh",
            url_scheme: "tekes",
            capabilities: &capabilities,
            ready: true,
            running: false,
            archived: false,
            application_archive: Some(&ApplicationArchiveState { archived: false }),
            pin: None,
            host_methods: &methods,
        };
        let result = thread_actions(&context);
        assert_eq!(
            result
                .items
                .iter()
                .map(|i| i.id.as_str())
                .collect::<Vec<_>>(),
            ["pin", "rename", "fork", "copySessionId", "archive"]
        );
        assert!(!result.items[0].enabled);
        assert_eq!(
            result.items[0].disabled_reason.as_deref(),
            Some(ThreadActionDisabledReason::PinUnsupported.default_message())
        );
        let structured = thread_action_items(&context);
        assert_eq!(structured[0].kind, ThreadActionKind::Pin);
        assert_eq!(
            structured[0].disabled_reason,
            Some(ThreadActionDisabledReason::PinUnsupported)
        );
        assert_eq!(
            result.items[3].copy_text.as_deref(),
            Some("tekes://dsh/123")
        );
        let pi = thread_actions(&ThreadActionContext {
            kind: "pi",
            ..context
        });
        assert_eq!(
            pi.items[3].copy_text.as_deref(),
            Some("tekes://pi-stdio-rpc/dsh:thread:123")
        );
    }
    #[test]
    fn pinned_order_and_archive_variant_come_from_authority() {
        let capabilities = caps();
        let methods = BTreeSet::from(["thread.setPinned".into(), "thread.setArchived".into()]);
        let pin = ThreadPinState { pinned: true };
        let context = ThreadActionContext {
            endpoint: "k",
            session_id: "s",
            kind: "tekes",
            url_scheme: "tekes",
            capabilities: &capabilities,
            ready: true,
            running: false,
            archived: false,
            application_archive: Some(&ApplicationArchiveState { archived: true }),
            pin: Some(&pin),
            host_methods: &methods,
        };
        let result = thread_actions(&context);
        assert_eq!(
            result
                .items
                .iter()
                .map(|i| i.id.as_str())
                .collect::<Vec<_>>(),
            ["unpin", "rename", "fork", "copySessionId", "unarchive"]
        );
        assert!(result.items[0].enabled);
        assert!(result.items[4].enabled);
        let request = ThreadActionRequest {
            session_id: "s".into(),
            action_id: "movePinUp".into(),
            title: None,
        };
        assert!(thread_action_command(&result, &request).is_err());
    }
    #[test]
    fn fresh_policy_rejects_stale_commands_unknown_actions_and_wrong_targets() {
        let capabilities = caps();
        let methods = BTreeSet::from(["thread.setArchived".into()]);
        let context = ThreadActionContext {
            endpoint: "k",
            session_id: "s",
            kind: "tekes",
            url_scheme: "agent",
            capabilities: &capabilities,
            ready: true,
            running: false,
            archived: false,
            application_archive: Some(&ApplicationArchiveState { archived: false }),
            pin: None,
            host_methods: &methods,
        };
        let idle = thread_actions(&context);
        let request = ThreadActionRequest {
            session_id: "s".into(),
            action_id: "archive".into(),
            title: None,
        };
        assert!(matches!(
            thread_action_command(&idle, &request).unwrap(),
            ThreadActionCommand::Archive
        ));
        let active = thread_actions(&ThreadActionContext {
            running: true,
            ..context
        });
        assert!(matches!(
            thread_action_command(&active, &request).unwrap(),
            ThreadActionCommand::Archive
        ));
        assert!(
            thread_action_command(
                &idle,
                &ThreadActionRequest {
                    session_id: "other".into(),
                    ..request.clone()
                }
            )
            .is_err()
        );
        assert!(
            thread_action_command(
                &idle,
                &ThreadActionRequest {
                    action_id: "session.discard".into(),
                    ..request.clone()
                }
            )
            .is_err()
        );
        assert!(
            thread_action_command(
                &idle,
                &ThreadActionRequest {
                    action_id: "copySessionId".into(),
                    ..request
                }
            )
            .is_err()
        );
        let mut limited = capabilities.clone();
        limited.methods.remove("session.rename");
        let no_rename = thread_actions(&ThreadActionContext {
            capabilities: &limited,
            ..context
        });
        assert!(!no_rename.items.iter().any(|i| i.id == "rename"));
    }
    #[test]
    fn native_fork_title_increment_handles_unicode_brackets_and_unbounded_decimals() {
        assert_eq!(increased_fork_title("Chat"), "Chat (1)");
        assert_eq!(increased_fork_title("对话（0009）"), "对话（10）");
        assert_eq!(
            increased_fork_title("Chat (9999999999999999999999999)"),
            "Chat (10000000000000000000000000)"
        );
        assert_eq!(increased_fork_title("Chat (x)"), "Chat (x) (1)");
    }
    #[test]
    fn application_archive_does_not_depend_on_harness_support_or_idle_work_and_legacy_restore_is_disabled()
     {
        let capabilities = EndpointCapabilities::default();
        let methods = BTreeSet::from(["thread.setArchived".into()]);
        let local = ApplicationArchiveState { archived: false };
        let context = ThreadActionContext {
            endpoint: "native",
            session_id: "running",
            kind: "tekes",
            url_scheme: "agent",
            capabilities: &capabilities,
            ready: false,
            running: true,
            archived: false,
            application_archive: Some(&local),
            pin: None,
            host_methods: &methods,
        };
        let menu = thread_actions(&context);
        assert!(
            menu.items
                .iter()
                .any(|item| item.id == "archive" && item.enabled)
        );
        let local = ApplicationArchiveState { archived: true };
        let legacy = thread_actions(&ThreadActionContext {
            archived: true,
            application_archive: Some(&local),
            ..context
        });
        let restore = legacy
            .items
            .iter()
            .find(|item| item.id == "unarchive")
            .unwrap();
        assert!(!restore.enabled);
        assert!(
            restore
                .disabled_reason
                .as_ref()
                .unwrap()
                .contains("Harness")
        );
    }
}
