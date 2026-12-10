//! F48-T2 Part 5 — atomic textfile exporter (node_exporter compatible).
//!
//! RED-before: these tests are written against `observability::textfile::write_atomic`
//! before the module exists. Every assertion observes the file, not internals.

#![cfg(feature = "metrics")]

use oxidowl::observability::{Registry, encode, textfile::write_atomic};
use std::fs;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn registry_with(
    name: &'static str,
    help: &'static str,
    value: f64,
) -> (Registry, oxidowl::observability::Gauge) {
    let registry = Registry::new();
    let gauge = registry.register_gauge(name, help).expect("valid gauge");
    gauge.set(&[], value);
    (registry, gauge)
}

#[test]
fn write_atomic_emits_the_encoded_snapshot_with_a_trailing_newline() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("metrics.prom");
    let (registry, _gauge) = registry_with("oxidowl_textfile_gauge", "Textfile gauge", 3.0);

    write_atomic(&path, &registry).expect("atomic write");
    let written = fs::read_to_string(&path).expect("read metrics file");
    assert_eq!(written, encode(&registry.snapshot()));
    assert!(written.ends_with('\n'));
    assert!(written.contains("# HELP oxidowl_textfile_gauge Textfile gauge\n"));
    assert!(written.contains("# TYPE oxidowl_textfile_gauge gauge\n"));
    assert!(written.contains("oxidowl_textfile_gauge 3\n"));
}

#[test]
fn write_atomic_overwrites_an_existing_file_without_leaving_temp_files() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("metrics.prom");
    fs::write(&path, "old content that must disappear\n").expect("seed target");
    let (registry, gauge) = registry_with("oxidowl_textfile_gauge", "Textfile gauge", 1.0);

    write_atomic(&path, &registry).expect("first atomic write");
    gauge.set(&[], 2.0);
    write_atomic(&path, &registry).expect("second atomic write");

    assert_eq!(
        fs::read_to_string(&path).expect("read target"),
        encode(&registry.snapshot())
    );
    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .expect("read dir")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "temp files left behind: {leftovers:?}"
    );
}

#[test]
fn write_atomic_on_missing_parent_returns_err_and_names_the_path() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("no-such-parent").join("metrics.prom");
    let (registry, _gauge) = registry_with("oxidowl_textfile_gauge", "Textfile gauge", 1.0);

    let err = write_atomic(&path, &registry).expect_err("missing parent must fail");
    let message = format!("{err}");
    assert!(
        message.contains("metrics.prom"),
        "error must name the target path: {message}"
    );
    assert!(!path.exists());
}

#[test]
fn write_atomic_failure_keeps_an_existing_target_unchanged_and_cleans_temp() {
    let dir = tempfile::tempdir().expect("temp dir");
    // A directory at the target makes the final rename fail after the temp
    // file has been written; the temp file must still be removed.
    let target = dir.path().join("occupied");
    fs::create_dir(&target).expect("create directory at target path");
    let (registry, _gauge) = registry_with("oxidowl_textfile_gauge", "Textfile gauge", 1.0);

    let err = write_atomic(&target, &registry).expect_err("rename over a directory must fail");
    assert!(format!("{err}").contains("occupied"));
    assert!(target.is_dir(), "the existing target must be untouched");
    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .expect("read dir")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "temp files left behind: {leftovers:?}"
    );
}

