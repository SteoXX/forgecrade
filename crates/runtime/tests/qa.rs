use forgecrade_domain::{TextOperation, TextSelection, WorkFile};
#[cfg(target_os = "linux")]
use forgecrade_runtime::{
    QaDiagnosis, QaPhase, TextReview, diagnose_text, review_text, run_minutes,
};
use forgecrade_runtime::{corrected_suite, repair_suite};
#[cfg(target_os = "linux")]
use std::time::Duration;
#[cfg(target_os = "linux")]
use tokio_util::sync::CancellationToken;

const BROKEN: &str = r#"
import test from 'node:test'
import assert from 'node:assert/strict'
import { format } from './label.mjs'
test('first', () => {
    const value = 'Ä'
    assert.equal(format(value), 'Ä')
});
test("duplicate", () => assert.equal(format('Ä'), 'ä'));
"#;

fn label() -> TextSelection {
    TextSelection {
        operations: vec![TextOperation::Lower],
        files: vec![WorkFile::Label, WorkFile::LabelTest],
        input: "Alba".to_owned(),
        expected: "alba".to_owned(),
    }
}

#[test]
fn correction_preserves_source_and_input_order() {
    let repaired = repair_suite(&label(), BROKEN.as_bytes());
    assert_eq!(
        repaired.as_deref(),
        Some(
            BROKEN
                .replace("format(value), 'Ä'", "format(value), \"ä\"")
                .as_str()
        ),
    );
    assert!(repaired.is_some_and(|script| corrected_suite(
        &label(),
        BROKEN.as_bytes(),
        script.as_bytes()
    )));
}

#[test]
fn rejects_assertion_shape_change_and_unsupported_source() {
    for changed in [
        BROKEN
            .replace("format(value), 'Ä'", "format(value), 'ä'")
            .replace("const value = 'Ä'", "const value = 'Ö'"),
        BROKEN
            .replace("format(value), 'Ä'", "format(value), 'ä'")
            .replace(";\ntest(\"duplicate\"", ";\n// added\ntest(\"duplicate\""),
        BROKEN
            .replace("format(value), 'Ä'", "format(value), 'ä'")
            .replace("'./label.mjs'", "'./index.mjs'"),
        BROKEN
            .replace("format(value), 'Ä'", "format(value), 'ä'")
            .split("test(\"duplicate\"")
            .next()
            .unwrap_or("")
            .to_owned(),
    ] {
        assert!(!corrected_suite(
            &label(),
            BROKEN.as_bytes(),
            changed.as_bytes()
        ));
    }
    assert!(repair_suite(&label(), format!("// unsupported\n{BROKEN}").as_bytes()).is_none());
    assert!(repair_suite(&label(), BROKEN.replace("'Ä'", "'\\\\Ä'").as_bytes()).is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Linux, Bubblewrap user namespaces, prlimit and system Node"]
#[cfg(target_os = "linux")]
async fn distinguishes_module_fault_suite_fault_and_ambiguous_evidence() {
    const GOOD: &[u8] = b"export function format(value) { return value.toLowerCase() }";
    const BASE: &[u8] = b"export function format(value) { return value }";
    const BUDGET: Duration = Duration::from_secs(5);
    assert!(forgecrade_runtime::probe_check_support().await);
    let selection = label();
    assert_eq!(
        diagnose_text(
            &selection,
            GOOD,
            BROKEN.as_bytes(),
            BUDGET,
            CancellationToken::new()
        )
        .await
        .diagnosis,
        QaDiagnosis::TestFault,
    );
    assert_eq!(
        diagnose_text(
            &selection,
            BASE,
            BROKEN.as_bytes(),
            BUDGET,
            CancellationToken::new()
        )
        .await
        .diagnosis,
        QaDiagnosis::Logic,
    );
    assert_eq!(
        diagnose_text(
            &selection,
            GOOD,
            b"throw new Error('test syntax is unavailable')",
            BUDGET,
            CancellationToken::new(),
        )
        .await
        .diagnosis,
        QaDiagnosis::Inconclusive(QaPhase::Generated),
    );
    let fixed = repair_suite(&selection, BROKEN.as_bytes()).unwrap_or_default();
    assert!(!fixed.is_empty());
    assert_eq!(
        diagnose_text(
            &selection,
            GOOD,
            fixed.as_bytes(),
            BUDGET,
            CancellationToken::new()
        )
        .await
        .diagnosis,
        QaDiagnosis::Passed,
    );
    assert_eq!(
        review_text(
            &selection,
            BASE,
            fixed.as_bytes(),
            BUDGET,
            CancellationToken::new()
        )
        .await,
        TextReview::Approved,
    );
    assert_eq!(
        review_text(
            &selection,
            GOOD,
            fixed.as_bytes(),
            BUDGET,
            CancellationToken::new()
        )
        .await,
        TextReview::Rejected,
    );
    // The candidate meets the ordinary independent vectors but changes result
    // on a repeated accented input. Exact disputed order must expose the flaw.
    let stateful = "let seen = false; export function format(value) {\n
        if (value === 'Ä') { if (seen) return value; seen = true; }\n
        return value.toLowerCase(); }";
    assert_eq!(
        diagnose_text(
            &selection,
            stateful.as_bytes(),
            BROKEN.as_bytes(),
            BUDGET,
            CancellationToken::new()
        )
        .await
        .diagnosis,
        QaDiagnosis::Inconclusive(QaPhase::Generated),
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Linux, Bubblewrap user namespaces, prlimit and system Node"]
#[cfg(target_os = "linux")]
async fn minutes_oracle_rejects_missed_boundary_even_with_green_target_suite() {
    const TEST: &[u8] = br#"
        import test from 'node:test'
        import assert from 'node:assert/strict'
        import {formatMinutes} from './format.mjs'
        test('zero', () => assert.equal(formatMinutes(0), '00:00'))
    "#;
    const FORMAT: &str = "export function formatMinutes(m) {
        const pad = (n) => String(n).padStart(2, '0')
        return pad(Math.floor(m / 60)) + ':' + pad(m % 60)
    }";
    assert!(forgecrade_runtime::probe_check_support().await);
    let good = run_minutes(
        FORMAT.as_bytes(),
        TEST,
        Duration::from_secs(8),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(good.exit, 0);
    assert_eq!(good.summary, "# tests 1 · # pass 1 · # fail 0");
    assert!(good.accepted);
    let alternative = b"export const formatMinutes = n => [Math.trunc(n/60),n%60].map(x => ('0'+x).slice(-2)).join(':')";
    let equivalent = run_minutes(
        alternative,
        TEST,
        Duration::from_secs(8),
        CancellationToken::new(),
    )
    .await;
    assert!(equivalent.accepted);
    let broken = FORMAT.replace("return pad", "if (m === 5999) return '00:00'; return pad");
    let bad = run_minutes(
        broken.as_bytes(),
        TEST,
        Duration::from_secs(8),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(bad.exit, 0);
    assert!(!bad.accepted);
}
