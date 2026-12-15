//! Receipt-first persistence for isolated, single-use project authorizations.

use super::*;
use forgecrade_git::Repository;
use forgecrade_runtime::{self as runtime, CheckKind};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Binding {
    root: Digest,
    project: ProjectId,
    run: RunId,
    sha: Sha,
    authorization: OperationId,
}

impl Binding {
    fn path(&self, parent: &Path) -> PathBuf {
        parent.join(format!(
            "forgecrade.sqlite.check-{}.json",
            self.authorization
        ))
    }

    fn result(&self, result: CheckResult) -> ProjectAction {
        ProjectAction::Result {
            project: self.project,
            run: self.run,
            authorization: self.authorization,
            result,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ResultTag {
    Result,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    action: ResultTag,
    #[serde(flatten)]
    binding: Binding,
    result: CheckResult,
}

pub(super) struct Reservation {
    binding: Binding,
    kind: CheckKind,
    module: Vec<u8>,
    script: Vec<u8>,
    budget: Duration,
}

pub(super) fn reserve(
    store: &mut Store,
    repo: &Repository,
    root: Digest,
    scope: CommandScope,
    run: &IntakeRun,
) -> Result<Reservation, AppError> {
    let (kind, profile, script_name) = match run.profile {
        Profile::Test => (CheckKind::Test, CheckProfile::Test, "index.test.mjs"),
        Profile::Build => (CheckKind::Build, CheckProfile::Build, "build.mjs"),
        Profile::Intake => return Err(AppError::Stale),
    };
    if run.status != IntakeStatus::Ready {
        return Err(AppError::Stale);
    }
    let job = Reservation {
        binding: Binding {
            root,
            project: scope.project,
            run: run.id,
            sha: run.sha,
            authorization: scope.key,
        },
        kind,
        module: repo.read_blob(run.sha.as_str(), "index.mjs")?,
        script: repo.read_blob(run.sha.as_str(), script_name)?,
        budget: Duration::from_secs(run.seconds.into()),
    };
    repo.revalidate()?;
    let authorization = ProjectAction::Authorize {
        scope,
        run: run.id,
        sha: run.sha,
        profile,
    };
    if !store
        .append_project_event(root, &authorization, now()?)?
        .added()
    {
        return Err(AppError::Uncertain);
    }
    Ok(job)
}

impl Client {
    pub(super) async fn check(&self, job: Box<Reservation>) -> Result<(), AppError> {
        let result = runtime::run_check(
            job.kind,
            &job.module,
            &job.script,
            job.budget,
            self.cancellation.child_token(),
        )
        .await;
        let receipt = Receipt {
            action: ResultTag::Result,
            binding: job.binding,
            result,
        };
        self.blocking(move |state| {
            let path = receipt.binding.path(state.owner.root());
            receipts::write(&path, &receipt)?;
            receipts::acknowledge(
                &mut state.store,
                receipt.binding.root,
                &path,
                &receipt.binding.result(result),
            )
        })
        .await
    }
}

pub(super) fn recover(store: &mut Store, parent: &Path) -> Result<(), AppError> {
    for project in store.projects()? {
        let root = project.root.ok_or(AppError::Storage)?;
        for run in store.read_project(root, project.id)?.runs {
            let Some(authorization) = run.authorization else {
                continue;
            };
            let binding = Binding {
                root,
                project: project.id,
                run: run.id,
                sha: run.sha,
                authorization,
            };
            let path = binding.path(parent);
            let result = match receipts::read::<Receipt>(&path, 4096)? {
                Some(receipt) if receipt.binding == binding => Some(receipt.result),
                Some(_) => return Err(AppError::Uncertain),
                None => None,
            };
            if result.is_none() && run.status != IntakeStatus::Checking {
                continue;
            }
            let interrupted = CheckResult {
                exit: -1,
                duration_ms: 0,
                outcome: CheckOutcome::Interrupted,
            };
            let reply = result.unwrap_or(interrupted);
            if let Some(recorded) = run.result {
                if recorded != reply {
                    return Err(AppError::Uncertain);
                }
            } else {
                store.append_project_event(root, &binding.result(reply), now()?)?;
            }
            if result.is_some() {
                fs::remove_file(&path).map_err(|_| AppError::Storage)?;
            }
        }
    }
    Ok(())
}
