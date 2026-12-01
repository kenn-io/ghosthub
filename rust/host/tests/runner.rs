use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use host::{CancellationToken, CommandRunner, StdCommandRunner};

#[test]
fn cancellation_terminates_a_stalled_child() {
    let cancellation = CancellationToken::new();
    let trigger = cancellation.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        trigger.cancel();
    });
    let started = Instant::now();

    let error = StdCommandRunner
        .run(
            std::env::current_exe()
                .expect("current test executable")
                .as_os_str(),
            &helper_args(),
            &cancellation,
            Duration::from_secs(5),
        )
        .expect_err("cancelled child must fail");

    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn deadline_terminates_a_stalled_child() {
    let started = Instant::now();

    let error = StdCommandRunner
        .run(
            std::env::current_exe()
                .expect("current test executable")
                .as_os_str(),
            &helper_args(),
            &CancellationToken::new(),
            Duration::from_millis(50),
        )
        .expect_err("timed-out child must fail");

    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn descendant_inheriting_output_pipe_cannot_stall_collection() {
    let started = Instant::now();

    let output = StdCommandRunner
        .run(
            std::env::current_exe()
                .expect("current test executable")
                .as_os_str(),
            &exact_helper_args("descendant_pipe_holder_helper"),
            &CancellationToken::new(),
            Duration::from_secs(5),
        )
        .expect("contained descendants must release inherited output pipes");

    assert_eq!(output.status, 0);
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("parent complete"),
        "parent output must be drained before the inherited pipe is contained"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn finite_binary_input_reaches_the_child_without_shell_encoding() {
    let payload = b"kwt\0bundle\r\nbytes";
    let output = StdCommandRunner
        .run_with_input(
            std::env::current_exe()
                .expect("current test executable")
                .as_os_str(),
            &exact_helper_args("stdin_echo_helper"),
            payload,
            &CancellationToken::new(),
            Duration::from_secs(5),
        )
        .expect("input command completes");

    assert_eq!(output.status, 0);
    assert!(
        output
            .stdout
            .windows(payload.len())
            .any(|bytes| bytes == payload),
        "the subprocess must receive the binary payload unchanged"
    );
}

#[test]
fn environment_overrides_reach_the_child_process() {
    let expected = "ghosthub-isolated-kwt-home";
    let output = StdCommandRunner
        .run_with_env(
            std::env::current_exe()
                .expect("current test executable")
                .as_os_str(),
            &exact_helper_args("env_echo_helper"),
            &[(OsString::from("KWT_HOME"), OsString::from(expected))],
            &CancellationToken::new(),
            Duration::from_secs(5),
        )
        .expect("environment command completes");

    assert_eq!(output.status, 0);
    assert!(
        String::from_utf8_lossy(&output.stdout).contains(&format!("KWT_HOME={expected}")),
        "the subprocess must receive explicit environment overrides directly"
    );
}

#[cfg(windows)]
#[test]
fn background_command_does_not_show_a_console() {
    let output = StdCommandRunner
        .run(
            std::env::current_exe()
                .expect("current test executable")
                .as_os_str(),
            &exact_helper_args("background_console_helper"),
            &CancellationToken::new(),
            Duration::from_secs(5),
        )
        .expect("background command completes");

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status, 0, "{stdout}");
    let child_console = stdout
        .lines()
        .find_map(|line| line.strip_prefix("console "))
        .expect("child reported its console handle");
    let parent_console = console_window();
    if !parent_console.is_null() {
        // A hidden CI console must also stay separate from the command.
        assert_ne!(
            child_console,
            format!("{parent_console:p}"),
            "background command inherited the parent console"
        );
    }
}

#[cfg(windows)]
#[allow(unsafe_code, reason = "GetConsoleWindow queries the current process")]
fn console_window() -> windows_sys::Win32::Foundation::HWND {
    // SAFETY: This function takes no arguments and returns the current console handle or null.
    unsafe { windows_sys::Win32::System::Console::GetConsoleWindow() }
}

#[cfg(windows)]
#[test]
#[ignore = "subprocess helper selected explicitly by the runner tests"]
#[allow(unsafe_code, reason = "Query the console window")]
fn background_console_helper() {
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;

    let console = console_window();
    // SAFETY: A non-null handle comes from GetConsoleWindow.
    assert!(
        console.is_null() || unsafe { IsWindowVisible(console) } == 0,
        "background command opened a visible console",
    );
    writeln!(io::stdout(), "\nconsole {console:p}").expect("report child console handle");
}

fn helper_args() -> Vec<OsString> {
    exact_helper_args("blocking_runner_helper")
}

fn exact_helper_args(name: &str) -> Vec<OsString> {
    ["--ignored", "--exact", name]
        .into_iter()
        .map(OsString::from)
        .collect()
}

#[test]
#[ignore = "subprocess helper selected explicitly by the runner tests"]
fn blocking_runner_helper() {
    loop {
        thread::sleep(Duration::from_secs(1));
    }
}

#[test]
#[ignore = "subprocess helper selected explicitly by the runner tests"]
#[allow(
    clippy::zombie_processes,
    reason = "the parent must exit without waiting to reproduce an inherited-pipe descendant"
)]
fn descendant_pipe_holder_helper() {
    Command::new(std::env::current_exe().expect("current test executable"))
        .args(exact_helper_args("pipe_holder_helper"))
        .spawn()
        .expect("spawn inherited-pipe descendant");
    io::stdout()
        .write_all(b"parent complete\n")
        .expect("write parent output");
}

#[test]
#[ignore = "subprocess helper selected explicitly by the runner tests"]
fn pipe_holder_helper() {
    thread::sleep(Duration::from_secs(30));
}

#[test]
#[ignore = "subprocess helper selected explicitly by the runner tests"]
fn stdin_echo_helper() {
    let mut input = Vec::new();
    io::stdin().read_to_end(&mut input).expect("read stdin");
    io::stdout().write_all(&input).expect("write stdout");
}

#[test]
#[ignore = "subprocess helper selected explicitly by the runner tests"]
fn env_echo_helper() {
    let value = std::env::var("KWT_HOME").expect("KWT_HOME override");
    writeln!(io::stdout(), "KWT_HOME={value}").expect("write env output");
}
