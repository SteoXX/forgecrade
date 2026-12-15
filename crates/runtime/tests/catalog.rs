use forgecrade_runtime::{CatalogError, score_catalog};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn catalog_rejects_malformed_and_cancelled_inputs() {
    assert_eq!(
        score_catalog(b"\0", b"test", CancellationToken::new()).await,
        Err(CatalogError::InvalidInput)
    );
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert_eq!(
        score_catalog(b"candidate", b"test", cancel).await,
        Err(CatalogError::Interrupted)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Linux, Bubblewrap user namespaces, prlimit and system Node"]
#[cfg(target_os = "linux")]
async fn catalog_builds_1024_pages_and_checks_the_exact_legacy_oracle() -> Result<(), String> {
    const MODULE: &[u8] = b"export function format(value) { return value.trim().toUpperCase() }";
    const TEST: &[u8] = "import test from 'node:test'\n
        import assert from 'node:assert/strict'\n
        import {format} from './index.mjs'\n
        test('preserve internal spacing', () => assert.equal(format('  Città  Blu  '), 'CITTÀ  BLU'))".as_bytes();

    assert!(forgecrade_runtime::probe_check_support().await);
    let result = score_catalog(MODULE, TEST, CancellationToken::new())
        .await
        .map_err(|error| format!("{error:?}"))?;
    assert!(result.build);
    assert_eq!((result.pass, result.total), (12, 12));
    assert_eq!(result.suite_id, forgecrade_runtime::catalog_suite_id());
    assert!(result.regression);

    let bad = b"export function format(value) { return value.toUpperCase() }";
    let result = score_catalog(bad, TEST, CancellationToken::new())
        .await
        .map_err(|error| format!("{error:?}"))?;
    assert!(result.build);
    assert!(result.pass < 12);
    assert_eq!(result.total, 12);
    assert!(!result.regression);
    Ok(())
}
