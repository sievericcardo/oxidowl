//! Strict-mode unsupported datatype at the user-facing surface.
//!
//! HermiT's default `new Configuration()` throws
//! `UnsupportedDatatypeException` for `xsd:String` (capital S); its OWLAPI
//! factory configuration ignores with a warning. These tests drive the real
//! CLI binary so the strict policy is observable as a non-zero exit and a
//! diagnostic naming the IRI — never as `Result: consistent`.

use std::{fs, path::Path, process::Command};

const XSD_STRING_ONTOLOGY: &str = concat!(
    "Ontology(<http://ex.org/strict-datatype>\n",
    "  Declaration(DataProperty(<http://ex.org/P>))\n",
    "  Declaration(NamedIndividual(<http://ex.org/a>))\n",
    "  DataPropertyRange(<http://ex.org/P> <http://www.w3.org/2001/XMLSchema#String>)\n",
    "  DataPropertyAssertion(<http://ex.org/P> <http://ex.org/a> \"widget\"^^<http://www.w3.org/2001/XMLSchema#String>)\n",
    ")\n",
);

const CONTROL_ONTOLOGY: &str = concat!(
    "Ontology(<http://ex.org/strict-datatype-control>\n",
    "  Declaration(DataProperty(<http://ex.org/P>))\n",
    "  Declaration(NamedIndividual(<http://ex.org/a>))\n",
    "  DataPropertyRange(<http://ex.org/P> <http://www.w3.org/2001/XMLSchema#string>)\n",
    "  DataPropertyAssertion(<http://ex.org/P> <http://ex.org/a> \"widget\"^^<http://www.w3.org/2001/XMLSchema#string>)\n",
    ")\n",
);

const IGNORE_CONFIG: &str = "[reasoning]\nignore_unsupported_datatypes = true\n";

fn run(dir: &Path, name: &str, body: &str, config: Option<&str>) -> std::process::Output {
    let ontology = dir.join(name);
    fs::write(&ontology, body).expect("fixture write");
    let mut command = Command::new(env!("CARGO_BIN_EXE_oxidowl"));
    command
        // HermiT-style `-k` is quiet by default (warnings filtered at ERROR);
        // set WARN explicitly to observe the single ignore-mode diagnostic.
        .env("RUST_LOG", "warn")
        .arg("-k")
        .arg("-f")
        .arg("functional")
        .arg(&ontology);
    let config_path = config.map(|content| {
        let path = dir.join(format!("{name}.toml"));
        fs::write(&path, content).expect("config write");
        path
    });
    if let Some(path) = &config_path {
        command.arg("--config").arg(path);
    }
    command.output().expect("run CLI")
}

fn combined(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn strict_cli_errors_on_unknown_datatype_and_never_reports_consistent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let output = run(dir.path(), "xsd-string.ofn", XSD_STRING_ONTOLOGY, None);
    assert!(
        !output.status.success(),
        "strict CLI must exit non-zero, got {}: {}",
        output.status,
        combined(&output)
    );
    let text = combined(&output);
    assert!(
        text.contains("String"),
        "the error must name the unknown datatype IRI: {text}"
    );
    assert!(
        !text.contains("CONSISTENT") && !text.contains("Result: consistent"),
        "strict CLI must not print a consistency verdict: {text}"
    );
}

#[test]
fn ignore_cli_reports_consistent_with_one_warning() {
    let dir = tempfile::tempdir().expect("tempdir");
    let output = run(
        dir.path(),
        "xsd-string-ignore.ofn",
        XSD_STRING_ONTOLOGY,
        Some(IGNORE_CONFIG),
    );
    let text = combined(&output);
    assert!(
        output.status.success(),
        "ignore CLI must exit 0: {} / {text}",
        output.status
    );
    assert!(
        text.contains("CONSISTENT"),
        "ignore CLI must report consistent: {text}"
    );
    let warnings = text
        .lines()
        .filter(|line| line.contains("unsupported datatype"))
        .count();
    assert_eq!(warnings, 1, "exactly one warning per distinct IRI: {text}");
}

#[test]
fn control_cli_with_known_datatype_is_unchanged() {
    let dir = tempfile::tempdir().expect("tempdir");
    let output = run(dir.path(), "control.ofn", CONTROL_ONTOLOGY, None);
    let text = combined(&output);
    assert!(
        output.status.success(),
        "known datatype must not error: {} / {text}",
        output.status
    );
    assert!(
        text.contains("CONSISTENT"),
        "control verdict unchanged: {text}"
    );
    assert!(
        !text.contains("unsupported datatype"),
        "no warning for known datatype: {text}"
    );
}
