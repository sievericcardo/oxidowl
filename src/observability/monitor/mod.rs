//! Opt-in RTLOla runtime monitor (F49-T2).
//!
//! The interpreter is **not** thread-safe and needs `&mut self`, so it is
//! created, owned and driven entirely inside one dedicated thread.  Reasoning
//! only pushes small bounded events into a bounded channel with `try_send`:
//! a full channel drops the event and increments a counter, never blocks a
//! verdict.
//!
//! # Fail-open contract (precise, not absolute)
//!
//! Covered: file read errors, oversize, invalid UTF-8/NUL, lexical caps
//! (depth, forbidden keywords, window bounds, conditional/token counts),
//! parse errors returned as `Err`, and setup/evaluation errors returned as
//! `Err`. Each produces one warning, stops monitoring and leaves reasoning
//! untouched. **Not covered:** a panic inside the upstream parser/lowering
//! under `[profile.release] panic = "abort"` cannot be caught; the lexical
//! pre-validation is the mitigation and this residual risk is documented.
//!
//! Parsing happens once on the caller's 32 MB main stack; the IR moves into a
//! monitor thread with an explicit 16 MB stack. This module is compiled only
//! with `runtime-monitoring` (which implies `metrics`). With the feature off
//! there is no thread, no channel and no code on any reasoning path.

mod spec;

use std::{
    collections::BTreeMap,
    convert::Infallible,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Condvar, Mutex, PoisonError, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{
            Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError, channel, sync_channel,
        },
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use rtlola_interpreter::{ConfigBuilder, Value, rtlola_frontend::mir::RtLolaMir};
use rtlola_io_plugins::{outputs::TriggerMessages, time::RelativeFloat};
use tracing::warn;

use crate::config::ObservabilityConfig;

use super::handles::{ErrorKind, OperationLabel};
use super::instrument::{
    install_global_registry, record_monitor_event_drop, record_monitor_violation,
};

pub use spec::{
    BUILTIN_RULE_LABELS, BUILTIN_SPEC, BUILTIN_TRIGGER_LABELS, CUSTOM_RULE_LABEL, INPUT_COUNT,
    MAX_IF_KEYWORDS, MAX_SPEC_BYTES, MAX_SPEC_DEPTH, MAX_TOKENS, MAX_WINDOW_BOUND, SpecError,
    label_for_trigger, read_spec_file, token_count_for_tests, validate_spec_text,
    window_bound_for_tests,
};

/// Bounded event queue.  At 4096 slots even a burst of reasoning operations
/// cannot allocate without limit; overflow is counted and warned once.
pub const CHANNEL_CAPACITY: usize = 4096;
/// Poll interval used to notice a shutdown request while the queue is empty.
const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// Maximum time `shutdown()` waits for the monitor thread before detaching.
const JOIN_TIMEOUT: Duration = Duration::from_secs(2);
/// The interpreter and its spec are built on this thread. The default 2 MB
/// stack is too small for deep RTLola expressions; 16 MB, combined with the
/// lexical `if`/token/depth caps, keeps both legitimate and rejected specs
/// well inside the stack. Parsing itself happens on the 32 MB main stack.
const MONITOR_STACK_BYTES: usize = 16 * 1024 * 1024;
/// Minimum gap between two log lines for the same rule.
const LOG_RATE_LIMIT: Duration = Duration::from_secs(1);
/// Bound on the per-rule rate-limit map (custom specs can declare many rules).
const MAX_RATE_LIMIT_RULES: usize = 64;

// ── Event schema ──────────────────────────────────────────────────────────────

/// The bounded set of boundary operations that can be reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Load,
    Classify,
    Realize,
    Consistency,
    Materialize,
}

impl Operation {
    /// Stable numeric spelling fed to the `op_kind` input stream.
    #[must_use]
    pub const fn code(self) -> u64 {
        match self {
            Self::Load => 1,
            Self::Classify => 2,
            Self::Realize => 3,
            Self::Consistency => 4,
            Self::Materialize => 5,
        }
    }
}

impl From<OperationLabel> for Operation {
    fn from(label: OperationLabel) -> Self {
        match label {
            OperationLabel::Load => Self::Load,
            OperationLabel::Classify => Self::Classify,
            OperationLabel::Realize => Self::Realize,
            OperationLabel::Consistency => Self::Consistency,
            OperationLabel::Materialize => Self::Materialize,
        }
    }
}

