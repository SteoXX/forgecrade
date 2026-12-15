//! Evidence required to reconnect the two historical Minutes worktrees.
use crate::{
    GitError, Repository,
    identity::{canonical_dir, regular, reject_existing},
};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const FILES: [&str; 2] = ["format.mjs", "format.test.mjs"];

fn exact(path: &Path, expected: &[u8]) -> Result<(), GitError> {
    let meta = regular(path, 8192)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 != 0 {
            return Err(GitError::Unverified);
        }
    }
    if meta.len() != expected.len() as u64 || fs::read(path)? != expected {
        return Err(GitError::Unverified);
    }
    Ok(())
}

impl Repository {
    /// Verify the original draft and both branch-bound checkouts. Return the
    /// paths to fence while the operator reviews the candidate.
    pub fn minutes_paths(
        &self,
        run: Uuid,
        base: &str,
        candidate: &str,
        trees: [&Path; 2],
    ) -> Result<Vec<PathBuf>, GitError> {
        self.require_local()?;
        let deadline = self.ready()?;
        if self.head("main")? != base
            || self.parents(candidate)? != [base]
            || self.changed_paths(base, candidate)? != FILES
            || self.run(
                [
                    "status",
                    "--porcelain",
                    "--ignored",
                    "--untracked-files=all",
                ],
                &[],
                deadline,
            )? != b" M format.mjs\n"
        {
            return Err(GitError::Unverified);
        }
        reject_existing(&self.metadata.join("refs/forgecrade/private/minutes"))?;
        reject_existing(&self.metadata.join("logs/refs/forgecrade/private/minutes"))?;
        exact(&self.metadata.join("HEAD"), b"ref: refs/heads/main\n")?;
        let mut paths = vec![
            self.path.clone(),
            self.metadata.join("index"),
            self.metadata.join("HEAD"),
            self.metadata.join("config"),
        ];
        let files = self.read_flat(candidate, &FILES)?;
        for ((role, sha), path) in [("minutes", base), ("inspect", candidate)]
            .into_iter()
            .zip(trees)
        {
            let path = canonical_dir(path)?;
            let locator = path.join(".git");
            regular(&locator, 4096)?;
            let pointer = fs::read_to_string(&locator)?;
            let target = pointer
                .strip_prefix("gitdir: ")
                .and_then(|s| s.strip_suffix('\n'))
                .ok_or(GitError::Unverified)?;
            let metadata = canonical_dir(Path::new(target))?;
            let branch = format!("refs/heads/factory/{run}/{role}");
            if metadata.parent() != Some(self.metadata.join("worktrees").as_path())
                || self.direct_ref(&branch, deadline)? != sha
                || fs::read_dir(&path)?.count() != 3
            {
                return Err(GitError::Unverified);
            }
            exact(&metadata.join("commondir"), b"../..\n")?;
            exact(
                &metadata.join("gitdir"),
                format!("{}\n", locator.to_str().ok_or(GitError::Unverified)?).as_bytes(),
            )?;
            exact(
                &metadata.join("HEAD"),
                format!("ref: {branch}\n").as_bytes(),
            )?;
            let index = metadata.join("index");
            regular(&index, 2 * 1024 * 1024)?;
            let status = crate::command::run(
                &mut self.git.explicit(&path, &metadata),
                [
                    "status",
                    "--porcelain",
                    "--ignored",
                    "--untracked-files=all",
                ],
                &[],
            )?;
            if status
                != if role == "minutes" {
                    b" M format.mjs\n M format.test.mjs\n".as_slice()
                } else {
                    b""
                }
            {
                return Err(GitError::Unverified);
            }
            paths.extend([
                path.clone(),
                locator,
                index,
                metadata.join("commondir"),
                metadata.join("gitdir"),
                metadata.join("HEAD"),
            ]);
            for (name, bytes) in FILES.iter().zip(&files) {
                if bytes.is_empty() || bytes.len() > 6000 {
                    return Err(GitError::Unverified);
                }
                exact(&path.join(name), bytes)?;
                paths.push(path.join(name));
            }
        }
        self.revalidate()?;
        Ok(paths)
    }
}
