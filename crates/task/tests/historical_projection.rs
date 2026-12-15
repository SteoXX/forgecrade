use forgecrade_domain::Sha;
use forgecrade_persistence::{Store, TaskCommand, TaskRuntime, TaskTransition};
use forgecrade_task::{TaskError, TaskService};

#[test]
fn historical_runtime_activity_is_read_without_touching_fixture_paths() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().canonicalize().unwrap();
    let toy = state.join("toy");
    let mut store = Store::open(&state.join("fixture.sqlite")).unwrap();
    let service = TaskService::new(&toy);
    let base: Sha = "a".repeat(40).parse().unwrap();
    let mut register = || {
        store
            .task_command(
                &TaskCommand::Register {
                    key: "legacy-register",
                },
                1,
                |_| {
                    Ok(TaskTransition::Registered {
                        base_sha: base,
                        runtime: TaskRuntime::T3,
                    })
                },
            )
            .unwrap()
            .into_value()
    };
    let recorded = register();
    assert_eq!(service.read(&store).unwrap(), recorded);
    assert!(!toy.exists());
    store
        .task_command(
            &TaskCommand::Start {
                key: "legacy-start",
                base_sha: base,
            },
            2,
            |_| Ok(TaskTransition::Queued),
        )
        .unwrap();
    assert!(matches!(
        service.recover(&mut store),
        Err(TaskError::Unavailable)
    ));
    assert_eq!(service.read(&store).unwrap().events.len(), 2);
    assert!(!toy.exists());
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[test]
fn unavailable_execution_preserves_imported_history() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().canonicalize().unwrap();
    let toy = state.join("toy");
    let mut store = Store::open(&state.join("fixture.sqlite")).unwrap();
    let service = TaskService::new(&toy);
    let base: Sha = "a".repeat(40).parse().unwrap();
    store
        .task_command(
            &TaskCommand::Register {
                key: "legacy-register",
            },
            1,
            |_| {
                Ok(TaskTransition::Registered {
                    base_sha: base,
                    runtime: TaskRuntime::Fixture,
                })
            },
        )
        .unwrap();
    let recorded = store
        .task_command(
            &TaskCommand::Start {
                key: "legacy-start",
                base_sha: base,
            },
            2,
            |_| Ok(TaskTransition::Queued),
        )
        .unwrap()
        .into_value();
    assert!(!TaskService::execution_available());
    assert!(matches!(
        service.recover(&mut store),
        Err(TaskError::Unavailable)
    ));
    assert_eq!(service.read(&store).unwrap(), recorded);
    assert!(!toy.exists());
}
