//! Performance Monitoring System
//!
//! This module provides comprehensive performance monitoring capabilities including:
//! - Memory usage tracking (heap, cache, reasoning state)
//! - Query execution profiling and timing
//! - System resource monitoring (CPU, memory)
//! - Performance metrics collection and reporting

use crate::Result;
use crate::core::lock_helpers::{read_lock, write_lock};
use std::sync::RwLock;
use std::time::{Duration, Instant};

/// Bytes in one megabyte (the unit of `reasoning.max_memory_mb`).
const BYTES_PER_MB: usize = 1024 * 1024;

/// Sample the current process' resident set size (RSS) in bytes.
///
/// Best-effort, cheap sampler shared by [`MemoryTracker`] and [`MemoryGuard`]:
/// - Linux: `VmRSS` from `/proc/self/status` (one small file read)
/// - macOS: `proc_pid_rusage(getpid(), RUSAGE_INFO_V2, …)` → `ri_resident_size`
///   — one libproc syscall, **no fork/exec** (the previous `ps -o rss=<pid>`
///   implementation cost ≈ 10–15 ms per sample and measured ≈ 5–6.5 % of every
///   reasoning run)
/// - Windows: `GetProcessMemoryInfo` working set
/// - other platforms: `None` (caller cannot enforce a limit)
///
/// Returns `None` when the platform is unsupported *or* the sample fails, so
/// callers treat "unknown" as "do not enforce" instead of guessing.
pub(crate) fn current_rss_bytes() -> Option<usize> {
    #[cfg(target_os = "linux")]
    {
        use std::fs;

        let status = fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if line.starts_with("VmRSS:") {
                let kb = line.split_whitespace().nth(1)?.parse::<usize>().ok()?;
                return Some(kb * 1024); // KB -> bytes
            }
        }
        None
    }

    #[cfg(target_os = "macos")]
    {
        // Direct libproc API: one syscall, no subprocess (the old `ps -o rss=`
        // fork/exec measured ≈ 5–6.5 % of a reasoning run).
        // `ri_resident_size` is the same RSS
        // figure `ps` reports. (`proc_pid_rusage` is the non-deprecated libc
        // entry point; `mach_task_self`/`task_info` are deprecated upstream in
        // favour of the `mach2` crate.)
        let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        let ret = unsafe {
            libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V2,
                std::ptr::from_mut(&mut info).cast::<libc::rusage_info_t>(),
            )
        };
        if ret == 0 && info.ri_resident_size > 0 {
            return Some(info.ri_resident_size as usize);
        }
        // Failed (or reported 0): treat as "unknown", not as 0, so callers
        // keep the documented "cannot enforce" behaviour.
        None
    }

    #[cfg(target_os = "windows")]
    {
        use windows::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
        };
        use windows::Win32::System::Threading::GetCurrentProcess;

        unsafe {
            let process = GetCurrentProcess();
            let mut pmc: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
            pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;

            if GetProcessMemoryInfo(
                process,
                &mut pmc as *mut _ as *mut _,
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            )
            .is_ok()
            {
                return Some(pmc.WorkingSetSize);
            }
        }
        None
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

/// Sample the current process' user + system CPU time in seconds.
///
/// Best-effort, platform-native and return-code checked:
/// - unix: `getrusage(RUSAGE_SELF)` (covers macOS and Linux);
/// - Windows: `GetProcessTimes` on the current process;
/// - other platforms: `None` (no supported sampler).
///
/// Returns `None` on API failure, so callers can skip the sample instead of
/// publishing a guessed value. All FFI lives here, next to the RSS sampler.
#[cfg(feature = "metrics")]
pub(crate) fn current_cpu_seconds() -> Option<f64> {
    #[cfg(unix)]
    {
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
            return None;
        }
        let seconds = |time: libc::timeval| time.tv_sec as f64 + time.tv_usec as f64 / 1_000_000.0;
        Some(seconds(usage.ru_utime) + seconds(usage.ru_stime))
    }

    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

        let mut creation: FILETIME = unsafe { std::mem::zeroed() };
        let mut exit: FILETIME = unsafe { std::mem::zeroed() };
        let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
        let mut user: FILETIME = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        };
        if ok.is_err() {
            return None;
        }
        let seconds = |time: FILETIME| {
            ((u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)) as f64
                / 10_000_000.0
        };
        Some(seconds(kernel) + seconds(user))
    }

    #[cfg(not(any(unix, target_os = "windows")))]
    {
        None
    }
}

/// Default minimum time between RSS samples ([`MemoryGuard::new`]).
///
/// Cheap enough to keep at 300 ms now that every platform samples via a
/// direct API (file read / libproc syscall / Win32 call — no subprocesses), so
/// an over-cap abort still lands within one interval of the overrun.
/// Callers that want a different cadence use [`MemoryGuard::with_interval`].
const DEFAULT_CHECK_INTERVAL: Duration = Duration::from_millis(300);

