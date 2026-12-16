use forgecrade_runtime::{CheckKind, CheckOutcome, run_check};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn cancelled_check_is_interrupted_without_start() {
    let stop = CancellationToken::new();
    stop.cancel();
    let report = run_check(CheckKind::Build, b"", b"", Duration::from_secs(5), stop).await;
    assert_eq!(report.outcome, CheckOutcome::Interrupted);
    assert_eq!(report.exit, -1);
}

#[tokio::test]
async fn zero_budget_is_interrupted_without_start() {
    let report = run_check(
        CheckKind::Test,
        b"",
        b"",
        Duration::ZERO,
        CancellationToken::new(),
    )
    .await;
    assert_eq!(report.outcome, CheckOutcome::Interrupted);
    assert_eq!(report.exit, -1);
}

#[tokio::test]
#[cfg(not(target_os = "linux"))]
async fn unsupported_platform_fails_closed() {
    assert!(!forgecrade_runtime::probe_check_support().await);
    let report = run_check(
        CheckKind::Build,
        b"",
        b"process.exit(0)",
        Duration::from_secs(5),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(report.outcome, CheckOutcome::Unavailable);
    assert_eq!(report.exit, -1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Linux, Bubblewrap user namespaces, prlimit and system Node"]
#[cfg(target_os = "linux")]
async fn checked_corpus_runs_with_fixed_commands_and_mounts() {
    assert!(forgecrade_runtime::probe_check_support().await);
    let scenarios: &[(CheckKind, &[u8], CheckOutcome, i16)] = &[
        (
            CheckKind::Test,
            br#"
            import {test} from 'node:test'
            import assert from 'node:assert/strict'
            import {readFileSync, writeFileSync, existsSync} from 'node:fs'
            import {f} from './index.mjs'
            test('sealed stage', () => {
                assert.equal(f(2), 3)
                assert.throws(() => writeFileSync('index.mjs', 'changed'))
                assert.throws(() => writeFileSync('/host-write', 'changed'))
                assert.ok(!existsSync('/home'))
                assert.ok(!existsSync('/output'))
                assert.ok(!process.env.HOME)
                const links = readFileSync('/proc/net/dev', 'utf8').trim().split('\n').slice(2)
                assert.equal(links.length, 1)
                assert.ok(links[0].trim().startsWith('lo:'))
            })
        "#,
            CheckOutcome::Passed,
            0,
        ),
        (
            CheckKind::Test,
            br#"
            import {test} from 'node:test'
            import assert from 'node:assert/strict'
            import {f} from './index.mjs'
            test('failing assertion', () => assert.equal(f(2), 4))
        "#,
            CheckOutcome::Failed,
            1,
        ),
        (
            CheckKind::Build,
            br#"
            import assert from 'node:assert/strict'
            import {writeFileSync} from 'node:fs'
            import {f} from './index.mjs'
            assert.equal(f(2), 3)
            assert.throws(() => writeFileSync('index.mjs', 'changed'))
            writeFileSync('/output/result', 'ok')
        "#,
            CheckOutcome::Passed,
            0,
        ),
        (
            CheckKind::Build,
            b"process.exit(23)",
            CheckOutcome::Failed,
            23,
        ),
        (
            CheckKind::Build,
            b"console.log('x'.repeat(70000))",
            CheckOutcome::Interrupted,
            -1,
        ),
    ];
    for &(kind, entry, outcome, exit) in scenarios {
        let report = run_check(
            kind,
            b"export function f(x) { return x + 1 }",
            entry,
            Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await;
        assert_eq!((report.outcome, report.exit), (outcome, exit));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Linux, Bubblewrap user namespaces, prlimit and system Node"]
#[cfg(target_os = "linux")]
async fn sleeping_descendant_keeps_neither_timeout_nor_cancellation_open() {
    const WORK: &[u8] = br#"
        import {spawn} from 'node:child_process'
        const background = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], {
            detached: true,
            stdio: 'inherit',
        })
        background.unref()
        setInterval(() => {}, 1000)
    "#;
    assert!(forgecrade_runtime::probe_check_support().await);
    let timed_out = run_check(
        CheckKind::Build,
        b"",
        WORK,
        Duration::from_millis(650),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(timed_out.outcome, CheckOutcome::Interrupted);
    assert!(timed_out.duration_ms < 2000, "{timed_out:?}");

    let stop = CancellationToken::new();
    let request = async {
        tokio::time::sleep(Duration::from_millis(650)).await;
        stop.cancel();
    };
    let (cancelled, ()) = tokio::join!(
        run_check(
            CheckKind::Build,
            b"",
            WORK,
            Duration::from_secs(8),
            stop.clone()
        ),
        request,
    );
    assert_eq!(cancelled.outcome, CheckOutcome::Interrupted);
    assert!(cancelled.duration_ms < 2000, "{cancelled:?}");
}

#[tokio::test]
async fn coda_rejects_nonfixture_paths_and_unbounded_arguments() {
    use forgecrade_runtime::{CodaError, CodaInvocation, run_coda};
    let budget = Duration::from_secs(5);
    let cancel = CancellationToken::new();
    assert!(matches!(
        run_coda(
            &[("../cli.mjs", b"")],
            CodaInvocation::Unit,
            budget,
            cancel.clone()
        )
        .await,
        Err(CodaError::InvalidInput)
    ));
    assert!(matches!(
        run_coda(
            &[("cli.mjs", b"")],
            CodaInvocation::Cli {
                args: &["\0"],
                stdin: &[]
            },
            budget,
            cancel,
        )
        .await,
        Err(CodaError::InvalidInput)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Linux, Bubblewrap user namespaces, prlimit and system Node"]
#[cfg(target_os = "linux")]
async fn coda_cli_keeps_argv_input_and_stderr_separate() {
    use forgecrade_runtime::{CodaInvocation, run_coda};
    assert!(forgecrade_runtime::probe_check_support().await);
    let files: &[(&str, &[u8])] = &[(
        "cli.mjs",
        br#"
        import {readFileSync} from 'node:fs'
        process.stdout.write(JSON.stringify({
            args: process.argv.slice(2), values: JSON.parse(readFileSync(0, 'utf8')),
        }))
        process.stderr.write('usage\n')
        process.exitCode = 2
    "#,
    )];
    let result = run_coda(
        files,
        CodaInvocation::Cli {
            args: &["--status", "Gio Lee"],
            stdin: b"[1,2]",
        },
        Duration::from_secs(5),
        CancellationToken::new(),
    )
    .await;
    assert!(matches!(result, Ok(output) if output.exit == 2
        && output.stdout == br#"{"args":["--status","Gio Lee"],"values":[1,2]}"#
        && output.stderr == b"usage\n"));
}
