#![cfg(target_os = "linux")]

use std::process::Command;

use serde_json::Value;

#[test]
#[ignore = "requires Linux Bubblewrap and the isolated Node fixture runtime"]
fn scale_emits_two_independently_qualified_catalog_arms() -> Result<(), Box<dyn std::error::Error>>
{
    let output = Command::new(env!("CARGO_BIN_EXE_forgecrade-pilot"))
        .args(["scale", "--offline"])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = std::str::from_utf8(&output.stdout)?;
    let records = stdout
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let [forge, solo] = records.as_slice() else {
        return Err("expected two Catalog arm records".into());
    };
    assert_eq!(forge["arm"], "forge-peer");
    assert_eq!(solo["arm"], "peer-single");
    assert_eq!(forge["base"], forgecrade_git::CATALOG_BASE);
    assert_eq!(forge["base"], solo["base"]);
    assert_eq!(forge["suiteId"], forgecrade_runtime::catalog_suite_id());
    assert_eq!(forge["suiteId"], solo["suiteId"]);
    assert_ne!(forge["candidate"], solo["candidate"]);
    for arm in [forge, solo] {
        assert_eq!(arm["build"], true);
        assert_eq!(arm["regression"], true);
        assert_eq!(arm["pass"], 12);
        assert_eq!(arm["total"], 12);
    }
    assert_eq!(forge["attempts"], 5);
    assert_eq!(forge["deliveries"], 1);
    assert_eq!(forge["dropped"], 1);
    assert_eq!(forge["uncertain"], true);
    assert!(
        forge["reservationOverlapMs"]
            .as_u64()
            .is_some_and(|ms| ms > 0)
    );
    assert!(solo.get("deliveries").is_none());
    Ok(())
}