/// In-process memory guard backed by the [`current_rss_bytes`] sampler.
///
/// Enforces `reasoning.max_memory_mb` from *inside* the hot reasoning loops so
/// a pathological ontology aborts with a clear [`crate::Error`] instead of
/// being OOM-killed by the OS (or taking the host down).
///
/// Semantics:
/// - `limit_bytes = None` or `Some(0)` → **unlimited**: `check()` returns
///   `Ok(())` immediately and never samples.
/// - otherwise RSS is sampled at most once per `check_interval` (default
///   [`DEFAULT_CHECK_INTERVAL`] = 300 ms; override via
///   [`MemoryGuard::with_interval`]); between samples `check()` is a single
///   `Instant::elapsed()` call, so calling it every loop iteration is cheap.
/// - when a sample shows `rss > limit_bytes`, `check()` returns
///   `Error::reasoning("Memory limit exceeded: …")`.
/// - when the platform cannot report RSS (`current_rss_bytes() == None`) the
///   guard stays silent (`Ok`) — an unenforceable limit is not an error.
///
/// The guard is intentionally *not* `Sync`-shared: each loop owns its own
/// instance (no lock traffic, no borrow churn).
#[derive(Debug, Clone)]
pub struct MemoryGuard {
    /// Cap in bytes (`None`/`Some(0)` = unlimited, never enforced).
    limit_bytes: Option<usize>,
    /// Minimum time between RSS samples.
    check_interval: Duration,
    /// When RSS was last sampled; `None` = never sampled yet (the very first
    /// `check()` always samples so a tiny limit aborts immediately).
    last_check: Option<Instant>,
    /// Number of RSS samples actually taken (diagnostics + gating tests).
    samples: u64,
}

impl MemoryGuard {
    /// Guard with the default check interval ([`DEFAULT_CHECK_INTERVAL`]).
    #[must_use]
    pub fn new(limit_bytes: Option<usize>) -> Self {
        Self::with_interval(limit_bytes, DEFAULT_CHECK_INTERVAL)
    }

    /// Guard with an explicit check interval (used by tests).
    #[must_use]
    pub fn with_interval(limit_bytes: Option<usize>, check_interval: Duration) -> Self {
        Self {
            limit_bytes,
            check_interval,
            last_check: None,
            samples: 0,
        }
    }

    /// Build the guard that enforces `reasoning.max_memory_mb`.
    ///
    /// `None` and `Some(0)` both mean unlimited (`Some(0)` is normalised to
    /// `None` so the semantics are visible in `Debug` output).
    #[must_use]
    pub fn from_max_memory_mb(max_memory_mb: Option<u64>) -> Self {
        let limit_bytes = max_memory_mb
            .filter(|&mb| mb > 0)
            .map(|mb| (mb as usize).saturating_mul(BYTES_PER_MB));
        Self::new(limit_bytes)
    }

    /// Whether this guard actually enforces a limit.
    #[must_use]
    pub fn is_enforced(&self) -> bool {
        self.limit_bytes.unwrap_or(0) > 0
    }

    /// Number of RSS samples taken so far (interval gating observable in tests).
    #[must_use]
    pub fn samples(&self) -> u64 {
        self.samples
    }

    /// Enforce the memory limit: sample RSS (at most once per interval) and
    /// fail with a clear message when the process exceeds `limit_bytes`.
    pub fn check(&mut self) -> Result<()> {
        // None / 0 = unlimited: never sample, never error.
        let Some(limit) = self.limit_bytes.filter(|&l| l > 0) else {
            return Ok(());
        };

        // Interval gate: between samples this is one `Instant::elapsed()`.
        if let Some(last) = self.last_check
            && last.elapsed() < self.check_interval
        {
            return Ok(());
        }
        self.last_check = Some(Instant::now());
        self.samples += 1;

        // Unknown RSS (unsupported platform / failed sample) => cannot enforce.
        let Some(rss) = current_rss_bytes() else {
            return Ok(());
        };

        if rss > limit {
            return Err(crate::Error::reasoning(format!(
                "{}: RSS {} MB > max_memory_mb {} MB (raise reasoning.max_memory_mb or reduce ontology scope)",
                crate::error::MEMORY_LIMIT_MESSAGE_PREFIX,
                rss / BYTES_PER_MB,
                limit / BYTES_PER_MB,
            )));
        }
        Ok(())
    }
}

impl Default for MemoryGuard {
    /// Unlimited guard (the safe default when no limit is configured).
    fn default() -> Self {
        Self::new(None)
    }
}

/// Memory usage snapshot
#[derive(Debug, Clone)]
pub struct MemorySnapshot {
    /// Total heap allocated memory in bytes
    pub heap_allocated: usize,
    /// Cache memory usage in bytes
    pub cache_size: usize,
    /// Reasoning state memory in bytes
    pub reasoning_state_size: usize,
    /// System available memory in bytes
    pub system_available: usize,
    /// Timestamp of snapshot
    pub timestamp: Instant,
}

impl MemorySnapshot {
    /// Get total memory usage in bytes
    #[must_use]
    pub fn total_used(&self) -> usize {
        self.heap_allocated + self.cache_size + self.reasoning_state_size
    }

    /// Get total memory usage in megabytes
    #[must_use]
    pub fn total_used_mb(&self) -> f64 {
        self.total_used() as f64 / (1024.0 * 1024.0)
    }

    /// Get system available memory in megabytes
    #[must_use]
    pub fn system_available_mb(&self) -> f64 {
        self.system_available as f64 / (1024.0 * 1024.0)
    }
}

/// Memory tracker with platform-specific implementations
#[derive(Debug)]
pub struct MemoryTracker {
    snapshots: RwLock<Vec<MemorySnapshot>>,
    max_snapshots: usize,
}

impl MemoryTracker {
    /// Create a new memory tracker
    #[must_use]
    pub fn new(max_snapshots: usize) -> Self {
        Self {
            snapshots: RwLock::new(Vec::new()),
            max_snapshots,
        }
    }

    /// Take a memory snapshot
    pub fn snapshot(
        &self,
        cache_size: usize,
        reasoning_state_size: usize,
    ) -> Result<MemorySnapshot> {
        let snapshot = MemorySnapshot {
            heap_allocated: Self::get_heap_allocated(),
            cache_size,
            reasoning_state_size,
            system_available: Self::get_system_available_memory(),
            timestamp: Instant::now(),
        };

        let mut snapshots = write_lock(&self.snapshots, "performance: snapshot")?;
        snapshots.push(snapshot.clone());

        // Keep only the most recent snapshots
        if snapshots.len() > self.max_snapshots {
            snapshots.remove(0);
        }

        Ok(snapshot)
    }

