//! F49 fail-open visibility — a requested runtime monitor that disables itself
//! must leave exactly one operator-facing diagnostic at default verbosity.
//!
//! These tests drive the real CLI binary (library-level fail-open behaviour
//! stays covered by `f49_monitor_tests.rs`). The "no flags" test is
//! unconditional so it also runs in a feature-off build.

use std::{fs, path::Path, process::Command};

const ONTOLOGY: &str = concat!(
    "Ontology(<http://example.org/monitor-visibility>\n",
    "  Declaration(Class(<http://example.org/monitor-visibility#A>))\n",
    "  Declaration(Class(<http://example.org/monitor-visibility#B>))\n",
    "  SubClassOf(\n",
    "    <http://example.org/monitor-visibility#B>\n",
    "    <http://example.org/monitor-visibility#A>)\n",
    ")\n",
);

// `include` is rejected lexically, before any parse or file read. The path in
// the spec is deliberately secret-looking: it must never appear in the line.
const BAD_SPEC: &str = "input x: UInt64\ninclude \"/secret/path/monitor.rtlola\"\n";

#[cfg(feature = "runtime-monitoring")]
use oxidowl::observability::monitor::BUILTIN_SPEC;

fn fixture(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).expect("fixture write");
    path
}

fn disabled_lines(output: &std::process::Output) -> Vec<String> {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter(|line| line.contains("runtime monitoring disabled"))
        .map(str::to_owned)
        .collect()
}

/// Run `-c -f functional <ontology> --monitor-spec <spec>` with optional
/// extra args and env overrides. `RUST_LOG` is cleared unless the caller sets
/// it, so "default verbosity" is genuinely the default.
#[cfg(feature = "runtime-monitoring")]
fn run_spec_body(spec_body: &str, extra: &[&str], envs: &[(&str, &str)]) -> std::process::Output {
    let dir = tempfile::tempdir().expect("temp dir");
    let ontology = fixture(dir.path(), "tiny.ofn", ONTOLOGY);
    let spec = fixture(dir.path(), "spec.rtlola", spec_body);

    let mut command = Command::new(env!("CARGO_BIN_EXE_oxidowl"));
    command
        .env_remove("RUST_LOG")
        .arg("-c")
        .arg("-f")
        .arg("functional")
        .arg(&ontology);
    for arg in extra {
        command.arg(arg);
    }
    for (key, value) in envs {
        command.env(key, value);
    }
    command
        .arg("--monitor-spec")
        .arg(&spec)
        .output()
        .expect("run CLI")
}

#[cfg(feature = "runtime-monitoring")]
fn run_bad_spec(extra: &[&str], envs: &[(&str, &str)]) -> std::process::Output {
    run_spec_body(BAD_SPEC, extra, envs)
}

/// Seven inputs pass the lexical caps and the parse, but the six-slot
/// `ArrayFactory` refuses the seventh on the monitor thread: a real
/// post-start setup failure, after `start` has already returned `Running`.
#[cfg(feature = "runtime-monitoring")]
fn post_start_spec_body() -> String {
    format!("{BUILTIN_SPEC}\ninput extra_input: UInt64\n")
}

#[cfg(feature = "runtime-monitoring")]
#[test]
fn quiet_cli_reports_exactly_one_monitor_disabled_line_and_keeps_the_verdict() {
    let output = run_bad_spec(&[], &[]);

    assert!(
        output.status.success(),
        "fail-open must exit 0: {:?}, stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("monitor-visibility#A") || stdout.contains("owl:Thing"),
        "reasoning output must still be produced: {stdout}"
    );
    assert!(!stdout.contains("Error:"), "no reasoning error: {stdout}");

    let lines = disabled_lines(&output);
    assert_eq!(
        lines.len(),
        1,
        "exactly one stderr diagnostic expected: {lines:?}; stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        lines[0].starts_with("warning: runtime monitoring disabled:"),
        "operator-facing line: {}",
        lines[0]
    );
    assert!(
        lines[0].contains("include"),
        "short reason must be present: {}",
        lines[0]
    );
    assert!(
        !lines[0].contains("/secret/path") && !lines[0].contains("bad.rtlola"),
        "spec text/path must not leak: {}",
        lines[0]
    );
}

