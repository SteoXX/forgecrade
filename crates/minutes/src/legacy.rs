//! Read-only projection of the legacy JSON records and independently verified Git delivery.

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

#[derive(Deserialize)]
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
        // Unconsumed legacy approvals are observational only. Issuing the
        // previous runtime's action would require its original worktree authority.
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
        let reviewer = turn("reviewer", &candidate);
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
        }
        assert_eq!(
            Reason::Tests.description(),
            "Test di regressione insufficienti"
        );
    }
}
