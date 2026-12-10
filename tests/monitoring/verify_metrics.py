#!/usr/bin/env python3
"""Verify a Prometheus text exposition body against the frozen OxidOWL contract.

The 30 families, their HELP text, their types and the histogram bucket set are
hardcoded here on purpose: this verifier is independent of the Rust
`FAMILY_TABLE` and must catch a silent rename, an extra family, a polluted
label or a truncated histogram.

Usage:
    verify_metrics.py [FILE] [--require-histogram-samples] [--quiet]

With no FILE (or `-`) the body is read from stdin. Exit 0 means the body is a
valid, complete exposition of exactly the frozen contract; exit 1 means a
precise message naming the offending line was printed to stderr.
"""

from __future__ import annotations

import argparse
import re
import sys
from collections import defaultdict
from dataclasses import dataclass, field
from pathlib import Path

# ---------------------------------------------------------------------------
# Frozen contract (mirrors src/observability/contract.rs::FAMILY_TABLE)
# ---------------------------------------------------------------------------

# name -> (type, exact HELP text). HELP is frozen together with the family.
EXPECTED: dict[str, tuple[str, str]] = {
    "oxidowl_build_info": ("gauge", "Build information (value 1)."),
    "oxidowl_monitor_events_dropped_total": (
        "counter",
        "Number of runtime monitor events dropped because the bounded queue was full.",
    ),
    "oxidowl_monitor_violations_total": (
        "counter",
        "Number of monitoring rule violations reported by the runtime monitor.",
    ),
    "oxidowl_ontology_annotation_properties": (
        "gauge",
        "Number of annotation properties in the loaded ontology.",
    ),
    "oxidowl_ontology_axioms": ("gauge", "Number of axioms in the loaded ontology."),
    "oxidowl_ontology_classes": ("gauge", "Number of classes in the loaded ontology."),
    "oxidowl_ontology_data_properties": (
        "gauge",
        "Number of data properties in the loaded ontology.",
    ),
    "oxidowl_ontology_individuals": (
        "gauge",
        "Number of individuals in the loaded ontology.",
    ),
    "oxidowl_ontology_object_properties": (
        "gauge",
        "Number of object properties in the loaded ontology.",
    ),
    "oxidowl_process_cpu_seconds_total": (
        "counter",
        "User plus system CPU seconds used by this process.",
    ),
    "oxidowl_process_resident_memory_bytes": (
        "gauge",
        "Resident set size of this process in bytes.",
    ),
    "oxidowl_process_start_time_seconds": (
        "gauge",
        "Approximate process start time as unix seconds.",
    ),
    "oxidowl_reasoner_backtracking_operations_total": (
        "counter",
        "Number of backtracking operations.",
    ),
    "oxidowl_reasoner_classification_runs_total": (
        "counter",
        "Number of classification runs actually executed.",
    ),
    "oxidowl_reasoner_consistency_cache_hits_total": (
        "counter",
        "Number of consistency answers served from the memoisation cache.",
    ),
    "oxidowl_reasoner_consistency_checks_total": (
        "counter",
        "Number of consistency checks performed.",
    ),
    "oxidowl_reasoner_engine_info": (
        "gauge",
        "Engine that served the most recent reasoning run (value 1).",
    ),
    "oxidowl_reasoner_errors_total": (
        "counter",
        "Number of reasoner errors, grouped by error kind.",
    ),
    "oxidowl_reasoner_hyper_declines_total": (
        "counter",
        "Number of reasoning checks declined by the alternative reasoning engine.",
    ),
    "oxidowl_reasoner_instance_queries_total": (
        "counter",
        "Number of instance queries served.",
    ),
    "oxidowl_reasoner_last_success_timestamp_seconds": (
        "gauge",
        "Unix timestamp of the last successful reasoning run, in seconds.",
    ),
    "oxidowl_reasoner_operation_duration_seconds": (
        "histogram",
        "Duration of reasoner operations in seconds.",
    ),
    "oxidowl_reasoner_satisfiability_checks_total": (
        "counter",
        "Number of satisfiability checks performed.",
    ),
    "oxidowl_reasoner_signature_recomputations_total": (
        "counter",
        "Number of node signature rebuilds across all completed tableau runs, "
        "including consistency and subclass checks and their retries.",
    ),
    "oxidowl_reasoner_subsumption_checks_total": (
        "counter",
        "Number of subsumption checks performed.",
    ),
    "oxidowl_reasoner_tableau_blocking_passes_total": (
        "counter",
        "Number of tableau blocking passes across all completed runs, "
        "including consistency and subclass checks and their retries.",
    ),
    "oxidowl_reasoner_tableau_expansion_iterations_total": (
        "counter",
        "Number of tableau expansion steps across all completed runs, "
        "including consistency and subclass checks and their retries.",
    ),
    "oxidowl_reasoner_tableau_max_depth": ("gauge", "Maximum tableau depth reached."),
    "oxidowl_reasoner_tableau_nodes_created_total": (
        "counter",
        "Number of tableau nodes created.",
    ),
    "oxidowl_reasoner_type_candidate_truncations_total": (
        "counter",
        "Number of type queries truncated by the configured candidate limit.",
    ),
}