#[cfg(feature = "runtime-monitoring")]
#[test]
fn no_runtime_monitoring_flag_suppresses_the_disabled_line() {
    let output = run_bad_spec(&["--no-runtime-monitoring"], &[]);

    assert!(
        output.status.success(),
        "monitoring disabled on request must exit 0: {:?}",
        output.status.code()
    );
    assert!(
        disabled_lines(&output).is_empty(),
        "no diagnostic when monitoring was not requested: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(feature = "runtime-monitoring")]
#[test]
fn rust_log_warn_emits_one_diagnostic_not_two() {
    // Implicit quiet + RUST_LOG=warn: the tracing warning is suppressed by the
    // silent start, so only the single stderr line remains.
    let quiet = run_bad_spec(&[], &[("RUST_LOG", "warn")]);
    assert!(quiet.status.success(), "quiet run must exit 0");
    let quiet_lines = disabled_lines(&quiet);
    assert_eq!(
        quiet_lines.len(),
        1,
        "one line under quiet+RUST_LOG=warn: {quiet_lines:?}"
    );

    // Non-quiet + RUST_LOG=warn: the existing tracing warning is the one line;
    // the CLI must not add a second eprintln. tracing's default writer is
    // stdout, so count the diagnostic across both streams.
    let verbose = run_bad_spec(&["-v"], &[("RUST_LOG", "warn")]);
    assert!(verbose.status.success(), "verbose run must exit 0");
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&verbose.stdout),
        String::from_utf8_lossy(&verbose.stderr)
    );
    let verbose_lines: Vec<&str> = combined
        .lines()
        .filter(|line| line.contains("runtime monitoring disabled"))
        .collect();
    assert_eq!(
        verbose_lines.len(),
        1,
        "one tracing diagnostic expected: {combined}"
    );
    assert!(
        !String::from_utf8_lossy(&verbose.stderr).contains("runtime monitoring disabled:"),
        "non-quiet must use the tracing warning only: {}",
        String::from_utf8_lossy(&verbose.stderr)
    );
}

#[cfg(feature = "runtime-monitoring")]
#[test]
fn quiet_run_reports_exactly_one_late_monitor_failure_and_keeps_the_verdict() {
    let output = run_spec_body(&post_start_spec_body(), &[], &[]);

    assert!(
        output.status.success(),
        "late fail-open must exit 0: {:?}, stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("monitor-visibility#A") || stdout.contains("owl:Thing"),
        "reasoning output must still be produced: {stdout}"
    );
    assert!(!stdout.contains("Error:"), "no reasoning error: {stdout}");

    let stderr = String::from_utf8_lossy(&output.stderr);
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(lines.len(), 1, "exactly one stderr line: {stderr:?}");
    assert!(
        lines[0].starts_with("warning: runtime monitoring disabled: "),
        "operator-facing line: {}",
        lines[0]
    );
    assert!(
        lines[0].contains("monitor setup failed") && lines[0].contains("cannot be served"),
        "late reason must be present: {}",
        lines[0]
    );
    assert!(
        !lines[0].contains("spec.rtlola") && !lines[0].contains('/'),
        "no spec path may leak: {}",
        lines[0]
    );
}

#[cfg(feature = "runtime-monitoring")]
#[test]
fn no_runtime_monitoring_suppresses_the_late_failure_line() {
    let output = run_spec_body(&post_start_spec_body(), &["--no-runtime-monitoring"], &[]);

    assert!(
        output.status.success(),
        "no monitor thread means no failure: {:?}",
        output.status.code()
    );
    assert!(
        disabled_lines(&output).is_empty(),
        "no diagnostic when monitoring was not requested: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(feature = "runtime-monitoring")]
#[test]
fn verbose_late_failure_is_one_tracing_diagnostic_without_a_stderr_duplicate() {
    let verbose = run_spec_body(&post_start_spec_body(), &["-v"], &[("RUST_LOG", "warn")]);

    assert!(verbose.status.success(), "verbose run must exit 0");
    let stderr = String::from_utf8_lossy(&verbose.stderr);
    let combined = format!("{}\n{}", String::from_utf8_lossy(&verbose.stdout), stderr);
    let diagnostics: Vec<&str> = combined
        .lines()
        .filter(|line| line.contains("runtime monitoring disabled"))
        .collect();
    assert_eq!(
        diagnostics.len(),
        1,
        "one tracing diagnostic expected: {combined}"
    );
    assert!(
        !stderr.contains("runtime monitoring disabled:"),
        "non-quiet must not duplicate the warning on stderr: {stderr}"
    );
}

/// Unconditional: with no monitor flags, neither a feature-on nor a
/// feature-off binary may claim that monitoring was disabled.
#[test]
fn no_monitor_flags_never_reports_a_disabled_line() {
    let dir = tempfile::tempdir().expect("temp dir");
    let ontology = fixture(dir.path(), "tiny.ofn", ONTOLOGY);

    let output = Command::new(env!("CARGO_BIN_EXE_oxidowl"))
        .env_remove("RUST_LOG")
        .arg("-c")
        .arg("-f")
        .arg("functional")
        .arg(&ontology)
        .output()
        .expect("run CLI");

    assert!(
        output.status.success(),
        "plain classification must exit 0: {:?}, stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        disabled_lines(&output).is_empty(),
        "no flags means no monitor diagnostic: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