/// Success or a bounded error kind (never a runtime string).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorOutcome {
    Ok,
    Err(ErrorKind),
}

/// One bounded event.  No `String`, path, IRI or other runtime text crosses
/// the channel, so metric labels can never be polluted.
#[derive(Debug, Clone, Copy)]
pub enum MonitorEvent {
    OpEnd {
        operation: Operation,
        duration: Duration,
        outcome: MonitorOutcome,
    },
    MemorySample {
        bytes: u64,
    },
    ConsistencyResult {
        consistent: bool,
    },
}

/// Snapshot of what the monitor has observed.  Label keys are static values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MonitorStats {
    pub total_violations: u64,
    pub violations: BTreeMap<&'static str, u64>,
    pub runtime_errors: u64,
}

/// Result of `start`: an explicit status so callers cannot confuse a disabled
/// monitor with a fail-open rejection.
pub enum MonitorStart {
    Disabled,
    Failed(String),
    Running(MonitorSink),
}

impl std::fmt::Debug for MonitorStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disabled => write!(f, "Disabled"),
            Self::Failed(reason) => write!(f, "Failed({reason})"),
            Self::Running(_) => write!(f, "Running"),
        }
    }
}

impl MonitorStart {
    /// The running sink, if any.
    #[must_use]
    pub fn into_sink(self) -> Option<MonitorSink> {
        match self {
            Self::Running(sink) => Some(sink),
            _ => None,
        }
    }
}

// ── Process-wide producers ────────────────────────────────────────────────────

// An `RwLock`, not a `OnceLock`, so shutdown can retire the sender and a later
// `start` (tests, reconfiguration) can install a fresh one.
static ACTIVE_TX: RwLock<Option<SyncSender<MonitorEvent>>> = RwLock::new(None);
static DROPPED_EVENTS: AtomicU64 = AtomicU64::new(0);
static DROP_WARNED: AtomicBool = AtomicBool::new(false);

/// Number of events dropped because the bounded channel was full or closed.
#[must_use]
pub fn dropped_events() -> u64 {
    DROPPED_EVENTS.load(Ordering::Relaxed)
}

fn emit_on(tx: &SyncSender<MonitorEvent>, event: MonitorEvent) {
    if let Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) = tx.try_send(event) {
        let count = DROPPED_EVENTS.fetch_add(1, Ordering::Relaxed) + 1;
        record_monitor_event_drop();
        if !DROP_WARNED.swap(true, Ordering::Relaxed) {
            warn!(
                target: "oxidowl::monitor",
                "runtime monitor dropped an event (bounded channel full or closed); \
                 dropped so far={count}; reasoning was not blocked"
            );
        }
    }
}

/// Emit an event to the active monitor, if one is running.  Never blocks.
pub fn emit_event(event: MonitorEvent) {
    if let Ok(guard) = ACTIVE_TX.read()
        && let Some(tx) = guard.as_ref()
    {
        emit_on(tx, event);
    }
}

/// Emit a completed-operation event (called by boundary instrumentation).
pub fn emit_op_end(operation: Operation, duration: Duration, outcome: MonitorOutcome) {
    emit_event(MonitorEvent::OpEnd {
        operation,
        duration,
        outcome,
    });
}

/// Emit a resident-memory sample (called by process sampling).
pub fn emit_memory_sample(bytes: u64) {
    emit_event(MonitorEvent::MemorySample { bytes });
}

/// Emit a consistency verdict (called by the service and batch boundaries).
pub fn emit_consistency_result(consistent: bool) {
    emit_event(MonitorEvent::ConsistencyResult { consistent });
}

// ── Post-start failure reason ─────────────────────────────────────────────────

