//! Constrained execution of the synthetic M14 catalog qualification.

use crate::catalog_fixture::{API, BUILD, CHECKS, CONTRACT, TITLES, UI};
use crate::checks::NodeError;
#[cfg(target_os = "linux")]
use crate::checks::NodeResult;
use forgecrade_domain::Digest;
use sha2::{Digest as _, Sha256};
#[cfg(target_os = "linux")]
use std::time::Duration;
#[cfg(target_os = "linux")]
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const BRANCHES: usize = 1024;
const ENTRIES: usize = 32;

/// Redacted M14 result from an authenticated target candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogReport {
    /// All 1,024 pages were built, read back and checked in scratch space.
    pub build: bool,
    /// Number of independent checks passed.
    pub pass: u16,
    /// Number of independent checks actually executed.
    pub total: u16,
    /// SHA-256 identity of the build driver and fixed independent assertions.
    pub suite_id: String,
    /// The authored tests passed on the candidate and asserted the defect on base.
    pub regression: bool,
}

/// Why the synthetic catalog evaluator could not return a trustworthy report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogError {
    /// The supplied candidate blobs violated the fixture limits.
    InvalidInput,
    /// The platform or Node sandbox was unavailable.
    Unavailable,
    /// A check timed out, was cancelled, or exceeded the output bound.
    Interrupted,
    /// The target library did not complete the build.
    Build,
    /// The runner could not prove the count or status of the checks.
    Unconfirmed,
}

impl From<NodeError> for CatalogError {
    fn from(error: NodeError) -> Self {
        match error {
            NodeError::Interrupted => Self::Interrupted,
            NodeError::Unavailable => Self::Unavailable,
        }
    }
}

/// Generate the exact committed files from the legacy `library` tree.
pub fn catalog_files() -> Vec<(String, Vec<u8>)> {
    let source = [("api.mjs", API), ("contract.mjs", CONTRACT), ("ui.mjs", UI)];
    let known = source
        .into_iter()
        .map(|(name, code)| (format!("library/{name}"), code.as_bytes().to_vec()));
    let branches = (0..BRANCHES).map(|id| {
        let rows = (0..ENTRIES)
            .map(|n| {
                let title = TITLES[n % TITLES.len()];
                let book = id * ENTRIES + n;
                let number = n + 1;
                let copies = (id + n) % 5;
                // TITLES are closed Unicode literals without JSON metacharacters.
                format!(r#"{{"id":{book},"title":" {title} {number}  ","copies":{copies}}}"#)
            })
            .collect::<Vec<_>>()
            .join(",");
        (
            format!("library/{id}.json"),
            format!("[{rows}]").into_bytes(),
        )
    });
    known.chain(branches).collect()
}

/// Return the legacy oracle identity without running any target code.
pub fn catalog_suite_id() -> String {
    let mut sha = Sha256::new();
    sha.update(BUILD.as_bytes());
    sha.update([0]);
    sha.update(CHECKS.as_bytes());
    Digest::from_bytes(sha.finalize().into()).to_string()
}

#[cfg(target_os = "linux")]
fn count(text: &str, name: &str) -> Option<u16> {
    let mut lines = text.lines().filter_map(|line| {
        line.strip_prefix("# ")?
            .strip_prefix(name)?
            .strip_prefix(' ')
    });
    let count = lines.next()?;
    if lines.next().is_some() || !count.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    count.parse().ok()
}

#[cfg(target_os = "linux")]
pub(crate) fn report(
    independent: NodeResult,
    green: NodeResult,
    red: NodeResult,
) -> Result<CatalogReport, CatalogError> {
    let summary =
        std::str::from_utf8(&independent.stdout).map_err(|_| CatalogError::Unconfirmed)?;
    let passed = count(summary, "pass").ok_or(CatalogError::Unconfirmed)?;
    let failed = count(summary, "fail").ok_or(CatalogError::Unconfirmed)?;
    if passed.checked_add(failed) != Some(12)
        || count(summary, "tests") != Some(12)
        || independent.exit != u8::from(failed > 0)
        || ["cancelled", "skipped", "todo"]
            .into_iter()
            .any(|key| count(summary, key) != Some(0))
    {
        return Err(CatalogError::Unconfirmed);
    }
    let green_ok = green.exit == 0
        && std::str::from_utf8(&green.stdout)
            .ok()
            .and_then(|tap| count(tap, "pass"))
            .is_some_and(|pass| pass > 0);
    let red_ok = red.exit == 1
        && std::str::from_utf8(&red.stdout).is_ok_and(|tap| {
            tap.contains("ERR_ASSERTION") && count(tap, "fail").is_some_and(|fail| fail > 0)
        });
    Ok(CatalogReport {
        build: true,
        pass: passed,
        total: 12,
        suite_id: catalog_suite_id(),
        regression: green_ok && red_ok,
    })
}

/// Build and evaluate the synthetic catalog with the exact two candidate files.
/// The caller must separately authenticate those blobs, the catalog tree and
/// commit ancestry before authorizing a test. No paths or shell commands are
/// accepted. The fixed wall budgets are eight seconds per invocation and
/// fifteen seconds overall.
///
/// # Errors
///
/// Refuses invalid candidate bytes, unavailable sandbox and inconclusive outputs.
pub async fn score_catalog(
    module: &[u8],
    suite: &[u8],
    cancel: CancellationToken,
) -> Result<CatalogReport, CatalogError> {
    if [module, suite].into_iter().any(|input| {
        input.is_empty()
            || input.len() > 8192
            || input.contains(&0)
            || std::str::from_utf8(input).is_err()
    }) {
        return Err(CatalogError::InvalidInput);
    }
    if cancel.is_cancelled() {
        return Err(CatalogError::Interrupted);
    }

    #[cfg(target_os = "linux")]
    return crate::linux::score_catalog(
        module,
        suite,
        Instant::now() + Duration::from_secs(15),
        &cancel,
    )
    .await;

    #[cfg(not(target_os = "linux"))]
    Err(CatalogError::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_catalog_and_oracle_fingerprints_are_exact() {
        let mut files = catalog_files();
        assert_eq!(files.len(), 1027);
        files.sort_by(|left, right| left.0.cmp(&right.0));
        let mut hash = Sha256::new();
        for (path, file) in files {
            hash.update(path.as_bytes());
            hash.update([0]);
            hash.update(file);
            hash.update([0]);
        }
        let digest = Digest::from_bytes(hash.finalize().into());
        assert_eq!(
            digest.as_str(),
            "75b7630e91fa7cc1d6fbd11547156b14adbb8b5186fa9685c20f3dd71a48aa1a"
        );
        assert_eq!(
            catalog_suite_id(),
            "8a0d5825c6ae15cd668dbe377e9415d0bc12ac8657da931dbc054b2850882b49"
        );
    }
}
