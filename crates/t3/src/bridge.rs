//! Scope and correlation checks for the Codex 0.177.1 stdio bridge.
//!
//! The caller owns the independently verified OS confinement. This module
//! validates frames and dispatch authority and does not start a provider or
//! connect to an external service.

use std::{
    collections::HashMap,
    ffi::OsStr,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    DispatchLease, ProviderError, TurnIntent, TurnInterval, WorktreeProof,
    journal::{Journal, check_directory},
    types::{now_ms, worktree_valid},
    wire::{MAX_REPLY, decode},
};

/// A capability split for one regular file of a scoped synthetic checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileGrant {
    /// A fixed file name in the isolated worktree.
    pub name: &'static str,
    /// Whether the named role may write this file.
    pub writable: bool,
}

/// Exact mounts needed by the approved role. Invoice roles use a read-only
/// checkout and have no writable files.
///
/// # Errors
///
/// An unrecognized role has no permission profile.
pub fn file_grants(role: &str) -> Result<Option<[FileGrant; 2]>, ProviderError> {
    let (left, right, write_left, write_right) = match role {
        "minutes" => ("format.mjs", "format.test.mjs", true, true),
        "inspect" => ("format.mjs", "format.test.mjs", false, false),
        "module" => ("index.mjs", "index.test.mjs", true, false),
        "examples" => ("index.mjs", "index.test.mjs", false, true),
        "solo" => ("index.mjs", "index.test.mjs", true, true),
        "audit" | "suggest" => ("index.mjs", "index.test.mjs", false, false),
        "net-1" | "net-2" | "tax-1" | "tax-2" | "total-1" | "total-2" | "review" => {
            return Ok(None);
        }
        _ => return Err(ProviderError::Scope),
    };
    Ok(Some([
        FileGrant {
            name: left,
            writable: write_left,
        },
        FileGrant {
            name: right,
            writable: write_right,
        },
    ]))
}

/// The only legacy TLS egress destinations. The bridge never connects here directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EgressHost {
    /// ChatGPT service.
    ChatGpt,
    /// OpenAI authentication service.
    Auth,
}

impl EgressHost {
    /// DNS name to resolve after exact authority validation.
    pub fn hostname(self) -> &'static str {
        match self {
            Self::ChatGpt => "chatgpt.com",
            Self::Auth => "auth.openai.com",
        }
    }
}

/// Validates a complete, bounded CONNECT header from the private proxy socket.
///
/// # Errors
///
/// Any other authority, scheme, protocol version, request line or embedded
/// frame is rejected without opening a connection.
pub fn connect_target(head: &[u8]) -> Result<EgressHost, ProviderError> {
    if head.len() > 8192 || !head.ends_with(b"\r\n\r\n") || !head.is_ascii() {
        return Err(ProviderError::Protocol);
    }
    let text = std::str::from_utf8(head).map_err(|_| ProviderError::Protocol)?;
    let (line, headers) = text.split_once("\r\n").ok_or(ProviderError::Protocol)?;
    // Reject malformed and folded headers and bytes after the header terminator.
    let fields = if headers == "\r\n" {
        ""
    } else {
        headers
            .strip_suffix("\r\n\r\n")
            .ok_or(ProviderError::Protocol)?
    };
    for header in fields
        .split("\r\n")
        .filter(|line| !fields.is_empty() || !line.is_empty())
    {
        let (key, value) = header.split_once(':').ok_or(ProviderError::Protocol)?;
        if key.is_empty()
            || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            || value.bytes().any(|c| c.is_ascii_control() && c != b'\t')
        {
            return Err(ProviderError::Protocol);
        }
    }
    match line {
        "CONNECT chatgpt.com:443 HTTP/1.1" => Ok(EgressHost::ChatGpt),
        "CONNECT auth.openai.com:443 HTTP/1.1" => Ok(EgressHost::Auth),
        _ => Err(ProviderError::Scope),
    }
}