/// The single failure observed *after* `start` returned `Running`, in the same
/// one-line operator-facing form the start-time reasons use. The interpreter is
/// built and driven on the monitor thread, so setup and evaluation failures are
/// necessarily later than the caller's `start` result; the fail-open `warn!`
/// alone is invisible in implicit quiet (log level ERROR).
///
/// Library and server callers keep the `warn!` emitted at failure time and
/// never consult this slot. The batch CLI drains it once, after its command and
/// monitor shutdown, to print one stderr line when quiet would hide the warning.
static RUNTIME_FAILURE: Mutex<Option<String>> = Mutex::new(None);
/// Flattening bound, matched by the CLI's `monitor_failure_line`.
const MAX_FAILURE_REASON_CHARS: usize = 200;

fn record_runtime_failure(reason: &str) {
    let flat = reason.replace(['\r', '\n'], " ");
    let reason = if flat.chars().count() <= MAX_FAILURE_REASON_CHARS {
        flat
    } else {
        let mut shortened: String = flat.chars().take(MAX_FAILURE_REASON_CHARS).collect();
        shortened.push_str("...");
        shortened
    };
    let mut guard = RUNTIME_FAILURE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    // First failure wins; never emit more than one diagnostic per run.
    if guard.is_none() {
        *guard = Some(reason);
    }
}

/// Remove and return the recorded post-start failure, if any.
///
/// `#[doc(hidden)]` because this is plumbing for the batch CLI in
/// `src/bin/main.rs`, not part of the library's supported API.
#[doc(hidden)]
#[must_use]
pub fn take_runtime_failure() -> Option<String> {
    RUNTIME_FAILURE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
}

/// Clear the recorded failure so tests in one process stay independent.
/// A CLI process starts empty and drains the slot exactly once.
#[doc(hidden)]
pub fn reset_runtime_failure_for_tests() {
    *RUNTIME_FAILURE
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
}

// ── Lifecycle ─────────────────────────────────────────────────────────────────

#[derive(Default)]
struct ShutdownSignal {
    done: AtomicBool,
    mutex: Mutex<()>,
    cv: Condvar,
}

/// Flips the done flag and wakes a waiting shutdown even on an unwind.
struct DoneGuard(Arc<ShutdownSignal>);

impl Drop for DoneGuard {
    fn drop(&mut self) {
        self.0.done.store(true, Ordering::Release);
        self.0.cv.notify_all();
    }
}

struct Worker {
    handle: Option<JoinHandle<()>>,
    signal: Arc<ShutdownSignal>,
}

