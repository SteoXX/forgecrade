//! Parser for the public T3 v0.1.16 thread listing and detail.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use serde::Deserialize;

use crate::{ProviderError, StopCode, TurnIntent, types::runtime_id_valid};

pub(crate) const MAX_REPLY: usize = 256_000;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ThreadRow {
    pub(crate) title: String,
    pub(crate) project_id: String,
    pub(crate) thread_id: String,
    // Required nullable value. A missing key leaves the producer's semantics ambiguous.
    pub(crate) latest_run_id: NullableId,
}

impl ThreadRow {
    fn validate(&self) -> Result<(), ProviderError> {
        if runtime_id_valid(&self.project_id)
            && runtime_id_valid(&self.thread_id)
            && self.latest_run_id.get().is_none_or(runtime_id_valid)
        {
            Ok(())
        } else {
            Err(ProviderError::Protocol)
        }
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub(crate) enum NullableId {
    Present(String),
    Null(()),
}
impl NullableId {
    pub(crate) fn get(&self) -> Option<&str> {
        match self {
            Self::Present(id) => Some(id),
            Self::Null(()) => None,
        }
    }
}

pub(crate) struct Listing {
    rows: Vec<ThreadRow>,
    owners: HashMap<String, String>,
}

impl Listing {
    pub(crate) fn from_slice(bytes: &[u8]) -> Result<Self, ProviderError> {
        let rows: Vec<ThreadRow> = decode(bytes)?;
        let mut threads = HashSet::with_capacity(rows.len());
        let mut owners = HashMap::with_capacity(rows.len());
        for row in &rows {
            row.validate()?;
            if !threads.insert(row.thread_id.as_str())
                || row.latest_run_id.get().is_some_and(|run| {
                    owners
                        .insert(run.to_owned(), row.thread_id.clone())
                        .is_some()
                })
            {
                return Err(ProviderError::Conflict);
            }
        }
        Ok(Self { rows, owners })
    }

    pub(crate) fn match_title(&self, expected: &str) -> Result<Option<&ThreadRow>, ProviderError> {
        let mut matches = self.rows.iter().filter(|row| row.title == expected);
        let first = matches.next();
        if matches.next().is_some() {
            return Err(ProviderError::Conflict);
        }
        Ok(first)
    }

    pub(crate) fn correlate(
        &self,
        listed: &ThreadRow,
        detail: &Detail,
        intent: &TurnIntent,
    ) -> Result<(), ProviderError> {
        let current = &detail.thread;
        current.row.validate()?;
        let current_run = current.row.latest_run_id.get();
        if current.row.title != listed.title
            || current.row.thread_id != listed.thread_id
            || current.row.project_id != listed.project_id
            || current.provider_instance_id != "codex"
            || current.model != intent.model()
            || current.run_count > 1
            || current.pending_request_count != 0
            || listed
                .latest_run_id
                .get()
                .is_some_and(|run| current_run != Some(run))
            || current_run.is_some_and(|run| {
                self.owners
                    .get(run)
                    .is_some_and(|owner| owner != &listed.thread_id)
            })
        {
            return Err(ProviderError::Conflict);
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct Detail {
    pub(crate) thread: Thread,
    messages: Vec<Message>,
    error: ProviderReport,
}

impl Detail {
    pub(crate) fn check_provider(&self) -> Result<(), ProviderError> {
        let code = match &self.error {
            ProviderReport::Null(()) => return Ok(()),
            ProviderReport::Code(code) | ProviderReport::Object { code } => code.as_str(),
            ProviderReport::Opaque(_) => return Err(ProviderError::Protocol),
        };
        let reason = match code {
            "rate_limit_exceeded" | "rate_limit" | "too_many_requests" => StopCode::RateLimit,
            "usage_limit_reached" | "quota_exceeded" | "insufficient_quota" => StopCode::Quota,
            "authentication_required" | "unauthorized" | "authentication_error" => StopCode::Auth,
            "timeout" | "deadline_exceeded" => StopCode::Timeout,
            "model_not_available" | "model_not_found" | "provider_unavailable" => {
                StopCode::Provider
            }
            _ => return Err(ProviderError::Protocol),
        };
        Err(ProviderError::Stopped(reason))
    }

    pub(crate) fn output(&self, run: &str) -> Result<&str, ProviderError> {
        if self
            .messages
            .iter()
            .any(|message| !runtime_id_valid(&message.run_id))
        {
            return Err(ProviderError::Protocol);
        }
        // ECMAScript trim differs from Rust at U+FEFF and U+0085.
        self.messages
            .iter()
            .rev()
            .find(|message| message.role == Role::Assistant && message.run_id == run)
            .map(|message| {
                message
                    .text
                    .trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'))
            })
            .ok_or(ProviderError::Protocol)
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ProviderReport {
    Null(()),
    Code(String),
    Object { code: String },
    Opaque(serde::de::IgnoredAny),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Thread {
    #[serde(flatten)]
    pub(crate) row: ThreadRow,
    pub(crate) branch: Option<String>,
    pub(crate) worktree_path: Option<PathBuf>,
    pub(crate) status: ThreadStatus,
    pub(crate) model: String,
    pub(crate) provider_instance_id: String,
    pub(crate) run_count: u32,
    pub(crate) pending_request_count: u32,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ThreadStatus {
    Queued,
    Starting,
    Idle,
    Running,
    Completed,
    Cancelled,
    Failed,
    Interrupted,
}

#[derive(Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Role {
    Assistant,
    System,
    User,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct Message {
    role: Role,
    run_id: String,
    text: String,
}

pub(crate) fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, ProviderError> {
    if bytes.len() > MAX_REPLY {
        return Err(ProviderError::Protocol);
    }
    serde_json::from_slice(bytes).map_err(|_| ProviderError::Protocol)
}

pub(crate) fn declares_flags(help: &[u8], expected: &[&str]) -> Result<(), ProviderError> {
    if help.len() > MAX_REPLY {
        return Err(ProviderError::Protocol);
    }
    let text = std::str::from_utf8(help).map_err(|_| ProviderError::Protocol)?;
    let mut flags = false;
    let mut names = HashSet::new();
    for line in text.lines() {
        if line.starts_with(|c: char| !c.is_whitespace()) {
            flags = line == "FLAGS";
        }
        if flags
            && let Some(name) = line.strip_prefix("  --").and_then(|line| {
                line.split_whitespace()
                    .next()
                    .filter(|name| line.starts_with(name))
            })
        {
            names.insert(name);
        }
    }
    if expected.iter().all(|name| names.contains(name)) {
        Ok(())
    } else {
        Err(ProviderError::Unavailable)
    }
}
