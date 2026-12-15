//! Historical records are inert until the original project is explicitly rebound.

use crate::journal;
use crate::{
    COMMAND, CRITERION, DESTINATION, MinutesError, MinutesEvidence, MinutesProject, MinutesStatus,
    MinutesView, REQUEST,
};
use forgecrade_domain::{APPROVAL_LIFETIME_MS, Choice, PlanTurn, Sha};
use forgecrade_git::Repository;
use serde::Deserialize;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    run: Uuid,
    base: Sha,
    repo: PathBuf,
    inode: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    action: String,
    run: Uuid,
    base: Sha,
    request: String,
    criterion: String,
    command: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    candidate: Sha,
    diff: String,
    exit: i16,
    output: String,
    implementation: PlanTurn,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    turn: PlanTurn,
    pass: bool,
    reason: Option<Reason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Reason {
    Logic,
    Tests,
    Scope,
    Unreadable,
    Other,
}

impl Reason {
    /// Operator-facing description for a verified veto.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Logic => "Risultato non conforme",
            Self::Tests => "Test di regressione insufficienti",
            Self::Scope => "Modifiche fuori ambito",
            Self::Unreadable => "File non leggibili",
            Self::Other => "Altro problema bloccante",
        }
    }

    /// Original code from the review receipt.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Logic => "LOGIC",
            Self::Tests => "TESTS",
            Self::Scope => "SCOPE",
            Self::Unreadable => "UNREADABLE",
            Self::Other => "OTHER",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Gate {
    run: Uuid,
    base: Sha,
    candidate: Sha,
    expires_at: u64,
    destination: String,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Decision {
    action: Choice,
    run: Uuid,
    base: Sha,
    candidate: Sha,
    expires_at: u64,
    destination: String,
    at: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Intent {
    version: u8,
    key: String,
    sha: Sha,
    model: String,
    dispatch_version: u8,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    output: String,
    turn: PlanTurn,
}

pub(crate) fn exists(root: &Path) -> Result<bool, MinutesError> {
    match std::fs::symlink_metadata(root.join("registry.json")) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

fn proof(root: &Path, run: Uuid, role: &str, sha: Sha, wanted: &PlanTurn, verdict: &str) -> bool {
    let dir = root.join("t3-receipts");
    if dir.canonicalize().ok().as_deref() != Some(dir.as_path()) {
        return false;
    }
    let key = format!("{run}-{role}");
    let Ok(Some(intent)) = journal::read::<Intent>(&dir, &format!("{key}.intent")) else {
        return false;
    };
    let Ok(Some(receipt)) = journal::read::<Receipt>(&dir, &format!("{key}.receipt")) else {
        return false;
    };
    intent.version == 1
        && intent.dispatch_version == 2
        && intent.model == "gpt-6-luna"
        && intent.key == key
        && intent.sha == sha
        && receipt.output == verdict
        && receipt.turn == *wanted
        && wanted.started_at <= wanted.completed_at
        && wanted.input_sha == sha
}

fn legacy_repository(root: &Path, registry: &Registry) -> Result<Repository, MinutesError> {
    let path = root.join("repo");
    if registry.repo != path {
        return Err(MinutesError::State);
    }
    let info = std::fs::symlink_metadata(&path)?;
    if !info.is_dir() {
        return Err(MinutesError::State);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if registry.inode != info.ino().to_string() {
            return Err(MinutesError::State);
        }
    }
    #[cfg(not(unix))]
    if !registry.inode.is_empty() {
        return Err(MinutesError::State);
    }
    let repository = Repository::inspect(&path)?;
    repository.require_local()?;
    Ok(repository)
}

pub(crate) fn replay_decision(
    root: &Path,
    gate: crate::MinutesGate,
    choice: Choice,
) -> Result<Option<MinutesView>, MinutesError> {
    let Some(record) = journal::read::<Decision>(root, "decision.json")? else {
        return Ok(None);
    };
    if record.action != choice
        || record.run != gate.project.run
        || record.base != gate.project.base
        || record.candidate != gate.candidate
        || record.expires_at != gate.expires_at
        || record.destination != DESTINATION
    {
        return Err(MinutesError::Stale);
    }
    let current = view(root)?;
    if current.project != Some(gate.project)
        || !matches!(
            (choice, current.status),
            (Choice::Approve, MinutesStatus::Delivered) | (Choice::Reject, MinutesStatus::Rejected)
        )
    {
        return Err(MinutesError::Stale);
    }
    Ok(Some(current))
}

pub(crate) fn view(root: &Path) -> Result<MinutesView, MinutesError> {
    let Some(registry) = journal::read::<Registry>(root, "registry.json")? else {
        return Ok(MinutesView::new(MinutesStatus::Empty));
    };
    let mut view = MinutesView::new(MinutesStatus::Paused);
    view.project = Some(MinutesProject {
        run: registry.run,
        base: registry.base,
    });
    let started: Option<Start> = journal::read(root, "start.json")?;
    let Some(started) = started else {
        return Ok(view);
    };
    if started.action != "start"
        || started.run != registry.run
        || started.base != registry.base
        || started.request != REQUEST
        || started.criterion != CRITERION
        || started.command != COMMAND
    {
        return Ok(view);
    }
    let Some(evidence) = journal::read::<Evidence>(root, "evidence.json")? else {
        return Ok(view);
    };
    let Evidence {
        candidate,
        diff,
        exit,
        output,
        implementation,
    } = evidence;
    let card = MinutesEvidence {
        candidate,
        diff,
        exit,
        output,
    };
    if !journal::valid_evidence(&card) {
        return Ok(view);
    }
    view.evidence = Some(card);
    let review: Option<Review> = journal::read(root, "review.json")?;
    let gate: Option<Gate> = journal::read(root, "gate.json")?;
    let choice: Option<Decision> = journal::read(root, "decision.json")?;
    if choice
        .as_ref()
        .is_some_and(|choice| choice.action == Choice::Approve)
    {
        view.status = MinutesStatus::Uncertain;
    }
    let Some(review) = review else {
        if choice.is_none()
            && gate.is_none()
            && journal::read::<bool>(root, "failed.json")? == Some(true)
        {
            view.status = MinutesStatus::Failed;
        }
        return Ok(view);
    };
    if exit != 0
        || !implementation.valid()
        || !review.turn.valid()
        || implementation.started_at > implementation.completed_at
        || implementation.completed_at > review.turn.started_at
        || review.turn.started_at > review.turn.completed_at
        || review.turn.completed_at > crate::service::now()?
        || implementation.input_sha != registry.base
        || candidate == registry.base
        || review.turn.input_sha != candidate
        || review.turn.thread_id == implementation.thread_id
    {
        return Ok(view);
    }
    if !review.pass {
        let verdict = match review.reason {
            Some(reason) => format!("REJECT {candidate} {}", reason.as_str()),
            None => format!("REJECT {candidate}"),
        };
        if choice.is_none()
            && gate.is_none()
            && proof(
                root,
                registry.run,
                "inspect",
                candidate,
                &review.turn,
                &verdict,
            )
        {
            view.status = MinutesStatus::Failed;
            view.veto = Some(crate::ReviewVeto {
                sha: candidate,
                reason: review.reason,
            });
        }
        return Ok(view);
    }
    let Some(gate) = gate else {
        return Ok(view);
    };
    if gate.run != registry.run
        || gate.base != registry.base
        || gate.candidate != candidate
        || gate.destination != DESTINATION
        || review.turn.completed_at.checked_add(APPROVAL_LIFETIME_MS) != Some(gate.expires_at)
    {
        return Ok(view);
    }
    let Some(choice) = choice else {
        if crate::service::now()? >= gate.expires_at {
            view.status = MinutesStatus::Expired;
        }
        view.reassociation_available = cfg!(target_os = "linux")
            && view.status == MinutesStatus::Paused
            && legacy_repository(root, &registry).is_ok();
        return Ok(view);
    };
    if choice.run != gate.run
        || choice.base != gate.base
        || choice.candidate != gate.candidate
        || choice.expires_at != gate.expires_at
        || choice.destination != gate.destination
        || choice.at < review.turn.completed_at
        || choice.at >= gate.expires_at
    {
        return Ok(view);
    }
    if choice.action == Choice::Reject {
        view.status = MinutesStatus::Rejected;
    } else if let Ok(repo) = legacy_repository(root, &registry)
        && repo
            .confirm_minutes(registry.run, candidate.as_str(), registry.base.as_str())
            .is_ok()
    {
        view.status = MinutesStatus::Delivered;
        let draft_unchanged =
            journal::plain_file(&repo.path().join("format.mjs"), 6000).is_ok_and(|input| {
                let mut bytes = vec![];
                input.take(6001).read_to_end(&mut bytes).is_ok()
                    && bytes.ends_with(b"// Local draft\n")
            });
        view.draft_changed = !draft_unchanged
            || repo
                .head("main")
                .map_or(true, |head| head != registry.base.as_str());
    }
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn veto_keeps_only_the_proven_review_sha_and_optional_reason() {
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let run = Uuid::new_v4();
        let base = "1".repeat(40);
        let candidate = "2".repeat(40);
        let write = |name: &str, value: serde_json::Value| {
            std::fs::write(root.join(name), value.to_string()).unwrap()
        };
        write(
            "registry.json",
            json!({"run":run,"base":base,"repo":root.join("repo"),"inode":"1"}),
        );
        write(
            "start.json",
            json!({"action":"start","run":run,"base":base,"request":REQUEST,"criterion":CRITERION,"command":COMMAND}),
        );
        let turn = |name: &str, sha: &str| json!({"projectId":"fixture","threadId":name,"runId":format!("{name}-turn"),"worktree":format!("{name}-checkout"),"inputSha":sha,"startedAt":100,"completedAt":105});
        write(
            "evidence.json",
            json!({"candidate":candidate,"diff":"+test","exit":0,"output":"","implementation":turn("author",&base)}),
        );
        std::fs::create_dir(root.join("t3-receipts")).unwrap();
        let key = format!("{run}-inspect");
        write(
            &format!("t3-receipts/{key}.intent"),
            json!({"version":1,"dispatchVersion":2,"key":key,"sha":candidate,"model":"gpt-6-luna"}),
        );
        let mut reviewer = turn("reviewer", &candidate);
        reviewer["startedAt"] = json!(105);
        reviewer["completedAt"] = json!(110);
        for reason in [Some(Reason::Tests), None] {
            write(
                "review.json",
                json!({"turn":reviewer,"pass":false,"reason":reason}),
            );
            assert!(view(&root).unwrap().veto.is_none());
            let suffix = reason.map_or("", |_| " TESTS");
            write(
                &format!("t3-receipts/{key}.receipt"),
                json!({"turn":reviewer,"output":format!("REJECT {candidate}{suffix}")}),
            );
            let veto = view(&root).unwrap().veto.unwrap();
            assert_eq!(veto.sha.as_str(), candidate);
            assert_eq!(veto.reason, reason);
            for (field, invalid) in [
                ("threadId", json!("")),
                ("runId", json!("bad id")),
                ("worktree", json!("bad dir")),
                ("completedAt", json!(104)),
                ("startedAt", json!(99)),
            ] {
                let mut invalid_turn = reviewer.clone();
                invalid_turn[field] = invalid;
                write(
                    "review.json",
                    json!({"turn":invalid_turn,"pass":false,"reason":reason}),
                );
                write(
                    &format!("t3-receipts/{key}.receipt"),
                    json!({"turn":invalid_turn,"output":format!("REJECT {candidate}{suffix}")}),
                );
                assert!(view(&root).unwrap().veto.is_none(), "{field}");
            }
        }
        assert_eq!(
            Reason::Tests.description(),
            "Test di regressione insufficienti"
        );
    }
}

#[derive(Debug)]
pub(crate) struct Binding {
    pub(crate) gate: crate::MinutesGate,
    snapshot: forgecrade_git::CheckoutSnapshot,
}

pub(crate) fn bind(root: &Path, project: MinutesProject) -> Result<Binding, MinutesError> {
    use crate::service::{LOCAL_DRAFT, NAMES, SEED, SEED_TEST, read_bytes};
    if journal::load(root)?.is_some() || !cfg!(target_os = "linux") || project.run.is_nil() {
        return Err(MinutesError::Stale);
    }
    let observed = view(root)?;
    if !observed.reassociation_available
        || observed.project != Some(project)
        || journal::read::<bool>(root, "failed.json")?.is_some()
    {
        return Err(MinutesError::Stale);
    }
    let registry = journal::read::<Registry>(root, "registry.json")?.ok_or(MinutesError::Stale)?;
    let repo = legacy_repository(root, &registry)?;
    let gate = journal::read::<Gate>(root, "gate.json")?.ok_or(MinutesError::Stale)?;
    let evidence = journal::read::<Evidence>(root, "evidence.json")?.ok_or(MinutesError::Stale)?;
    let review = journal::read::<Review>(root, "review.json")?.ok_or(MinutesError::Stale)?;
    let author = &evidence.implementation;
    let candidate = evidence.candidate;
    if !review.pass
        || review.reason.is_some()
        || !author.valid()
        || !review.turn.valid()
        || author.completed_at > review.turn.started_at
        || review.turn.completed_at > crate::service::now()?
        || !proof(root, project.run, "minutes", project.base, author, "DONE")
        || !proof(
            root,
            project.run,
            "inspect",
            candidate,
            &review.turn,
            &format!("APPROVE {candidate}"),
        )
        || repo.read_flat(project.base.as_str(), NAMES)? != [SEED, SEED_TEST]
        || read_bytes(&repo.path().join(NAMES[0]), 6000)? != LOCAL_DRAFT
        || read_bytes(&repo.path().join(NAMES[1]), 6000)? != SEED_TEST
        || repo
            .diff(project.base.as_str(), candidate.as_str())?
            .trim_end_matches('\n')
            != evidence.diff.trim_end_matches('\n')
    {
        return Err(MinutesError::Stale);
    }
    let tree = |role: &str, turn: &PlanTurn| {
        root.join(role)
            .join("t3-runtime/worktrees/repo")
            .join(&turn.worktree)
    };
    let mut paths = repo.minutes_paths(
        project.run,
        project.base.as_str(),
        candidate.as_str(),
        [&tree("minutes", author), &tree("inspect", &review.turn)],
    )?;
    paths.extend(NAMES.iter().map(|name| repo.path().join(name)));
    paths.extend(
        ["registry", "start", "review", "gate", "evidence"]
            .map(|name| root.join(format!("{name}.json"))),
    );
    for role in ["minutes", "inspect"] {
        for suffix in ["intent", "receipt"] {
            paths.push(
                root.join("t3-receipts")
                    .join(format!("{}-{role}.{suffix}", project.run)),
            );
        }
    }
    let snapshot = forgecrade_git::CheckoutSnapshot::capture(&paths)?;
    let gate = crate::MinutesGate {
        project,
        candidate,
        expires_at: gate.expires_at,
    };
    if crate::service::now()? >= gate.expires_at {
        return Err(MinutesError::Stale);
    }
    Ok(Binding { gate, snapshot })
}

impl Binding {
    pub(crate) fn current(&self, root: &Path) -> Result<Repository, MinutesError> {
        self.snapshot.unchanged()?;
        let verified = bind(root, self.gate.project)?;
        if verified.gate != self.gate {
            return Err(MinutesError::Stale);
        }
        self.snapshot.unchanged()?;
        let registry =
            journal::read::<Registry>(root, "registry.json")?.ok_or(MinutesError::Stale)?;
        legacy_repository(root, &registry)
    }

    pub(crate) fn consume(
        &self,
        root: &Path,
        gate: crate::MinutesGate,
        choice: Choice,
        cancel: &tokio_util::sync::CancellationToken,
        runtime: &tokio::runtime::Handle,
    ) -> Result<MinutesView, MinutesError> {
        use crate::service::{CHECK_DEADLINE, NAMES, now};
        use forgecrade_git::{Attribution, Delivery};
        use std::io::Write;
        if gate != self.gate || cancel.is_cancelled() {
            return Err(MinutesError::Stale);
        }
        let repo = self.current(root)?;
        let delivery = if choice == Choice::Approve {
            let files = repo.read_flat(gate.candidate.as_str(), NAMES)?;
            let [module, tests] = files.as_slice() else {
                return Err(MinutesError::Stale);
            };
            let report = runtime.block_on(forgecrade_runtime::run_minutes(
                module,
                tests,
                CHECK_DEADLINE,
                cancel.child_token(),
            ));
            let evidence = view(root)?.evidence.ok_or(MinutesError::Stale)?;
            if !report.accepted || report.exit != evidence.exit || report.summary != evidence.output
            {
                return Err(MinutesError::Stale);
            }
            Some(Delivery::new(
                "main",
                gate.project.base.as_str(),
                gate.candidate.as_str(),
                Attribution::Minutes {
                    run: gate.project.run,
                },
                gate.expires_at,
                self.snapshot.clone(),
            )?)
        } else {
            None
        };
        self.current(root)?;
        let at = now()?;
        if at >= gate.expires_at || cancel.is_cancelled() {
            return Err(MinutesError::Stale);
        }
        let decision = Decision {
            action: choice,
            run: gate.project.run,
            base: gate.project.base,
            candidate: gate.candidate,
            expires_at: gate.expires_at,
            destination: DESTINATION.into(),
            at,
        };
        let mut stage = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer(&mut stage, &decision).map_err(|_| MinutesError::State)?;
        stage.flush()?;
        stage.as_file().sync_all()?;
        self.snapshot.unchanged()?;
        if now()? >= gate.expires_at || cancel.is_cancelled() {
            return Err(MinutesError::Stale);
        }
        stage
            .persist_noclobber(root.join("decision.json"))
            .map_err(|_| MinutesError::Stale)?;
        std::fs::File::open(root)?.sync_all()?;
        if let Some(delivery) = delivery {
            let _ = repo.publish_rebound_minutes(&delivery, || {
                if cancel.is_cancelled() {
                    u64::MAX
                } else {
                    now().unwrap_or(u64::MAX)
                }
            });
        }
        view(root)
    }
}
