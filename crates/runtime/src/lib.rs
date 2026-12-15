//! Isolated execution for explicitly authorized local check profiles.

#![forbid(unsafe_code)]

mod catalog;
mod catalog_fixture;
mod checks;
mod coda;
mod process;
mod qa;
mod suite;

#[cfg(target_os = "linux")]
mod linux;

pub use catalog::{CatalogError, CatalogReport, catalog_files, catalog_suite_id, score_catalog};
pub use checks::{CheckKind, CheckOutcome, CheckReport, probe_check_support, run_check};
pub use coda::{CodaError, CodaInvocation, CodaOutput, run_coda, run_coda_leased};
pub use qa::{
    MinutesReport, QaDiagnosis, QaPhase, TextQaReport, TextReview, corrected_suite, diagnose_text,
    repair_suite, review_text, run_minutes,
};