HISTOGRAM = "oxidowl_reasoner_operation_duration_seconds"

# Exposition spellings of DURATION_BUCKETS_SECONDS (Rust f64 Display drops
# trailing `.0`: 1.0 -> "1", 5.0 -> "5", ...), plus the mandatory +Inf bucket.
FIXED_BUCKETS = (
    "0.001", "0.005", "0.01", "0.025", "0.05", "0.1", "0.25", "0.5",
    "1", "2.5", "5", "10", "30", "60", "+Inf",
)

# Bounded label values. Anything outside these sets is treated as runtime data
# (an IRI, a path, an individual name, an internal ID) and rejected.
ALLOWED_LABEL_VALUES: dict[str, frozenset[str]] = {
    "version": None,  # type: ignore[dict-item]  # semver, validated by regex below
    "engine": frozenset({
        "traditional", "hypertableau", "el-profile", "rl-profile", "ql-profile",
    }),
    "operation": frozenset({
        "load", "classify", "realize", "consistency", "materialize",
    }),
    "kind": frozenset({
        "input", "reasoning", "config", "network", "resource", "internal",
    }),
    "rule": frozenset({
        "slow_operation", "error_burst", "high_memory", "inconsistency",
        "missed_success", "custom",
    }),
    "le": None,  # numeric bound or +Inf, validated below
}
ALLOWED_LABEL_KEYS = frozenset(ALLOWED_LABEL_VALUES)

# Which label keys each family may carry (excluding the histogram's synthetic
# `le`). This is what stops ontology/individual-looking names from ever
# appearing as a label.
FAMILY_LABEL_KEYS: dict[str, frozenset[str]] = {
    "oxidowl_build_info": frozenset({"version"}),
    "oxidowl_monitor_events_dropped_total": frozenset(),
    "oxidowl_monitor_violations_total": frozenset({"rule"}),
    "oxidowl_reasoner_errors_total": frozenset({"kind"}),
    "oxidowl_reasoner_engine_info": frozenset({"engine"}),
    HISTOGRAM: frozenset({"operation"}),
}

# Forbidden content anywhere a user could see it (names, HELP, label values).
FORBIDDEN_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("IRI", re.compile(r"https?://|file://|urn:", re.IGNORECASE)),
    ("file path", re.compile(r"(?:^|[\s\"'=(])(?:/[A-Za-z0-9_.\-]+/|[A-Za-z]:\\|\.\./)")),
    ("authorization header", re.compile(r"authorization|bearer", re.IGNORECASE)),
    ("internal ID", re.compile(r"\bF\d+\b|\bT\d+\b|ADR-|§|\bbacklog\b|\bsprint\b|\bruling\b", re.IGNORECASE)),
)

SAMPLE_RE = re.compile(r"^([A-Za-z_:][A-Za-z0-9_:]*)(?:\{(.*)\})?\s+(\S+)\s*$")
VALUE_RE = re.compile(r"^(?:[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?|NaN|[+-]Inf)$")
SEMVER_RE = re.compile(r"^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.\-+]+)?$")