    /// Get heap allocated memory in bytes (process RSS; `0` when unknown).
    ///
    /// Thin wrapper over [`current_rss_bytes`] kept for the existing
    /// `MemoryTracker::snapshot` call sites.
    fn get_heap_allocated() -> usize {
        current_rss_bytes().unwrap_or(0)
    }

    /// Get system available memory in bytes
    #[cfg(target_os = "linux")]
    fn get_system_available_memory() -> usize {
        use std::fs;

        if let Ok(meminfo) = fs::read_to_string("/proc/meminfo") {
            for line in meminfo.lines() {
                if line.starts_with("MemAvailable:")
                    && let Some(value) = line.split_whitespace().nth(1)
                    && let Ok(kb) = value.parse::<usize>()
                {
                    return kb * 1024; // Convert KB to bytes
                }
            }
        }
        0
    }

    #[cfg(target_os = "macos")]
    fn get_system_available_memory() -> usize {
        use std::sync::LazyLock;

        // Direct `host_statistics64` syscall — the previous implementation
        // forked `vm_stat` per snapshot (a subprocess + text parsing, a cost
        // paid on macOS only: exactly the platform-parity hazard this crate
        // no longer allows). The host port is a process-lifetime resource:
        // resolve it once so no mach send right leaks per call.
        static HOST_PORT: LazyLock<libc::mach_port_t> = LazyLock::new(|| unsafe {
            // libc deprecates `mach_host_self` in favour of the `mach2`
            // crate, but mach2 (≤ 0.8) does not bind the `HOST_VM_INFO64`
            // flavour constant — so the whole query stays on libc: one cached
            // call at first use, never in a hot loop.
            #[allow(deprecated)]
            libc::mach_host_self()
        });

        let mut stats: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
        let mut count: libc::mach_msg_type_number_t = libc::HOST_VM_INFO64_COUNT;
        let kr = unsafe {
            libc::host_statistics64(
                *HOST_PORT,
                libc::HOST_VM_INFO64,
                std::ptr::from_mut(&mut stats).cast::<libc::integer_t>(),
                &raw mut count,
            )
        };
        if kr != libc::KERN_SUCCESS {
            return 0;
        }

        // Same formula as the old `vm_stat` parsing: (free + inactive) pages —
        // but multiplied by the *real* host page size (16 KB on Apple Silicon;
        // the old hardcoded 4096 under-reported available memory 4x there).
        let pages = u64::from(stats.free_count) + u64::from(stats.inactive_count);
        (pages as usize).saturating_mul(unsafe { libc::vm_page_size })
    }

    #[cfg(target_os = "windows")]
    fn get_system_available_memory() -> usize {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

        unsafe {
            let mut mem_status: MEMORYSTATUSEX = std::mem::zeroed();
            mem_status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;

            if GlobalMemoryStatusEx(&mut mem_status).is_ok() {
                return mem_status.ullAvailPhys as usize;
            }
        }

        0
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    fn get_system_available_memory() -> usize {
        0
    }

    /// Get all snapshots
    pub fn get_snapshots(&self) -> Result<Vec<MemorySnapshot>> {
        Ok(read_lock(&self.snapshots, "performance: get_snapshots")?.clone())
    }

    /// Get memory usage statistics
    pub fn get_stats(&self) -> Result<MemoryStats> {
        let snapshots = read_lock(&self.snapshots, "performance: get_stats")?;

        if snapshots.is_empty() {
            return Ok(MemoryStats::default());
        }

        let total_used: Vec<usize> = snapshots.iter().map(MemorySnapshot::total_used).collect();
        let heap_allocated: Vec<usize> = snapshots.iter().map(|s| s.heap_allocated).collect();
        let cache_sizes: Vec<usize> = snapshots.iter().map(|s| s.cache_size).collect();

        Ok(MemoryStats {
            current_total_mb: snapshots.last().map_or(0.0, MemorySnapshot::total_used_mb),
            peak_total_mb: total_used.iter().max().copied().unwrap_or(0) as f64 / (1024.0 * 1024.0),
            avg_total_mb: (total_used.iter().sum::<usize>() as f64 / total_used.len() as f64)
                / (1024.0 * 1024.0),
            current_heap_mb: snapshots
                .last()
                .map_or(0.0, |s| s.heap_allocated as f64 / (1024.0 * 1024.0)),
            peak_heap_mb: heap_allocated.iter().max().copied().unwrap_or(0) as f64
                / (1024.0 * 1024.0),
            current_cache_mb: snapshots
                .last()
                .map_or(0.0, |s| s.cache_size as f64 / (1024.0 * 1024.0)),
            peak_cache_mb: cache_sizes.iter().max().copied().unwrap_or(0) as f64
                / (1024.0 * 1024.0),
            system_available_mb: snapshots
                .last()
                .map_or(0.0, MemorySnapshot::system_available_mb),
        })
    }

    /// Get system available memory in bytes (public helper)
    ///
    /// Returns the amount of available system memory. Falls back to 1GB if unavailable.
    #[must_use]
    pub fn query_system_available_memory() -> usize {
        Self::get_system_available_memory()
    }

    /// Clear all snapshots
    pub fn clear(&self) -> Result<()> {
        write_lock(&self.snapshots, "performance: clear")?.clear();
        Ok(())
    }
}

impl Default for MemoryTracker {
    fn default() -> Self {
        Self::new(1000)
    }
}

/// Memory usage statistics
#[derive(Debug, Clone, Default)]
pub struct MemoryStats {
    pub current_total_mb: f64,
    pub peak_total_mb: f64,
    pub avg_total_mb: f64,
    pub current_heap_mb: f64,
    pub peak_heap_mb: f64,
    pub current_cache_mb: f64,
    pub peak_cache_mb: f64,
    pub system_available_mb: f64,
}

/// Query execution timing information
#[derive(Debug, Clone)]
pub struct QueryTiming {
    /// Total query execution time
    pub total_duration: Duration,
    /// Time spent on atom evaluation
    pub atom_evaluation_duration: Duration,
    /// Time spent on join operations
    pub join_duration: Duration,
    /// Time spent on result materialization
    pub materialization_duration: Duration,
    /// Number of atoms evaluated
    pub atoms_evaluated: usize,
    /// Number of join operations
    pub joins_performed: usize,
    /// Result set size
    pub result_size: usize,
}

impl QueryTiming {
    /// Create a new query timing record
    #[must_use]
    pub fn new(
        total_duration: Duration,
        atom_evaluation_duration: Duration,
        join_duration: Duration,
        materialization_duration: Duration,
        atoms_evaluated: usize,
        joins_performed: usize,
        result_size: usize,
    ) -> Self {
        Self {
            total_duration,
            atom_evaluation_duration,
            join_duration,
            materialization_duration,
            atoms_evaluated,
            joins_performed,
            result_size,
        }
    }

