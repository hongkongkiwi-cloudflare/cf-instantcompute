use std::process::Command;
fn ic() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_ic"));
    c.env_remove("IC_ACCOUNT")
        .env_remove("IC_COORDINATOR")
        .env("IC_CONFIG", "examples/pool.json")
        .env_remove("IB_PRIMARY");
    c
}
#[test]
fn no_credentials_selects_fallback() {
    let out = ic().args(["route", "--runner"]).output().unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, b"ubuntu-latest\n");
}
#[test]
fn missing_key_blocks_work() {
    let out = ic().args(["run", "--", "true"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no eligible"));
}
#[test]
fn output_injection_fails() {
    assert!(
        !ic()
            .args(["route", "--runner", "--fallback", "x\ny=z"])
            .output()
            .unwrap()
            .status
            .success()
    );
}
#[cfg(unix)]
#[test]
fn create_affinity_and_exit_status() {
    use std::{
        fs,
        io::{Read, Write},
        net::TcpListener,
        os::unix::fs::PermissionsExt,
    };
    let dir = std::env::temp_dir().join(format!("ic-test-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let exe = dir.join("instabox");
    fs::write(
        &exe,
        r#"#!/bin/sh
test "$INSTABOX_API_KEY" = selected || exit 55
test -z "$FIRST$SECOND$IC_TOKEN" || exit 56
case "$1" in
 create) echo '{"id":"m"}';;
 exec) exit 42;;
 rm) exit 0;;
 *) exit 99;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dir.join("pool.json"),r#"{"pooling_approved":true,"accounts":[{"name":"one","key_env":"FIRST"},{"name":"two","key_env":"SECOND"}]}"#).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut buf = [0; 4096];
        let n = s.read(&mut buf).unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).starts_with("POST /reserve"));
        let body = r#"{"account":"two","runner":null}"#;
        write!(
            s,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
    });
    let run = |args: &[&str]| {
        ic().env("PATH", &dir)
            .env("IC_CONFIG", dir.join("pool.json"))
            .env("IC_COORDINATOR", &url)
            .env("IC_TOKEN", "test")
            .env("FIRST", "unused")
            .env("SECOND", "selected")
            .args(args)
            .output()
            .unwrap()
            .status
            .code()
    };
    assert_eq!(run(&["create", "--name", "box"]), Some(0));
    server.join().unwrap();
    assert_eq!(run(&["exec", "box", "--", "test"]), Some(42));
    assert_eq!(run(&["rm", "box", "--yes"]), Some(0));
    assert_ne!(run(&["exec", "box", "--", "test"]), Some(42));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn invoice_matches_exact_interval_and_detects_missing_prices() {
    use serde_json::json;
    use std::fs;
    let root = std::env::temp_dir().join(format!("ic-invoice-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let config = root.join("ci.json");
    let invoice = root.join("bill.json");
    let log = root.join("ci.a-build-0.runner-state.jsonl");
    fs::write(&config,json!({"agent":"test","accounts":[{"name":"a","provider":"docker","daily_limit":4,"pools":[{"name":"build","label":"instantcompute-shared-linux-x64","shared":{"slots":1,"image":format!("sha256:{}","a".repeat(64))}}]}]}).to_string()).unwrap();
    let charge = json!({"account":"a","provider":"docker","actual_cents":7});
    fs::write(
        &invoice,
        json!({"from":10,"until":20,"accounts":[charge]}).to_string(),
    )
    .unwrap();
    let check = || {
        ic().arg("reconcile")
            .arg(&invoice)
            .arg("--file")
            .arg(&config)
            .arg("--strict")
            .output()
            .unwrap()
    };
    assert!(!check().status.success());
    let event = |at, price| {
        json!({"host":"a-build-0","provider":"docker","account":"a","event":"reserved","at":at,"price_cents":price}).to_string()
    };
    fs::write(
        &log,
        format!(
            "{}\n{}\n{}",
            event(9, Some(100)),
            event(10, Some(7)),
            event(20, Some(200))
        ),
    )
    .unwrap();
    let out = check();
    assert!(out.status.success(), "{:?}", out);
    fs::write(&log, event(18, Some(9))).unwrap();
    let out = check();
    assert!(!out.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["delta_cents"],
        -2
    );
    fs::write(&log, event(15, None)).unwrap();
    assert!(!check().status.success());
    fs::write(
        &invoice,
        json!({"from":10,"until":20,"accounts":[charge,charge]}).to_string(),
    )
    .unwrap();
    assert!(check().stdout.is_empty());
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn ci_refuses_invalid_native_credentials_before_launch() {
    let out = ic().args(["ci", "gitlab", "--wait", "0"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let out = ic()
        .args(["ci", "azure", "--organization", "example"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn vm_enrollment_requires_matching_cost_acceptance() {
    for (platform, flag) in [
        ("macos-arm64", "--accept-24h-minimum"),
        ("windows-x64", "--accept-windows-license"),
    ] {
        let dir = std::env::temp_dir().join(format!("ic-{}-{platform}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let f = dir.join("runner.local.json");
        assert!(ic().arg("init").arg(&f).status().unwrap().success());
        let add = || {
            let mut c = ic();
            c.args([
                "provider",
                "add",
                "instabox",
                "--key-env",
                "TEST_KEY",
                "--platform",
                platform,
                "--file",
            ])
            .arg(&f);
            c
        };
        assert!(!add().output().unwrap().status.success());
        assert!(add().arg(flag).status().unwrap().success());
        let result = ic().args(["status", "--runner"]).arg(&f).output().unwrap();
        assert!(result.status.success());
        let row: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(row["label"], format!("instantcompute-{platform}"));
        assert!(row["starts_remaining"].is_null());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn local_only_rejects_remote_enrollment_and_manual_edits() {
    use std::fs;
    let root = std::env::temp_dir().join(format!("ic-local-only-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let file = root.join("ci.json");
    assert!(
        ic().args(["init", "--local-only"])
            .arg(&file)
            .status()
            .unwrap()
            .success()
    );
    let original = fs::read(&file).unwrap();
    let out = ic()
        .args([
            "provider",
            "add",
            "instabox",
            "--key-env",
            "IB_TEST",
            "--file",
        ])
        .arg(&file)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("local-only"));
    assert_eq!(fs::read(&file).unwrap(), original);
    let mut v: serde_json::Value = serde_json::from_slice(&original).unwrap();
    v["accounts"] = serde_json::json!([{"name":"remote","provider":"instabox","key_env":"IB_TEST","daily_limit":1,"pools":[{"name":"build","label":"instantcompute-linux-x64"}]}]);
    fs::write(&file, v.to_string()).unwrap();
    let out = ic()
        .arg("runner")
        .arg(&file)
        .arg("--check")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("local-only"));
    v["accounts"] = serde_json::json!([{"name":"host","provider":"docker","daily_limit":1,"pools":[{"name":"build","label":"instantcompute-shared-linux-x64","shared":{"slots":2,"image":format!("sha256:{}","a".repeat(64))}}]}]);
    fs::write(&file, v.to_string()).unwrap();
    fs::write(root.join("ci.host-build-0.runner-state.slot-0.json"), "{}").unwrap();
    let out = ic().arg("report").arg(&file).output().unwrap();
    assert!(out.status.success());
    let row: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(row["slots"], 2);
    assert_eq!(row["local_only"], true);
    assert_eq!(row["ci_markers"], 1);
    assert_eq!(row["slots_free"], 1);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn optional_windows_are_merged_and_can_be_cleared() {
    use std::fs;
    let root = std::env::temp_dir().join(format!("ic-windows-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let f = root.join("pool.json");
    assert!(ic().arg("init").arg(&f).status().unwrap().success());
    assert!(
        ic().args([
            "provider",
            "add",
            "instabox",
            "--key-env",
            "IB_TEST",
            "--per-minute",
            "2",
            "--window",
            "900=6",
            "--file"
        ])
        .arg(&f)
        .status()
        .unwrap()
        .success()
    );
    let update = |args: &[&str]| {
        ic().args(["provider", "limits", "instabox", "--file"])
            .arg(&f)
            .args(args)
            .output()
            .unwrap()
            .status
            .success()
    };
    let report = || {
        let out = ic().arg("report").arg(&f).output().unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    assert!(report()["daily_limit"].is_null());
    assert!(update(&["--per-hour", "9", "--per-day", "0"]));
    let row = report();
    assert_eq!(row["starts_remaining"], 0);
    assert_eq!(row["start_windows"].as_array().unwrap().len(), 3);
    assert!(!update(&["--window", "0=9"]));
    assert_eq!(report(), row);
    assert!(update(&["--clear"]));
    assert!(report()["starts_remaining"].is_null());
    assert_eq!(report()["start_windows"], serde_json::json!([]));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn firecracker_pool_requires_explicit_engine_and_rejects_substitution() {
    let path = std::env::temp_dir().join(format!("ic-fc-{}.json", std::process::id()));
    let mut config = serde_json::json!({"agent":"test","local_only":true,"accounts":[{"provider":"firecracker","name":"vm","pools":[{"name":"build","label":"instantcompute-shared-pool-firecracker-x64","shared":{"slots":1,"image":format!("sha256:{}","a".repeat(64))}}]}]});
    let check = |v: &serde_json::Value| {
        std::fs::write(&path, v.to_string()).unwrap();
        ic().arg("runner")
            .arg(&path)
            .arg("--check")
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(check(&config));
    for engine in ["apple", "docker", "podman"] {
        config["accounts"][0]["provider"] = engine.into();
        assert!(!check(&config));
    }
    config["accounts"][0]["provider"] = "firecracker".into();
    config["accounts"][0]["pools"][0]["weight"] = 0.into();
    assert!(!check(&config));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn operator_tools_do_not_require_network() {
    let schema = ic().arg("schema").output().unwrap();
    assert!(schema.status.success());
    let data: serde_json::Value = serde_json::from_slice(&schema.stdout).unwrap();
    assert_eq!(data["additionalProperties"], false);
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let output = ic().args(["completions", shell]).output().unwrap();
        assert!(output.status.success() && !output.stdout.is_empty());
    }
}
