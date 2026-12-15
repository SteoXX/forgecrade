//! Text QA, independent regression review and the Minutes arithmetic oracle.

use crate::checks::{ModuleFile, NodeProfile, NodeResult, elapsed_ms, run_node};
use crate::suite;
use forgecrade_domain::{TextSelection, WorkFile, format_example};
use std::fmt::Write as _;
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const TEXT_EXAMPLES: &[&str] = &[
    "  Alba  ",
    "",
    "notte",
    "un  due",
    "  a\tb\nc ",
    "città",
    "   ",
];

/// Stage reached before text QA became inconclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QaPhase {
    /// The independent acceptance suite could not be established.
    Acceptance,
    /// The generated suite or the separately executed disputed inputs were inconclusive.
    Generated,
}

/// The exact outcome that scopes a possible next attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QaDiagnosis {
    /// Both independent and generated suites passed on the candidate.
    Passed,
    /// An independent assertion failed. The module needs correction.
    Logic,
    /// The module passed all disputed inputs after correction of their expected results.
    TestFault,
    /// Preserve the candidate and pause without granting a writer another attempt.
    Inconclusive(QaPhase),
}

/// Result and total wall time of the text QA checks under one budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextQaReport {
    /// Which outcome the coordinator may record.
    pub diagnosis: QaDiagnosis,
    /// Total milliseconds including staging, rounded upwards.
    pub duration_ms: u64,
}

/// Result of verifying that a candidate suite fails against the exact base module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextReview {
    /// The base exhibited an assertion failure.
    Approved,
    /// The suite passed on the base, so it did not demonstrate the regression.
    Rejected,
    /// Evidence was missing or the runner could not finish in budget.
    Inconclusive,
}

/// Redacted result of the Minutes check and independent arithmetic comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinutesReport {
    /// Target test suite exit code, or `-1` when unavailable or interrupted.
    pub exit: i16,
    /// Numeric TAP test, pass and failure lines only.
    pub summary: String,
    /// The independent oracle verified all 6,000 values after the target suite passed.
    pub accepted: bool,
}

fn selected_module(selection: &TextSelection) -> Option<ModuleFile> {
    match selection.files.as_slice() {
        [WorkFile::Index, WorkFile::IndexTest] => Some(ModuleFile::Index),
        [WorkFile::Label, WorkFile::LabelTest] => Some(ModuleFile::Label),
        _ => None,
    }
}

fn acceptance_script<'a>(
    module: ModuleFile,
    examples: impl IntoIterator<Item = (&'a str, String)>,
) -> Option<String> {
    let mut script = format!(
        "import test from 'node:test'\nimport assert from 'node:assert/strict'\nimport {{format}} from './{}'\n",
        module.name()
    );
    for (index, (input, expected)) in examples.into_iter().enumerate() {
        let input = serde_json::to_string(input).ok()?;
        let expected = serde_json::to_string(&expected).ok()?;
        writeln!(
            &mut script,
            "test('case {index}', () => assert.equal(format({input}), {expected}))"
        )
        .ok()?;
    }
    Some(script)
}