/// Parsed and redacted transport changes after accepting one provider frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeEvent {
    /// An ordinary reply or notification.
    Forward,
    /// A turn was started after scope checks.
    Started,
    /// Terminal evidence was correlated and written durably.
    Completed(TurnInterval),
    /// A correlated turn failed or was interrupted.
    Stopped,
    /// A reply to a bridge-originated interrupt must not reach T3's request table.
    Suppress,
}

/// Maintains native Codex thread, request and turn correlation for one worktree.
pub struct CodexBridge {
    scope: TurnIntent,
    state: Journal,
    checkout: PathBuf,
    worktree: String,
    writable: bool,
    thread: Option<String>,
    active: Option<ActiveTurn>,
    pending: HashMap<RpcId, Purpose>,
    turn_spent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
enum RpcId {
    Number(i64),
    Text(String),
}

impl RpcId {
    fn validate(&self) -> Result<(), ProviderError> {
        match self {
            Self::Number(number) if number.unsigned_abs() <= 9_007_199_254_740_991 => Ok(()),
            Self::Text(id) if native_id_valid(id) => Ok(()),
            _ => Err(ProviderError::Protocol),
        }
    }
}

#[derive(Debug, Deserialize)]
struct Frame {
    id: Option<RpcId>,
    method: Option<String>,
    params: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    result: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    error: Option<Value>,
}

fn present<'de, D: serde::Deserializer<'de>>(source: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(source).map(Some)
}

impl Frame {
    fn parse(bytes: &[u8]) -> Result<Self, ProviderError> {
        let frame: Frame = decode(bytes)?;
        if let Some(id) = &frame.id {
            id.validate()?;
        }
        if frame
            .method
            .as_ref()
            .is_some_and(|name| name.is_empty() || name.len() > 96)
        {
            return Err(ProviderError::Protocol);
        }
        Ok(frame)
    }
}

#[derive(Debug, Clone, Copy)]
enum Purpose {
    Discovery,
    ThreadStart,
    ThreadResume,
    TurnStart,
    Interrupt,
}

#[derive(Debug, Default)]
struct ActiveTurn {
    native_id: Option<String>,
    started_at: Option<u64>,
    interrupted: bool,
}

impl CodexBridge {
    /// Binds the bridge to a canonical authorized checkout within the T3 state root.
    ///
    /// The caller can supply a prior native thread ID when restoring an external
    /// session mapped durably by the owner. Replay alone cannot start a second turn.
    ///
    /// # Errors
    ///
    /// Rejects unbound paths, invalid native identities and unknown permission profiles.
    pub fn new(
        state_root: &Path,
        checkout: &Path,
        scope: TurnIntent,
        prior_thread: Option<String>,
    ) -> Result<Self, ProviderError> {
        check_directory(state_root)?;
        check_directory(checkout)?;
        let worktree = checkout
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or(ProviderError::Scope)?;
        if checkout.parent() != Some(state_root.join("t3-runtime/worktrees/repo").as_path())
            || !worktree_valid(worktree)
            || !worktree.starts_with("factory-")
            || prior_thread
                .as_deref()
                .is_some_and(|id| !native_id_valid(id))
        {
            return Err(ProviderError::Scope);
        }
        let writable = file_grants(scope.role())?
            .is_some_and(|grants| grants.iter().any(|grant| grant.writable));
        let recovered = prior_thread.is_some();
        Ok(Self {
            scope,
            state: Journal::open(state_root)?,
            checkout: checkout.to_owned(),
            worktree: worktree.to_owned(),
            writable,
            thread: prior_thread,
            active: None,
            pending: HashMap::new(),
            turn_spent: recovered,
        })
    }

