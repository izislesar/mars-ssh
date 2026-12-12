use std::process::Command;

fn run_headless(arg: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_mars-ssh"))
        .arg(arg)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .output()
        .expect("start Mars SSH")
}

#[test]
fn help_is_available_without_a_display() {
    for flag in ["--help", "-h"] {
        let out = run_headless(flag);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        for hint in ["Usage:", "--demo", "--demo-hosts", "--version"] {
            assert!(stdout.contains(hint), "help should list {hint}");
        }
    }
}

#[test]
fn version_is_available_without_a_display() {
    let out = run_headless("--version");
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim_end(),
        concat!("Mars SSH ", env!("CARGO_PKG_VERSION")),
    );
}
