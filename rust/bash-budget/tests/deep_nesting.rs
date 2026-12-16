use std::io::Write;
use std::process::{Command, Stdio};

/// Needs the 8 MB main-thread stack from `.cargo/config.toml`; Windows gives 1 MB by default.
#[test]
fn deepest_nesting_python_parses_does_not_overflow_the_stack() {
    let home = std::env::temp_dir().join(format!("bash-budget-deep-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let payload = format!("{}{}", "[".repeat(9998), "]".repeat(9998));
    let mut child = Command::new(env!("CARGO_BIN_EXE_bash-budget"))
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let _ = std::fs::remove_dir_all(&home);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(!stderr.contains("overflowed"), "{stderr}");
}
