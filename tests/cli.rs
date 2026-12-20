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