    /// Get average time per atom in microseconds
    #[must_use]
    pub fn avg_time_per_atom_us(&self) -> f64 {
        if self.atoms_evaluated == 0 {
            return 0.0;
        }
        self.atom_evaluation_duration.as_micros() as f64 / self.atoms_evaluated as f64
    }

    /// Get average time per join in microseconds
    #[must_use]
    pub fn avg_time_per_join_us(&self) -> f64 {
        if self.joins_performed == 0 {
            return 0.0;
        }
        self.join_duration.as_micros() as f64 / self.joins_performed as f64
    }
}

/// Query profiler that tracks execution timing
#[derive(Debug)]
pub struct QueryProfiler {
    timings: RwLock<Vec<QueryTiming>>,
    max_timings: usize,
}

impl QueryProfiler {
    /// Create a new query profiler
    #[must_use]
    pub fn new(max_timings: usize) -> Self {
        Self {
            timings: RwLock::new(Vec::new()),
            max_timings,
        }
    }

    /// Record a query timing
    pub fn record(&self, timing: QueryTiming) -> Result<()> {
        let mut timings = write_lock(&self.timings, "performance: record")?;
        timings.push(timing);

        // Keep only the most recent timings
        if timings.len() > self.max_timings {
            timings.remove(0);
        }
        Ok(())
    }

    /// Get all timings
    pub fn get_timings(&self) -> Result<Vec<QueryTiming>> {
        Ok(read_lock(&self.timings, "performance: get_timings")?.clone())
    }

    /// Get profiling statistics
    pub fn get_stats(&self) -> Result<QueryProfilingStats> {
        let timings = read_lock(&self.timings, "performance: get_stats")?;

        if timings.is_empty() {
            return Ok(QueryProfilingStats::default());
        }

        let total_durations: Vec<Duration> = timings.iter().map(|t| t.total_duration).collect();
        let atom_durations: Vec<Duration> =
            timings.iter().map(|t| t.atom_evaluation_duration).collect();
        let join_durations: Vec<Duration> = timings.iter().map(|t| t.join_duration).collect();

        Ok(QueryProfilingStats {
            total_queries: timings.len(),
            avg_total_duration_ms: Self::avg_duration_ms(&total_durations),
            avg_atom_evaluation_ms: Self::avg_duration_ms(&atom_durations),
            avg_join_duration_ms: Self::avg_duration_ms(&join_durations),
            slowest_query_ms: total_durations
                .iter()
                .max()
                .map_or(0.0, |d| d.as_millis() as f64),
            fastest_query_ms: total_durations
                .iter()
                .min()
                .map_or(0.0, |d| d.as_millis() as f64),
            total_atoms_evaluated: timings.iter().map(|t| t.atoms_evaluated).sum(),
            total_joins_performed: timings.iter().map(|t| t.joins_performed).sum(),
        })
    }

    fn avg_duration_ms(durations: &[Duration]) -> f64 {
        if durations.is_empty() {
            return 0.0;
        }
        let total_ms: u128 = durations.iter().map(std::time::Duration::as_millis).sum();
        total_ms as f64 / durations.len() as f64
    }

    /// Clear all timings
    pub fn clear(&self) -> Result<()> {
        write_lock(&self.timings, "performance: clear")?.clear();
        Ok(())
    }
}

impl Default for QueryProfiler {
    fn default() -> Self {
        Self::new(1000)
    }
}

/// Query profiling statistics
#[derive(Debug, Clone, Default)]
pub struct QueryProfilingStats {
    pub total_queries: usize,
    pub avg_total_duration_ms: f64,
    pub avg_atom_evaluation_ms: f64,
    pub avg_join_duration_ms: f64,
    pub slowest_query_ms: f64,
    pub fastest_query_ms: f64,
    pub total_atoms_evaluated: usize,
    pub total_joins_performed: usize,
}

/// Performance monitor that coordinates all monitoring components
#[derive(Debug)]
pub struct PerformanceMonitor {
    memory_tracker: MemoryTracker,
    query_profiler: QueryProfiler,
    enabled: bool,
}

impl PerformanceMonitor {
    /// Create a new performance monitor
    #[must_use]
    pub fn new(enabled: bool) -> Self {
        Self {
            memory_tracker: MemoryTracker::default(),
            query_profiler: QueryProfiler::default(),
            enabled,
        }
    }

    /// Check if monitoring is enabled
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Enable monitoring
    pub fn enable(&mut self) {
        self.enabled = true;
    }

    /// Disable monitoring
    pub fn disable(&mut self) {
        self.enabled = false;
    }

