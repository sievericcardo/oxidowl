# Valid RTLOla spec fixtures

Ten small, valid operator specs used by `tests/f49_monitor_specs_tests.rs` and
experiment G (`spec_variance.csv`). All use the fixed six-input contract, are
under 600 bytes, and stay well inside the lexical caps (no `include`, 0 `if`s,
≤69 tokens, window bounds ≤10, depth ≤1). Each was verified by
`oxidowl --monitor-spec <file>`: exit 0, no "runtime monitoring disabled"
warning.

| File | Fires when | Purpose |
|------|-----------|---------|
| `spec_slow_op.rtlola` | a completed operation lasts > 250 ms | duration threshold |
| `spec_error_window.rtlola` | > 2 errors among the last 10 events | discrete-window error burst |
| `spec_memory_high.rtlola` | a memory sample is > 1 MiB | memory threshold |
| `spec_consistency.rtlola` | a consistency result is `2` (inconsistent) | consistency stream |
| `spec_missed_success.rtlola` | an error is in the last 10 events but no success is | error-before-success / staleness |
| `spec_time_window.rtlola` | > 0 errors among the last 10 events | sliding-window analogue (see note) |
| `spec_multi_trigger.rtlola` | slow operation (> 250 ms) **or** inconsistent verdict | two independent triggers |
| `spec_never.rtlola` | duration > 1e9 ms (never in the test feed) | negative control |
| `spec_always.rtlola` | every operation event (`op_kind > 0`) | positive control |
| `spec_rate.rtlola` | error count in a 10-event window is > 0 | aggregate/rate-style stream |

**Why no `over_time`:** rtlola-interpreter 0.12 rejects it in offline mode
(`function name aggregate(_:over_time:using:) does not exist in current scope`,
confirmed against the feature-on release binary). `spec_time_window.rtlola`
therefore uses `over_discrete: 10`, the deterministic event-driven equivalent;
no wall-clock dependence is introduced.

Custom spec triggers always map to the frozen metric label `rule="custom"`,
regardless of their message; built-in triggers map by exact message to one of
`slow_operation`, `error_burst`, `high_memory`, `inconsistency`,
`missed_success`. The tests assert both mappings.