/// CLI integration: `--metrics-file` installs a batch exporter, projects the
/// accummulated reasoner counters and writes a complete exposition.
#[test]
fn cli_metrics_file_is_written_after_a_batch_command() {
    let dir = tempfile::tempdir().expect("temp dir");
    let ontology = dir.path().join("tiny.ofn");
    fs::write(
        &ontology,
        "Ontology(<http://example.org/tiny> Declaration(Class(<http://example.org/A>)))\n",
    )
    .expect("write ontology fixture");
    let metrics = dir.path().join("metrics.prom");

    let output = Command::new(env!("CARGO_BIN_EXE_oxidowl"))
        .args(["--quiet", "--metrics-file"])
        .arg(&metrics)
        .arg("-c")
        .arg(&ontology)
        .output()
        .expect("run CLI");

    assert!(
        output.status.success(),
        "CLI should succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let body = fs::read_to_string(&metrics).expect("metrics file after batch");
    assert!(body.ends_with('\n'));
    assert!(body.contains("# TYPE oxidowl_reasoner_classification_runs_total counter"));
    assert!(
        body.lines().any(|line| {
            line.starts_with("oxidowl_reasoner_classification_runs_total ")
                && line.split_whitespace().nth(1) == Some("1")
        }),
        "the actual classification run must be projected: {body}"
    );
}

#[test]
fn cli_metrics_file_does_not_change_the_reasoning_exit_code() {
    let dir = tempfile::tempdir().expect("temp dir");
    let metrics = dir.path().join("metrics.prom");
    let output = Command::new(env!("CARGO_BIN_EXE_oxidowl"))
        .args(["--quiet", "--metrics-file"])
        .arg(&metrics)
        .arg("-k")
        .arg(dir.path().join("does-not-exist.ofn"))
        .output()
        .expect("run CLI");

    assert_eq!(
        output.status.code(),
        Some(1),
        "reasoning failure decides exit code"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("warn: metrics textfile not written"),
        "a writable target must not warn: {stderr}"
    );
    let body = fs::read_to_string(&metrics).expect("metrics file after failed batch");
    assert!(body.ends_with('\n'));
    assert!(body.contains("# TYPE oxidowl_reasoner_engine_info gauge"));
}

#[test]
fn cli_metrics_file_overrides_observability_enabled_false() {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = dir.path().join("config.toml");
    fs::write(&config, "[observability]\nenabled = false\n").expect("write config");
    let ontology = dir.path().join("tiny.ofn");
    fs::write(
        &ontology,
        "Ontology(<http://example.org/tiny> Declaration(Class(<http://example.org/A>)))\n",
    )
    .expect("write ontology fixture");
    let metrics = dir.path().join("metrics.prom");

    let output = Command::new(env!("CARGO_BIN_EXE_oxidowl"))
        .args(["--quiet", "--config"])
        .arg(&config)
        .args(["--metrics-file"])
        .arg(&metrics)
        .arg("-k")
        .arg(&ontology)
        .output()
        .expect("run CLI");
    assert!(
        output.status.success(),
        "CLI should succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        fs::read_to_string(&metrics)
            .expect("explicit CLI flag wins over enabled=false")
            .contains("# TYPE oxidowl_build_info gauge")
    );
}

#[test]
fn concurrent_reader_never_observes_a_partial_body_200_writes() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("metrics.prom");
    let (registry, gauge) = registry_with("oxidowl_textfile_gauge", "Textfile gauge", 1.0);
    write_atomic(&path, &registry).expect("initial write");
    let first = encode(&registry.snapshot());
    gauge.set(&[], 2.0);
    let second = encode(&registry.snapshot());

    let stop = Arc::new(AtomicBool::new(false));
    let reader_stop = Arc::clone(&stop);
    let reader_path = path.clone();
    let reader = std::thread::spawn(move || {
        let mut reads = 0_u64;
        while !reader_stop.load(Ordering::Relaxed) {
            let body = fs::read_to_string(&reader_path).expect("read during writes");
            assert!(body.ends_with('\n'), "truncated body observed: {body:?}");
            assert!(
                body.contains("# TYPE oxidowl_textfile_gauge gauge\n"),
                "partial family observed: {body:?}"
            );
            assert!(
                body == first || body == second,
                "neither complete version was observed: {body:?}"
            );
            reads += 1;
        }
        reads
    });

    for index in 0..200 {
        gauge.set(&[], if index % 2 == 0 { 1.0 } else { 2.0 });
        write_atomic(&path, &registry).expect("sequential atomic write");
    }
    stop.store(true, Ordering::Relaxed);
    let reads = reader.join().expect("reader thread");
    assert!(
        reads > 1,
        "the reader must have observed multiple complete bodies"
    );
}
