//! Local log snapshots: where they may be written, what they are called, and the write.
//!
//! A snapshot is how an agent gets a console log that is too large for its context window
//! onto the local disk, so that `rg`, an editor or a diff can work on it afterwards. That
//! makes two things worth getting exactly right, and both policies live here rather than in
//! the tool body: the destination directory is resolved and checked through the unified
//! [`LocalSandbox`] (absolute paths are recommended; relative paths resolve against `cwd`,
//! and all destinations must stay inside the allowed directories), and the bytes on disk
//! are exactly the text handed over — one component of that text, the terminal escapes, is a
//! deliberate choice made by the tool (`strip_ansi`), not by the writer.

use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, TimeZone};

use crate::error::{PanelError, Result};
use crate::localfs::LocalSandbox;

/// Subdirectory snapshots go to when the caller does not name one.
pub const DEFAULT_SAVE_DIR: &str = "logs";
/// Longest server-name fragment kept in a file name, in characters.
///
/// Leaves the name well under every platform's limit (255 bytes) once the timestamp and
/// extension are appended, even for a name made entirely of multi-byte characters.
const MAX_STEM_CHARS: usize = 80;

/// Resolve `save_dir` through the local sandbox.
///
/// Absolute paths are used as-is; relative paths (including the default `logs` when
/// `save_dir` is blank) resolve against the process working directory (`cwd`). Either way,
/// the resolved directory must stay within the configured allowed directories after `.` and
/// `..` have been collapsed and symlinks resolved.
pub fn resolve_dir(sandbox: &LocalSandbox, save_dir: &str) -> Result<PathBuf> {
    let candidate = save_dir.trim();
    let candidate = if candidate.is_empty() {
        DEFAULT_SAVE_DIR
    } else {
        candidate
    };
    sandbox.resolve_output(candidate)
}

/// File name for a snapshot: `{server}-yyyy-mm-dd hh-mm-ss-sss.log`.
///
/// The server name comes from the panel, so it is reduced to one safe path component first:
/// separators and the characters Windows forbids become `_`, leading and trailing dots and
/// spaces are dropped, and the result is capped in length.
pub fn file_name<Tz: TimeZone>(server: &str, captured: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    format!(
        "{}-{}-{:03}.log",
        file_stem(server),
        captured.format("%Y-%m-%d %H-%M-%S"),
        captured.timestamp_subsec_millis()
    )
}

/// Capture time as RFC 3339 with the local UTC offset, e.g.
/// `2026-12-13T00:46:34.123+08:00`.
///
/// The offset is part of the stamp on purpose: a log captured on a machine in one timezone
/// can then be compared with one captured elsewhere without guessing what `00:46` meant.
pub fn captured_at<Tz: TimeZone>(captured: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    captured.to_rfc3339_opts(SecondsFormat::Millis, false)
}

/// Give the text a final newline if it lacks one.
///
/// The panel returns the last console line without its terminator. Without this, `wc -l`
/// and `rg` would see one line fewer than were captured, and a file ending mid-line makes
/// `rg --count` and editors report the last match oddly.
pub fn ensure_trailing_newline(text: &str) -> String {
    if text.is_empty() || text.ends_with('\n') {
        return text.to_string();
    }
    let mut owned = String::with_capacity(text.len() + 1);
    owned.push_str(text);
    owned.push('\n');
    owned
}

/// Write `content` as UTF-8, creating missing parent directories and replacing any existing
/// file of the same name. Returns whether a file was replaced.
pub async fn write_file(path: &Path, content: &str) -> Result<bool> {
    let existing = tokio::fs::symlink_metadata(path).await.ok();
    // A symlink is not a previous snapshot: writing through one would put the log wherever
    // it points, and a *broken* link is invisible to the containment check because it does
    // not resolve to anything.
    if existing
        .as_ref()
        .is_some_and(|metadata| metadata.file_type().is_symlink())
    {
        return Err(PanelError::Local {
            detail: format!(
                "refusing to write the snapshot: {} is a symbolic link. Remove it, or choose \
                 another `save_dir`.",
                path.display()
            ),
        });
    }
    let overwritten = existing.is_some();

    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| PanelError::Local {
                detail: format!(
                    "could not create the snapshot directory {}: {error}",
                    parent.display()
                ),
            })?;
    }
    tokio::fs::write(path, content.as_bytes())
        .await
        .map_err(|error| PanelError::Local {
            detail: format!(
                "could not write the snapshot to {}: {error}",
                path.display()
            ),
        })?;
    Ok(overwritten)
}

