#![cfg(target_os = "linux")]

#[cfg(test)]
mod cases {
    use std::{
        fs,
        path::{Path, PathBuf},
        process::Command,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    use forgecrade_t3::{
        DispatchLease, DispatchVersion, Observation, OfflineT3Session, ProviderAdapter,
        ProviderError, T3Adapter, TurnIntent, WorktreeProof,
    };
    use tokio_util::sync::CancellationToken;

    fn git(path: &Path, args: &[&str]) -> Result<String, ProviderError> {
        let output = Command::new("/usr/bin/git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", "/tmp")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .arg("-C")
            .arg(path)
            .args(args)
            .output()
            .map_err(|_| ProviderError::Transport)?;
        if !output.status.success() {
            return Err(ProviderError::Transport);
        }
        Ok(String::from_utf8(output.stdout)
            .map_err(|_| ProviderError::Protocol)?
            .trim()
            .to_owned())
    }

    fn verify(proof: &WorktreeProof<'_>) -> Result<(), ProviderError> {
        if git(proof.path, &["rev-parse", "--verify", "HEAD"])? != proof.sha
            || git(proof.path, &["symbolic-ref", "--short", "HEAD"])? != proof.branch
        {
            return Err(ProviderError::Conflict);
        }
        Ok(())
    }

    async fn adapter(
        state: &Path,
        bundle: &Path,
        cancel: &CancellationToken,
    ) -> T3Adapter<OfflineT3Session> {
        let sidecar = Path::new(env!("CARGO_BIN_EXE_forgecrade-t3-sidecar"))
            .canonicalize()
            .unwrap();
        let session = OfflineT3Session::launch(state, bundle, &sidecar, cancel)
            .await
            .unwrap();
        let worktrees = session.worktrees().to_owned();
        T3Adapter::new(session, state, worktrees, verify).unwrap()
    }

    fn expires_at() -> u64 {
        u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap()
            + 120_000
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires an externally supplied, verified Linux T3 0.1.16 bundle and Bubblewrap namespaces"]
    async fn public_t3_recovers_the_same_turn_after_restart() {
        let bundle = PathBuf::from(
            std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").expect("path to verified T3 bundle"),
        )
        .canonicalize()
        .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "--template=", "-q", "-b", "main"]).unwrap();
        git(
            &repo,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "seed",
                "--allow-empty",
            ],
        )
        .unwrap();
        let sha = git(&repo, &["rev-parse", "--verify", "HEAD"]).unwrap();
        let intent = TurnIntent::new(
            "0f18a959-3e66-4a46-9227-c532c58cbdcc-net-1",
            &sha,
            DispatchVersion::Scoped,
        )
        .unwrap();
        let cancel = CancellationToken::new();
        let first = adapter(&root, &bundle, &cancel).await;
        first.check_capabilities(&cancel).await.unwrap();
        let mut lease = || DispatchLease::new(1, expires_at());
        let mut observed = first
            .start(&intent, "Synthetic invoice net amount", &mut lease, &cancel)
            .await
            .unwrap();
        for _ in 0..50 {
            if matches!(observed, Observation::Completed(_)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            observed = first.observe(&intent, &cancel).await.unwrap();
        }
        let Observation::Completed(receipt) = observed else {
            panic!("no terminal evidence: {observed:?}");
        };
        assert_eq!(receipt.output(), "100");
        assert_eq!(receipt.turn().input_sha(), sha);
        first.into_transport().shutdown().await.unwrap();

        let receipt_file = root
            .join("t3-receipts")
            .join(format!("{}.receipt", intent.key()));
        fs::remove_file(receipt_file).unwrap();
        let second = adapter(&root, &bundle, &cancel).await;
        let observed = second.observe(&intent, &cancel).await.unwrap();
        assert_eq!(observed, Observation::Completed(receipt));
        assert_eq!(
            git(&repo, &["symbolic-ref", "--short", "HEAD"]).unwrap(),
            "main"
        );
        assert_eq!(git(&repo, &["status", "--porcelain"]).unwrap(), "");
        second.into_transport().shutdown().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires an externally supplied, verified Linux T3 0.1.16 bundle and Bubblewrap namespaces"]
    async fn public_t3_waits_for_terminal_cancellation_of_original_turn() {
        let bundle = PathBuf::from(
            std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").expect("path to verified T3 bundle"),
        )
        .canonicalize()
        .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "--template=", "-q", "-b", "main"]).unwrap();
        git(
            &repo,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "seed",
                "--allow-empty",
            ],
        )
        .unwrap();
        let sha = git(&repo, &["rev-parse", "--verify", "HEAD"]).unwrap();
        let intent = TurnIntent::new(
            "0f18a959-3e66-4a46-9227-c532c58cbdcc-net-1",
            &sha,
            DispatchVersion::Scoped,
        )
        .unwrap();
        let cancel = CancellationToken::new();
        let adapter = adapter(&root, &bundle, &cancel).await;
        let mut lease = || DispatchLease::new(1, expires_at());
        let mut observed = adapter
            .start(&intent, "fixture:await-cancel", &mut lease, &cancel)
            .await
            .unwrap();
        for _ in 0..50 {
            if observed == Observation::Pending {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            observed = adapter.observe(&intent, &cancel).await.unwrap();
        }
        assert_eq!(observed, Observation::Pending);
        let mut observed = adapter.interrupt(&intent, &cancel).await.unwrap();
        for _ in 0..50 {
            if observed == Observation::Stopped {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            observed = adapter.observe(&intent, &cancel).await.unwrap();
        }
        assert_eq!(observed, Observation::Stopped);
        assert_eq!(
            adapter
                .start(&intent, "fixture:await-cancel", &mut lease, &cancel)
                .await
                .unwrap(),
            Observation::Stopped
        );
        assert_eq!(
            git(&repo, &["symbolic-ref", "--short", "HEAD"]).unwrap(),
            "main"
        );
        adapter.into_transport().shutdown().await.unwrap();
    }
}
