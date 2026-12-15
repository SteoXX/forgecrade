//! A deterministic, read-only M1 board with independently observable peer receipts.
use super::*;
use forgecrade_persistence::{FixtureBinding, FixtureObservation, FixtureStart, ObservationStatus};
use sha2::{Digest as _, Sha256};
use std::fs;
use std::io::Write;
use std::path::Path;

const PROJECT: FixtureProject = FixtureProject::AtlasDemo;

fn title(run: &FixtureRun) -> String {
    let name = match run.task {
        FixtureTask::ExportOrders => "export-orders",
        FixtureTask::ThemeTokens => "theme-tokens",
        FixtureTask::VerifyCache => "verify-cache",
    };
    format!("atlas-demo-{} {name} {}", run.run_id, run.base_sha)
}

fn binding(run: &FixtureRun) -> FixtureBinding {
    let title = title(run);
    let id = Digest::from_bytes(Sha256::digest(title.as_bytes()).into()).to_string();
    FixtureBinding {
        thread_id: format!(
            "mcp:{}-{}-4{}-a{}-{}",
            &id[..8],
            &id[8..12],
            &id[13..16],
            &id[17..20],
            &id[20..32]
        ),
        runtime_run_id: id[32..].to_owned(),
    }
}

fn submit_once(path: &Path, run: &FixtureRun) -> std::io::Result<()> {
    let mut file = fs::File::create_new(path)?;
    if run.task == FixtureTask::ThemeTokens {
        // Model a peer crash before it finishes writing the first record.
        file.write_all(br#"{"threadId":"mcp:"#)?;
    } else {
        serde_json::to_writer(&mut file, &binding(run))?;
    }
    file.sync_all()
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyReceipt {
    head: Sha,
    thread: LegacyThread,
    error: serde_json::Value,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacyThread {
    title: String,
    branch: String,
    worktree_path: String,
    project_id: FixtureProject,
    thread_id: String,
    latest_run_id: String,
    status: String,
    provider_instance_id: String,
    run_count: u32,
    pending_request_count: u32,
}

fn read_receipt(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 4096 {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(4097)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 == meta.len()).then_some(bytes)
}

fn legacy_matches(path: &Path, run: &FixtureRun, expected: &FixtureBinding) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let peer = parent.join("peer");
    if !fs::symlink_metadata(&peer).is_ok_and(|meta| meta.is_dir()) {
        return false;
    }
    let Some(name) = path.file_name() else {
        return false;
    };
    let Some(receipt) = read_receipt(&peer.join(name))
        .and_then(|bytes| serde_json::from_slice::<LegacyReceipt>(&bytes).ok())
    else {
        return false;
    };
    let thread = receipt.thread;
    let suffix = format!("atlas-demo-{}", run.run_id);
    let failed = run.task == FixtureTask::VerifyCache;
    receipt.head == run.base_sha
        && thread.project_id == PROJECT
        && run.project_id == PROJECT
        && thread.title == title(run)
        && thread.branch == format!("fixture/{suffix}")
        && thread.worktree_path == format!("/fixture/worktrees/{suffix}")
        && thread.thread_id == expected.thread_id
        && thread.latest_run_id == expected.runtime_run_id
        && thread.provider_instance_id == "codex"
        && thread.run_count == 1
        && thread.pending_request_count == 0
        && if failed {
            thread.status == "failed" && receipt.error == "Synthetic failure"
        } else {
            thread.status == "completed" && receipt.error.is_null()
        }
}

fn observe(path: &Path, run: &FixtureRun) -> FixtureObservation {
    let expected = binding(run);
    let valid = match fs::symlink_metadata(path) {
        Ok(_) => {
            read_receipt(path)
                .and_then(|b| serde_json::from_slice::<FixtureBinding>(&b).ok())
                .as_ref()
                == Some(&expected)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            legacy_matches(path, run, &expected)
        }
        Err(_) => false,
    };
    if !valid {
        return FixtureObservation::Uncertain;
    }
    FixtureObservation::Observed {
        binding: expected,
        status: if run.task == FixtureTask::VerifyCache {
            ObservationStatus::Failed
        } else {
            ObservationStatus::Completed
        },
    }
}

impl Client {
    /// Reads a verified copy of Atlas history without taking the writer lock.
    ///
    /// An absent primary database represents an empty bank. Inspection does not
    /// start the desktop session, reconcile receipts or initialize a fixture.
    pub fn atlas_inspect_at(root: &Path) -> Result<FixtureProjection, AppError> {
        archive::inspect_store(root, |store| match store {
            Some(store) => Ok(store.fixture_projection(PROJECT)?),
            None => Ok(FixtureProjection {
                project_id: PROJECT,
                runs: Vec::new(),
                events: Vec::new(),
            }),
        })
    }

    /// Consumes an existing Atlas gate without starting the desktop session.
    pub fn atlas_decide_at(root: &Path, decision: FixtureDecision) -> Result<FixtureRun, AppError> {
        if decision.project_id != PROJECT {
            return Err(AppError::Stale);
        }
        let owner = Instance::acquire(root).map_err(|_| AppError::Locked)?;
        let database = receipts::database(owner.root())?;
        if !archive::regular_present(&database)? {
            return Err(AppError::Stale);
        }
        Ok(Store::open(&database)?.fixture_decide(&decision, now()?)?)
    }

    /// Read the current Atlas workspace without initializing or reconciling runs.
    pub async fn atlas_workspace(&self) -> Result<FixtureProjection, AppError> {
        self.blocking(|state| Ok(state.store.fixture_projection(PROJECT)?))
            .await
    }

    /// Reconcile claimed Atlas runs without seeding, claiming or submitting work.
    pub async fn atlas_reconcile(&self) -> Result<FixtureProjection, AppError> {
        self.blocking(|state| reconcile_existing(state.owner.root(), &mut state.store))
            .await
    }

    /// Initialize or observe the three synthetic tasks. Never resubmit a claimed run.
    pub async fn atlas(&self) -> Result<FixtureProjection, AppError> {
        self.blocking(|state| seed(state.owner.root(), &mut state.store))
            .await
    }

    /// Initialize only the synthetic Atlas bank under the exclusive writer lease.
    pub fn atlas_seed_at(root: &Path) -> Result<FixtureProjection, AppError> {
        let owner = Instance::acquire(root).map_err(|_| AppError::Locked)?;
        let mut store = Store::open(&receipts::database(owner.root())?)?;
        seed(owner.root(), &mut store)
    }
}

fn seed(root: &Path, store: &mut Store) -> Result<FixtureProjection, AppError> {
    for (id, task) in [
        ("run-048", FixtureTask::ExportOrders),
        ("run-047", FixtureTask::ThemeTokens),
        ("run-046", FixtureTask::VerifyCache),
    ] {
        let input = FixtureStart {
            project_id: PROJECT,
            run_id: id.into(),
            task,
            key: format!("start-{id}"),
            base_sha: "c8f73ab000000000000000000000000000000000".parse()?,
        };
        let run = store.fixture_request(&input, now()?)?;
        let path = root.join(format!("atlas-demo-{id}.json"));
        if let Some(claimed) = store.fixture_claim(&run, now()?)? {
            // A missing response does not imply the external write failed.
            let _ = submit_once(&path, &claimed);
        }
    }
    reconcile_existing(root, store)
}

fn reconcile_existing(root: &Path, store: &mut Store) -> Result<FixtureProjection, AppError> {
    for mut current in store.fixture_projection(PROJECT)?.runs {
        let path = root.join(format!("atlas-demo-{}.json", current.run_id));
        for _ in 0..2 {
            if !matches!(
                current.status,
                FixtureStatus::Running | FixtureStatus::Paused
            ) {
                break;
            }
            let resolution = store.fixture_reconcile(&current, observe(&path, &current), now()?)?;
            if !resolution.stale {
                break;
            }
            current = resolution.current;
        }
    }
    Ok(store.fixture_projection(PROJECT)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_peer_requires_complete_correlated_evidence_without_resubmission() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut store = Store::open(&root.join("state.sqlite")).unwrap();
        let input = FixtureStart {
            project_id: PROJECT,
            run_id: "run-048".into(),
            task: FixtureTask::ExportOrders,
            key: "start-run-048".into(),
            base_sha: "c8f73ab000000000000000000000000000000000".parse().unwrap(),
        };
        let request = store.fixture_request(&input, now().unwrap()).unwrap();
        let run = store
            .fixture_claim(&request, now().unwrap())
            .unwrap()
            .unwrap();
        let id = binding(&run);
        fs::create_dir(root.join("peer")).unwrap();
        let path = root.join("peer/atlas-demo-run-048.json");
        let native = root.join("atlas-demo-run-048.json");
        fs::write(&path, b"{").unwrap();
        assert!(matches!(
            observe(&native, &run),
            FixtureObservation::Uncertain
        ));
        let mut receipt = serde_json::json!({"head":run.base_sha,"error":null,"thread":{
            "title":title(&run),"projectId":"atlas-demo","branch":"fixture/atlas-demo-run-048",
            "worktreePath":"/fixture/worktrees/atlas-demo-run-048","threadId":id.thread_id,
            "latestRunId":id.runtime_run_id,"status":"completed","providerInstanceId":"codex",
            "runCount":2,"pendingRequestCount":0}});
        fs::write(&path, receipt.to_string()).unwrap();
        assert!(matches!(
            observe(&native, &run),
            FixtureObservation::Uncertain
        ));
        receipt["thread"]["runCount"] = 1.into();
        fs::write(&path, receipt.to_string()).unwrap();
        let existing = reconcile_existing(root, &mut store).unwrap();
        assert_eq!(existing.runs.len(), 1);
        assert_eq!(existing.runs[0].status, FixtureStatus::AwaitingApproval);
        fs::write(&path, b"{}").unwrap();
        assert_eq!(reconcile_existing(root, &mut store).unwrap(), existing);
        assert!(!native.exists());
        let result = seed(root, &mut store).unwrap();
        assert_eq!(result.runs[0].status, FixtureStatus::AwaitingApproval);
        assert!(!native.exists());
        assert_eq!(seed(root, &mut store).unwrap(), result);
    }
}
