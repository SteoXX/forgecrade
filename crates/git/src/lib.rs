//! Local Git inspection and mutations confined to an isolated repository.
//!
//! Registering a repository grants read access. Fixture writes require a distinct capability
//! constructed in a new directory with its own object store and sanitized Git configuration.

mod archive;
mod catalog;
mod command;
mod fixture;
mod identity;
mod minutes;
mod publication;
mod repository;

pub use archive::{
    ArchiveHistory, ArchivedRef, HeldCommit, RefEvidence, archive_attribution,
    capture_archive_pack, read_archive_ref, restore_archive_pack,
};
pub use catalog::{CATALOG_BASE, CATALOG_TREE, CatalogSnapshot};
pub use fixture::{Edit, FixtureHistory, GitEvidence, IsolatedRepository, Worktree};
pub use publication::{Attribution, CheckoutSnapshot, Delivery};
pub use repository::{Branch, Repository};

/// Construct an isolated Git command for an already validated repository.
///
/// # Errors
/// Returns an error when the platform Git executable cannot be resolved.
pub fn repository_command(path: &std::path::Path) -> Result<std::process::Command, GitError> {
    Ok(command::Git::discover()?.at(path))
}

/// Failures at the local Git boundary. Messages exclude paths, arguments and Git output.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum GitError {
    /// An executable was unavailable.
    #[error("Git is unavailable")]
    Unavailable,
    /// The repository, directory, metadata or Git output could not be authenticated.
    #[error("Git repository identity or contents could not be verified")]
    Unverified,
    /// A supplied identifier did not fit the allowed syntax.
    #[error("Invalid Git revision, branch or file path")]
    InvalidInput,
    /// A direct commit or ordinary file was absent.
    #[error("Git revision or ordinary file is unavailable")]
    Missing,
    /// Output exceeded the operation's bound.
    #[error("Git operation exceeded its output limit")]
    Limit,
    /// Git did not finish within the allotted time.
    #[error("Git operation timed out")]
    Timeout,
    /// A Git operation exited unsuccessfully.
    #[error("Git operation failed")]
    Exit(Option<i32>),
    /// An isolated merge conflicted.
    #[error("Git candidates could not be merged")]
    Collision,
    /// A prior instance owns the fixture.
    #[error("Git fixture is busy")]
    Busy,
    /// Authorization or checkout evidence changed before commit.
    #[error("Git publication was not authorized by the current evidence")]
    StaleApproval,
    /// Publication may have reached Git. Observe the reference before taking further action.
    #[error("Git publication outcome is uncertain")]
    Uncertain,
    /// The platform cannot enforce the requested operation's filesystem guarantee.
    #[error("This platform does not provide the required Git isolation guarantee")]
    Unsupported,
    /// A local filesystem operation failed.
    #[error("Local Git file operation failed")]
    Io(#[from] std::io::Error),
}

impl From<std::string::FromUtf8Error> for GitError {
    fn from(_: std::string::FromUtf8Error) -> Self {
        Self::Unverified
    }
}
