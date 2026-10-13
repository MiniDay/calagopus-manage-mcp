//! Test-only helpers.
//!
//! Tests that touch the filesystem use a scratch directory inside the crate's own
//! `target/` tree rather than the process temp directory: `target/` is unambiguously
//! writable wherever the crate can be built, while `%TEMP%` is not guaranteed to be
//! (restricted tokens and container images routinely deny it).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Create a fresh, uniquely named scratch directory.
pub fn scratch_dir(label: &str) -> PathBuf {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("test-scratch");
    let unique = format!(
        "{label}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    );
    let dir = base.join(unique);
    std::fs::create_dir_all(&dir).expect("could not create a test scratch directory");
    dir
}
