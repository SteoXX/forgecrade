//! A deterministic, read-only M1 board with independently observable peer receipts.
use super::*;
use forgecrade_persistence::{FixtureBinding, FixtureObservation, FixtureStart, ObservationStatus};
use sha2::{Digest as _, Sha256};
use std::fs;
use std::io::Write;
use std::path::Path;

const PROJECT: FixtureProject = FixtureProject::AtlasDemo;

fn binding(run: &FixtureRun) -> FixtureBinding {
    let name = match run.task {
        FixtureTask::ExportOrders => "export-orders",
        FixtureTask::ThemeTokens => "theme-tokens",
        FixtureTask::VerifyCache => "verify-cache",
    };
    let title = format!("atlas-demo-{} {name} {}", run.run_id, run.base_sha);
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

fn observe(path: &Path, run: &FixtureRun) -> FixtureObservation {
    let expected = binding(run);
    let observed = fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.is_file() && m.len() <= 1024)
        .and_then(|_| fs::read(path).ok())
        .and_then(|b| serde_json::from_slice::<FixtureBinding>(&b).ok());
    if observed.as_ref() != Some(&expected) {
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
        let mut current = store
            .fixture_projection(PROJECT)?
            .runs
            .into_iter()
            .find(|r| r.run_id == id)
            .ok_or(AppError::Storage)?;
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
