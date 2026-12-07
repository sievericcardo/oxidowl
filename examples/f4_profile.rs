//! Temporary F4 profiler: pprof-sample an ontology consistency run and print
//! the hottest frames (self-time) as text. Run with:
//!   cargo run --release --features profiling --example f4_profile -- <file>

use pprof::ProfilerGuardBuilder;
use std::collections::HashMap;

fn main() {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "ontologies-test/ore_ont_10006.owl".to_string());

    let guard = ProfilerGuardBuilder::default()
        .frequency(99)
        .blocklist(&["libc", "libgcc", "pthread", "vdso"])
        .build()
        .expect("start profiler");

    let start = std::time::Instant::now();
    let ontology = oxidowl::parsers::parse_file_auto(&path).expect("parse ontology");
    let mut reasoner =
        oxidowl::Reasoner::new(oxidowl::config::ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(ontology).expect("load");
    let consistent = reasoner.is_consistent().expect("consistency");
    let elapsed = start.elapsed();
    eprintln!("[f4_profile] consistent={consistent} elapsed={elapsed:?}");

    let report = guard.report().build().expect("report");

    // Self-time: attribute each sample to the innermost frame of each stack.
    let mut self_counts: HashMap<String, isize> = HashMap::new();
    let mut total = 0isize;
    for (frames, count) in report.data.iter() {
        total += count;
        if let Some(stack) = frames.frames.first()
            && let Some(sym) = stack.first()
        {
            *self_counts.entry(sym.name()).or_default() += count;
        }
    }

    let mut ranked: Vec<(isize, String)> = self_counts
        .into_iter()
        .map(|(name, count)| (count, name))
        .collect();
    ranked.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    println!("[f4_profile] total samples: {total}");
    for (count, name) in ranked.iter().take(40) {
        let pct = 100.0 * (*count as f64) / (total as f64);
        println!("[f4_profile] {pct:5.1}%  {count:>6}  {name}");
    }

    // Also dump a flamegraph for later inspection.
    let file = std::fs::File::create("target/qa/f4-before.svg").expect("svg file");
    report.flamegraph(file).expect("flamegraph");

    oxidowl::core::blocking::f4_dump_rebuild_stats();
}