    /// Take a memory snapshot
    pub fn snapshot_memory(
        &self,
        cache_size: usize,
        reasoning_state_size: usize,
    ) -> Result<Option<MemorySnapshot>> {
        if !self.enabled {
            return Ok(None);
        }
        Ok(Some(
            self.memory_tracker
                .snapshot(cache_size, reasoning_state_size)?,
        ))
    }

    /// Record query timing
    pub fn record_query_timing(&self, timing: QueryTiming) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        self.query_profiler.record(timing)
    }

    /// Get memory tracker
    #[must_use]
    pub fn memory_tracker(&self) -> &MemoryTracker {
        &self.memory_tracker
    }

    /// Get query profiler
    #[must_use]
    pub fn query_profiler(&self) -> &QueryProfiler {
        &self.query_profiler
    }

    /// Get comprehensive performance report
    pub fn get_report(&self) -> Result<PerformanceReport> {
        Ok(PerformanceReport {
            memory_stats: self.memory_tracker.get_stats()?,
            query_stats: self.query_profiler.get_stats()?,
        })
    }

    /// Clear all monitoring data
    pub fn clear(&self) -> Result<()> {
        self.memory_tracker.clear()?;
        self.query_profiler.clear()?;
        Ok(())
    }
}

impl Default for PerformanceMonitor {
    fn default() -> Self {
        Self::new(true)
    }
}

/// Comprehensive performance report
#[derive(Debug, Clone)]
pub struct PerformanceReport {
    pub memory_stats: MemoryStats,
    pub query_stats: QueryProfilingStats,
}

