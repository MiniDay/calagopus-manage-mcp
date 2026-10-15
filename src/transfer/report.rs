//! Per-file and aggregate transfer results.

use rmcp::schemars;
use serde::{Deserialize, Serialize};

use crate::model::human_bytes;

/// How one file fared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeStatus {
    /// Transferred.
    Done,
    /// Left alone because it already existed and `overwrite` was false.
    Skipped,
    /// Failed; see `error`.
    Failed,
}

/// Per-file result.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FileOutcome {
    /// Remote path for a download, or the remote destination for an upload.
    pub remote: String,
    /// Local path involved.
    pub local: String,
    /// What happened.
    pub status: OutcomeStatus,
    /// Bytes written or read.
    pub bytes: u64,
    /// Failure text, when `status` is `failed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Aggregate result of one transfer.
#[derive(Debug, Clone, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TransferReport {
    /// One entry per file considered.
    pub outcomes: Vec<FileOutcome>,
    /// Files transferred successfully.
    pub files_done: u64,
    /// Files skipped because they already existed.
    pub files_skipped: u64,
    /// Files that failed.
    pub files_failed: u64,
    /// Total bytes transferred.
    pub bytes: u64,
    /// Anything the caller should know: limits hit, directories that could not be created.
    pub notes: Vec<String>,
}

impl TransferReport {
    pub(super) fn record(&mut self, outcome: FileOutcome) {
        match outcome.status {
            OutcomeStatus::Done => {
                self.files_done += 1;
                self.bytes += outcome.bytes;
            }
            OutcomeStatus::Skipped => self.files_skipped += 1,
            OutcomeStatus::Failed => self.files_failed += 1,
        }
        self.outcomes.push(outcome);
    }

    /// One-line summary.
    #[must_use]
    pub fn summary(&self, verb: &str) -> String {
        let mut text = format!(
            "{verb} {} file(s), {} skipped, {} failed, {}",
            self.files_done,
            self.files_skipped,
            self.files_failed,
            human_bytes(self.bytes)
        );
        if self.files_failed > 0 {
            text.push_str(" — see failed entries for details");
        }
        text
    }

    /// Keep the outcome list from swamping a tool result.
    pub fn truncate_outcomes(&mut self, limit: usize) {
        if self.outcomes.len() > limit {
            let dropped = self.outcomes.len() - limit;
            self.outcomes.truncate(limit);
            self.notes.push(format!(
                "{dropped} further file result(s) omitted from this list"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_report_summary() {
        let mut report = TransferReport::default();
        report.record(FileOutcome {
            remote: "/a".into(),
            local: "a".into(),
            status: OutcomeStatus::Done,
            bytes: 1024,
            error: None,
        });
        report.record(FileOutcome {
            remote: "/b".into(),
            local: "b".into(),
            status: OutcomeStatus::Skipped,
            bytes: 0,
            error: None,
        });
        assert_eq!(
            report.summary("Downloaded"),
            "Downloaded 1 file(s), 1 skipped, 0 failed, 1.0 KiB"
        );
    }
}
