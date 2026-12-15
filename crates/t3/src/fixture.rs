//! Deterministic Codex App Server peer for the networkless T3 fixture.

use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use uuid::Uuid;

use crate::{
    DispatchVersion, M2Input, ProviderError, TurnIntent, TurnInterval,
    journal::{Journal, check_directory},
    offline::git,
    types::{now_ms, worktree_valid},
};

const MAX_FRAME: u64 = 256_000;

#[derive(Clone, Debug)]
struct KnownThread {
    path: PathBuf,
    worktree: String,
    intent: FixtureScope,
    dispatched: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FixtureScope {
    Invoice(TurnIntent),
    M2(M2Input),
}

impl FixtureScope {
    fn model(&self) -> &'static str {
        match self {
            Self::Invoice(intent) => intent.model(),
            Self::M2(_) => crate::m2::MODEL,
        }
    }

    fn cancelled(&self, journal: &Journal) -> Result<bool, ProviderError> {
        match self {
            Self::Invoice(intent) => journal.cancelled(intent),
            Self::M2(_) => Ok(false),
        }
    }
}

#[derive(Deserialize)]
struct Request {
    id: Option<RpcId>,
    method: String,
    params: Option<Value>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(untagged)]
enum RpcId {
    Number(i64),
    Text(String),
}

