//! Single-process synthetic latency and throughput measurements.
//!
//! Uses disposable SQLite databases and the same journal replay and scheduler
//! used by the desktop application. Set TMPDIR to select the measurement disk.

use std::{
    error::Error,
    hint::black_box,
    path::Path,
    time::{Duration, Instant},
};

use forgecrade_domain::{
    Branch, CommandScope, Digest, IntakeRequest, IntakeRun, Priority, Profile, ProjectAction,
    ProjectEvent, ProjectId, ProjectRegistration, Sha, project_state, ready_tasks,
};
use forgecrade_persistence::{Store, TaskCommand, TaskRuntime, TaskTransition};
use forgecrade_task::TaskService;
use serde::Deserialize;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const ROUNDS: usize = 9;
const WARM_EVENTS: u32 = 32;
const APPENDS: u32 = 96;
const READS: u32 = 200;
const DOMAIN_PASSES: u32 = 100;
const HISTORIES: &str = include_str!("../../domain/tests/fixtures/project-histories.ndjson");

fn main() -> Result<()> {
    let arena = tempfile::Builder::new()
        .prefix("forge-measure-")
        .tempdir()?;
    let (entry, histories) = corpus()?;
    let prefixes: Vec<_> = histories
        .iter()
        .flat_map(|history| (0..=history.events.len()).map(|end| &history.events[..end]))
        .collect();
    let workflows: Vec<_> = prefixes
        .iter()
        .map(|events| project_state(&entry, events))
        .collect::<std::result::Result<Vec<_>, _>>()?
        .into_iter()
        .flat_map(|state| state.runs.into_iter().filter(|run| run.workflow.is_some()))
        .collect();

    let mut append = Samples::new("sqlite_append");
    let mut read = Samples::new("sqlite_read_projection");
    let mut reopen = Samples::new("sqlite_reopen_projection");
    let mut recovery = Samples::new("task_reopen_pause");
    let mut replay = Samples::new("domain_replay");
    let mut ready = Samples::new("scheduler_ready");
    let task_supported = TaskService::execution_available();
    // Discard one full warm-up round, including migration of a disposable DB.
    for index in 0..=ROUNDS {
        let path = arena.path().join(format!("round-{index}.sqlite"));
        let database = measure_database(&path)?;
        let task = task_supported
            .then(|| {
                measure_recovery(
                    &arena.path().join(format!("task-{index}.sqlite")),
                    &arena.path().join(format!("toy-{index}")),
                )
            })
            .transpose()?;
        let (replay_sample, ready_sample) = measure_domain(&entry, &prefixes, &workflows)?;
        if index != 0 {
            append.add(database.append, APPENDS);
            read.add(database.read, READS);
            reopen.add(database.reopen, 1);
            if let Some(task) = task {
                recovery.add(task, 1);
            }
            replay.add(
                replay_sample,
                u32::try_from(prefixes.len())? * DOMAIN_PASSES,
            );
            ready.add(
                ready_sample,
                u32::try_from(workflows.len())? * DOMAIN_PASSES,
            );
        }
    }

    println!("Each sample uses one thread. Reported latencies are per operation.");
    for samples in [append, read, reopen, recovery, replay, ready] {
        samples.report();
    }
    Ok(())
}

#[derive(Deserialize)]
struct Entry {
    id: ProjectId,
    name: String,
    at: u64,
    root: Digest,
    identity: Digest,
}

#[derive(Deserialize)]
struct Header {
    entry: Entry,
}

#[derive(Deserialize)]
struct History {
    events: Vec<ProjectEvent>,
}

fn corpus() -> Result<(ProjectRegistration, Vec<History>)> {
    let (header, histories) = HISTORIES
        .split_once('\n')
        .ok_or("missing fixture metadata")?;
    let Header { entry } = serde_json::from_str(header)?;
    Ok((
        ProjectRegistration {
            id: entry.id,
            name: entry.name,
            at: entry.at,
            root: Some(entry.root),
            identity: Some(entry.identity),
        },
        histories
            .lines()
            .map(serde_json::from_str)
            .collect::<std::result::Result<_, _>>()?,
    ))
}

fn start(project: ProjectId, version: u32, branch: Branch, sha: Sha) -> Result<ProjectAction> {
    Ok(ProjectAction::Start {
        scope: CommandScope {
            key: format!("00000000-0000-4000-8000-{version:012x}").parse()?,
            project,
            version: u64::from(version),
        },
        request: IntakeRequest {
            branch,
            sha,
            profile: Profile::Intake,
            request: "Synthetic formatter request".into(),
            criteria: "Verify an observable output".into(),
            question: String::new(),
            priority: Priority::Normal,
            seconds: 5,
        },
    })
}

