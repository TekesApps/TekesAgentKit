//! The composer only resolves finite, typed actions. Catalog discovery never executes a command.
use crate::{
    ComposerArtifact, ComposerDestination, ComposerDraft, RunSnapshot, SelectionToken,
    shortcut_catalog::*,
};
use serde_json::json;
use tekes_agent_contract::{Result, require};
use tekes_agent_session::SessionRuntime;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortcutTrigger {
    Plus,
    Slash,
    At,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutQuery {
    pub trigger: ShortcutTrigger,
    pub text: String,
    /// Byte range in the captured UTF-8 source, converted once from the editor's UTF-16 selection.
    pub range: Option<std::ops::Range<usize>>,
}
impl ShortcutQuery {
    /// Typing a slash into the separate plus search scopes it to actions without
    /// turning the query into a range in the main editor or an absolute path.
    pub fn actions_only(&self) -> bool {
        self.trigger == ShortcutTrigger::Slash
            || (self.trigger == ShortcutTrigger::Plus && self.text.starts_with('/'))
    }

    pub fn inline(source: &str, anchor: usize, caret: usize) -> Option<Self> {
        if anchor != caret || caret == 0 {
            return None;
        }
        let mut end = 0;
        let mut units = 0;
        for ch in source.chars() {
            units += ch.len_utf16();
            end += ch.len_utf8();
            if units >= caret {
                break;
            }
        }
        if units != caret {
            return None;
        }
        let prefix = &source[..end];
        if let Some(q) = prefix.strip_prefix('/') {
            return (!q.contains('/') && !q.contains(char::is_whitespace)).then(|| Self {
                trigger: ShortcutTrigger::Slash,
                text: q.into(),
                range: Some(0..end),
            });
        }
        let valid = |start| {
            prefix[..start]
                .chars()
                .next_back()
                .is_none_or(|c| c.is_whitespace() || "([{<".contains(c))
        };
        let start = if let Some(i) = prefix.rfind("@\"")
            && valid(i)
            && !prefix[i + 2..].contains(['"', '\n', '\r'])
        {
            i
        } else {
            let i = prefix.rfind('@')?;
            if !valid(i)
                || prefix[i + 1..].contains(char::is_whitespace)
                || prefix[i + 1..].contains('"')
            {
                return None;
            }
            i
        };
        Some(Self {
            trigger: ShortcutTrigger::At,
            text: prefix[start + 1..].into(),
            range: Some(start..end),
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutRequest {
    pub selection: SelectionToken,
    pub epoch: u64,
    pub revision: u64,
    pub source: String,
    pub query: ShortcutQuery,
}
impl ShortcutRequest {
    pub fn capture(snapshot: &RunSnapshot, query: ShortcutQuery) -> Option<Self> {
        Some(Self {
            selection: snapshot.selection.clone()?,
            epoch: snapshot.connection_epoch,
            revision: snapshot.draft_context_revision,
            source: snapshot.draft.text.clone(),
            query,
        })
    }
    pub fn current(&self, snapshot: &RunSnapshot) -> bool {
        snapshot.selection.as_ref() == Some(&self.selection)
            && snapshot.connection_epoch == self.epoch
            && snapshot.draft_context_revision == self.revision
            && snapshot.draft.text == self.source
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortcutResolution {
    Picker,
    Command { name: String, attachments: bool },
    Skill { name: String, id: String },
    File { path: String, directory: bool },
    Turn { id: String, excerpt: String },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutDescriptor {
    pub title: String,
    pub detail: String,
    pub resolution: ShortcutResolution,
    pub unavailable: Option<String>,
}
impl ShortcutResolution {
    pub fn id(&self) -> String {
        match self {
            Self::Picker => "picker".into(),
            Self::Command { name, .. } => format!("command:{name}"),
            Self::Skill { id, .. } => format!("skill:{id}"),
            Self::File { path, .. } => format!("file:{path}"),
            Self::Turn { id, .. } => format!("turn:{id}"),
        }
    }
    pub fn compatible(&self, draft: &ComposerDraft) -> bool {
        match self {
            Self::Command { attachments, .. } => {
                draft.annotations.is_empty()
                    && draft.artifacts.iter().all(|a| {
                        matches!(a, ComposerArtifact::Command { .. })
                            || (*attachments && matches!(a, ComposerArtifact::Attachment { .. }))
                    })
            }
            Self::Picker => !draft.artifacts.iter().any(|a| {
                matches!(
                    a,
                    ComposerArtifact::Command {
                        supports_attachments: false,
                        ..
                    }
                )
            }),
            _ => !draft
                .artifacts
                .iter()
                .any(|a| matches!(a, ComposerArtifact::Command { .. })),
        }
    }
    pub(crate) fn apply(
        &self,
        draft: &mut ComposerDraft,
        query: &ShortcutQuery,
        drill: bool,
    ) -> Result<usize> {
        require(
            self.compatible(draft),
            "shortcut conflicts with draft context",
        )?;
        let mut caret = 0;
        if let Some(range) = query.range.clone() {
            require(
                query.trigger != ShortcutTrigger::Plus && draft.text.get(range.clone()).is_some(),
                "shortcut range changed",
            )?;
            caret = draft.text[..range.start].encode_utf16().count();
            let mut replacement = String::new();
            if drill
                && let Self::File {
                    path,
                    directory: true,
                } = self
            {
                let quote = if query.text.starts_with('"') || path.contains(char::is_whitespace) {
                    "\""
                } else {
                    ""
                };
                replacement = format!("@{quote}{}/", path.trim_end_matches('/'));
            }
            caret += replacement.encode_utf16().count();
            draft.text.replace_range(range, &replacement);
            if drill {
                return Ok(caret);
            }
        }
        let id = self.id();
        let artifact = match self {
            Self::Command { name, attachments } => {
                draft
                    .artifacts
                    .retain(|a| !matches!(a, ComposerArtifact::Command { .. }));
                ComposerArtifact::Command {
                    id,
                    name: name.clone(),
                    supports_attachments: *attachments,
                }
            }
            Self::Skill { name, id: skill_id } => ComposerArtifact::Skill {
                id,
                name: name.clone(),
                skill_id: skill_id.clone(),
            },
            Self::File { path, .. } => ComposerArtifact::Reference {
                id,
                path: Some(path.clone()),
                mention: None,
                excerpt: None,
            },
            Self::Turn { excerpt, .. } => ComposerArtifact::Reference {
                id,
                excerpt: Some(excerpt.clone()),
                mention: None,
                path: None,
            },
            Self::Picker => {
                return Err(tekes_agent_contract::Error::Protocol(
                    "picker requires host".into(),
                ));
            }
        };
        if !draft.artifacts.iter().any(|a| a.id() == artifact.id()) {
            draft.artifacts.push(artifact)
        }
        Ok(caret)
    }
}

pub async fn load_shortcuts(
    runtime: &SessionRuntime,
    request: &ShortcutRequest,
    commands: bool,
) -> Result<Vec<ShortcutDescriptor>> {
    let ComposerDestination::Run { scope } = &request.selection.destination else {
        return Ok(vec![]);
    };
    if scope.thread_id != scope.session_id || request.query.trigger == ShortcutTrigger::At {
        return Ok(vec![]);
    }
    let method = if commands {
        "commands/list"
    } else {
        "skills/list"
    };
    let supported = runtime.inspect(|state| {
        state.endpoint_id == scope.endpoint_id
            && state.endpoint_capabilities.supports(method)
            && (!commands || state.endpoint_capabilities.supports("commands/run"))
    });
    if !supported {
        return Ok(vec![]);
    }
    let raw = runtime
        .call_at_epoch(
            request.epoch,
            method,
            json!({"sessionId":scope.session_id}),
            &uuid::Uuid::new_v4().to_string(),
        )
        .await?;
    let rows = if commands {
        normalize_commands(&raw)?
    } else {
        normalize_skills(&raw)?
    };
    Ok(rows
        .into_iter()
        .map(|r| {
            let name = r["name"].as_str().expect("normalized name").to_owned();
            let title = r["title"].as_str().unwrap_or(&name);
            let label = if commands {
                format!("/{name}")
            } else {
                title.to_owned()
            };
            let detail = r["argumentHint"]
                .as_str()
                .or(r["description"].as_str())
                .unwrap_or("")
                .to_owned();
            ShortcutDescriptor {
                title: label,
                detail,
                resolution: if commands {
                    ShortcutResolution::Command {
                        name,
                        attachments: r["supportsAttachments"] == true,
                    }
                } else {
                    ShortcutResolution::Skill {
                        id: name.clone(),
                        name,
                    }
                },
                unavailable: r["unavailableReason"].as_str().map(str::to_owned),
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trigger_ranges_keep_unicode_suffix_and_directory_quotes() {
        let source = "📝 看 @\"My Docs 后文";
        let caret = "📝 看 @\"My Docs".encode_utf16().count();
        let query = ShortcutQuery::inline(source, caret, caret).unwrap();
        assert_eq!(query.text, "\"My Docs");
        let mut draft = ComposerDraft {
            text: source.into(),
            ..Default::default()
        };
        let directory = ShortcutResolution::File {
            path: "My Docs".into(),
            directory: true,
        };
        let end = directory.apply(&mut draft, &query, true).unwrap();
        assert_eq!(draft.text, "📝 看 @\"My Docs/ 后文");
        let file = ShortcutResolution::File {
            path: "My Docs/input.md".into(),
            directory: false,
        };
        let next = ShortcutQuery::inline(&draft.text, end, end).unwrap();
        file.apply(&mut draft, &next, false).unwrap();
        assert_eq!(draft.text, "📝 看  后文");
        assert_eq!(draft.artifacts.len(), 1);
        assert!(
            matches!(draft.compile(false).unwrap(),crate::SubmissionPlan::Prompt{content,..} if content[0]["text"].as_str().unwrap().contains("My Docs/input.md"))
        );
    }
    #[test]
    fn ordinary_tokens_and_selections_do_not_trigger() {
        for source in [
            " /run",
            "/tmp/name",
            "/action arg",
            "a@b.test",
            "https://x/@name",
            "\\@literal",
            "@\"closed\"",
            "@@no",
        ] {
            let end = source.encode_utf16().count();
            assert_eq!(ShortcutQuery::inline(source, end, end), None, "{source}");
        }
        assert!(ShortcutQuery::inline("/run", 1, 4).is_none());
        assert!(ShortcutQuery::inline("@🍵", 2, 2).is_none());
    }
}
