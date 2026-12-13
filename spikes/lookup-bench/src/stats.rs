//! Samples, percentiles and the CSV the runs share. Also counts allocations.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    io::Write,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Duration,
};

pub struct Counting;

static ALLOCATED: AtomicU64 = AtomicU64::new(0);
static FREED: AtomicU64 = AtomicU64::new(0);
static CALLS: AtomicU64 = AtomicU64::new(0);

// SAFETY: forwards every call to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATED.fetch_add(layout.size() as u64, Relaxed);
        CALLS.fetch_add(1, Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        FREED.fetch_add(layout.size() as u64, Relaxed);
        unsafe { System.dealloc(pointer, layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOCATED.fetch_add(size as u64, Relaxed);
        FREED.fetch_add(layout.size() as u64, Relaxed);
        CALLS.fetch_add(1, Relaxed);
        unsafe { System.realloc(pointer, layout, size) }
    }
}

/// Bytes requested and not yet freed, process-wide.
pub fn live() -> i64 {
    ALLOCATED.load(Relaxed) as i64 - FREED.load(Relaxed) as i64
}

/// (allocations, bytes) so far, process-wide.
pub fn allocations() -> (u64, u64) {
    (CALLS.load(Relaxed), ALLOCATED.load(Relaxed))
}

pub fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1e3
}

/// One CSV line per sample: `case,variant,metric,value`.
pub struct Log(std::fs::File);

impl Log {
    pub fn create(path: &str) -> Self {
        let mut file = std::fs::File::create(path).unwrap();
        writeln!(file, "case,variant,metric,value").unwrap();
        Self(file)
    }

    pub fn add(&mut self, case: &str, variant: &str, metric: &str, value: f64) {
        assert!(!case.contains(',') && !variant.contains(','));
        writeln!(self.0, "{case},{variant},{metric},{value}").unwrap();
    }
}

/// Nearest-rank percentile of sorted values.
pub fn percentile(sorted: &[f64], of: f64) -> f64 {
    let rank = (of / 100.0 * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

#[cfg(test)]
#[test]
fn percentiles_use_the_nearest_rank() {
    let values: Vec<f64> = (1..=20).map(f64::from).collect();
    assert_eq!(percentile(&values, 50.0), 10.0);
    assert_eq!(percentile(&values, 95.0), 19.0);
    assert_eq!(percentile(&[7.0], 95.0), 7.0);
}