fn count(text: &str, name: &str) -> Option<usize> {
    let mut found = text.lines().filter_map(|line| {
        let rest = line
            .strip_prefix("# ")?
            .strip_prefix(name)?
            .strip_prefix(' ')?;
        Some(rest)
    });
    let count = found.next()?;
    if found.next().is_some() || !count.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    count.parse().ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SuiteOutcome {
    Pass,
    AssertionFailed,
}

fn assess_suite(output: NodeResult, expected: Option<usize>) -> Option<SuiteOutcome> {
    let text = std::str::from_utf8(&output.stdout).ok()?;
    let passes = count(text, "pass")?;
    let failures = count(text, "fail")?;
    if output.exit == 0 && passes > 0 && failures == 0 {
        if let Some(expected) = expected
            && (count(text, "tests") != Some(expected)
                || passes != expected
                || ["cancelled", "skipped", "todo"]
                    .into_iter()
                    .any(|key| count(text, key) != Some(0)))
        {
            return None;
        }
        Some(SuiteOutcome::Pass)
    } else if output.exit == 1 && failures > 0 && text.contains("ERR_ASSERTION") {
        Some(SuiteOutcome::AssertionFailed)
    } else {
        None
    }
}

async fn check_text(
    file: ModuleFile,
    module: &[u8],
    script: &[u8],
    expected: Option<usize>,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Option<SuiteOutcome> {
    let output = run_node(NodeProfile::Text(file), module, script, deadline, cancel)
        .await
        .ok()?;
    assess_suite(output, expected)
}

fn disputed(
    selection: &TextSelection,
    file: ModuleFile,
    previous: &[u8],
) -> Option<Vec<suite::Row>> {
    let rows = suite::parse(std::str::from_utf8(previous).ok()?, file.name())?;
    rows.iter()
        .any(|row| row.expected != format_example(&selection.operations, &row.input))
        .then_some(rows)
}

/// Verify that a proposed repair changes the erroneous expected values and
/// preserves all original calls, including duplicates and their order.
pub fn corrected_suite(selection: &TextSelection, old: &[u8], new: &[u8]) -> bool {
    let Some(file) = selected_module(selection) else {
        return false;
    };
    let Some(prior) = disputed(selection, file, old) else {
        return false;
    };
    let Some(next) = std::str::from_utf8(new)
        .ok()
        .and_then(|text| suite::parse(text, file.name()))
    else {
        return false;
    };
    prior.len() == next.len()
        && prior.iter().zip(next).all(|(old, new)| {
            old.input == new.input
                && new.expected == format_example(&selection.operations, &new.input)
        })
}

/// Correct the expected literal spans in a proven restricted assertion suite.
/// The caller must separately establish the diagnosis and remain within its
/// granted write scope before saving the replacement.
pub fn repair_suite(selection: &TextSelection, previous: &[u8]) -> Option<String> {
    let file = selected_module(selection)?;
    let rows = disputed(selection, file, previous)?;
    let mut edited = String::from_utf8(previous.to_vec()).ok()?;
    for row in rows.into_iter().rev() {
        let expected = format_example(&selection.operations, &row.input);
        if expected != row.expected {
            edited.replace_range(row.expected_span, &suite::render_literal(&expected)?);
        }
    }
    corrected_suite(selection, previous, edited.as_bytes()).then_some(edited)
}

async fn diagnosis(
    selection: &TextSelection,
    module: &[u8],
    script: &[u8],
    deadline: Instant,
    cancel: &CancellationToken,
) -> QaDiagnosis {
    let inconclusive_acceptance = QaDiagnosis::Inconclusive(QaPhase::Acceptance);
    let Some(file) = selected_module(selection) else {
        return inconclusive_acceptance;
    };
    let formatted = |input: &str| format_example(&selection.operations, input);
    let inputs = std::iter::once((selection.input.as_str(), selection.expected.clone())).chain(
        TEXT_EXAMPLES
            .iter()
            .copied()
            .map(|input| (input, formatted(input))),
    );
    let Some(independent) = acceptance_script(file, inputs) else {
        return inconclusive_acceptance;
    };
    match check_text(file, module, independent.as_bytes(), None, deadline, cancel).await {
        Some(SuiteOutcome::AssertionFailed) => return QaDiagnosis::Logic,
        Some(SuiteOutcome::Pass) => {}
        None => return inconclusive_acceptance,
    }
    let inconclusive_generated = QaDiagnosis::Inconclusive(QaPhase::Generated);
    match check_text(file, module, script, None, deadline, cancel).await {
        Some(SuiteOutcome::Pass) => return QaDiagnosis::Passed,
        Some(SuiteOutcome::AssertionFailed) => {}
        None => return inconclusive_generated,
    }
    let Some(rows) = disputed(selection, file, script) else {
        return inconclusive_generated;
    };
    // A module may be stateful. Preserve the exact disputed sequence and
    // use a fresh process without prepending the intake example.
    let inputs = rows
        .iter()
        .map(|row| (row.input.as_str(), formatted(&row.input)));
    let Some(disputed_suite) = acceptance_script(file, inputs) else {
        return inconclusive_generated;
    };
    match check_text(
        file,
        module,
        disputed_suite.as_bytes(),
        Some(rows.len()),
        deadline,
        cancel,
    )
    .await
    {
        Some(SuiteOutcome::Pass) => QaDiagnosis::TestFault,
        _ => inconclusive_generated,
    }
}

/// Run acceptance, generated tests and, where justified, the disputed inputs.
/// Callers must bind both source blobs to the same authorized candidate.
pub async fn diagnose_text(
    selection: &TextSelection,
    module: &[u8],
    script: &[u8],
    budget: Duration,
    cancel: CancellationToken,
) -> TextQaReport {
    let start = Instant::now();
    let diagnosis = if let Some(deadline) = start.checked_add(budget) {
        diagnosis(selection, module, script, deadline, &cancel).await
    } else {
        QaDiagnosis::Inconclusive(QaPhase::Acceptance)
    };
    TextQaReport {
        diagnosis,
        duration_ms: elapsed_ms(start),
    }
}

/// Require a concrete assertion failure when running the candidate tests on
/// the exact base module in a fresh sandbox.
pub async fn review_text(
    selection: &TextSelection,
    original_module: &[u8],
    candidate_suite: &[u8],
    budget: Duration,
    cancel: CancellationToken,
) -> TextReview {
    let Some(file) = selected_module(selection) else {
        return TextReview::Inconclusive;
    };
    let Some(deadline) = Instant::now().checked_add(budget) else {
        return TextReview::Inconclusive;
    };
    match check_text(
        file,
        original_module,
        candidate_suite,
        None,
        deadline,
        &cancel,
    )
    .await
    {
        Some(SuiteOutcome::AssertionFailed) => TextReview::Approved,
        Some(SuiteOutcome::Pass) => TextReview::Rejected,
        None => TextReview::Inconclusive,
    }
}

/// Run the target Minutes suite and verify its module against the independent
/// Rust arithmetic oracle. The sandbox only receives the module and one suite
/// at a time.
pub async fn run_minutes(
    module: &[u8],
    test_script: &[u8],
    budget: Duration,
    cancel: CancellationToken,
) -> MinutesReport {
    const COLLECT: &[u8] = br#"
import {formatMinutes} from './format.mjs'
console.log(JSON.stringify(Array.from({length: 6000}, (_, minutes) => formatMinutes(minutes))))
"#;
    let mut report = MinutesReport {
        exit: -1,
        summary: String::new(),
        accepted: false,
    };
    let Some(deadline) = Instant::now().checked_add(budget) else {
        return report;
    };
    let Ok(result) = run_node(
        NodeProfile::MinutesSuite,
        module,
        test_script,
        deadline,
        &cancel,
    )
    .await
    else {
        return report;
    };
    report.exit = i16::from(result.exit);
    let Ok(text) = std::str::from_utf8(&result.stdout) else {
        return report;
    };
    report.summary = ["tests", "pass", "fail"]
        .into_iter()
        .filter_map(|key| {
            let number = count(text, key)?;
            (number < 10_000).then(|| format!("# {key} {number}"))
        })
        .collect::<Vec<_>>()
        .join(" · ");
    if report.exit != 0 || !count(text, "pass").is_some_and(|number| number > 0) {
        return report;
    }
    let Ok(observed) = run_node(
        NodeProfile::MinutesOracle,
        module,
        COLLECT,
        deadline,
        &cancel,
    )
    .await
    else {
        return report;
    };
    let values = serde_json::from_slice::<Vec<String>>(&observed.stdout);
    report.accepted = observed.exit == 0
        && values.is_ok_and(|values| {
            values.len() == 6000
                && values.iter().enumerate().all(|(minutes, actual)| {
                    *actual == format!("{:02}:{:02}", minutes / 60, minutes % 60)
                })
        });
    report
}
