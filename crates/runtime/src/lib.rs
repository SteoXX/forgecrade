//! Isolated execution for explicitly authorized local check profiles.

#![forbid(unsafe_code)]

mod checks;
mod process;
mod qa;
mod suite;

#[cfg(target_os = "linux")]
mod linux;

pub use checks::{CheckKind, CheckOutcome, CheckReport, probe_check_support, run_check};
pub use qa::{
    MinutesReport, QaDiagnosis, QaPhase, TextQaReport, TextReview, corrected_suite, diagnose_text,
    repair_suite, review_text, run_minutes,
};
