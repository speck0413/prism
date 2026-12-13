//! Launch a real console-subsystem child. Sending its streams through pipes
//! alone still gives it a console on Windows when a GUI starts it.
use prism_core::shell::background_command;
use std::io::Write;
use std::process::Stdio;

#[test]
fn helpers_keep_their_pipes_without_a_console_window() {
    const PROBE: &str = "PRISM_TEST_HELPER_CHILD";
    if std::env::var_os(PROBE).is_some() {
        #[cfg(windows)]
        assert!(unsafe { windows_sys::Win32::System::Console::GetConsoleWindow() }.is_null());
        let mut input = String::new();
        std::io::stdin().read_line(&mut input).unwrap();
        println!("received {input}");
        return;
    }
    let mut child = background_command(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "helpers_keep_their_pipes_without_a_console_window",
            "--nocapture",
        ])
        .env(PROBE, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "hello").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("received hello"),
        "{out:?}"
    );
}
