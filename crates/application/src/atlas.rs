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

fn existing_atlas(root: &Path) -> Result<Option<Store>, AppError> {
    let path = root.join("atlas.sqlite");
    match fs::symlink_metadata(&path) {
        Ok(info) if info.file_type().is_file() => Ok(Some(Store::open(&path)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(AppError::Storage),
    }
}

impl Client {
    /// Reads existing Atlas fixture history without seeding, dispatch, or reconciliation.
    pub async fn atlas_inspect(&self) -> Result<FixtureProjection, AppError> {
        self.blocking(|state| match existing_atlas(state.owner.root())? {
            Some(mut atlas) => Ok(atlas.fixture_projection(PROJECT)?),
            None => Ok(state.store.fixture_projection(PROJECT)?),
        })
        .await
    }

    /// Consumes an existing Atlas fixture decision and preserves its operator-supplied key.
    ///
    /// The decision must identify the local Atlas scope and exact original gate.
    /// This action records a local result only. It never initializes the fixture or dispatches work.
    pub async fn atlas_decide(&self, decision: FixtureDecision) -> Result<FixtureRun, AppError> {
        if decision.project_id != PROJECT {
            return Err(AppError::Stale);
        }
        let current = self
            .blocking(move |state| {
                let at = now()?;
                match existing_atlas(state.owner.root())? {
                    Some(mut atlas) => Ok(atlas.fixture_decide(&decision, at)?),
                    None => Ok(state.store.fixture_decide(&decision, at)?),
                }
            })
            .await?;
        self.changed();
        Ok(current)
    }

    /// Initialize or observe the three synthetic tasks. Never resubmit a claimed run.
    pub async fn atlas(&self) -> Result<FixtureProjection, AppError> {
        self.blocking(|state| {
            let root = state.owner.root();
            let database = root.join("atlas.sqlite");
            if database.is_symlink() {
                return Err(AppError::Storage);
            }
            let mut store = Store::open(&database)?;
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
                    let resolution =
                        store.fixture_reconcile(&current, observe(&path, &current), now()?)?;
                    if !resolution.stale {
                        break;
                    }
                    current = resolution.current;
                }
            }
            Ok(store.fixture_projection(PROJECT)?)
        })
        .await
    }
}