impl Worker {
    fn wait_and_join(mut self) {
        {
            let lock = self
                .signal
                .mutex
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let (guard, result) = self
                .signal
                .cv
                .wait_timeout_while(lock, JOIN_TIMEOUT, |_| {
                    !self.signal.done.load(Ordering::Acquire)
                })
                .unwrap_or_else(PoisonError::into_inner);
            drop(guard);
            if result.timed_out() {
                warn!(
                    target: "oxidowl::monitor",
                    "runtime monitor did not stop within {JOIN_TIMEOUT:?}; detaching the thread"
                );
                return;
            }
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Owning handle to the monitor thread.  Dropping it is a graceful stop.
pub struct MonitorSink {
    tx: SyncSender<MonitorEvent>,
    stop_tx: Sender<()>,
    worker: Option<Worker>,
    // Retained only by the detached test sink so its channel stays alive.
    _rx: Option<Receiver<MonitorEvent>>,
    stats: Arc<Mutex<MonitorStats>>,
}

impl MonitorSink {
    /// Push one event without blocking; overflow is counted, never waited on.
    pub fn emit(&self, event: MonitorEvent) {
        emit_on(&self.tx, event);
    }

    /// Current violation counters (static label keys only).
    #[must_use]
    pub fn stats(&self) -> MonitorStats {
        self.stats
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// True once the owning thread has finished (always true for a test sink).
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.worker
            .as_ref()
            .is_none_or(|worker| worker.signal.done.load(Ordering::Acquire))
    }

    /// Request stop, then join with a bounded wait.  Never hangs.
    pub fn shutdown(mut self) {
        let _ = self.stop_tx.send(());
        if let Some(worker) = self.worker.take() {
            worker.wait_and_join();
        }
        if let Ok(mut guard) = ACTIVE_TX.write() {
            *guard = None;
        }
        // `tx` and `_rx` drop here, closing the queue.
    }
}

impl Drop for MonitorSink {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(());
        if let Some(worker) = self.worker.take() {
            worker.wait_and_join();
        }
        if let Ok(mut guard) = ACTIVE_TX.write() {
            *guard = None;
        }
    }
}

/// Start the monitor when the feature, the parent switch and the child switch
/// all allow it.  Any rejection is logged once and returned as `Failed`.
///
/// Library and server callers use this entry point: it keeps the existing
/// `tracing::warn!` diagnostic and never writes to stderr directly.
#[must_use]
pub fn start(observability: &ObservabilityConfig) -> MonitorStart {
    start_inner(observability, true)
}

/// Start without emitting the fail-open `warn!`. The caller owns the diagnostic
/// and must present a `Failed` status to the operator. The CLI uses this in
/// quiet mode, where the tracing warning is filtered out and a single stderr
/// line is printed instead; non-quiet CLI runs use [`start`] and keep the
/// warning. Either way the reasoning verdict is untouched.
#[must_use]
pub fn start_silent(observability: &ObservabilityConfig) -> MonitorStart {
    start_inner(observability, false)
}

fn start_inner(observability: &ObservabilityConfig, warn_on_failure: bool) -> MonitorStart {
    let config = &observability.runtime_monitoring;
    if !observability.enabled || !config.enabled {
        return MonitorStart::Disabled;
    }

    let (spec, builtin): (String, bool) = match &config.spec_path {
        None => (BUILTIN_SPEC.to_owned(), true),
        Some(path) => match read_spec_file(path) {
            Ok(text) => (text, false),
            Err(error) => {
                if warn_on_failure {
                    warn!(target: "oxidowl::monitor", "runtime monitoring disabled: {error}");
                }
                return MonitorStart::Failed(error.to_string());
            }
        },
    };

    // Parse exactly once, here on the 32 MB main stack. The IR is moved into
    // the monitor thread; `spec_str` (and its process::exit path) is not used.
    let ir = match validate_spec_text(&spec) {
        Ok(ir) => ir,
        Err(error) => {
            if warn_on_failure {
                warn!(target: "oxidowl::monitor", "runtime monitoring disabled: {error}");
            }
            return MonitorStart::Failed(error.to_string());
        }
    };

    // The violation counter lives in the metrics contract; make sure the
    // process-wide registry exists before the thread starts recording.
    let _ = install_global_registry();

    let (tx, rx) = sync_channel(CHANNEL_CAPACITY);
    let (stop_tx, stop_rx) = channel();
    let signal = Arc::new(ShutdownSignal::default());
    let stats = Arc::new(Mutex::new(MonitorStats::default()));
    let thread_signal = Arc::clone(&signal);
    let thread_stats = Arc::clone(&stats);

    let spawned = thread::Builder::new()
        .name("oxidowl-runtime-monitor".to_owned())
        .stack_size(MONITOR_STACK_BYTES)
        .spawn(move || run_monitor(ir, builtin, rx, stop_rx, thread_stats, thread_signal));
    let handle = match spawned {
        Ok(handle) => handle,
        Err(error) => {
            let message = format!("runtime monitor thread could not be started: {error}");
            if warn_on_failure {
                warn!(target: "oxidowl::monitor", "{message}");
            }
            return MonitorStart::Failed(message);
        }
    };

    if let Ok(mut guard) = ACTIVE_TX.write() {
        *guard = Some(tx.clone());
    }
    MonitorStart::Running(MonitorSink {
        tx,
        stop_tx,
        worker: Some(Worker {
            handle: Some(handle),
            signal,
        }),
        _rx: None,
        stats,
    })
}

/// A sink with no worker thread, used to test channel saturation
/// deterministically.  Its queue is never drained.
#[doc(hidden)]
#[must_use]
pub fn detached_sink_for_tests(capacity: usize) -> MonitorSink {
    let (tx, rx) = sync_channel(capacity);
    let (stop_tx, _stop_rx) = channel();
    MonitorSink {
        tx,
        stop_tx,
        worker: None,
        _rx: Some(rx),
        stats: Arc::new(Mutex::new(MonitorStats::default())),
    }
}

// ── Monitor thread ────────────────────────────────────────────────────────────

fn run_monitor(
    ir: RtLolaMir,
    builtin: bool,
    rx: Receiver<MonitorEvent>,
    stop_rx: Receiver<()>,
    stats: Arc<Mutex<MonitorStats>>,
    signal: Arc<ShutdownSignal>,
) {
    let _done = DoneGuard(Arc::clone(&signal));

    // Build inside this thread: `Monitor` is not Send and needs `&mut self`.
    // The IR is Send and was produced by the single validated parse on the
    // caller's 32 MB stack. `catch_unwind` only helps unwind builds; under
    // `panic = "abort"` the lexical caps are the mitigation.
    let built = catch_unwind(AssertUnwindSafe(|| {
        ConfigBuilder::new()
            .with_ir(ir)
            .offline::<RelativeFloat>()
            .with_array_events::<INPUT_COUNT, Infallible, [Value; INPUT_COUNT]>()
            .with_verdict::<TriggerMessages>()
            .monitor()
    }));
    let mut monitor = match built {
        Ok(Ok(monitor)) => monitor,
        Ok(Err(error)) => {
            let reason = format!("monitor setup failed: {error}");
            record_runtime_failure(&reason);
            warn!(target: "oxidowl::monitor", "runtime monitoring disabled: {reason}");
            return;
        }
        Err(_) => {
            record_runtime_failure("monitor setup panicked");
            warn!(
                target: "oxidowl::monitor",
                "runtime monitoring disabled: monitor setup panicked"
            );
            return;
        }
    };

    let started = Instant::now();
    let mut last_log: BTreeMap<String, Instant> = BTreeMap::new();

    loop {
        if stop_rx.try_recv().is_ok() {
            break;
        }
        match rx.recv_timeout(POLL_INTERVAL) {
            Ok(event) => {
                let timestamp = started.elapsed();
                let values = event_to_values(event);
                let verdict =
                    catch_unwind(AssertUnwindSafe(|| monitor.accept_event(values, timestamp)));
                let verdict = match verdict {
                    Ok(Ok(verdict)) => verdict,
                    Ok(Err(error)) => {
                        note_runtime_error(&stats, &format!("event rejected: {error}"));
                        break;
                    }
                    Err(_) => {
                        note_runtime_error(&stats, "event evaluation panicked");
                        break;
                    }
                };

                for (reference, _parameters, message) in verdict.event.iter().chain(
                    verdict
                        .timed
                        .iter()
                        .flat_map(|(_, messages)| messages.iter()),
                ) {
                    // Name-based mapping: trigger declaration order cannot
                    // remap a frozen static label.
                    let label = label_for_trigger(builtin, message);
                    // A trigger's generated output name is `trigger_N`; the
                    // operator-authored message is the meaningful rule name.
                    let stream = monitor.name_for_output(*reference).to_owned();
                    let rule = message.clone();

                    if let Ok(mut guard) = stats.lock() {
                        guard.total_violations += 1;
                        *guard.violations.entry(label).or_insert(0) += 1;
                    }
                    record_monitor_violation(label);

                    // Operator-controlled text is escaped before logging so a
                    // trigger message cannot forge a new log line. Only the
                    // static `label` reaches a metric. One line per rule per
                    // second keeps bursts from spamming logs.
                    let rule = sanitize_log_field(&rule);
                    let stream = sanitize_log_field(&stream);
                    let now = Instant::now();
                    let due = last_log
                        .get(&rule)
                        .is_none_or(|previous| now.duration_since(*previous) >= LOG_RATE_LIMIT);
                    if due {
                        warn!(
                            target: "oxidowl::monitor",
                            "runtime monitor violation: label={label} rule={rule} \
                             stream={stream} ts={timestamp:?}"
                        );
                        if last_log.len() >= MAX_RATE_LIMIT_RULES {
                            last_log.clear();
                        }
                        last_log.insert(rule, now);
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

/// Escape operator-controlled text before it is placed in a structured log
/// field. `escape_default()` turns newlines, carriage returns, ESC and other
/// control bytes into visible `\\n`/`\\u{…}` sequences, so a spec cannot
/// inject a forged log line.
fn sanitize_log_field(text: &str) -> String {
    text.escape_default().to_string()
}

fn note_runtime_error(stats: &Arc<Mutex<MonitorStats>>, reason: &str) {
    if let Ok(mut guard) = stats.lock() {
        guard.runtime_errors += 1;
    }
    // This is the evaluation failure that ends the loop: the tracing warning
    // is enough for library/server callers, but quiet CLI runs also need the
    // one-line record to print after the reasoning command finishes.
    record_runtime_failure(reason);
    warn!(
        target: "oxidowl::monitor",
        "runtime monitoring disabled after {reason}; reasoning continues"
    );
}

/// Project one event onto the fixed six input streams of the spec.
fn event_to_values(event: MonitorEvent) -> [Value; INPUT_COUNT] {
    fn zero() -> Value {
        Value::Unsigned(0)
    }
    match event {
        MonitorEvent::OpEnd {
            operation,
            duration,
            outcome,
        } => [
            Value::Unsigned(duration.as_millis().min(u64::MAX as u128) as u64),
            Value::Unsigned(operation.code()),
            Value::Unsigned(u64::from(matches!(outcome, MonitorOutcome::Ok))),
            Value::Unsigned(u64::from(matches!(outcome, MonitorOutcome::Err(_)))),
            zero(),
            zero(),
        ],
        MonitorEvent::MemorySample { bytes } => [
            zero(),
            zero(),
            zero(),
            zero(),
            Value::Unsigned(bytes),
            zero(),
        ],
        MonitorEvent::ConsistencyResult { consistent } => [
            zero(),
            zero(),
            zero(),
            zero(),
            zero(),
            Value::Unsigned(if consistent { 1 } else { 2 }),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_labels_are_static_and_distinct() {
        assert_eq!(BUILTIN_RULE_LABELS.len(), 5);
        assert_eq!(BUILTIN_TRIGGER_LABELS.len(), 5);
        for (message, label) in BUILTIN_TRIGGER_LABELS {
            assert_eq!(label_for_trigger(true, message), label);
        }
        assert_eq!(label_for_trigger(true, "unknown"), CUSTOM_RULE_LABEL);
        assert_eq!(
            label_for_trigger(false, BUILTIN_TRIGGER_LABELS[0].0),
            CUSTOM_RULE_LABEL
        );
    }

    #[test]
    fn log_fields_are_escaped() {
        let escaped = sanitize_log_field("line1\nline2\r\x1b[31m");
        assert!(!escaped.contains('\n'));
        assert!(!escaped.contains('\r'));
        assert!(!escaped.contains('\u{1b}'));
        assert!(escaped.contains("\\n") && escaped.contains("\\u{1b}"));
    }

    #[test]
    fn event_to_values_uses_expected_input_layout() {
        let values = event_to_values(MonitorEvent::OpEnd {
            operation: Operation::Classify,
            duration: Duration::from_millis(1500),
            outcome: MonitorOutcome::Err(ErrorKind::Reasoning),
        });
        assert_eq!(values[0], Value::Unsigned(1500));
        assert_eq!(values[1], Value::Unsigned(2));
        assert_eq!(values[2], Value::Unsigned(0));
        assert_eq!(values[3], Value::Unsigned(1));
        let memory = event_to_values(MonitorEvent::MemorySample { bytes: 42 });
        assert_eq!(memory[4], Value::Unsigned(42));
        let consistency = event_to_values(MonitorEvent::ConsistencyResult { consistent: false });
        assert_eq!(consistency[5], Value::Unsigned(2));
    }

    #[test]
    fn runtime_failure_slot_is_single_shot_flat_and_capped() {
        reset_runtime_failure_for_tests();
        assert_eq!(take_runtime_failure(), None);

        record_runtime_failure("first\nreason");
        record_runtime_failure("second failure");
        assert_eq!(take_runtime_failure().as_deref(), Some("first reason"));
        assert_eq!(take_runtime_failure(), None, "take must drain the slot");

        record_runtime_failure(&format!("x\n{}", "y".repeat(MAX_FAILURE_REASON_CHARS)));
        let capped = take_runtime_failure().expect("second record");
        assert!(!capped.contains('\n') && !capped.contains('\r'));
        assert!(capped.ends_with("..."));
        assert_eq!(capped.chars().count(), MAX_FAILURE_REASON_CHARS + 3);

        reset_runtime_failure_for_tests();
        assert_eq!(take_runtime_failure(), None, "reset must clear the slot");
    }
}
