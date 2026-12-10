//! F49-T2 — opt-in RTLOla runtime monitor: event sink, built-in/custom specs,
//! fail-open, security caps, saturation and bounded shutdown.
//!
//! Compiles to zero tests unless `runtime-monitoring` is enabled, so the
//! default build and the default test target are byte-for-byte unchanged.

#![cfg(feature = "runtime-monitoring")]

use std::{
    fs,
    io::Write,
    sync::{Arc, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

use oxidowl::{
    Reasoner, ReasonerConfig,
    config::RuntimeMonitoringConfig,
    observability::{
        ErrorKind, OperationLabel, encode, install_global_registry,
        monitor::{
            BUILTIN_RULE_LABELS, BUILTIN_SPEC, BUILTIN_TRIGGER_LABELS, CUSTOM_RULE_LABEL,
            MAX_IF_KEYWORDS, MAX_TOKENS, MAX_WINDOW_BOUND, MonitorEvent, MonitorOutcome,
            MonitorSink, MonitorStart, MonitorStats, Operation, SpecError, detached_sink_for_tests,
            dropped_events, reset_runtime_failure_for_tests, start, take_runtime_failure,
            validate_spec_text,
        },
    },
};
use tempfile::NamedTempFile;

// ── Log capture (tracing) ─────────────────────────────────────────────────────

struct CaptureWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

static LOG: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
static LOG_TEST_LOCK: Mutex<()> = Mutex::new(());
// The dropped-event counter and the metric registry are process-wide; the two
// tests that take exact deltas must not run concurrently.
static DROP_TEST_LOCK: Mutex<()> = Mutex::new(());

fn log_capture() -> Arc<Mutex<Vec<u8>>> {
    LOG.get_or_init(|| {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let writer = Arc::clone(&buffer);
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || CaptureWriter(Arc::clone(&writer)))
            .without_time()
            .with_ansi(false)
            .with_target(false)
            .finish();
        // The monitor thread emits warnings; only a process-wide subscriber
        // reaches it (tracing dispatchers are thread-local for `with_default`).
        let _ = tracing::subscriber::set_global_default(subscriber);
        buffer
    })
    .clone()
}

fn clear_log() {
    log_capture()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clear();
}

fn log_text() -> String {
    let capture = log_capture();
    let guard = capture.lock().unwrap_or_else(|poison| poison.into_inner());
    String::from_utf8_lossy(&guard).into_owned()
}

// ── Helpers ───────────────────────────────────────────────────────────────────

fn config_with_spec(spec: Option<NamedTempFile>) -> ReasonerConfig {
    let mut config = ReasonerConfig::default();
    if let Some(file) = spec {
        config.observability.runtime_monitoring.spec_path = Some(file.path().to_path_buf());
        // Keep the temp file alive for the whole test by leaking the handle.
        // Tests are short-lived and this avoids a lifetime on the config.
        std::mem::forget(file);
    }
    config
}

fn wait_for_stats(sink: &MonitorSink, wanted: u64) -> MonitorStats {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let stats = sink.stats();
        if stats.total_violations >= wanted {
            return stats;
        }
        assert!(
            Instant::now() < deadline,
            "timeout waiting for stats: {stats:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for_label(sink: &MonitorSink, label: &str, wanted: u64) -> MonitorStats {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let stats = sink.stats();
        if stats.violations.get(label).copied().unwrap_or(0) >= wanted {
            return stats;
        }
        assert!(
            Instant::now() < deadline,
            "timeout waiting for {label}: {stats:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn op_end(duration: Duration, ok: bool) -> MonitorEvent {
    MonitorEvent::OpEnd {
        operation: Operation::from(OperationLabel::Classify),
        duration,
        outcome: if ok {
            MonitorOutcome::Ok
        } else {
            MonitorOutcome::Err(ErrorKind::Reasoning)
        },
    }
}

fn spec_with_inputs_and_trigger(trigger: &str, message: &str) -> String {
    format!(
        "input op_duration_ms: UInt64\n\
         input op_kind: UInt64\n\
         input op_ok: UInt64\n\
         input op_error: UInt64\n\
         input memory_bytes: UInt64\n\
         input consistency: UInt64\n\
         output probe := op_duration_ms > 5\n\
         trigger probe \"{message}\"\n\
         {trigger}\n"
    )
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[test]
fn builtin_spec_fires_exactly_one_static_label_violation() {
    let sink = match start(&ReasonerConfig::default().observability) {
        MonitorStart::Running(sink) => sink,
        other => panic!("built-in monitor must start, got {other:?}"),
    };

    // Above the 1000 ms threshold: exactly one violation, static label.
    sink.emit(op_end(Duration::from_millis(1500), true));
    let stats = wait_for_stats(&sink, 1);
    assert_eq!(stats.total_violations, 1);
    assert_eq!(stats.violations.get("slow_operation"), Some(&1));

    // Below threshold, then above again: the second wait proves the below
    // event was actually processed without producing a violation.
    sink.emit(op_end(Duration::from_millis(10), true));
    sink.emit(op_end(Duration::from_millis(1500), true));
    let stats = wait_for_stats(&sink, 2);
    assert_eq!(stats.total_violations, 2);
    assert_eq!(stats.violations.get("slow_operation"), Some(&2));
    assert_eq!(stats.violations.len(), 1);
    sink.shutdown();
}

#[test]
fn custom_spec_uses_custom_label_and_logs_operator_rule_name() {
    let _guard = LOG_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    clear_log();

    let mut file = NamedTempFile::new().expect("temp spec");
    write!(
        file,
        "{}",
        spec_with_inputs_and_trigger("", "CUSTOM_RULE_QA9_FIRED")
    )
    .expect("write spec");
    file.flush().expect("flush spec");

    let config = config_with_spec(Some(file));
    let sink = match start(&config.observability) {
        MonitorStart::Running(sink) => sink,
        other => panic!("custom monitor must start, got {other:?}"),
    };
    sink.emit(op_end(Duration::from_millis(20), true));
    let stats = wait_for_stats(&sink, 1);
    assert_eq!(stats.violations.get(CUSTOM_RULE_LABEL), Some(&1));
    assert!(stats.violations.get("probe").is_none());

    let log = log_text();
    assert!(
        log.contains("CUSTOM_RULE_QA9_FIRED"),
        "operator rule name must appear in the operator-facing log: {log}"
    );
    assert!(
        log.contains("rule=CUSTOM_RULE_QA9_FIRED"),
        "expected the operator rule name in the log: {log}"
    );
    assert!(
        log.contains("label=custom"),
        "expected the static label in the log: {log}"
    );
    sink.shutdown();
}

#[test]
fn malformed_spec_is_fail_open_and_preserves_the_verdict() {
    let _guard = LOG_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    clear_log();

    let mut file = NamedTempFile::new().expect("temp spec");
    write!(file, "input x: UInt64\noutput y := ((( \n").expect("write spec");
    file.flush().expect("flush spec");

    let config = config_with_spec(Some(file));
    match start(&config.observability) {
        MonitorStart::Failed(reason) => assert!(
            reason.contains("monitor spec is invalid"),
            "unexpected reason: {reason}"
        ),
        other => panic!("malformed spec must fail open, got {other:?}"),
    }

    let log = log_text();
    assert_eq!(
        log.matches("runtime monitoring disabled: monitor spec is invalid")
            .count(),
        1,
        "exactly one malformed-spec warning expected: {log}"
    );

    // The reasoner verdict is unchanged with and without the bad spec.
    let baseline = Reasoner::new(ReasonerConfig::default()).expect("baseline reasoner");
    let with_bad_spec = Reasoner::new(config).expect("reasoner with bad monitor spec");
    assert_eq!(
        baseline.is_consistent().ok(),
        with_bad_spec.is_consistent().ok()
    );
    assert_eq!(baseline.is_consistent().ok(), Some(true));
}

#[test]
fn oversized_spec_is_rejected_before_parse() {
    let mut file = NamedTempFile::new().expect("temp spec");
    file.write_all(b"input a: UInt64\n").expect("write header");
    file.write_all(&vec![b' '; 256 * 1024])
        .expect("write padding");
    file.flush().expect("flush spec");

    let config = config_with_spec(Some(file));
    match start(&config.observability) {
        MonitorStart::Failed(reason) => assert!(
            reason.contains("limit is 262144 bytes"),
            "unexpected reason: {reason}"
        ),
        other => panic!("oversized spec must fail open, got {other:?}"),
    }
    let reasoner = Reasoner::new(config).expect("reasoner with oversized monitor spec");
    assert_eq!(reasoner.is_consistent().ok(), Some(true));
}

#[test]
fn deeply_nested_spec_is_rejected_before_parse() {
    let mut nested = String::from("input a: UInt64\noutput b := ");
    nested.push_str(&"(".repeat(40));
    nested.push('a');
    nested.push_str(&")".repeat(40));
    nested.push('\n');

    assert!(matches!(
        validate_spec_text(&nested),
        Err(SpecError::TooDeep { .. })
    ));

    let mut file = NamedTempFile::new().expect("temp spec");
    write!(file, "{nested}").expect("write spec");
    file.flush().expect("flush spec");
    let config = config_with_spec(Some(file));
    match start(&config.observability) {
        MonitorStart::Failed(reason) => assert!(
            reason.contains("nesting depth") && reason.contains("32"),
            "unexpected reason: {reason}"
        ),
        other => panic!("deep spec must fail open, got {other:?}"),
    }
}

#[test]
fn include_cannot_read_a_file_and_import_cannot_reach_the_network() {
    // A file whose contents would surface in a parse error if it were read.
    let mut included = NamedTempFile::new().expect("included file");
    write!(included, "INCLUDE_SENTINEL_NEVER_READ !!!").expect("write include");
    included.flush().expect("flush include");

    let spec = spec_with_inputs_and_trigger(
        &format!("include \"{}\"", included.path().display()),
        "INCLUDE_PROBE_MARKER",
    );
    // The keyword is rejected lexically, before any parser call or file read.
    assert!(matches!(
        validate_spec_text(&spec),
        Err(SpecError::ForbiddenKeyword("include"))
    ));
    for path in ["/etc/passwd", "http://example.invalid/x"] {
        let with_path =
            spec_with_inputs_and_trigger(&format!("include \"{path}\""), "INCLUDE_PROBE_MARKER");
        assert!(matches!(
            validate_spec_text(&with_path),
            Err(SpecError::ForbiddenKeyword("include"))
        ));
    }

    let mut file = NamedTempFile::new().expect("temp spec");
    write!(file, "{spec}").expect("write spec");
    file.flush().expect("flush spec");
    let config = config_with_spec(Some(file));
    match start(&config.observability) {
        MonitorStart::Failed(reason) => assert!(
            !reason.contains("INCLUDE_SENTINEL_NEVER_READ"),
            "included file was read: {reason}"
        ),
        other => panic!("include must be rejected before parsing, got {other:?}"),
    }

    // A URL is not a valid module identifier: it is rejected, never fetched.
    let network_spec = format!("import http://example.invalid/x\n{BUILTIN_SPEC}");
    assert!(
        validate_spec_text(&network_spec).is_err(),
        "a URL import must be rejected before any network access"
    );
}

#[test]
fn channel_saturation_drops_without_blocking_reasoning() {
    let _guard = DROP_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let capacity = 8usize;
    let sink = detached_sink_for_tests(capacity);
    let floods = 20_000usize;
    let before = dropped_events();
    let started = Instant::now();
    for _ in 0..floods {
        sink.emit(op_end(Duration::from_millis(1), true));
    }
    let elapsed = started.elapsed();
    let after = dropped_events();

    assert!(
        elapsed < Duration::from_secs(1),
        "emit blocked for {elapsed:?}"
    );
    assert_eq!(
        after - before,
        (floods - capacity) as u64,
        "every event past the bounded capacity must be counted as dropped"
    );
    sink.shutdown();
}

#[test]
fn shutdown_joins_within_a_bounded_time() {
    let sink = match start(&ReasonerConfig::default().observability) {
        MonitorStart::Running(sink) => sink,
        other => panic!("monitor must start, got {other:?}"),
    };
    assert!(
        !sink.is_finished(),
        "thread should be running before shutdown"
    );
    let started = Instant::now();
    sink.shutdown();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "shutdown took {:?}",
        started.elapsed()
    );
}

#[test]
fn lexical_caps_reject_recursion_and_huge_windows_without_parsing() {
    // 300 and 1500 nested ternaries have no delimiters: only the `if` cap
    // stops them before the parser sees the text.
    for depth in [300usize, 1500] {
        let mut spec = String::from("input a: Bool\noutput b := ");
        for _ in 0..depth {
            spec.push_str("if a then ");
        }
        spec.push('a');
        for _ in 0..depth {
            spec.push_str(" else a");
        }
        spec.push('\n');
        assert!(
            matches!(
                validate_spec_text(&spec),
                Err(SpecError::TooManyIfs { count }) if count > MAX_IF_KEYWORDS
            ),
            "depth {depth} must be rejected by the if cap"
        );
    }

    for bound in ["10000000", "1e9", "1000000000"] {
        let spec = format!(
            "{BUILTIN_SPEC}\noutput z := op_error.aggregate(over_discrete: {bound}, using: sum)\n"
        );
        assert!(
            matches!(
                validate_spec_text(&spec),
                Err(SpecError::WindowTooLarge(_) | SpecError::WindowNotNumeric)
            ),
            "window {bound} must be rejected"
        );
    }
    let ok = format!(
        "{BUILTIN_SPEC}\noutput z := op_error.aggregate(over_discrete: 10000, using: sum)\n"
    );
    assert!(validate_spec_text(&ok).is_ok(), "10000 must be accepted");
    assert_eq!(MAX_WINDOW_BOUND, 10_000.0);

    let tokens = format!(
        "input a: UInt64\noutput b := {}\n",
        "a+".repeat(MAX_TOKENS / 2 + 1)
    );
    assert!(matches!(
        validate_spec_text(&tokens),
        Err(SpecError::TooManyTokens { .. })
    ));
    let nul = format!("{BUILTIN_SPEC}\0");
    assert!(matches!(validate_spec_text(&nul), Err(SpecError::NulByte)));
}

#[test]
fn window_cap_bypass_variants_are_rejected_before_parse() {
    for marker in [
        "over_discrete : 10000000",
        "over_discrete/*x*/: 10000000",
        "over_time : 10001",
    ] {
        let mut file = NamedTempFile::new().expect("temp spec");
        write!(
            file,
            "{BUILTIN_SPEC}\noutput z := op_error.aggregate({marker}, using: sum)\n"
        )
        .expect("write spec");
        file.flush().expect("flush spec");
        let config = config_with_spec(Some(file));
        match start(&config.observability) {
            MonitorStart::Failed(reason) => assert!(
                reason.contains("window bound") && reason.contains("exceeds 10000"),
                "{marker} must be rejected by the window cap: {reason}"
            ),
            other => panic!("{marker} bypass must fail open, got {other:?}"),
        }
    }
    let ok = format!(
        "{BUILTIN_SPEC}\noutput z := op_error.aggregate(over_discrete : 10000, using: sum)\n"
    );
    assert!(
        validate_spec_text(&ok).is_ok(),
        "10000 with spaces must load"
    );
}

#[test]
fn all_five_builtin_rules_fire_on_their_static_labels() {
    // Each case uses a fresh monitor so per-label counts are unambiguous.
    let cases: [(MonitorEvent, &str); 5] = [
        (op_end(Duration::from_millis(1500), true), "slow_operation"),
        (
            MonitorEvent::MemorySample {
                bytes: 2 * 1024 * 1024 * 1024,
            },
            "high_memory",
        ),
        (
            MonitorEvent::ConsistencyResult { consistent: false },
            "inconsistency",
        ),
        (op_end(Duration::from_millis(5), false), "missed_success"),
        (op_end(Duration::from_millis(5), false), "error_burst"),
    ];

    for (event, label) in cases {
        let sink = match start(&ReasonerConfig::default().observability) {
            MonitorStart::Running(sink) => sink,
            other => panic!("monitor must start, got {other:?}"),
        };
        if label == "error_burst" {
            // Three failures in ten events exceed the window threshold.
            for _ in 0..2 {
                sink.emit(op_end(Duration::from_millis(5), false));
            }
        }
        sink.emit(event);
        let stats = wait_for_label(&sink, label, 1);
        assert_eq!(
            stats.violations.get(label),
            Some(&1),
            "rule {label} must increment exactly once: {stats:?}"
        );
        sink.shutdown();
    }
}

#[test]
fn builtin_label_mapping_is_independent_of_trigger_order() {
    let triggers_in_spec: Vec<&str> = BUILTIN_SPEC
        .lines()
        .filter_map(|line| line.strip_prefix("trigger "))
        .map(|line| {
            line.split_once('"')
                .map_or("", |(_, rest)| rest.trim_end_matches('"'))
        })
        .collect();
    assert_eq!(triggers_in_spec.len(), 5);

    // Permute the positions and look up strictly by message: a positional
    // implementation cannot satisfy these assertions, because the label that
    // belongs to the permuted position differs from this message's label.
    let count = BUILTIN_TRIGGER_LABELS.len();
    for (original_index, (message, label)) in BUILTIN_TRIGGER_LABELS.iter().enumerate() {
        let permuted_index = count - 1 - original_index;
        assert_eq!(
            oxidowl::observability::monitor::label_for_trigger(true, message),
            *label,
            "message lookup must ignore trigger position {original_index}/{permuted_index}"
        );
        if permuted_index != original_index {
            assert_ne!(
                *label, BUILTIN_RULE_LABELS[permuted_index],
                "a positional map would return the permuted label"
            );
        }
    }
    for message in triggers_in_spec {
        assert!(
            BUILTIN_TRIGGER_LABELS
                .iter()
                .any(|(text, _)| *text == message),
            "every built-in spec trigger message must be in the frozen name map: {message}"
        );
    }
}

#[test]
fn trigger_message_cannot_forge_a_log_line() {
    let _guard = LOG_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    clear_log();

    let mut file = NamedTempFile::new().expect("temp spec");
    write!(
        file,
        "{}",
        spec_with_inputs_and_trigger("", "SAFE_RULE\nFORGED_WARN\r\u{1b}[31m")
    )
    .expect("write spec");
    file.flush().expect("flush spec");
    let config = config_with_spec(Some(file));
    let sink = match start(&config.observability) {
        MonitorStart::Running(sink) => sink,
        other => panic!("monitor must start, got {other:?}"),
    };
    sink.emit(op_end(Duration::from_millis(20), true));
    let stats = wait_for_stats(&sink, 1);
    assert_eq!(stats.violations.get(CUSTOM_RULE_LABEL), Some(&1));

    let log = log_text();
    let line = log
        .lines()
        .find(|line| line.contains("runtime monitor violation"))
        .expect("violation must be logged");
    assert!(!line.contains('\n') && !line.contains('\r'));
    assert!(!line.contains('\u{1b}'));
    assert!(
        line.contains("SAFE_RULE") && line.contains("FORGED_WARN"),
        "escaped message must stay visible: {line}"
    );
    assert_eq!(
        log.lines()
            .filter(|line| line.contains("FORGED_WARN"))
            .count(),
        1,
        "a trigger message must never forge an extra log line: {log}"
    );
    sink.shutdown();
}

#[test]
fn no_monitoring_flag_overrides_a_monitor_spec_regardless_of_order() {
    let path = std::path::PathBuf::from("/tmp/f49-ignored.rtlola");
    let mut config = RuntimeMonitoringConfig::default();
    config
        .apply_cli_overrides(Some(path.clone()), true)
        .expect("overrides apply");
    assert!(!config.enabled, "disable must win when applied last");
    assert_eq!(config.spec_path, Some(path.clone()));

    // Applying disable first and the spec second still yields disable: the
    // production helper enforces one fixed precedence, not flag order.
    let mut config = RuntimeMonitoringConfig::default();
    config.apply_cli_overrides(None, true).expect("disable");
    config
        .apply_cli_overrides(Some(path.clone()), true)
        .expect("spec plus disable");
    assert!(!config.enabled);
    assert!(
        config
            .apply_cli_overrides(Some(std::path::PathBuf::new()), false)
            .is_err()
    );
}

#[test]
fn dropped_events_are_exported_in_the_metrics_body() {
    let _guard = DROP_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let registry = install_global_registry();
    let before = dropped_events();
    let sink = detached_sink_for_tests(2);
    for _ in 0..16 {
        sink.emit(op_end(Duration::from_millis(1), true));
    }
    assert_eq!(dropped_events() - before, 14);
    sink.shutdown();

    let body = encode(&registry.snapshot());
    assert!(
        body.contains("# TYPE oxidowl_monitor_events_dropped_total counter"),
        "dropped family must be in the exposition: {body}"
    );
    assert!(
        body.lines()
            .any(|line| line.starts_with("oxidowl_monitor_events_dropped_total ")),
        "dropped counter must carry a label-free sample: {body}"
    );
}

#[test]
fn unicode_operator_chains_are_rejected_but_unicode_messages_work() {
    for (operator, repeats) in [("∧", 5_000usize), ("¬", 20_000)] {
        let mut file = NamedTempFile::new().expect("temp spec");
        write!(
            file,
            "input a: UInt64\noutput b := a{}\n",
            operator.repeat(repeats)
        )
        .expect("write spec");
        file.flush().expect("flush spec");
        let config = config_with_spec(Some(file));
        match start(&config.observability) {
            MonitorStart::Failed(reason) => assert!(
                reason.contains("tokens; limit is 2000"),
                "Unicode chain must hit the token cap: {reason}"
            ),
            other => panic!("Unicode chain must be rejected, got {other:?}"),
        }
    }

    let mut file = NamedTempFile::new().expect("temp spec");
    write!(
        file,
        "{BUILTIN_SPEC}\noutput unicode_probe := op_duration_ms > 5\n\
         trigger unicode_probe \"règle ∧ valide ¬\"\n"
    )
    .expect("write spec");
    file.flush().expect("flush spec");
    let config = config_with_spec(Some(file));
    let sink = match start(&config.observability) {
        MonitorStart::Running(sink) => sink,
        other => panic!("Unicode message spec must load, got {other:?}"),
    };
    sink.emit(op_end(Duration::from_millis(20), true));
    let stats = wait_for_stats(&sink, 1);
    assert_eq!(stats.violations.get(CUSTOM_RULE_LABEL), Some(&1));
    sink.shutdown();
}

#[test]
fn ascii_token_accounting_is_unchanged() {
    let builtin_tokens = oxidowl::observability::monitor::token_count_for_tests(BUILTIN_SPEC);
    assert!(
        (100..MAX_TOKENS).contains(&builtin_tokens),
        "built-in spec should use a modest token budget: {builtin_tokens}"
    );
    assert!(validate_spec_text(BUILTIN_SPEC).is_ok());
}

#[test]
fn post_start_setup_failure_is_recorded_once_for_the_quiet_cli() {
    // No log capture here: the global subscriber is shared with parallel
    // tests, and the CLI visibility suite already pins the tracing warning.
    reset_runtime_failure_for_tests();

    // Seven input streams cannot be served by the six-slot ArrayFactory, but
    // the spec parses and passes every lexical cap: `start` therefore returns
    // `Running` and the setup error happens on the monitor thread afterwards.
    let mut file = NamedTempFile::new().expect("temp spec");
    write!(file, "{BUILTIN_SPEC}\ninput extra_input: UInt64\n").expect("write spec");
    file.flush().expect("flush spec");
    let config = config_with_spec(Some(file));
    let sink = match start(&config.observability) {
        MonitorStart::Running(sink) => sink,
        other => panic!("seven-input spec must start, got {other:?}"),
    };

    let deadline = Instant::now() + Duration::from_secs(5);
    let reason = loop {
        if let Some(reason) = take_runtime_failure() {
            break reason;
        }
        assert!(
            Instant::now() < deadline,
            "setup failure was never recorded"
        );
        thread::sleep(Duration::from_millis(5));
    };
    assert!(
        reason.starts_with("monitor setup failed:") && reason.contains("cannot be served"),
        "concise setup reason expected: {reason}"
    );
    assert!(!reason.contains('\n') && !reason.contains('\r'));
    assert!(!reason.contains('/'), "no path may leak: {reason}");
    assert_eq!(take_runtime_failure(), None, "slot must be single-shot");

    sink.shutdown();
    reset_runtime_failure_for_tests();
}

#[test]
fn source_hygiene_has_no_unsafe_in_observability_and_no_chrono() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for entry in fs::read_dir(root.join("src/observability")).expect("read dir") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            files.push(path.clone());
        }
        if path.is_dir() {
            for nested in fs::read_dir(&path).expect("read nested dir") {
                let nested = nested.expect("entry").path();
                if nested.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                    files.push(nested);
                }
            }
        }
    }
    for file in &files {
        let text = fs::read_to_string(file).expect("read source");
        assert!(
            !text.split_whitespace().any(|word| word == "unsafe"),
            "{} contains a forbidden token",
            file.display()
        );
    }
    assert!(!files.is_empty());
    for dir in ["src", "tests"] {
        for entry in fs::read_dir(root.join(dir)).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                let text = fs::read_to_string(&path).expect("read source");
                // Assembled at runtime so this test file does not itself
                // carry the forbidden token (the hygiene gate scans tests/).
                let needle = concat!("chrono", "::");
                assert!(!text.contains(needle), "{} uses chrono", path.display());
            }
        }
    }
}