#[derive(Deserialize)]
struct ThreadStart {
    cwd: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TurnStart {
    thread_id: String,
    cwd: Option<PathBuf>,
    input: Vec<TextInput>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum TextInput {
    Text { text: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Interrupt {
    thread_id: String,
    turn_id: String,
}

struct ActiveTurn {
    id: Uuid,
    thread_id: String,
    intent: FixtureScope,
    started_at: u64,
    deferred: bool,
}

struct Peer {
    root: PathBuf,
    journal: Journal,
    threads: HashMap<String, KnownThread>,
    active: Option<ActiveTurn>,
}

pub(crate) async fn entry(args: &[OsString]) -> Result<(), ProviderError> {
    let discovery = match args {
        [one] if one == OsStr::new("--version") || one == OsStr::new("-V") => {
            Some("codex-cli 0.177.1\n")
        }
        [first, second] if first == OsStr::new("app-server") && second == OsStr::new("--help") => {
            Some("codex app-server --stdio\n")
        }
        _ => None,
    };
    if let Some(text) = discovery {
        let mut output = tokio::io::stdout();
        output
            .write_all(text.as_bytes())
            .await
            .map_err(|_| ProviderError::Transport)?;
        output.flush().await.map_err(|_| ProviderError::Transport)?;
        return Ok(());
    }
    if !args.iter().any(|arg| arg == OsStr::new("app-server")) {
        return Err(ProviderError::Scope);
    }
    crate::broker::shim().await
}

pub(crate) async fn run(root: PathBuf) -> Result<(), ProviderError> {
    let journal = Journal::open(&root)?;
    let mut peer = Peer {
        root,
        journal,
        threads: HashMap::new(),
        active: None,
    };
    let mut input = BufReader::new(tokio::io::stdin());
    let mut writer = tokio::io::stdout();
    // read_until is cancellation-safe, so timer ticks and incoming requests
    // cannot drop an incomplete JSON-RPC frame.
    let mut frame = Vec::new();
    let mut timer = tokio::time::interval(Duration::from_millis(50));
    loop {
        let remaining = (MAX_FRAME + 1).saturating_sub(frame.len() as u64);
        let mut bounded = (&mut input).take(remaining);
        tokio::select! {
            _ = timer.tick() => {
                let mut output = Vec::new();
                peer.tick(&mut output).await?;
                for value in output {
                    write_frame(&mut writer, &value).await?;
                }
            }
            read = bounded.read_until(b'\n', &mut frame) => {
                let size = read.map_err(|_| ProviderError::Transport)?;
                if size == 0 && frame.is_empty() { return Ok(()); }
                if size == 0 || frame.len() as u64 > MAX_FRAME || !frame.ends_with(b"\n") {
                    return Err(ProviderError::Protocol);
                }
                let request = serde_json::from_slice::<Request>(&frame).map_err(|_| ProviderError::Protocol)?;
                frame.clear();
                let mut output = Vec::new();
                peer.request(request, &mut output).await;
                for value in output {
                    write_frame(&mut writer, &value).await?;
                }
            }
        }
    }
}

// The host-side broker permits only the initial discovery messages before it
// knows which single checkout to mount into the provider process.
pub(crate) enum BrokerRequest {
    Discovery(Option<Value>),
    Thread(PathBuf),
}

pub(crate) fn opening_message(bytes: &[u8]) -> Result<BrokerRequest, ProviderError> {
    let request: Request = serde_json::from_slice(bytes).map_err(|_| ProviderError::Protocol)?;
    if request.method == "initialized" && request.id.is_none() {
        return Ok(BrokerRequest::Discovery(None));
    }
    let id = request.id.ok_or(ProviderError::Protocol)?;
    if request.method == "thread/start" {
        let start: ThreadStart = parse(request.params)?;
        return Ok(BrokerRequest::Thread(start.cwd));
    }
    if request.method == "config/read" {
        return Ok(BrokerRequest::Discovery(Some(json!({
            "id": id, "error": { "code": -32000, "message": "Fixture request refused" },
        }))));
    }
    let result = discovery_reply(&request.method).ok_or(ProviderError::Scope)?;
    Ok(BrokerRequest::Discovery(Some(
        json!({"id": id, "result": result}),
    )))
}

fn discovery_reply(method: &str) -> Option<Value> {
    match method {
        "initialize" => Some(json!({
            "userAgent": "forgecrade-fixture/1", "codexHome": "/tmp", "platformFamily": "unix", "platformOs": "linux",
        })),
        "account/read" => Some(json!({ "account": null, "requiresOpenaiAuth": false })),
        "skills/list" | "model/list" => Some(json!({ "data": [] })),
        _ => None,
    }
}

/// Optional T3 metadata operations are outside the read-only server contract.
pub(crate) fn decline_optional(bytes: &[u8]) -> Result<Option<Vec<u8>>, ProviderError> {
    let request: Request = serde_json::from_slice(bytes).map_err(|_| ProviderError::Protocol)?;
    if !matches!(
        request.method.as_str(),
        "thread/name/set" | "thread/sample" | "config/read"
    ) {
        return Ok(None);
    }
    let id = request.id.ok_or(ProviderError::Protocol)?;
    let mut reply = serde_json::to_vec(
        &json!({"id":id,"error":{"code":-32000,"message":"Fixture request refused"}}),
    )
    .map_err(|_| ProviderError::Protocol)?;
    reply.push(10);
    Ok(Some(reply))
}

pub(crate) fn check_broker_request(bytes: &[u8]) -> Result<(), ProviderError> {
    let request: Request = serde_json::from_slice(bytes).map_err(|_| ProviderError::Protocol)?;
    if discovery_reply(&request.method).is_some()
        || matches!(
            request.method.as_str(),
            "config/read" | "thread/name/set" | "thread/sample" | "turn/start" | "turn/interrupt"
        )
    {
        if request.id.is_none() {
            return Err(ProviderError::Protocol);
        }
        return Ok(());
    }
    if request.method == "initialized" && request.id.is_none() {
        return Ok(());
    }
    Err(ProviderError::Scope)
}

pub(crate) async fn writable_checkout(root: &Path, path: &Path) -> Result<bool, ProviderError> {
    let peer = Peer {
        root: root.to_owned(),
        journal: Journal::open(root)?,
        threads: HashMap::new(),
        active: None,
    };
    let checked = peer.checkout(path).await?;
    Ok(matches!(checked.intent, FixtureScope::M2(_)))
}

async fn write_frame(writer: &mut tokio::io::Stdout, value: &Value) -> Result<(), ProviderError> {
    let mut bytes = serde_json::to_vec(value).map_err(|_| ProviderError::Protocol)?;
    bytes.push(b'\n');
    writer
        .write_all(&bytes)
        .await
        .map_err(|_| ProviderError::Transport)?;
    writer.flush().await.map_err(|_| ProviderError::Transport)
}

impl Peer {
    async fn request(&mut self, request: Request, output: &mut Vec<Value>) {
        let Some(id) = request.id else {
            return;
        };
        let mut notifications = Vec::new();
        let reply = self
            .handle(&request.method, request.params, &mut notifications)
            .await;
        output.push(match reply {
            Ok(result) => json!({ "id": id, "result": result }),
            Err(_) => json!({ "id": id, "error": { "code": -32000, "message": "Fixture request refused" } }),
        });
        output.extend(notifications);
    }

    async fn handle(
        &mut self,
        method: &str,
        params: Option<Value>,
        notifications: &mut Vec<Value>,
    ) -> Result<Value, ProviderError> {
        match method {
            "initialize" | "account/read" | "skills/list" | "model/list" => {
                discovery_reply(method).ok_or(ProviderError::Protocol)
            }
            "thread/start" => {
                let request: ThreadStart = parse(params)?;
                let known = self.checkout(&request.cwd).await?;
                let id = Uuid::new_v4().to_string();
                let result = thread_result(&id, &request.cwd, known.intent.model());
                self.threads.insert(id, known);
                Ok(result)
            }
            "turn/start" => {
                let request: TurnStart = parse(params)?;
                let known = self
                    .threads
                    .get(&request.thread_id)
                    .ok_or(ProviderError::Scope)?;
                if known.dispatched
                    || self.active.is_some()
                    || request.input.is_empty()
                    || request.cwd.is_some_and(|cwd| cwd != known.path)
                    || request
                        .input
                        .iter()
                        .any(|item| matches!(item, TextInput::Text { text } if text.is_empty()))
                {
                    return Err(ProviderError::Conflict);
                }
                // Validate again after thread creation. This path cannot be
                // delegated to an arbitrary provider message or checkout.
                let current = self.checkout(&known.path).await?;
                if current.intent != known.intent {
                    return Err(ProviderError::Conflict);
                }
                if let FixtureScope::Invoice(intent) = &current.intent {
                    if let Some(role) = self.journal.granted(intent)? {
                        role.lease().check()?;
                    }
                    fixture_output(&self.journal, intent, &current.path).await?;
                }
                self.threads
                    .get_mut(&request.thread_id)
                    .ok_or(ProviderError::Scope)?
                    .dispatched = true;
                let id = Uuid::new_v4();
                let started_at = now_ms()?;
                let turn = turn_shape(id, "inProgress", started_at, None);
                notifications.push(json!({ "method": "turn/started", "params": { "threadId": request.thread_id, "turn": turn } }));
                self.active = Some(ActiveTurn {
                    id, thread_id: request.thread_id, intent: current.intent, started_at,
                    deferred: request.input.iter().any(|item| matches!(item, TextInput::Text { text } if text.contains("fixture:await-cancel"))),
                });
                Ok(json!({ "turn": turn }))
            }
            "turn/interrupt" => {
                let request: Interrupt = parse(params)?;
                let current = self.active.as_ref().ok_or(ProviderError::Conflict)?;
                if current.thread_id != request.thread_id
                    || current.id.to_string() != request.turn_id
                    || !current.intent.cancelled(&self.journal)?
                {
                    return Err(ProviderError::Conflict);
                }
                self.finish(notifications, true).await?;
                Ok(json!({}))
            }
            _ => Err(ProviderError::Unavailable),
        }
    }

    async fn tick(&mut self, output: &mut Vec<Value>) -> Result<(), ProviderError> {
        if let Some(turn) = &self.active {
            let cancelled = turn.intent.cancelled(&self.journal)?;
            // Keep the synthetic work observable while still polling for cancellation.
            let measuring = cfg!(debug_assertions)
                && matches!(&turn.intent,FixtureScope::Invoice(intent) if matches!(intent.role(),"net-1"|"tax-1"))
                && now_ms()?.saturating_sub(turn.started_at)
                    < match &turn.intent {
                        FixtureScope::Invoice(intent)
                            if self
                                .journal
                                .granted(intent)?
                                .is_some_and(|r| matches!(r.invoice_inputs(), Ok(Some(_)))) =>
                        {
                            9_100
                        }
                        _ => 1_300,
                    };
            if cancelled || (!turn.deferred && !measuring) {
                self.finish(output, cancelled).await?;
            }
        }
        Ok(())
    }

    async fn finish(
        &mut self,
        output: &mut Vec<Value>,
        interrupted: bool,
    ) -> Result<(), ProviderError> {
        let active = self.active.take().ok_or(ProviderError::Conflict)?;
        let completed = now_ms()?;
        if !interrupted {
            let thread = self
                .threads
                .get(&active.thread_id)
                .ok_or(ProviderError::Conflict)?;
            let verified = self.checkout(&thread.path).await?;
            if verified.intent != active.intent {
                return Err(ProviderError::Conflict);
            }
            let answer = match &active.intent {
                FixtureScope::Invoice(intent) => {
                    fixture_output(&self.journal, intent, &thread.path).await?
                }
                FixtureScope::M2(_) => {
                    let mut evidence = tokio::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(thread.path.join("evidence.txt"))
                        .await
                        .map_err(|_| ProviderError::Conflict)?;
                    evidence
                        .write_all(crate::m2::EVIDENCE)
                        .await
                        .map_err(|_| ProviderError::Storage)?;
                    evidence
                        .sync_all()
                        .await
                        .map_err(|_| ProviderError::Storage)?;
                    tokio::fs::File::open(&thread.path)
                        .await
                        .map_err(|_| ProviderError::Storage)?
                        .sync_all()
                        .await
                        .map_err(|_| ProviderError::Storage)?;
                    "DONE".to_owned()
                }
            };
            let item = json!({
                "type": "agentMessage", "id": Uuid::new_v4(), "text": answer, "phase": "final_answer",
                "moderation": null, "memoryCitation": null, "delivery": null, "questions": null,
                "startedAtMs": active.started_at, "completedAtMs": completed,
            });
            output.push(json!({ "method": "item/completed", "params": {
                "threadId": active.thread_id, "turnId": active.id, "item": item, "completedAtMs": completed,
            }}));
            self.journal.record_interval(
                &thread.worktree,
                &TurnInterval {
                    started_at: active.started_at,
                    completed_at: completed,
                },
            )?;
        }
        let status = if interrupted {
            "interrupted"
        } else {
            "completed"
        };
        output.push(json!({ "method": "turn/completed", "params": {
            "threadId": active.thread_id, "turn": turn_shape(active.id, status, active.started_at, Some(completed)),
        }}));
        Ok(())
    }

    async fn checkout(&self, cwd: &Path) -> Result<KnownThread, ProviderError> {
        check_directory(cwd)?;
        let scope = self.root.join("t3-runtime/worktrees/repo");
        let worktree = cwd
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or(ProviderError::Scope)?;
        let tax = cwd.parent() == Some(self.root.join("t3-runtime-tax/worktrees/repo").as_path());
        if (!tax && cwd.parent() != Some(scope.as_path()))
            || !worktree_valid(worktree)
            || !worktree.starts_with("factory-")
        {
            return Err(ProviderError::Scope);
        }
        let head = git(cwd, &["rev-parse", "--verify", "HEAD"]).await?;
        let sha = std::str::from_utf8(&head)
            .map_err(|_| ProviderError::Protocol)?
            .trim();
        let branch = git(cwd, &["symbolic-ref", "--short", "HEAD"]).await?;
        let branch = std::str::from_utf8(&branch)
            .map_err(|_| ProviderError::Protocol)?
            .trim();
        if branch == crate::m2::BRANCH {
            if tax || !crate::m2::valid_worktree(worktree) {
                return Err(ProviderError::Scope);
            }
            let intent = M2Input::new(sha)?;
            self.journal.verify_m2(&intent)?;
            return Ok(KnownThread {
                path: cwd.to_owned(),
                worktree: worktree.to_owned(),
                intent: FixtureScope::M2(intent),
                dispatched: false,
            });
        }
        let suffix = branch
            .strip_prefix("factory/")
            .ok_or(ProviderError::Scope)?;
        let (key, dispatch) = match suffix.split_once('/') {
            Some((run, role)) => (format!("{run}-{role}"), DispatchVersion::Scoped),
            None => (suffix.to_owned(), DispatchVersion::Legacy),
        };
        let intent = TurnIntent::new(&key, sha, dispatch)?;
        if intent.branch() != branch || (tax && !matches!(intent.role(), "tax-1" | "tax-2")) {
            return Err(ProviderError::Scope);
        }
        self.journal.verify_dispatch(&intent)?;
        Ok(KnownThread {
            path: cwd.to_owned(),
            worktree: worktree.to_owned(),
            intent: FixtureScope::Invoice(intent),
            dispatched: false,
        })
    }
}

fn parse<T: serde::de::DeserializeOwned>(value: Option<Value>) -> Result<T, ProviderError> {
    serde_json::from_value(value.ok_or(ProviderError::Protocol)?)
        .map_err(|_| ProviderError::Protocol)
}

async fn fixture_output(
    journal: &Journal,
    intent: &TurnIntent,
    worktree: &Path,
) -> Result<String, ProviderError> {
    async fn number(worktree: &Path, name: &str) -> Result<u16, ProviderError> {
        let path = worktree.join(name);
        let info = tokio::fs::symlink_metadata(&path)
            .await
            .map_err(|_| ProviderError::Scope)?;
        if !info.is_file() || info.len() > 5 {
            return Err(ProviderError::Scope);
        }
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|_| ProviderError::Scope)?;
        std::str::from_utf8(&bytes)
            .map_err(|_| ProviderError::Scope)?
            .trim()
            .parse::<u16>()
            .map_err(|_| ProviderError::Scope)
    }

    let amounts = journal
        .granted(intent)?
        .map(|r| r.invoice_inputs())
        .transpose()?
        .flatten()
        .unwrap_or_default();
    match intent.role() {
        "net-1" | "net-2" => Ok(amounts.net.to_string()),
        "tax-1" | "tax-2" => Ok(amounts.tax.to_string()),
        "total-1" | "total-2" => {
            let net = number(worktree, "net.txt").await?;
            let tax = number(worktree, "tax.txt").await?;
            if (net, tax) != (amounts.net, amounts.tax) {
                return Err(ProviderError::Conflict);
            }
            let total = net
                .checked_add(tax)
                .filter(|value| *value <= 999)
                .ok_or(ProviderError::Scope)?;
            Ok(total.to_string())
        }
        "review" => {
            let net = number(worktree, "net.txt").await?;
            let tax = number(worktree, "tax.txt").await?;
            let total = number(worktree, "total.txt").await?;
            let verdict =
                if (net, tax, total) == (amounts.net, amounts.tax, amounts.net + amounts.tax) {
                    "APPROVE"
                } else {
                    "REJECT"
                };
            Ok(format!("{verdict} {}", intent.sha()))
        }
        "suggest" => Ok(String::from(r#"{"ops":["trim"],"files":"index"}"#)),
        // A fixture cannot claim a write without producing its required Git evidence.
        _ => Err(ProviderError::Unavailable),
    }
}

fn thread_result(id: &str, cwd: &Path, model: &str) -> Value {
    json!({
        "thread": {
            "id": id, "sessionId": id, "extra": null, "forkedFromId": null,
            "parentThreadId": null, "preview": "", "projectId": null, "ephemeral": false,
            "historyMode": "legacy", "modelProvider": "fixture",
            "createdAt": 0, "updatedAt": 0, "recencyAt": 0, "status": {"type": "idle"},
            "path": null, "cwd": cwd, "cliVersion": "0.177.1", "source": "vscode",
            "canAcceptDirectInput": true, "threadSource": null, "agentNickname": null,
            "agentRole": null, "gitInfo": null, "name": null, "turns": [],
        },
        "model": model, "modelProvider": "fixture", "serviceTier": null, "cwd": cwd,
        "runtimeWorkspaceRoots": [cwd], "instructionSources": [], "approvalPolicy": "never",
        "approvalsReviewer": "user", "sandbox": {"type": "readOnly", "networkAccess": false},
        "activePermissionProfile": null, "reasoningEffort": null, "multiAgentMode": "explicitRequestOnly",
    })
}

fn turn_shape(id: Uuid, status: &str, started_at: u64, completed_at: Option<u64>) -> Value {
    json!({
        "id": id, "items": [], "itemsView": "notLoaded", "status": status, "error": null,
        "startedAt": started_at, "completedAt": completed_at,
        "durationMs": completed_at.map(|end| end.saturating_sub(started_at)),
    })
}

const IMPLEMENTATION: &str = "export function formatMinutes(minutes) {\n  const pad = (value) => String(value).padStart(2, '0')\n  return pad(Math.floor(minutes / 60)) + ':' + pad(minutes % 60)\n}\n";
const REGRESSION: &str = "import test from 'node:test'\nimport assert from 'node:assert/strict'\nimport {formatMinutes} from './format.mjs'\ntest('zero', () => assert.equal(formatMinutes(0), '00:00'))\ntest('hour boundary', () => assert.equal(formatMinutes(65), '01:05'))\ntest('upper boundary', () => assert.equal(formatMinutes(5999), '99:59'))\n";
fn proposal(text: &str) -> Result<String, ProviderError> {
    let uses = |words: &[&str]| {
        text.split(|ch: char| !ch.is_ascii_alphanumeric())
            .any(|word| words.contains(&word))
    };
    let mut ops = Vec::new();
    if uses(&["compatta", "normalizza", "riduci", "comprimi"]) {
        ops.push("spaces");
    } else if uses(&["togli", "taglia", "elimina", "rimuovi"]) {
        ops.push("trim");
    }
    if uses(&["minuscolo", "minuscole"]) {
        ops.push("lower");
    }
    if uses(&["maiuscolo", "maiuscole"]) {
        ops.push("upper");
    }
    if ops.is_empty() {
        return Err(ProviderError::Scope);
    }
    Ok(format!(r#"{{"ops":{},"files":"index"}}"#, json!(ops)))
}

fn text_change(
    selection: &forgecrade_domain::TextSelection,
    task: forgecrade_domain::WorkTask,
    number: u8,
) -> Result<String, ProviderError> {
    use forgecrade_domain::{TextOperation, WorkTask, format_example};
    use std::fmt::Write as _;
    if task == WorkTask::Examples {
        let mut suite = String::from(
            "import test from 'node:test'\nimport assert from 'node:assert/strict'\nimport {format} from './index.mjs'\n",
        );
        for (i, input) in [selection.input.as_str(), "  Alba  ", ""]
            .into_iter()
            .enumerate()
        {
            let expected = format_example(&selection.operations, input);
            writeln!(
                suite,
                "test('case {i}',()=>assert.equal(format({}),{}))",
                json!(input),
                json!(expected)
            )
            .map_err(|_| ProviderError::Scope)?;
        }
        return Ok(suite);
    }
    let mut module = String::from("export function format(value) { return value");
    for &op in &selection.operations {
        module.push_str(match op {
            TextOperation::Spaces if number > 1 => r".trim().replace(/\s+/g, ' ')",
            TextOperation::Trim | TextOperation::Spaces => ".trim()",
            TextOperation::Upper => ".toUpperCase()",
            TextOperation::Lower => ".toLowerCase()",
        });
        if WorkTask::from(op) == task {
            module.push_str(" }\n");
            return Ok(module);
        }
    }
    Err(ProviderError::Scope)
}

fn review_files(
    role: &str,
    sha: &str,
    code: &str,
    tests: &str,
    checks: Option<&crate::MinutesChecks>,
) -> String {
    let api = if role == "audit" {
        "format"
    } else {
        "formatMinutes"
    };
    let compact: String = tests.chars().filter(|c| !c.is_whitespace()).collect();
    if !code.contains("export ")
        || !code.contains(api)
        || code.lines().any(|l| l.trim_start().starts_with("import "))
    {
        format!("REJECT {sha} SCOPE")
    } else if role == "inspect"
        && checks.is_none_or(|c| {
            use sha2::{Digest as _, Sha256};
            let actual = [code, tests].map(|s| {
                forgecrade_domain::Digest::from_bytes(Sha256::digest(s.as_bytes()).into())
            });
            c.changes != actual || c.detected.contains(&false)
        })
        || role == "audit" && (!compact.contains("assert.equal(") || !compact.contains("format("))
    {
        format!("REJECT {sha} TESTS")
    } else {
        format!("APPROVE {sha}")
    }
}

#[test]
fn reviewer_checks_contract_independently_of_writer_spelling() {
    let sha = "a".repeat(40);
    for code in [
        IMPLEMENTATION,
        "export const formatMinutes = n => [Math.trunc(n/60),n%60].map(x => ('0'+x).slice(-2)).join(':')",
    ] {
        use sha2::{Digest as _, Sha256};
        let checks = |suite: &str, detected| crate::MinutesChecks {
            changes: [code, suite].map(|s| {
                forgecrade_domain::Digest::from_bytes(Sha256::digest(s.as_bytes()).into())
            }),
            detected,
        };
        assert_eq!(
            review_files(
                "inspect",
                &sha,
                code,
                REGRESSION,
                Some(&checks(REGRESSION, [true; 3]))
            ),
            format!("APPROVE {sha}")
        );
        let missing = REGRESSION.lines().take(5).collect::<String>();
        assert_eq!(
            review_files(
                "inspect",
                &sha,
                code,
                &missing,
                Some(&checks(&missing, [true, true, false]))
            ),
            format!("REJECT {sha} TESTS")
        );
    }
}

async fn role_answer(role: &str, sha: &str) -> Result<String, ProviderError> {
    async fn edit(name: &str, expected: &str, value: &str) -> Result<(), ProviderError> {
        let mut file = tokio::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(name)
            .await
            .map_err(|_| ProviderError::Scope)?;
        if tokio::fs::read(name)
            .await
            .map_err(|_| ProviderError::Scope)?
            != expected.as_bytes()
        {
            return Err(ProviderError::Scope);
        }
        file.set_len(0).await.map_err(|_| ProviderError::Storage)?;
        file.write_all(value.as_bytes())
            .await
            .map_err(|_| ProviderError::Storage)?;
        file.sync_all().await.map_err(|_| ProviderError::Storage)
    }
    let bytes = tokio::fs::read("/tmp/role-request.json")
        .await
        .map_err(|_| ProviderError::Storage)?;
    let input: crate::roles::Input =
        serde_json::from_slice(&bytes).map_err(|_| ProviderError::Scope)?;
    let request = match input {
        crate::roles::Input::Proposal(text) if role == "suggest" => return proposal(&text),
        crate::roles::Input::Task(request)
            if request.intent().role() == role && request.intent().sha() == sha =>
        {
            request
        }
        _ => return Err(ProviderError::Scope),
    };
    request.validate()?;
    request.lease().check()?;
    match role {
        "minutes" => {
            let style = request.minutes_writer().unwrap_or_default();
            let (module, suite) = match style {
                crate::MinutesWriter::Padding => (IMPLEMENTATION, REGRESSION.to_owned()),
                crate::MinutesWriter::Composition | crate::MinutesWriter::Sparse => {
                    let upper = if style == crate::MinutesWriter::Composition {
                        ",[5999,'99:59']"
                    } else {
                        ""
                    };
                    (
                        "export const formatMinutes = n => [Math.trunc(n/60),n%60].map(x => ('0'+x).slice(-2)).join(':')\n",
                        format!(
                            "import test from 'node:test'\nimport assert from 'node:assert/strict'\nimport {{formatMinutes}} from './format.mjs'\nfor (const [n,expected] of [[0,'00:00'],[65,'01:05']{upper}]) test(String(n),()=>assert.equal(formatMinutes(n),expected))\n"
                        ),
                    )
                }
            };
            edit(
                "format.mjs",
                "export function formatMinutes(minutes) { return String(minutes) }\n",
                module,
            )
            .await?;
            edit("format.test.mjs", "// Add regression tests here.\n", &suite).await?;
        }
        "module" | "examples" => {
            let (selection, task, number) = request.text_task().ok_or(ProviderError::Scope)?;
            let file = if role == "examples" {
                "index.test.mjs"
            } else {
                "index.mjs"
            };
            let original = tokio::fs::read_to_string(file)
                .await
                .map_err(|_| ProviderError::Scope)?;
            edit(file, &original, &text_change(selection, task, number)?).await?;
        }
        "audit" | "inspect" => {
            let [module, tests] = crate::bridge::file_grants(role)?.ok_or(ProviderError::Scope)?;
            let code = tokio::fs::read_to_string(module.name)
                .await
                .map_err(|_| ProviderError::Scope)?;
            let tests = tokio::fs::read_to_string(tests.name)
                .await
                .map_err(|_| ProviderError::Scope)?;
            return Ok(review_files(
                role,
                sha,
                &code,
                &tests,
                request.minutes_checks(),
            ));
        }
        _ => return Err(ProviderError::Scope),
    }
    Ok("DONE".into())
}

/// Compiled substitute with the role's exact mounts and no ambient credentials.
pub(crate) async fn planner_server(
    limit: Option<crate::StopCode>,
    role: &str,
    sha: &str,
) -> Result<(), ProviderError> {
    let cwd = std::env::current_dir().map_err(|_| ProviderError::Scope)?;
    if std::env::var_os("FORGECRADE_OFFLINE_ROOT").is_some()
        || cwd.join(".git").exists()
        || Path::new("/broker").exists()
        || Path::new("/control").exists()
    {
        return Err(ProviderError::Scope);
    }
    let grants = crate::bridge::file_grants(role)?.ok_or(ProviderError::Scope)?;
    for file in grants {
        let path = cwd.join(file.name);
        if !path.is_file()
            || std::fs::OpenOptions::new().write(true).open(path).is_ok() != file.writable
        {
            return Err(ProviderError::Scope);
        }
    }
    let mut input = BufReader::new(tokio::io::stdin());
    let mut stdout = tokio::io::stdout();
    let thread = Uuid::new_v4().to_string();
    for method in ["thread/start", "turn/start"] {
        let mut line = Vec::new();
        (&mut input)
            .take(MAX_FRAME + 1)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|_| ProviderError::Transport)?;
        if line.len() as u64 > MAX_FRAME || !line.ends_with(b"\n") {
            return Err(ProviderError::Protocol);
        }
        let request: Request =
            serde_json::from_slice(&line).map_err(|_| ProviderError::Protocol)?;
        let id = request.id.ok_or(ProviderError::Protocol)?;
        if request.method != method {
            return Err(ProviderError::Scope);
        }
        if method == "thread/start" {
            let args: ThreadStart = parse(request.params)?;
            if args.cwd != cwd {
                return Err(ProviderError::Scope);
            }
            let mut result = thread_result(&thread, &cwd, "gpt-6-luna");
            if grants.iter().any(|g| g.writable) {
                result["sandbox"]["type"] = json!("workspaceWrite");
            }
            write_frame(&mut stdout, &json!({"id":id,"result":result})).await?;
        } else {
            let args: TurnStart = parse(request.params)?;
            if args.cwd.as_ref() != Some(&cwd) || args.thread_id != thread || args.input.is_empty()
            {
                return Err(ProviderError::Scope);
            }
            let turn = Uuid::new_v4();
            let start = now_ms()?;
            let active = turn_shape(turn, "inProgress", start, None);
            write_frame(&mut stdout, &json!({"id":id,"result":{"turn":active}})).await?;
            write_frame(
                &mut stdout,
                &json!({"method":"turn/started","params":{"threadId":thread,"turn":active}}),
            )
            .await?;
            let end = now_ms()?;
            if let Some(limit) = limit {
                let code = match limit {
                    crate::StopCode::Quota => "usage_limit_reached",
                    crate::StopCode::RateLimit => "rate_limit_exceeded",
                    _ => return Err(ProviderError::Scope),
                };
                let mut failed = turn_shape(turn, "failed", start, Some(end));
                failed["error"] =
                    json!({"message":code,"codexErrorInfo":code,"additionalDetails":null});
                write_frame(
                    &mut stdout,
                    &json!({"method":"turn/completed","params":{"threadId":thread,"turn":failed}}),
                )
                .await?;
                return Ok(());
            }
            // The synthetic provider reports actual processing intervals.
            if cfg!(debug_assertions) && matches!(role, "module" | "examples") {
                tokio::time::sleep(Duration::from_millis(900)).await;
            }
            let answer = role_answer(role, sha).await?;
            let end = now_ms()?;
            let item = json!({"type":"agentMessage","id":Uuid::new_v4(),"text":answer,"phase":"final_answer","moderation":null,"memoryCitation":null,"delivery":null,"questions":null,"startedAtMs":start,"completedAtMs":end});
            write_frame(&mut stdout,&json!({"method":"item/completed","params":{"threadId":thread,"turnId":turn,"item":item,"completedAtMs":end}})).await?;
            write_frame(&mut stdout,&json!({"method":"turn/completed","params":{"threadId":thread,"turn":turn_shape(turn,"completed",start,Some(end))}})).await?;
        }
    }
    Ok(())
}