struct DatabaseSamples {
    append: Duration,
    read: Duration,
    reopen: Duration,
}

fn measure_database(path: &Path) -> Result<DatabaseSamples> {
    let root = Digest::from_bytes([0x01; 32]);
    let identity = Digest::from_bytes([0x02; 32]);
    let sha: Sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".parse()?;
    let branch: Branch = "main".parse()?;
    let mut store = Store::open(path)?;
    let entry = store.register_project(
        root,
        "Synthetic",
        identity,
        "00000000-0000-4000-8000-000000000000".parse()?,
        0,
        None,
    )?;
    let actions = (1..=WARM_EVENTS + APPENDS)
        .map(|version| start(entry.id, version, branch.clone(), sha))
        .collect::<Result<Vec<_>>>()?;
    let (warm, measured) = actions.split_at(usize::try_from(WARM_EVENTS)?);
    for action in warm {
        store.append_project_event(root, action, 1)?;
    }
    let started = Instant::now();
    for action in measured {
        black_box(store.append_project_event(root, black_box(action), 1)?);
    }
    let append = started.elapsed();
    let expected_len = usize::try_from(WARM_EVENTS + APPENDS)?;
    let started = Instant::now();
    for _ in 0..READS {
        black_box(store.read_project(root, entry.id)?);
    }
    let read = started.elapsed();
    drop(store);

    let started = Instant::now();
    let mut reopened = Store::open(path)?;
    let view = reopened.read_project(root, entry.id)?;
    let reopen = started.elapsed();
    assert_eq!(view.runs.len(), expected_len);
    Ok(DatabaseSamples {
        append,
        read,
        reopen,
    })
}

fn measure_recovery(path: &Path, worktree_root: &Path) -> Result<Duration> {
    std::fs::create_dir(worktree_root)?;
    let mut store = Store::open(path)?;
    let base_sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".parse()?;
    store.task_command(
        &TaskCommand::Register {
            key: "measure-register",
        },
        1,
        |_| {
            Ok(TaskTransition::Registered {
                base_sha,
                runtime: TaskRuntime::Fixture,
            })
        },
    )?;
    store.task_command(
        &TaskCommand::Start {
            key: "measure-start",
            base_sha,
        },
        2,
        |_| Ok(TaskTransition::Queued),
    )?;
    store
        .advance_task(2, 3, TaskTransition::Dispatched)?
        .ok_or("missing synthetic dispatch")?;
    drop(store);

    let service = TaskService::new(worktree_root);
    let started = Instant::now();
    let mut reopened = Store::open(path)?;
    let state = service.recover(&mut reopened)?;
    let elapsed = started.elapsed();
    assert!(matches!(
        state.events.last().map(|event| &event.transition),
        Some(TaskTransition::Paused)
    ));
    assert!(std::fs::read_dir(worktree_root)?.next().is_none());
    Ok(elapsed)
}

fn measure_domain(
    entry: &ProjectRegistration,
    prefixes: &[&[ProjectEvent]],
    workflows: &[IntakeRun],
) -> Result<(Duration, Duration)> {
    let started = Instant::now();
    for _ in 0..DOMAIN_PASSES {
        for events in prefixes {
            black_box(project_state(black_box(entry), black_box(events))?);
        }
    }
    let replay = started.elapsed();
    let started = Instant::now();
    for _ in 0..DOMAIN_PASSES {
        for run in workflows {
            black_box(ready_tasks(black_box(run))?);
        }
    }
    Ok((replay, started.elapsed()))
}

struct Samples {
    name: &'static str,
    micros: Vec<f64>,
    operations: u32,
}

impl Samples {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            micros: Vec::with_capacity(ROUNDS),
            operations: 0,
        }
    }

    fn add(&mut self, elapsed: Duration, operations: u32) {
        self.operations = operations;
        self.micros
            .push(elapsed.as_secs_f64() * 1_000_000.0 / f64::from(operations));
    }

    fn report(mut self) {
        if self.micros.is_empty() {
            println!("{} unavailable", self.name);
            return;
        }
        self.micros.sort_by(f64::total_cmp);
        let middle = self.micros[self.micros.len() / 2];
        println!(
            "{} median_us={:.3} min_us={:.3} max_us={:.3} median_ops_per_s={:.0} rounds={} operations_per_round={}",
            self.name,
            middle,
            self.micros[0],
            self.micros[self.micros.len() - 1],
            1_000_000.0 / middle,
            self.micros.len(),
            self.operations,
        );
    }
}