@dataclass
class Family:
    name: str
    line: int
    help: str | None = None
    help_line: int | None = None
    type: str | None = None
    type_line: int | None = None
    samples: list[tuple[str, dict[str, str], str, int]] = field(default_factory=list)


class VerifyError(Exception):
    """A precise, operator-facing verification failure."""


def fail(msg: str) -> None:
    raise VerifyError(msg)


def check_forbidden(text: str, where: str, line: int) -> None:
    for label, pattern in FORBIDDEN_PATTERNS:
        if pattern.search(text):
            fail(f"line {line}: {where} contains forbidden {label}: {text!r}")


def parse_labels(raw: str, line: int, name: str) -> dict[str, str]:
    """Parse `{a="b",c="d"}` with Prometheus escaping; reject malformed input."""
    labels: dict[str, str] = {}
    i = 0
    n = len(raw)
    while i < n:
        while i < n and raw[i] in " \t":
            i += 1
        if i >= n:
            break
        m = re.match(r"([A-Za-z_][A-Za-z0-9_]*)", raw[i:])
        if not m:
            fail(f"line {line}: metric {name!r} has malformed label text near {raw[i:]!r}")
        key = m.group(1)
        i += m.end()
        while i < n and raw[i] in " \t":
            i += 1
        if i >= n or raw[i] != "=":
            fail(f"line {line}: label {key!r} on {name!r} has no '='")
        i += 1
        while i < n and raw[i] in " \t":
            i += 1
        if i >= n or raw[i] != '"':
            fail(f"line {line}: label {key!r} on {name!r} has an unquoted value")
        i += 1
        value: list[str] = []
        closed = False
        while i < n:
            ch = raw[i]
            if ch == '"':
                closed = True
                i += 1
                break
            if ch == "\\":
                if i + 1 >= n:
                    fail(f"line {line}: label {key!r} on {name!r} ends with a dangling escape")
                nxt = raw[i + 1]
                if nxt not in ('\\', '"', 'n'):
                    fail(f"line {line}: label {key!r} on {name!r} uses unsupported escape \\{nxt}")
                value.append("\n" if nxt == "n" else nxt)
                i += 2
                continue
            if ch in "\r\n":
                fail(f"line {line}: label {key!r} on {name!r} has a literal newline")
            value.append(ch)
            i += 1
        if not closed:
            fail(f"line {line}: label {key!r} on {name!r} has an unterminated value")
        if key in labels:
            fail(f"line {line}: duplicate label {key!r} on metric {name!r}")
        labels[key] = "".join(value)
        while i < n and raw[i] in " \t":
            i += 1
        if i < n and raw[i] == ",":
            i += 1
            continue
        if i < n:
            fail(f"line {line}: unexpected text after label {key!r} on {name!r}: {raw[i:]!r}")
    return labels


def parse(body: str) -> dict[str, Family]:
    families: dict[str, Family] = {}
    for lineno, line in enumerate(body.splitlines(), start=1):
        if not line.strip():
            continue
        if line.startswith("# HELP "):
            rest = line[len("# HELP "):]
            name, sep, text = rest.partition(" ")
            if not sep or not name:
                fail(f"line {lineno}: malformed # HELP line: {line!r}")
            f = families.setdefault(name, Family(name, lineno))
            if f.help is not None:
                fail(f"line {lineno}: duplicate # HELP for family {name!r} (first at line {f.help_line})")
            f.help, f.help_line = text, lineno
            continue
        if line.startswith("# TYPE "):
            rest = line[len("# TYPE "):]
            name, sep, typ = rest.partition(" ")
            if not sep or not name:
                fail(f"line {lineno}: malformed # TYPE line: {line!r}")
            f = families.setdefault(name, Family(name, lineno))
            if f.type is not None:
                fail(f"line {lineno}: duplicate # TYPE for family {name!r} (first at line {f.type_line})")
            f.type, f.type_line = typ.strip(), lineno
            continue
        if line.startswith("#"):
            continue  # other comments are legal in exposition 0.0.4
        m = SAMPLE_RE.match(line)
        if not m:
            fail(f"line {lineno}: invalid exposition syntax: {line!r}")
        name, raw_labels, value = m.group(1), m.group(2), m.group(3)
        if not name:
            fail(f"line {lineno}: empty metric name")
        if not VALUE_RE.match(value):
            fail(f"line {lineno}: metric {name!r} has invalid value {value!r}")
        labels = parse_labels(raw_labels or "", lineno, name) if raw_labels else {}
        base = name
        for suffix in ("_bucket", "_sum", "_count"):
            if base.endswith(suffix) and base[: -len(suffix)] in EXPECTED:
                base = base[: -len(suffix)]
                break
        f = families.setdefault(base, Family(base, lineno))
        f.samples.append((name, labels, value, lineno))
    return families


