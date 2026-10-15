//! Download and upload engines.
//!
//! Both directions mirror the *structure* of what was asked for, the way `scp -r` does:
//! pulling `/plugins` into `D:\out` produces `D:\out\plugins\…`, and pushing
//! `D:\cfg\plugins` with `remote_path="/"` produces `/plugins/…`.
//!
//! Downloads prefer the single-request `files/contents` endpoint for small files and
//! fall back to the node's signed download URL (which streams and has no size cap) for
//! large ones, or when the panel answers `413` because the file exceeds its view limit.
//!
//! Uploads use the daemon's resumable protocol — `HEAD` for the current offset, then
//! `PATCH` chunks with `Upload-Offset` / `Upload-Length` / `Upload-Complete` — exactly
//! the sequence the panel's own file manager performs.
//!
//! The `*_plan` functions resolve what a call is about to do (so `dry_run` can report it),
//! and the `run_*` functions execute it, producing a [`TransferReport`].

mod download;
mod report;
mod upload;

pub use download::*;
pub use report::*;
pub use upload::*;
