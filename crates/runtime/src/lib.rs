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
pub use coda::{
    CodaError, CodaInvocation, CodaOutput, coda_node_identity, run_coda, run_coda_leased,
};
pub use qa::{
    MinutesReport, QaDiagnosis, QaPhase, TextQaReport, TextReview, corrected_suite, diagnose_text,
    repair_suite, review_text, run_minutes,
};

#[cfg(target_os = "linux")]
tokio::task_local! {
    static TEXT_OWNER: (std::sync::Arc<std::fs::File>, std::sync::Arc<std::sync::atomic::AtomicBool>);
}

/// Keep the Text worker's exclusive file description alive in each QA namespace.
///
/// # Errors
///
/// Returns an error before a stop can be acknowledged if a child could not be reaped.
pub async fn with_text_owner<T>(
    owner: std::sync::Arc<std::fs::File>,
    action: impl Future<Output = T>,
) -> std::io::Result<T> {
    #[cfg(target_os = "linux")]
    {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let uncertain = Arc::new(AtomicBool::new(false));
        let result = TEXT_OWNER
            .scope((owner, Arc::clone(&uncertain)), action)
            .await;
        if uncertain.load(Ordering::Acquire) {
            return Err(std::io::Error::other("unconfirmed QA shutdown"));
        }
        Ok(result)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _owner = owner;
        Ok(action.await)
    }
}