impl PerformanceReport {
    /// Format as human-readable string
    #[must_use]
    pub fn format(&self) -> String {
        format!(
            "Performance Report:\n\
             Memory:\n\
             - Current Total: {:.2} MB (Peak: {:.2} MB, Avg: {:.2} MB)\n\
             - Heap: {:.2} MB (Peak: {:.2} MB)\n\
             - Cache: {:.2} MB (Peak: {:.2} MB)\n\
             - System Available: {:.2} MB\n\
             Query Profiling:\n\
             - Total Queries: {}\n\
             - Avg Total Duration: {:.2} ms\n\
             - Avg Atom Evaluation: {:.2} ms\n\
             - Avg Join Duration: {:.2} ms\n\
             - Slowest Query: {:.2} ms\n\
             - Fastest Query: {:.2} ms\n\
             - Total Atoms Evaluated: {}\n\
             - Total Joins Performed: {}",
            self.memory_stats.current_total_mb,
            self.memory_stats.peak_total_mb,
            self.memory_stats.avg_total_mb,
            self.memory_stats.current_heap_mb,
            self.memory_stats.peak_heap_mb,
            self.memory_stats.current_cache_mb,
            self.memory_stats.peak_cache_mb,
            self.memory_stats.system_available_mb,
            self.query_stats.total_queries,
            self.query_stats.avg_total_duration_ms,
            self.query_stats.avg_atom_evaluation_ms,
            self.query_stats.avg_join_duration_ms,
            self.query_stats.slowest_query_ms,
            self.query_stats.fastest_query_ms,
            self.query_stats.total_atoms_evaluated,
            self.query_stats.total_joins_performed,
        )
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Phase 5.4 — Pre-warmed reasoning context
// ─────────────────────────────────────────────────────────────────────────────

/// Pre-warmed reasoning context for zero-latency server-mode queries.
///
/// `WarmContext::new()` eagerly classifies the ontology and builds reverse
/// indexes for O(1) subclass lookups. All `query_*` methods operate on the
/// cached in-memory structures without actor round-trips.
pub struct WarmContext {
    service: std::sync::Arc<crate::reasoning::ReasoningService>,
    /// Forward: class → direct/indirect superclasses
    classification: std::sync::Arc<crate::reasoning::ClassificationResult>,
    /// Reverse: class → all subclasses (built from the forward index)
    subclass_index: std::collections::HashMap<
        crate::ontology::ClassExpression,
        std::collections::HashSet<crate::ontology::ClassExpression>,
    >,
    /// When this context was warmed
    warmed_at: Instant,
}

impl WarmContext {
    /// Warm the context — classifies the ontology and builds all indexes.
    ///
    /// This is the expensive call; all subsequent `query_*` methods are O(1).
    pub async fn new(
        service: std::sync::Arc<crate::reasoning::ReasoningService>,
    ) -> crate::Result<Self> {
        let start = Instant::now();
        let classification = std::sync::Arc::new(service.classify().await?);

        // Build reverse subclass index from the forward superclass hierarchy.
        let mut subclass_index: std::collections::HashMap<
            crate::ontology::ClassExpression,
            std::collections::HashSet<crate::ontology::ClassExpression>,
        > = std::collections::HashMap::new();
        for (subclass, superclasses) in &classification.hierarchy {
            for superclass in superclasses {
                subclass_index
                    .entry(superclass.clone())
                    .or_default()
                    .insert(subclass.clone());
            }
        }

        log::info!(
            "WarmContext: warmed in {:?} ({} classes indexed)",
            start.elapsed(),
            classification.hierarchy.len()
        );

        Ok(Self {
            service,
            classification,
            subclass_index,
            warmed_at: start,
        })
    }

    /// Get all superclasses of a class (O(1) lookup).
    #[must_use]
    pub fn get_superclasses(
        &self,
        class: &crate::ontology::ClassExpression,
    ) -> &std::collections::HashSet<crate::ontology::ClassExpression> {
        static EMPTY: std::sync::LazyLock<
            std::collections::HashSet<crate::ontology::ClassExpression>,
        > = std::sync::LazyLock::new(std::collections::HashSet::new);
        self.classification.hierarchy.get(class).unwrap_or(&*EMPTY)
    }

    /// Get all subclasses of a class (O(1) lookup via reverse index).
    #[must_use]
    pub fn get_subclasses(
        &self,
        class: &crate::ontology::ClassExpression,
    ) -> &std::collections::HashSet<crate::ontology::ClassExpression> {
        static EMPTY: std::sync::LazyLock<
            std::collections::HashSet<crate::ontology::ClassExpression>,
        > = std::sync::LazyLock::new(std::collections::HashSet::new);
        self.subclass_index.get(class).unwrap_or(&*EMPTY)
    }

    /// Check if `subclass ⊑ superclass` (O(1) lookup).
    #[must_use]
    pub fn is_subsumed_by(
        &self,
        subclass: &crate::ontology::ClassExpression,
        superclass: &crate::ontology::ClassExpression,
    ) -> bool {
        if subclass == superclass {
            return true;
        }
        self.get_superclasses(subclass).contains(superclass)
    }

    /// Get the full classification result.
    #[must_use]
    pub fn classification(&self) -> &crate::reasoning::ClassificationResult {
        &self.classification
    }

    /// Get the age of this warm context.
    #[must_use]
    pub fn age(&self) -> Duration {
        self.warmed_at.elapsed()
    }

    /// Re-warm — re-classify and rebuild all indexes.
    ///
    /// Call this after ontology mutations to keep the cached indexes
    /// consistent with the current ontology state.
    pub async fn re_warm(&mut self) -> crate::Result<()> {
        *self = Self::new(std::sync::Arc::clone(&self.service)).await?;
        Ok(())
    }

    /// Delegate queries to the underlying service (for queries not served by the warm cache).
    #[must_use]
    pub fn service(&self) -> &std::sync::Arc<crate::reasoning::ReasoningService> {
        &self.service
    }
}

impl std::fmt::Debug for WarmContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WarmContext")
            .field("class_count", &self.classification.hierarchy.len())
            .field("age_secs", &self.warmed_at.elapsed().as_secs())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_memory_snapshot() {
        let snapshot = MemorySnapshot {
            heap_allocated: 1024 * 1024 * 10,      // 10 MB
            cache_size: 1024 * 1024 * 2,           // 2 MB
            reasoning_state_size: 1024 * 1024 * 3, // 3 MB
            system_available: 1024 * 1024 * 1024,  // 1 GB
            timestamp: Instant::now(),
        };

        assert_eq!(snapshot.total_used(), 1024 * 1024 * 15); // 15 MB
        assert!((snapshot.total_used_mb() - 15.0).abs() < 0.01);
    }

    #[test]
    fn test_memory_tracker() {
        let tracker = MemoryTracker::new(10);

        // Take some snapshots
        tracker
            .snapshot(1024 * 1024, 512 * 1024)
            .expect("Snapshot should succeed");
        tracker
            .snapshot(2048 * 1024, 1024 * 1024)
            .expect("Snapshot should succeed");
        tracker
            .snapshot(3072 * 1024, 1536 * 1024)
            .expect("Snapshot should succeed");

        let snapshots = tracker
            .get_snapshots()
            .expect("Getting snapshots should succeed");
        assert_eq!(snapshots.len(), 3);

        let stats = tracker.get_stats().expect("Getting stats should succeed");
        assert!(stats.peak_total_mb > 0.0);
    }

    #[test]
    fn test_query_timing() {
        let timing = QueryTiming::new(
            Duration::from_millis(100),
            Duration::from_millis(50),
            Duration::from_millis(30),
            Duration::from_millis(20),
            10,
            5,
            100,
        );

        assert_eq!(timing.atoms_evaluated, 10);
        assert_eq!(timing.joins_performed, 5);
        assert!(timing.avg_time_per_atom_us() > 0.0);
        assert!(timing.avg_time_per_join_us() > 0.0);
    }

    #[test]
    fn test_query_profiler() {
        let profiler = QueryProfiler::new(10);

        // Record some timings
        profiler
            .record(QueryTiming::new(
                Duration::from_millis(100),
                Duration::from_millis(50),
                Duration::from_millis(30),
                Duration::from_millis(20),
                10,
                5,
                100,
            ))
            .expect("Recording query timing should succeed");

        profiler
            .record(QueryTiming::new(
                Duration::from_millis(200),
                Duration::from_millis(100),
                Duration::from_millis(60),
                Duration::from_millis(40),
                20,
                10,
                200,
            ))
            .expect("Recording query timing should succeed");

        let stats = profiler.get_stats().expect("Getting stats should succeed");
        assert_eq!(stats.total_queries, 2);
        assert!(stats.avg_total_duration_ms > 0.0);
        assert!(stats.slowest_query_ms >= stats.fastest_query_ms);
    }

    #[test]
    fn test_performance_monitor() {
        let mut monitor = PerformanceMonitor::new(true);
        assert!(monitor.is_enabled());

        // Take memory snapshot
        let snapshot = monitor
            .snapshot_memory(1024 * 1024, 512 * 1024)
            .expect("Snapshot should succeed");
        assert!(snapshot.is_some());

        // Record query timing
        monitor
            .record_query_timing(QueryTiming::new(
                Duration::from_millis(100),
                Duration::from_millis(50),
                Duration::from_millis(30),
                Duration::from_millis(20),
                10,
                5,
                100,
            ))
            .expect("Recording query timing should succeed");

        // Get report
        let report = monitor.get_report().expect("Getting report should succeed");
        assert_eq!(report.query_stats.total_queries, 1);

        // Test disable
        monitor.disable();
        assert!(!monitor.is_enabled());
        let snapshot = monitor
            .snapshot_memory(1024 * 1024, 512 * 1024)
            .expect("Snapshot should succeed");
        assert!(snapshot.is_none());
    }

    #[test]
    fn test_performance_report_format() {
        let report = PerformanceReport {
            memory_stats: MemoryStats {
                current_total_mb: 15.0,
                peak_total_mb: 20.0,
                avg_total_mb: 17.5,
                current_heap_mb: 10.0,
                peak_heap_mb: 12.0,
                current_cache_mb: 5.0,
                peak_cache_mb: 8.0,
                system_available_mb: 1024.0,
            },
            query_stats: QueryProfilingStats {
                total_queries: 100,
                avg_total_duration_ms: 50.0,
                avg_atom_evaluation_ms: 25.0,
                avg_join_duration_ms: 15.0,
                slowest_query_ms: 200.0,
                fastest_query_ms: 10.0,
                total_atoms_evaluated: 1000,
                total_joins_performed: 500,
            },
        };

        let formatted = report.format();
        assert!(formatted.contains("Performance Report"));
        assert!(formatted.contains("15.00 MB"));
        assert!(formatted.contains("100"));
    }

    // ── MemoryGuard ──────────────────────────────────────────────────────────

    #[test]
    fn current_rss_bytes_is_plausible_when_available() {
        // Supported platforms (Linux/macOS/Windows) must report a non-zero RSS;
        // anywhere else the sampler is documented to return None.
        if let Some(rss) = current_rss_bytes() {
            assert!(rss > 0, "RSS sample must be positive, got {rss}");
            assert!(
                rss > 1024 * 1024,
                "a running Rust test process must use > 1 MB, got {rss} bytes"
            );
        }
    }

    #[test]
    fn current_rss_bytes_is_sane_and_stable() {
        // Sane upper bound: no plausible test process reaches 1 TB of RSS.
        // (Skipped on platforms where the sampler is documented to return None.)
        let Some(first) = current_rss_bytes() else {
            return;
        };
        assert!(
            first < 1024 * 1024 * 1024 * 1024,
            "RSS must stay below 1 TB, got {first} bytes"
        );
        // Two back-to-back samples of the same process must agree within a
        // factor of 2 (microseconds apart — a parser/FFI mix-up would be off
        // by orders of magnitude, e.g. KB vs bytes).
        let second = current_rss_bytes().expect("second sample must not fail");
        let (lo, hi) = (first.min(second), first.max(second));
        assert!(
            hi <= lo.saturating_mul(2),
            "consecutive RSS samples must be within 2x, got {first} vs {second}"
        );
    }

    /// Cross-platform regression guard for the F4 profile finding: the macOS
    /// sampler used to fork `ps -o rss=` per sample (≈ 1–3 ms each ⇒ ≥ 200 ms
    /// for 200 samples) while Linux/Windows sample via direct APIs. Whatever
    /// the platform, 200 samples must finish far below that; 100 ms leaves
    /// over 500× headroom for a direct path (file read / syscall) while still
    /// failing loudly if a subprocess ever comes back. Platforms where the
    /// sampler is documented to return `None` skip the timing.
    #[test]
    fn current_rss_bytes_is_direct_api_not_ps_subprocess() {
        if current_rss_bytes().is_none() {
            return; // unsupported platform: nothing to time
        }
        let start = Instant::now();
        for _ in 0..200 {
            let rss = current_rss_bytes().expect("RSS sample must succeed");
            assert!(rss > 1024 * 1024, "sample must be > 1 MB, got {rss}");
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(100),
            "200 RSS samples took {elapsed:?} — sampler must not spawn subprocesses"
        );
    }

    #[test]
    fn default_check_interval_is_300ms() {
        // The documented cadence: an over-cap abort lands within 300 ms of the
        // overrun (cheap now that every sampler is a direct API call).
        assert_eq!(DEFAULT_CHECK_INTERVAL, Duration::from_millis(300));
        let guard = MemoryGuard::new(Some(1));
        assert_eq!(guard.check_interval, DEFAULT_CHECK_INTERVAL);
    }

    #[test]
    fn system_available_memory_query_is_subprocess_free() {
        // 100 direct queries (procfs read / `host_statistics64` / Win32 call
        // are µs each). The historical macOS path forked `vm_stat` per query
        // (≈ 3–5 ms ⇒ ≥ 300 ms for 100) — that must never come back.
        let start = Instant::now();
        for _ in 0..100 {
            let _ = MemoryTracker::query_system_available_memory();
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(200),
            "100 system-available queries took {elapsed:?} — sampler must not spawn subprocesses"
        );
    }

    #[test]
    fn memory_guard_tiny_limit_errors() {
        // 1 byte: any real process RSS exceeds it, so the first check fails.
        let mut guard = MemoryGuard::new(Some(1));
        let err = guard
            .check()
            .expect_err("1-byte limit must abort with an error");
        let msg = err.to_string();
        assert!(
            msg.contains(crate::error::MEMORY_LIMIT_MESSAGE_PREFIX),
            "error must start from the shared memory-limit prefix, got: {msg}"
        );
        assert!(
            msg.contains("max_memory_mb"),
            "error must mention the config knob, got: {msg}"
        );
        assert_eq!(guard.samples(), 1);
    }

    #[test]
    fn memory_guard_some_one_mb_errors_on_any_real_process() {
        // `max_memory_mb = 1` (the integration-test scenario): RSS of a live
        // process is always > 1 MB, so this must be a graceful Err, not a kill.
        let mut guard = MemoryGuard::from_max_memory_mb(Some(1));
        assert!(guard.is_enforced());
        assert!(guard.check().is_err());
    }

    #[test]
    fn memory_guard_unlimited_never_errors() {
        // None = unlimited.
        let mut unlimited = MemoryGuard::from_max_memory_mb(None);
        assert!(!unlimited.is_enforced());
        for _ in 0..100 {
            unlimited.check().expect("None must never error");
        }
        assert_eq!(unlimited.samples(), 0, "unlimited guard must not sample");

        // Some(0) = unlimited (normalised to None).
        let mut zero = MemoryGuard::from_max_memory_mb(Some(0));
        assert!(!zero.is_enforced());
        for _ in 0..100 {
            zero.check().expect("0 must never error");
        }
        assert_eq!(zero.samples(), 0, "0 MB guard must not sample");
    }

    #[test]
    fn memory_guard_sane_limit_passes_on_this_process() {
        // 1 TB: no test process reaches it, so checks must keep succeeding.
        let mut guard = MemoryGuard::from_max_memory_mb(Some(1024 * 1024));
        for _ in 0..10 {
            guard.check().expect("sane limit must not error");
        }
    }

    /// Interval-gating invariants of [`MemoryGuard::check`] — deterministic.
    ///
    /// This test was the repo's one load-flaky test (ISSUE.md residuals):
    /// the original took a sample at t0 and then required **50 further
    /// `check()` calls to all complete within a 200 ms wall-clock window**,
    /// followed by `thread::sleep(interval + 50 ms)` to reopen the gate.
    /// Any scheduling/system stall ≥ 200 ms between the first sample and the
    /// gated loop (parallel test threads, CI host jitter, memory pressure,
    /// a frozen VM) — however unlikely on an idle machine — let
    /// `last_check.elapsed()` cross the interval, so `check()` *correctly*
    /// re-sampled and the loop panicked with `gated check must not
    /// re-sample`. The assertion never depended on *how long* the window is,
    /// only on *whether* it has elapsed — so the wall-clock dependence is
    /// removed without weakening any asserted invariant:
    ///
    /// 1. inside an open window, no `check()` samples (window = 1 h here;
    ///    the gated loop runs in microseconds, so only an hour-long stall —
    ///    not scheduling jitter — could open it mid-loop);
    /// 2. once the window *has* elapsed, the next `check()` samples exactly
    ///    once more. "Elapsed" is produced by backdating the recorded
    ///    sample — precisely the state an ≥ interval stall (the historical
    ///    flake trigger) leaves behind, and the state real time reaches after
    ///    the interval — instead of sleeping through it: `check()` only
    ///    evaluates `last_check.elapsed()` against `check_interval`, so this
    ///    is the same computation on the same monotonic clock, reached with
    ///    no race and no arbitrary sleep;
    /// 3. a freshly taken sample gates again immediately (the gate is a pure
    ///    function of elapsed-vs-interval, never of call order);
    /// 4. real elapsed time also opens the gate — verified by a bounded
    ///    monotone poll of the guard's own condition (not a fixed sleep):
    ///    once `elapsed >= interval` holds it can never become false again,
    ///    so the subsequent `check()` must sample.
    #[test]
    fn memory_guard_interval_gates_sampling() {
        // ── 1. an interval that has not elapsed gates every check ─────────
        // One hour: the first-sample → 50-checks sequence takes microseconds,
        // so the window cannot be opened by scheduling on any real run.
        let mut guard = MemoryGuard::with_interval(Some(1), Duration::from_secs(3600));

        // First check always samples (last_check starts as None).
        assert!(guard.check().is_err());
        assert_eq!(guard.samples(), 1);

        // Within the interval: no new sample, no error (RSS is over the limit
        // but the guard is gated).
        for _ in 0..50 {
            guard.check().expect("gated check must not re-sample");
        }
        assert_eq!(guard.samples(), 1, "sampling must be interval-gated");

        // ── 2. an elapsed interval re-opens the gate (old flake, made in-test)
        // Shorten the window so "elapsed" can be produced without an
        // hour-long wait, then backdate the recorded sample past it — the
        // exact state a ≥ interval stall between sample and gated loop used
        // to create (and that real time creates after the window). The next
        // check must sample — and fail again, since RSS > 1 byte.
        let interval = Duration::from_millis(200);
        guard.check_interval = interval;
        guard.last_check = Some(
            Instant::now()
                .checked_sub(interval + Duration::from_millis(50))
                .expect("monotonic clock must predate a 250 ms backdate"),
        );
        assert!(
            guard.check().is_err(),
            "a window that has elapsed must take a fresh sample"
        );
        assert_eq!(guard.samples(), 2, "the elapsed window must reopen once");

        // ── 3. a freshly taken sample is gated again immediately ──────────
        guard
            .check()
            .expect("just-sampled state must be gated again");
        assert_eq!(guard.samples(), 2, "fresh samples must not accumulate");

        // ── 4. real elapsed time opens the gate too (bounded poll, no sleep)
        // Fresh guard with a 1 ms window: wait until the guard's own gating
        // condition flips (`last_check.elapsed() >= interval`), with a hard
        // bound that fails loudly. The condition is monotone — once true it
        // can never become false — so there is no race after the loop: the
        // next check must sample.
        let mut live = MemoryGuard::with_interval(Some(1), Duration::from_millis(1));
        assert!(live.check().is_err());
        assert_eq!(live.samples(), 1);
        let deadline = Instant::now() + Duration::from_secs(5);
        while live
            .last_check
            .is_some_and(|last| last.elapsed() < Duration::from_millis(1))
        {
            assert!(
                Instant::now() < deadline,
                "monotonic clock must advance past a 1 ms interval"
            );
            std::thread::yield_now();
        }
        assert!(live.check().is_err(), "real elapsed time must re-sample");
        assert_eq!(live.samples(), 2);
    }

    #[test]
    fn memory_guard_default_is_unlimited() {
        let guard = MemoryGuard::default();
        assert!(!guard.is_enforced());
        assert_eq!(guard.samples(), 0);
    }
}