    /// Converts one T3 frame into a strictly scoped provider frame. Every
    /// thread start/resume and turn start revalidates the durable intent, lease
    /// and exact Git checkout just before the caller can forward bytes.
    ///
    /// # Errors
    ///
    /// Unavailable capabilities, changed scope and unrecognized protocol values
    /// close the connection without forwarding the frame.
    pub fn to_provider(
        &mut self,
        bytes: &[u8],
        lease: DispatchLease,
        verify: impl FnOnce(&WorktreeProof<'_>) -> Result<(), ProviderError>,
    ) -> Result<Vec<u8>, ProviderError> {
        let frame = Frame::parse(bytes)?;
        let method = frame.method.as_deref().ok_or(ProviderError::Protocol)?;
        if frame.result.is_some() || frame.error.is_some() {
            return Err(ProviderError::Protocol);
        }
        if method == "initialized" && frame.id.is_none() {
            return encode(json!({ "method": "initialized" }));
        }
        let id = frame.id.ok_or(ProviderError::Protocol)?;
        if self.pending.contains_key(&id) || self.pending.len() >= 64 {
            return Err(ProviderError::Conflict);
        }
        let mut params = frame.params.unwrap_or_else(|| json!({}));
        let purpose = match method {
            "initialize" => {
                if self
                    .pending
                    .values()
                    .any(|other| matches!(other, Purpose::Discovery))
                {
                    return Err(ProviderError::Conflict);
                }
                Purpose::Discovery
            }
            "account/read" | "skills/list" | "model/list" => {
                // In particular, skills/list must not enumerate arbitrary cwd values.
                params = json!({});
                Purpose::Discovery
            }
            "thread/start" | "thread/resume" | "turn/start" => {
                let purpose = self.scope_request(method, &mut params)?;
                self.state.verify_dispatch(&self.scope)?;
                verify(&WorktreeProof {
                    path: &self.checkout,
                    branch: &self.scope.branch(),
                    sha: self.scope.sha(),
                })?;
                lease.check()?;
                if matches!(purpose, Purpose::TurnStart) {
                    self.active = Some(ActiveTurn::default());
                    self.turn_spent = true;
                }
                purpose
            }
            "thread/read" | "thread/unsubscribe" => {
                let bound = self.thread.as_deref().ok_or(ProviderError::Scope)?;
                if params.get("threadId").and_then(Value::as_str) != Some(bound) {
                    return Err(ProviderError::Scope);
                }
                Purpose::Discovery
            }
            _ => return Err(ProviderError::Unavailable),
        };
        let output = encode(json!({ "id": id, "method": method, "params": params }))?;
        self.pending.insert(id, purpose);
        Ok(output)
    }

    fn scope_request(&self, method: &str, params: &mut Value) -> Result<Purpose, ProviderError> {
        let map = params.as_object_mut().ok_or(ProviderError::Protocol)?;
        let wanted = match method {
            "thread/start"
                if self.thread.is_none()
                    && !self
                        .pending
                        .values()
                        .any(|other| matches!(other, Purpose::ThreadStart)) =>
            {
                Purpose::ThreadStart
            }
            "thread/resume"
                if self.active.is_none()
                    && !self
                        .pending
                        .values()
                        .any(|other| matches!(other, Purpose::ThreadResume)) =>
            {
                Purpose::ThreadResume
            }
            "turn/start" if self.active.is_none() && !self.turn_spent => Purpose::TurnStart,
            _ => return Err(ProviderError::Conflict),
        };
        if !matches!(wanted, Purpose::ThreadStart) {
            let bound = self.thread.as_deref().ok_or(ProviderError::Scope)?;
            if map.get("threadId").and_then(Value::as_str) != Some(bound) {
                return Err(ProviderError::Scope);
            }
        }
        // A missing cwd on a known thread is inferred from its immutable binding.
        let cwd = map
            .get("cwd")
            .filter(|value| !value.is_null())
            .and_then(Value::as_str)
            .map(Path::new);
        if matches!(wanted, Purpose::ThreadStart) && cwd.is_none()
            || map
                .get("cwd")
                .is_some_and(|value| !value.is_null() && !value.is_string())
            || cwd.is_some_and(|path| path.as_os_str() != self.checkout.as_os_str())
        {
            return Err(ProviderError::Scope);
        }
        map.insert(
            "cwd".into(),
            serde_json::to_value(&self.checkout).map_err(|_| ProviderError::Protocol)?,
        );

        map.remove("sandbox");
        map.remove("sandboxPolicy");
        map.remove("permissions");
        map.remove("permissionProfile");
        map.remove("config");
        map.remove("modelProvider");
        map.remove("runtimeWorkspaceRoots");
        map.insert("approvalPolicy".into(), json!("never"));
        map.insert("approvalsReviewer".into(), json!("user"));
        if matches!(wanted, Purpose::TurnStart) {
            let valid = map
                .get("input")
                .and_then(Value::as_array)
                .is_some_and(|items| {
                    !items.is_empty()
                        && items.iter().all(|item| {
                            item.get("type").and_then(Value::as_str) == Some("text")
                                && item.get("text").is_some_and(Value::is_string)
                        })
                });
            if !valid {
                return Err(ProviderError::Protocol);
            }
            map.insert("serviceTier".into(), json!("default"));
            map.insert("effort".into(), json!("low"));
        } else {
            map.remove("serviceTier");
        }
        Ok(wanted)
    }

    /// Checks provider permissions and lifecycle notifications, recording only
    /// correlated timings. The caller must stop the connection on any error.
    ///
    /// # Errors
    ///
    /// Rejects unsolicited requests, lost or ambiguous identities, unknown
    /// terminal statuses, duplicates and unexpected permissions.
    pub fn from_provider(&mut self, bytes: &[u8]) -> Result<BridgeEvent, ProviderError> {
        let frame = Frame::parse(bytes)?;
        match (&frame.method, frame.id) {
            (Some(_), Some(_)) => Err(ProviderError::Scope),
            (Some(method), None) if frame.result.is_none() && frame.error.is_none() => {
                self.notification(method, frame.params.as_ref())
            }
            (Some(_), None) => Err(ProviderError::Protocol),
            (None, Some(id)) => self.reply(id, frame.result.as_ref(), frame.error.as_ref()),
            (None, None) => Err(ProviderError::Protocol),
        }
    }

    fn reply(
        &mut self,
        id: RpcId,
        result: Option<&Value>,
        error: Option<&Value>,
    ) -> Result<BridgeEvent, ProviderError> {
        let purpose = self.pending.remove(&id).ok_or(ProviderError::Conflict)?;
        if result.is_some() == error.is_some() {
            return Err(ProviderError::Protocol);
        }
        if matches!(purpose, Purpose::Interrupt) {
            return Ok(BridgeEvent::Suppress);
        }
        if let Some(data) = result {
            match purpose {
                Purpose::ThreadStart | Purpose::ThreadResume => {
                    let allowed = if self.writable {
                        "workspaceWrite"
                    } else {
                        "readOnly"
                    };
                    if data.get("approvalPolicy").and_then(Value::as_str) != Some("never")
                        || data.pointer("/sandbox/type").and_then(Value::as_str) != Some(allowed)
                        || data
                            .pointer("/sandbox/networkAccess")
                            .is_some_and(|value| value.as_bool() != Some(false))
                    {
                        return Err(ProviderError::Scope);
                    }
                    let native = required_id(data.pointer("/thread/id"))?;
                    if self.thread.as_deref().is_some_and(|bound| bound != native) {
                        return Err(ProviderError::Conflict);
                    }
                    if let Some(path) = data.pointer("/thread/cwd")
                        && path.as_str().map(Path::new) != Some(self.checkout.as_path())
                    {
                        return Err(ProviderError::Scope);
                    }
                    self.thread = Some(native.to_owned());
                }
                Purpose::TurnStart => {
                    let id = required_id(data.pointer("/turn/id"))?;
                    let active = self.active.as_mut().ok_or(ProviderError::Conflict)?;
                    if active.native_id.as_deref().is_some_and(|known| known != id) {
                        return Err(ProviderError::Conflict);
                    }
                    active.native_id = Some(id.to_owned());
                }
                Purpose::Discovery | Purpose::Interrupt => {}
            }
        } else if matches!(purpose, Purpose::TurnStart) {
            // An error may arrive after an external effect. The bridge must
            // stop instead of permitting a different turn on this checkout.
            return Err(ProviderError::Transport);
        }
        Ok(BridgeEvent::Forward)
    }

    fn notification(
        &mut self,
        method: &str,
        params: Option<&Value>,
    ) -> Result<BridgeEvent, ProviderError> {
        let Some(params) = params else {
            return Err(ProviderError::Protocol);
        };
        if let Some(thread) = params.get("threadId").and_then(Value::as_str)
            && self.thread.as_deref() != Some(thread)
        {
            return Err(ProviderError::Conflict);
        }
        if !matches!(method, "turn/started" | "turn/completed") {
            return Ok(BridgeEvent::Forward);
        }
        let thread_id = required_id(params.get("threadId"))?;
        if self.thread.as_deref() != Some(thread_id) {
            return Err(ProviderError::Conflict);
        }
        let native_id = required_id(params.pointer("/turn/id"))?;
        let status = params
            .pointer("/turn/status")
            .and_then(Value::as_str)
            .ok_or(ProviderError::Protocol)?;
        let active = self.active.as_mut().ok_or(ProviderError::Conflict)?;
        if active
            .native_id
            .as_deref()
            .is_some_and(|known| known != native_id)
        {
            return Err(ProviderError::Conflict);
        }
        match (method, status) {
            ("turn/started", "inProgress") if active.started_at.is_none() => {
                active.native_id = Some(native_id.to_owned());
                active.started_at = Some(now_ms()?);
                Ok(BridgeEvent::Started)
            }
            ("turn/completed", "completed" | "failed" | "interrupted") => {
                let started_at = active.started_at.ok_or(ProviderError::Conflict)?;
                self.active = None;
                if status != "completed" {
                    return Ok(BridgeEvent::Stopped);
                }
                let interval = TurnInterval {
                    started_at,
                    completed_at: now_ms()?,
                };
                if interval.completed_at < interval.started_at {
                    return Err(ProviderError::Conflict);
                }
                self.state.record_interval(&self.worktree, &interval)?;
                Ok(BridgeEvent::Completed(interval))
            }
            _ => Err(ProviderError::Conflict),
        }
    }

    /// Builds one bridge-originated interrupt for the active turn on a durable
    /// cancellation marker. The returned request ID is reserved by the bridge.
    /// The reply is suppressed and does not itself confirm termination.
    ///
    /// # Errors
    ///
    /// A malformed marker or identity leaves the outcome unconfirmed.
    pub fn interrupt_requested(&mut self) -> Result<Option<Vec<u8>>, ProviderError> {
        if !self.state.cancelled(&self.scope)? {
            return Ok(None);
        }
        let (Some(thread), Some(active)) = (&self.thread, &mut self.active) else {
            return Ok(None);
        };
        let Some(turn_id) = active.native_id.as_deref() else {
            return Ok(None);
        };
        if active.interrupted {
            return Ok(None);
        }
        let id = RpcId::Text(format!("forgecrade-interrupt-{turn_id}"));
        if self.pending.contains_key(&id) {
            return Err(ProviderError::Conflict);
        }
        id.validate()?;
        let bytes = encode(
            json!({ "method": "turn/interrupt", "id": id, "params": { "threadId": thread, "turnId": turn_id } }),
        )?;
        self.pending.insert(id, Purpose::Interrupt);
        active.interrupted = true;
        Ok(Some(bytes))
    }
}

fn encode(frame: Value) -> Result<Vec<u8>, ProviderError> {
    let mut bytes = serde_json::to_vec(&frame).map_err(|_| ProviderError::Protocol)?;
    if bytes.len() >= MAX_REPLY {
        return Err(ProviderError::Protocol);
    }
    bytes.push(b'\n');
    Ok(bytes)
}

fn required_id(value: Option<&Value>) -> Result<&str, ProviderError> {
    value
        .and_then(Value::as_str)
        .filter(|id| native_id_valid(id))
        .ok_or(ProviderError::Protocol)
}

fn native_id_valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b':' | b'-' | b'.' | b'%'))
}
