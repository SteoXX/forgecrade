#[cfg(test)]
mod cases {
    use std::process::Command;

    use serde_json::Value;

    #[test]
    fn rejects_extra_options_without_echoing_arguments() {
        let marker = "input-kept-out-of-report";
        let result = Command::new(env!("CARGO_BIN_EXE_forgecrade-t3-check"))
            .args(["--bundle", marker, "--profile", "live"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2));
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["status"], "failed");
        assert_eq!(report["failure"]["stage"], "arguments");
        assert!(!String::from_utf8_lossy(&result.stdout).contains(marker));
        assert!(result.stderr.is_empty());
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn rejects_wrong_bundle_without_echoing_its_path() {
        use std::fs;

        let fixture = tempfile::tempdir().unwrap();
        fs::write(
            fixture.path().join("t3"),
            b"synthetic bundle digest mismatch",
        )
        .unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_forgecrade-t3-check"))
            .arg("--bundle")
            .arg(fixture.path())
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["status"], "failed");
        assert_eq!(report["failure"]["stage"], "bundle");
        assert_eq!(report["failure"]["reason"], "unexpected-runtime-digest");
        assert!(
            !String::from_utf8_lossy(&result.stdout).contains(fixture.path().to_str().unwrap())
        );
        assert!(result.stderr.is_empty());
    }
}