fn file_stem(server: &str) -> String {
    let mut cleaned = String::with_capacity(server.len());
    for character in server.chars() {
        let legal = !character.is_control()
            && !matches!(
                character,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
            );
        cleaned.push(if legal { character } else { '_' });
    }

    let trimmed =
        cleaned.trim_matches(|character: char| character == '.' || character.is_whitespace());
    let limited: String = trimmed.chars().take(MAX_STEM_CHARS).collect();
    // Truncation can leave the dot or space we just trimmed, so trim once more.
    let limited =
        limited.trim_end_matches(|character: char| character == '.' || character.is_whitespace());
    if limited.is_empty() {
        "server".to_string()
    } else {
        limited.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn captured_east8() -> DateTime<FixedOffset> {
        let offset = FixedOffset::east_opt(8 * 3600).unwrap();
        let stamp = offset
            .with_ymd_and_hms(2026, 12, 13, 0, 46, 34)
            .single()
            .unwrap();
        stamp + chrono::Duration::milliseconds(123)
    }

    #[test]
    fn names_files_with_the_local_stamp() {
        assert_eq!(
            file_name("Survival", &captured_east8()),
            "Survival-2026-12-13 00-46-34-123.log"
        );
    }

    #[test]
    fn records_the_capture_time_with_its_offset() {
        assert_eq!(
            captured_at(&captured_east8()),
            "2026-12-13T00:46:34.123+08:00"
        );
    }

    #[test]
    fn reduces_a_server_name_to_one_safe_component() {
        let captured = captured_east8();
        for hostile in [
            "../../etc/passwd",
            r"..\..\windows\system32",
            "a/b:c*d?e\"f<g>h|i",
            "CON",
        ] {
            let name = file_name(hostile, &captured);
            assert!(!name.contains('/'), "separator kept in {name}");
            assert!(!name.contains('\\'), "separator kept in {name}");
            assert!(
                !name.starts_with('.'),
                "a leading dot would hide the file: {name}"
            );
            assert!(name.ends_with(".log"), "{name}");
        }
    }

    #[test]
    fn falls_back_to_a_default_stem() {
        let captured = captured_east8();
        assert!(file_name("", &captured).starts_with("server-"));
        assert!(file_name("..", &captured).starts_with("server-"));
        assert!(file_name("   ", &captured).starts_with("server-"));
        assert!(file_name("\u{1b}\u{7}", &captured).starts_with("__-"));
    }

    #[test]
    fn caps_a_very_long_name() {
        let name = file_name(&"x".repeat(500), &captured_east8());
        // 80 characters of stem, then "-", the 23-character stamp and ".log".
        assert_eq!(name.chars().count(), 80 + 1 + 23 + 4);
    }

    #[test]
    fn resolves_relative_and_absolute_save_dirs_through_the_sandbox() {
        let cwd = crate::testutil::scratch_dir("snapshot-cwd");
        let extra = crate::testutil::scratch_dir("snapshot-extra");
        let outside = crate::testutil::scratch_dir("snapshot-outside");
        let sandbox =
            LocalSandbox::with_cwd(&[cwd.clone(), extra.clone()], false, cwd.clone()).unwrap();

        let nested = resolve_dir(&sandbox, "logs/session-42").unwrap();
        assert_eq!(nested, sandbox.cwd().join("logs").join("session-42"));
        // The default is used for an omitted or blank `save_dir`.
        assert_eq!(
            resolve_dir(&sandbox, "").unwrap(),
            sandbox.cwd().join("logs")
        );
        assert_eq!(
            resolve_dir(&sandbox, "   ").unwrap(),
            sandbox.cwd().join("logs")
        );

        // Absolute paths inside any allowed directory are accepted — including outside cwd.
        let abs_in_extra = extra.join("session-42");
        let resolved_extra = resolve_dir(&sandbox, &abs_in_extra.to_string_lossy()).unwrap();
        assert!(resolved_extra.is_absolute());
        assert!(resolved_extra.ends_with("session-42"));

        // Paths outside allowed directories are refused, whether relative or absolute.
        assert!(resolve_dir(&sandbox, "../escape").is_err());
        assert!(resolve_dir(&sandbox, "logs/../../escape").is_err());
        assert!(resolve_dir(&sandbox, &outside.to_string_lossy()).is_err());
    }

    #[test]
    fn keeps_the_final_newline() {
        assert_eq!(ensure_trailing_newline("a\nb"), "a\nb\n");
        assert_eq!(ensure_trailing_newline("a\nb\n"), "a\nb\n");
        assert_eq!(ensure_trailing_newline("a\r\n"), "a\r\n");
        assert_eq!(ensure_trailing_newline(""), "");
    }

    #[tokio::test]
    async fn writing_replaces_an_existing_file() {
        let dir = crate::testutil::scratch_dir("snapshot-write");
        let path = dir.join("nested").join("server.log");

        assert!(!write_file(&path, "first\n").await.unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first\n");

        // A collision overwrites instead of appending or failing.
        assert!(write_file(&path, "second\n").await.unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second\n");
    }
}
