use std::process::Command;

#[test]
fn default_run_does_not_use_a_token_from_the_environment() {
    let output = Command::new(env!("CARGO_BIN_EXE_api-probe"))
        .env("NOIR_YANDEX_TOKEN", "do-not-print-me")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("--live"));
    assert!(!text.contains("do-not-print-me"));
}

#[test]
fn live_without_a_token_explains_the_missing_input() {
    let output = Command::new(env!("CARGO_BIN_EXE_api-probe"))
        .arg("--live")
        .env_remove("NOIR_YANDEX_TOKEN")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("NOIR_YANDEX_TOKEN"));
}

#[test]
fn unknown_options_are_rejected_without_echoing_arguments() {
    let output = Command::new(env!("CARGO_BIN_EXE_api-probe"))
        .arg("--token=do-not-print-me")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("do-not-print-me"));
}

#[test]
fn a_flag_cannot_be_consumed_as_a_missing_query_value() {
    let output = Command::new(env!("CARGO_BIN_EXE_api-probe"))
        .args(["--query", "--live"])
        .env_remove("NOIR_YANDEX_TOKEN")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--query"));
    assert!(output.stdout.is_empty());
}

#[test]
fn device_auth_requires_explicit_live_mode() {
    let output = Command::new(env!("CARGO_BIN_EXE_api-probe"))
        .arg("--device-auth")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("требует --live"));
}

#[test]
fn device_auth_cannot_silently_replace_a_stdin_token() {
    let output = Command::new(env!("CARGO_BIN_EXE_api-probe"))
        .args(["--live", "--device-auth", "--token-stdin"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("вместе"));
}

#[test]
fn saved_auth_requires_live_and_cannot_replace_an_explicit_source() {
    for args in [
        vec!["--saved-auth"],
        vec!["--live", "--saved-auth", "--device-auth"],
        vec!["--live", "--saved-auth", "--token-stdin"],
        vec!["--logout", "--device-auth"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_api-probe"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("требует --live") || error.contains("вместе"));
    }
}
