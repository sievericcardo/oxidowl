//! Prometheus text exposition format 0.0.4 encoder.
//!
//! The encoder is pure: it takes a [`MetricsSnapshot`] (plain data) and
//! returns a `String`. The **only** snapshot producer is
//! [`Registry::snapshot`](super::registry::Registry::snapshot); this module
//! never builds families. Family names, HELP text, types and histogram buckets
//! all come from the contract table. Families are sorted by name, samples by
//! their label tuple, so repeated snapshots of one registry are byte-identical
//! regardless of registration or observation order.

use super::snapshot::{MetricsSnapshot, SnapshotFamily, SnapshotSample};

/// The three Prometheus sample types emitted by this crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetricType {
    Counter,
    Gauge,
    Histogram,
}

impl MetricType {
    /// The exact `# TYPE` token for this family.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Counter => "counter",
            Self::Gauge => "gauge",
            Self::Histogram => "histogram",
        }
    }
}

/// Format one metric value.
///
/// Finite values use Rust's `Display` for `f64`: shortest round-trip decimal,
/// locale-independent, and never the `{:?}` debug form. This is pinned by the
/// golden exposition test. The three non-finite cases use Prometheus spellings
/// (`NaN`, `+Inf`, `-Inf`); the registry rejects them at ingestion, so they can
/// only appear in a hand-built [`MetricsSnapshot`].
#[must_use]
pub fn format_value(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_owned()
    } else if value == f64::INFINITY {
        "+Inf".to_owned()
    } else if value == f64::NEG_INFINITY {
        "-Inf".to_owned()
    } else {
        value.to_string()
    }
}

/// Encode a snapshot as Prometheus text exposition 0.0.4.
///
/// Escaping is deliberately minimal: HELP escapes `\` and newline; label
/// values escape `\`, `"` and newline. No other character is escaped.
#[must_use]
pub fn encode(snapshot: &MetricsSnapshot) -> String {
    let mut families: Vec<&SnapshotFamily> = snapshot.families.iter().collect();
    families.sort_by(|left, right| left.name.cmp(right.name));

    let mut out = String::new();
    for family in families {
        out.push_str("# HELP ");
        out.push_str(family.name);
        out.push(' ');
        escape_help(&mut out, family.help);
        out.push('\n');
        out.push_str("# TYPE ");
        out.push_str(family.name);
        out.push(' ');
        out.push_str(family.metric_type.as_str());
        out.push('\n');

        let mut samples: Vec<&SnapshotSample> = family.samples.iter().collect();
        samples.sort_by(|left, right| left.labels().cmp(right.labels()));
        for sample in samples {
            write_sample(&mut out, family.name, sample);
        }
    }
    out
}

fn write_sample(out: &mut String, name: &str, sample: &SnapshotSample) {
    match sample {
        SnapshotSample::Value { labels, value } => {
            write_value(out, name, "", labels, None, *value);
        }
        SnapshotSample::Histogram {
            labels,
            count,
            sum,
            buckets,
        } => {
            for bucket in buckets {
                write_value(
                    out,
                    name,
                    "_bucket",
                    labels,
                    Some(("le", format_value(bucket.upper_bound))),
                    bucket.cumulative_count as f64,
                );
            }
            write_value(out, name, "_sum", labels, None, *sum);
            write_value(out, name, "_count", labels, None, *count as f64);
        }
    }
}

fn write_value(
    out: &mut String,
    name: &str,
    suffix: &str,
    labels: &[super::handles::Label],
    extra: Option<(&str, String)>,
    value: f64,
) {
    out.push_str(name);
    out.push_str(suffix);
    if !labels.is_empty() || extra.is_some() {
        out.push('{');
        for (index, label) in labels.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push_str(label.key().as_str());
            out.push_str("=\"");
            escape_label_value(out, label.value());
            out.push('"');
        }
        if let Some((key, raw_value)) = extra {
            if !labels.is_empty() {
                out.push(',');
            }
            out.push_str(key);
            out.push_str("=\"");
            escape_label_value(out, &raw_value);
            out.push('"');
        }
        out.push('}');
    }
    out.push(' ');
    out.push_str(&format_value(value));
    out.push('\n');
}

fn escape_help(out: &mut String, text: &str) {
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
}

fn escape_label_value(out: &mut String, text: &str) {
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
}
