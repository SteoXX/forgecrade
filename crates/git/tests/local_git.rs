use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use forgecrade_git::{Edit, GitError, IsolatedRepository, Repository};
use sha2::{Digest, Sha256};
use tempfile::{TempDir, tempdir};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn git(repo: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let sink = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let output = Command::new("git")
        .current_dir(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", sink)
        .env("GIT_CONFIG_COUNT", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "-c",
            "user.name=Git Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "fixture command failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

fn project() -> Result<(TempDir, PathBuf, String), Box<dyn std::error::Error>> {
    let temp = tempdir()?;
    let root = temp.path().canonicalize()?.join("Dati sintetici 雪");
    fs::create_dir(&root)?;
    let path = root.join("progetto");
    fs::create_dir(&path)?;
    git(
        &path,
        &[
            "init",
            "--template=",
            "-q",
            "--object-format=sha1",
            "-b",
            "main",
        ],
    )?;
    fs::create_dir(path.join("nested"))?;
    fs::write(path.join("index.mjs"), b"export const value = 1;\n")?;
    fs::write(path.join("nested/space here.txt"), b"Hello, world\n")?;
    git(&path, &["add", "--", "index.mjs", "nested"])?;
    git(&path, &["commit", "-qm", "seed"])?;
    let sha = git(&path, &["rev-parse", "HEAD"])?;
    Ok((temp, path, sha))
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn branches_and_reads_are_bound_to_commit_not_working_directory() -> TestResult {
    let (_temp, path, sha) = project()?;
    git(
        &path,
        &["symbolic-ref", "refs/heads/alias", "refs/heads/main"],
    )?;
    git(&path, &["branch", "feature/local", &sha])?;
    fs::write(path.join("index.mjs"), b"uncommitted draft\n")?;
    let repo = Repository::inspect(&path)?;
    assert_eq!(
        repo.branches()?
            .into_iter()
            .map(|b| (b.name, b.sha, b.node))
            .collect::<Vec<_>>(),
        [
            ("feature/local".into(), sha.clone(), true),
            ("main".into(), sha.clone(), true)
        ]
    );
    assert_eq!(repo.head("main")?, sha);
    assert!(matches!(repo.head("alias"), Err(GitError::Unverified)));
    assert_eq!(
        repo.read_blob(&sha, "nested/space here.txt")?,
        b"Hello, world\n"
    );
    assert_eq!(
        repo.read_blob(&sha, "index.mjs")?,
        b"export const value = 1;\n"
    );
    assert_eq!(fs::read(path.join("index.mjs"))?, b"uncommitted draft\n");
    assert!(matches!(
        repo.read_blob(&sha, "../index.mjs"),
        Err(GitError::InvalidInput)
    ));
    assert!(matches!(
        repo.read_blob(&sha, "nested"),
        Err(GitError::Missing)
    ));
    assert!(matches!(
        repo.read_blob("HEAD", "index.mjs"),
        Err(GitError::InvalidInput)
    ));
    Ok(())
}

#[test]
fn branch_moves_and_project_replacement_do_not_reuse_the_old_identity() -> TestResult {
    let (_temp, path, sha) = project()?;
    let repo = Repository::inspect(&path)?;
    fs::write(path.join("index.mjs"), b"export const value = 2;\n")?;
    git(&path, &["add", "--", "index.mjs"])?;
    git(&path, &["commit", "-qm", "advance"])?;
    let advanced = repo.head("main")?;
    assert_ne!(advanced, sha);
    assert_eq!(repo.parents(&advanced)?, [sha.as_str()]);
    let moved = path.with_file_name("previous");
    fs::rename(&path, moved)?;
    fs::create_dir(&path)?;
    assert!(repo.revalidate().is_err());
    Ok(())
}

#[test]
fn disclosed_local_remotes_and_object_alternates_are_refused() -> TestResult {
    let (_temp, path, _) = project()?;
    git(
        &path,
        &["remote", "add", "synthetic", "example.invalid:repo"],
    )?;
    let repo = Repository::inspect(&path)?;
    assert!(matches!(repo.require_local(), Err(GitError::Unverified)));
    fs::write(path.join(".git/objects/info/alternates"), b"/nonexistent\n")?;
    assert!(matches!(repo.revalidate(), Err(GitError::Unverified)));
    Ok(())
}

#[cfg(unix)]
#[test]
fn refuses_directory_links_and_non_regular_git_entries() -> TestResult {
    use std::os::unix::fs::symlink;

    let (_temp, path, _) = project()?;
    let alias = path.with_file_name("alias");
    symlink(&path, &alias)?;
    assert!(matches!(
        Repository::inspect(&alias),
        Err(GitError::Unverified)
    ));
    symlink("index.mjs", path.join("link"))?;
    git(&path, &["add", "--", "link"])?;
    git(&path, &["commit", "-qm", "synthetic symlink"])?;
    let repo = Repository::inspect(&path)?;
    let sha = repo.head("main")?;
    assert!(matches!(
        repo.read_blob(&sha, "link"),
        Err(GitError::Missing)
    ));
    Ok(())
}

#[test]
fn records_exact_candidate_without_moving_worktree_head_or_index() -> TestResult {
    let temp = tempdir()?;
    let root = temp.path().canonicalize()?.join("repo");
    let isolated = IsolatedRepository::create(&root)?;
    let base = isolated.seed(
        &[("text.txt", b"seed\n"), ("test.txt", b"example\n")],
        "seed",
    )?;
    let id = Uuid::new_v4();
    let worktree = isolated.checkout(id, &base)?;
    let real_index = git(worktree.path(), &["ls-files", "-s"])?;
    let before = digest(b"seed\n");
    let evidence = isolated.record(
        &worktree,
        "offline task",
        &[Edit {
            path: "text.txt",
            before: &before,
            text: "changed\n",
        }],
    )?;
    assert_eq!(
        isolated.repository().parents(&evidence.sha)?,
        [base.as_str()]
    );
    assert_eq!(
        isolated.repository().changed_paths(&base, &evidence.sha)?,
        ["text.txt"]
    );
    assert_eq!(git(worktree.path(), &["rev-parse", "HEAD"])?, base);
    assert_eq!(git(worktree.path(), &["ls-files", "-s"])?, real_index);
    assert_eq!(fs::read(root.join("text.txt"))?, b"seed\n");
    assert_eq!(fs::read(worktree.path().join("text.txt"))?, b"changed\n");
    let reopened = IsolatedRepository::open(&root)?;
    reopened.verify_evidence(&evidence)?;
    reopened.verify_worktree(id, &base, &evidence.sha)?;
    Ok(())
}

#[test]
fn refuses_unapproved_files_and_draft_drift() -> TestResult {
    let temp = tempdir()?;
    let root = temp.path().canonicalize()?.join("repo");
    let isolated = IsolatedRepository::create(&root)?;
    let base = isolated.seed(
        &[("text.txt", b"seed\n"), ("test.txt", b"example\n")],
        "seed",
    )?;
    let id = Uuid::new_v4();
    let worktree = isolated.checkout(id, &base)?;
    fs::write(worktree.path().join("test.txt"), b"unexpected\n")?;
    fs::write(worktree.path().join("text.txt"), b"changed\n")?;
    assert!(matches!(
        isolated.record_existing(&worktree, "outside scope", &["text.txt"]),
        Err(GitError::Unverified)
    ));
    assert!(matches!(
        isolated
            .repository()
            .exact_ref(&format!("refs/forgecrade/attempts/{id}")),
        Err(GitError::Missing)
    ));
    assert_eq!(fs::read(worktree.path().join("test.txt"))?, b"unexpected\n");
    assert_eq!(fs::read(root.join("test.txt"))?, b"example\n");
    Ok(())
}

#[cfg(unix)]
#[test]
fn publication_is_exact_and_expiry_is_checked_under_ref_lock() -> TestResult {
    use forgecrade_git::{Attribution, CheckoutSnapshot, Delivery};
    use std::cell::Cell;

    let temp = tempdir()?;
    let root = temp.path().canonicalize()?.join("repo");
    let isolated = IsolatedRepository::create(&root)?;
    let base = isolated.seed(&[("text.txt", b"seed\n")], "seed")?;
    let tree = isolated.checkout(Uuid::new_v4(), &base)?;
    fs::write(tree.path().join("text.txt"), b"candidate\n")?;
    let evidence = isolated.record_existing(&tree, "candidate", &["text.txt"])?;
    let snapshot = CheckoutSnapshot::capture(&tree.snapshot_paths()?)?;
    let delivery = Delivery::new(
        "main",
        &base,
        &evidence.sha,
        Attribution::Invoice {
            gate: Uuid::new_v4(),
        },
        100,
        snapshot,
    )?;

    let calls = Cell::new(0);
    let expired = isolated.publish(&delivery, || {
        let before = calls.get();
        calls.set(before + 1);
        if before == 0 { 99 } else { 100 }
    });
    assert!(matches!(expired, Err(GitError::StaleApproval)));
    assert!(matches!(
        isolated.repository().exact_ref(&delivery.reference()),
        Err(GitError::Missing)
    ));
    isolated.publish(&delivery, || 99)?;
    assert!(isolated.publish(&delivery, || 99).is_err());
    let reopened = IsolatedRepository::open(&root)?;
    reopened.repository().confirm_delivery(&delivery)?;
    assert_eq!(reopened.repository().head("main")?, base);
    assert_eq!(fs::read(root.join("text.txt"))?, b"seed\n");
    assert_eq!(
        git(
            &root,
            &["reflog", "show", "--format=%H", &delivery.reference()]
        )?,
        evidence.sha
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn text_publishes_to_exclusive_ref_preserving_the_original_checkout_and_index() -> TestResult {
    use forgecrade_git::{Attribution, CheckoutSnapshot, Delivery};

    let temp = tempdir()?;
    let root = temp.path().canonicalize()?;
    let source_path = root.join("source");
    fs::create_dir(&source_path)?;
    git(
        &source_path,
        &[
            "init",
            "--template=",
            "-q",
            "--object-format=sha1",
            "-b",
            "main",
        ],
    )?;
    fs::write(source_path.join("index.mjs"), b"original\n")?;
    fs::write(source_path.join("index.test.mjs"), b"test\n")?;
    git(&source_path, &["add", "--", "index.mjs", "index.test.mjs"])?;
    git(&source_path, &["commit", "-qm", "seed"])?;
    let source = Repository::inspect(&source_path)?;
    let base = source.head("main")?;
    fs::write(source_path.join("index.mjs"), b"private draft\n")?;
    let original_index = fs::read(source_path.join(".git/index"))?;

    let isolated = IsolatedRepository::create(&root.join("repo"))?;
    let names = ["index.mjs", "index.test.mjs"];
    isolated.reproduce_flat(&source, &base, &names)?;
    let tree = isolated.checkout(Uuid::new_v4(), &base)?;
    fs::write(tree.path().join("index.mjs"), b"candidate\n")?;
    let evidence = isolated.record_existing(&tree, "candidate", &["index.mjs"])?;
    let snapshot = CheckoutSnapshot::capture(&tree.snapshot_paths()?)?;
    let (run, gate) = (Uuid::new_v4(), Uuid::new_v4());
    let delivery = Delivery::new(
        "main",
        &base,
        &evidence.sha,
        Attribution::Text { run, gate },
        100,
        snapshot,
    )?;
    isolated.publish_flat(&source, &delivery, &names, || 42)?;
    source.confirm_text(run, gate, &evidence.sha, &names)?;
    assert_eq!(source.head("main")?, base);
    assert_eq!(fs::read(source_path.join("index.mjs"))?, b"private draft\n");
    assert_eq!(fs::read(source_path.join(".git/index"))?, original_index);
    assert_eq!(
        source.read_blob(&evidence.sha, "index.mjs")?,
        b"candidate\n"
    );
    Ok(())
}

#[test]
#[cfg(target_os = "linux")]
fn config_is_checked_again_after_changes_in_the_existing_repository() -> TestResult {
    let (_temp, path, sha) = project()?;
    let repo = Repository::inspect(&path)?;
    let config = path.join(".git/config");
    let original = fs::read(&config)?;
    assert_eq!(repo.head("main")?, sha);

    // A benign non-default config is still accepted by Git's parser.
    let mut benign = original.clone();
    benign.extend_from_slice(b"\n[user]\n\tname = Synthetic\n");
    fs::write(&config, benign)?;
    assert_eq!(repo.head("main")?, sha);

    // Replacing the default config with a different value of exactly the
    // same length must still revalidate protected keys.
    fs::write(&config, &original)?;
    assert_eq!(repo.head("main")?, sha);
    let mut same_size = b"[CoRe]\n\tWoRkTrEe = .\n#".to_vec();
    same_size.resize(original.len() - 1, b' ');
    same_size.push(b'\n');
    fs::write(&config, same_size)?;
    assert!(matches!(repo.head("main"), Err(GitError::Unverified)));

    let mut includes = original.clone();
    includes.extend_from_slice(b"[include]\n\tpath = missing-fixture-config\n");
    fs::write(&config, includes)?;
    assert!(matches!(repo.head("main"), Err(GitError::Unverified)));
    fs::write(&config, original)?;
    assert_eq!(repo.head("main")?, sha);
    Ok(())
}

#[test]
#[cfg(unix)]
fn interruption_before_edit_installation_leaves_checkout_recoverable() -> TestResult {
    let dir = tempdir()?;
    let root = dir.path().canonicalize()?;
    let repo = IsolatedRepository::create(&root.join("repo"))?;
    let base = repo.seed(&[("text.txt", b"seed\n")], "seed")?;
    let id = Uuid::new_v4();
    let tree = repo.checkout(id, &base)?;
    let before = digest(b"seed\n");
    let edits = [Edit {
        path: "text.txt",
        before: &before,
        text: "changed\n",
    }];
    let residue = root.join("interrupted");
    let result = repo.record_guarded(&tree, "offline task", &edits, &|| {
        let staged = fs::read_dir(&root)?
            .flatten()
            .find(|f| f.file_name().to_string_lossy().starts_with(".edit-"))
            .unwrap();
        fs::rename(staged.path(), &residue)?;
        Err::<(), _>(GitError::Unverified)
    });
    assert!(matches!(result, Err(GitError::Unverified)));
    assert_eq!(fs::read(residue)?, b"changed\n");
    assert_eq!(fs::read(tree.path().join("text.txt"))?, b"seed\n");
    let resume = || repo.reconcile_edits(id, &base, "offline task", &edits, &|| Ok(()));
    let sha = resume()?.sha;
    assert_eq!(resume()?.sha, sha);
    assert_eq!(repo.repository().parents(&sha)?, [base]);
    Ok(())
}