def validate(body: str, require_histogram_samples: bool = False) -> list[str]:
    families = parse(body)
    notes: list[str] = []

    found = set(families)
    expected = set(EXPECTED)
    missing = sorted(expected - found)
    extra = sorted(found - expected)
    if missing:
        fail(f"missing {len(missing)} frozen family/families: {', '.join(missing)}")
    if extra:
        fail(f"unexpected family/families (not in the frozen 30): {', '.join(extra)}")
    if len(families) != 30:
        fail(f"expected exactly 30 families, found {len(families)}")

    for name in sorted(expected):
        fam = families[name]
        expected_type, expected_help = EXPECTED[name]
        if fam.help is None:
            fail(f"family {name!r} has no # HELP line")
        if fam.type is None:
            fail(f"family {name!r} has no # TYPE line")
        check_forbidden(fam.help, f"HELP text of {name}", fam.help_line or fam.line)
        if fam.help != expected_help:
            fail(
                f"family {name!r} HELP text drifted: expected {expected_help!r}, "
                f"got {fam.help!r} (line {fam.help_line})"
            )
        if fam.type != expected_type:
            fail(
                f"family {name!r} has TYPE {fam.type!r}, expected {expected_type!r} "
                f"(line {fam.type_line})"
            )
        check_forbidden(name, "metric name", fam.line)

        # Counters must end in `_total`; gauges and histograms must not.
        if expected_type == "counter" and not name.endswith("_total"):
            fail(f"counter family {name!r} does not end in '_total'")
        if expected_type != "counter" and name.endswith("_total"):
            fail(f"non-counter family {name!r} ends in '_total'")

        allowed_keys = FAMILY_LABEL_KEYS.get(name, frozenset())
        for sample_name, labels, value, lineno in fam.samples:
            check_forbidden(sample_name, "sample name", lineno)
            if expected_type == "counter" and not sample_name.endswith("_total"):
                fail(f"line {lineno}: counter sample {sample_name!r} does not end in '_total'")
            if expected_type == "gauge" and sample_name != name:
                fail(f"line {lineno}: gauge sample {sample_name!r} is not the family name {name!r}")
            if expected_type == "histogram" and sample_name not in {
                f"{name}_bucket", f"{name}_sum", f"{name}_count",
            }:
                fail(f"line {lineno}: unexpected histogram sample {sample_name!r}")
            for key, val in labels.items():
                if key not in ALLOWED_LABEL_KEYS:
                    fail(
                        f"line {lineno}: forbidden label key {key!r} on {sample_name!r} "
                        f"(only {sorted(ALLOWED_LABEL_KEYS)} allowed)"
                    )
                if key not in allowed_keys and not (name == HISTOGRAM and key == "le"):
                    fail(f"line {lineno}: label {key!r} is not allowed on {sample_name!r}")
                check_forbidden(val, f"label {key!r} on {sample_name!r}", lineno)
                allowed = ALLOWED_LABEL_VALUES.get(key)
                if key == "version" and not SEMVER_RE.match(val):
                    fail(f"line {lineno}: label 'version' on {sample_name!r} is not semver: {val!r}")
                elif key == "le" and val != "+Inf" and not VALUE_RE.match(val):
                    fail(f"line {lineno}: label 'le' on {sample_name!r} is not numeric: {val!r}")
                elif allowed is not None and val not in allowed:
                    fail(
                        f"line {lineno}: label {key!r} on {sample_name!r} has "
                        f"unbounded value {val!r}"
                    )

    # Histogram: group by the non-`le` label tuple and require the full fixed
    # bucket set, a +Inf bucket, _sum and _count, and monotonic counts.
    hist = families[HISTOGRAM]
    groups: dict[tuple[tuple[str, str], ...], dict[str, tuple[str, int]]] = defaultdict(dict)
    for sample_name, labels, value, lineno in hist.samples:
        if sample_name.endswith("_bucket"):
            le = labels.get("le")
            if le is None:
                fail(f"line {lineno}: histogram bucket {sample_name!r} has no 'le' label")
            key_labels = tuple(sorted((k, v) for k, v in labels.items() if k != "le"))
            groups[key_labels][f"bucket:{le}"] = (value, lineno)
        elif sample_name.endswith("_sum"):
            key_labels = tuple(sorted(labels.items()))
            groups[key_labels]["sum"] = (value, lineno)
        elif sample_name.endswith("_count"):
            key_labels = tuple(sorted(labels.items()))
            groups[key_labels]["count"] = (value, lineno)

    if groups:
        for key_labels, entries in groups.items():
            for bucket in FIXED_BUCKETS:
                tag = f"bucket:{bucket}"
                if tag not in entries:
                    fail(
                        f"histogram series {dict(key_labels)!r} is missing the "
                        f"{bucket!r} bucket (expected fixed set {list(FIXED_BUCKETS)})"
                    )
            for tag in ("sum", "count"):
                if tag not in entries:
                    fail(f"histogram series {dict(key_labels)!r} is missing _{tag}")
            counts = [float(entries[f"bucket:{b}"][0]) for b in FIXED_BUCKETS]
            if any(right < left for left, right in zip(counts, counts[1:])):
                fail(f"histogram series {dict(key_labels)!r} has non-cumulative buckets")
            if counts[-1] != float(entries["count"][0]):
                fail(
                    f"histogram series {dict(key_labels)!r}: le=\"+Inf\" bucket "
                    f"({counts[-1]}) != _count ({entries['count'][0]})"
                )
        notes.append(f"histogram: {len(groups)} series, all with the fixed 15-bucket set")
    else:
        notes.append("histogram: no samples yet (fresh process)")
        if require_histogram_samples:
            fail("--require-histogram-samples set but the histogram has no samples")

    # build_info must carry a version label with value 1 (whenever present).
    bi = families["oxidowl_build_info"]
    if not bi.samples:
        fail("oxidowl_build_info has no samples (expected version=... with value 1)")
    for sample_name, labels, value, lineno in bi.samples:
        if "version" not in labels:
            fail(f"line {lineno}: oxidowl_build_info sample has no 'version' label")
        if float(value) != 1.0:
            fail(f"line {lineno}: oxidowl_build_info{{version={labels['version']}}} is {value}, expected 1")

    # Process RSS > 0 on a live scrape / batch export.
    rss = families["oxidowl_process_resident_memory_bytes"]
    if not rss.samples:
        fail("oxidowl_process_resident_memory_bytes has no samples")
    if all(float(v) <= 0 for _, _, v, _ in rss.samples):
        fail("oxidowl_process_resident_memory_bytes is not > 0")

    return notes


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("file", nargs="?", default="-", help="exposition file ('-' = stdin)")
    ap.add_argument(
        "--require-histogram-samples",
        action="store_true",
        help="fail if the histogram family has no samples (use for batch textfiles)",
    )
    ap.add_argument("--quiet", action="store_true", help="suppress success notes")
    args = ap.parse_args(argv)

    source = "stdin" if args.file == "-" else args.file
    try:
        if args.file == "-":
            body = sys.stdin.read()
        else:
            body = Path(args.file).read_text(encoding="utf-8")
        if not body.startswith("#"):
            fail(f"{source}: body does not start with '#' (not a Prometheus exposition)")
        notes = validate(body, args.require_histogram_samples)
    except (VerifyError, OSError, UnicodeError) as exc:
        print(f"FAIL {source}: {exc}", file=sys.stderr)
        return 1

    if not args.quiet:
        print(f"PASS {source}: 30 frozen families, types/HELP/labels/histogram valid")
        for note in notes:
            print(f"  note: {note}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
