//! Local path sandbox.
//!
//! This server reads and writes files on the machine running the MCP client, so every
//! local path is checked against a configured allow-list of directories before any I/O.
//! Two concerns are kept strictly separate:
//!
//! * `allow_dirs` (`CALAGOPUS_ALLOW_DIR`, plus `cwd` when empty or when
//!   `CALAGOPUS_AUTO_ALLOW_CWD` is enabled; bypassed when `CALAGOPUS_ALLOW_ALL_DIR` is true)
//!   only answers *which local directories are allowed* (security allowlist).
//! * `cwd` (the process working directory) only answers *where relative paths resolve from*
//!   (path base). Absolute paths are recommended for all tool calls; relative paths always
//!   resolve against `cwd`.
//!
//! Containment checks canonicalize the deepest existing ancestor of the candidate path,
//! which is what makes them effective against symlinks pointing out of the allowed area.

use std::path::{Component, Path, PathBuf};

use crate::error::{PanelError, Result};

#[derive(Debug, Clone)]
pub struct LocalSandbox {
    allow_dirs: Vec<PathBuf>,
    allow_all_dir: bool,
    cwd: PathBuf,
}

impl LocalSandbox {
    /// Build a sandbox from configured allowed directories, using the current process
    /// working directory as the base for relative paths.
    pub fn new(allow_dirs: &[PathBuf], allow_all_dir: bool) -> Result<Self> {
        let cwd = std::env::current_dir().map_err(|e| PanelError::Local {
            detail: format!("could not determine the working directory: {e}"),
        })?;
        Self::with_cwd(allow_dirs, allow_all_dir, cwd)
    }

    /// Build a sandbox with an explicit working directory (`cwd`) for resolving relative paths.
    ///
    /// Allowed directories are canonicalized once here, so a directory reached through a
    /// symlink still matches paths that resolve through the same link. Duplicate entries
    /// (for example when `CALAGOPUS_AUTO_ALLOW_CWD=true` and `cwd` is already listed in
    /// `CALAGOPUS_ALLOW_DIR`) are deduplicated.
    pub fn with_cwd(allow_dirs: &[PathBuf], allow_all_dir: bool, cwd: PathBuf) -> Result<Self> {
        let cwd = strip_verbatim(std::fs::canonicalize(&cwd).unwrap_or(cwd));

        let mut canonical: Vec<PathBuf> = Vec::new();
        if !allow_all_dir {
            for dir in allow_dirs {
                let candidate = if dir.is_absolute() {
                    dir.clone()
                } else {
                    cwd.join(dir)
                };
                if !candidate.exists() {
                    std::fs::create_dir_all(&candidate).map_err(|e| PanelError::Local {
                        detail: format!(
                            "CALAGOPUS_ALLOW_DIR entry {} does not exist and could not be created: {e}",
                            candidate.display()
                        ),
                    })?;
                }
                let resolved =
                    std::fs::canonicalize(&candidate).map_err(|e| PanelError::Local {
                        detail: format!("could not resolve {}: {e}", candidate.display()),
                    })?;
                let cleaned = strip_verbatim(resolved);
                if !canonical.iter().any(|existing| path_eq(existing, &cleaned)) {
                    canonical.push(cleaned);
                }
            }
        }
        Ok(Self {
            allow_dirs: canonical,
            allow_all_dir,
            cwd,
        })
    }

    /// Effective canonical directories, empty when access is unrestricted.
    #[must_use]
    pub fn allowed_dirs(&self) -> &[PathBuf] {
        &self.allow_dirs
    }

    #[must_use]
    pub fn allow_all_dir(&self) -> bool {
        self.allow_all_dir
    }

    /// Human-readable description of which local directories are allowed.
    #[must_use]
    pub fn describe(&self) -> String {
        if self.allow_all_dir {
            return "unrestricted (CALAGOPUS_ALLOW_ALL_DIR is enabled)".to_string();
        }
        self.allow_dirs
            .iter()
            .map(|dir| dir.display().to_string())
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Process working directory used as the base for resolving relative paths.
    #[must_use]
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Resolve a path that is about to be created (it need not exist yet).
    pub fn resolve_output(&self, candidate: &str) -> Result<PathBuf> {
        let joined = self.join_candidate(candidate);
        let normalized = lexical_normalize(&joined);
        self.verify(&normalized, candidate)?;
        Ok(normalized)
    }

    /// Resolve a path that must already exist (upload sources).
    pub fn resolve_input(&self, candidate: &str) -> Result<PathBuf> {
        let joined = self.join_candidate(candidate);
        let canonical = std::fs::canonicalize(&joined).map_err(|e| PanelError::Local {
            detail: format!("local path {} is not readable: {e}", joined.display()),
        })?;
        self.verify(&canonical, candidate)?;
        Ok(strip_verbatim(canonical))
    }

    /// Re-check a path this crate built itself, before any I/O happens on it.
    ///
    /// Destination paths are assembled from names the panel reported, so they get the
    /// same containment check as user-supplied ones.
    pub fn verify_path(&self, path: &Path) -> Result<PathBuf> {
        let normalized = lexical_normalize(path);
        self.verify(&normalized, &path.display().to_string())?;
        Ok(normalized)
    }

    /// Resolve a user-supplied path against `cwd` when relative, or keep it as-is when absolute.
    fn join_candidate(&self, candidate: &str) -> PathBuf {
        let path = Path::new(candidate);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.cwd.join(path)
        }
    }

    fn verify(&self, normalized: &Path, original: &str) -> Result<()> {
        if self.allow_all_dir {
            return Ok(());
        }

        // Compare using the real location of the deepest existing ancestor, so a symlink
        // inside an allowed directory cannot be used to escape it.
        let probe = canonicalize_existing_prefix(normalized);

        if self.contains(&probe) {
            return Ok(());
        }

        Err(PanelError::Local {
            detail: format!(
                "local path `{original}` resolves to {} which is outside the allowed area.\n\
                 Allowed directories: {}.\n\
                 Working directory (relative path base): {}.\n\
                 Pass an absolute path inside an allowed directory, add the target directory to \
                 CALAGOPUS_ALLOW_DIR (use `;` to allow several), set CALAGOPUS_AUTO_ALLOW_CWD=true \
                 to also allow the working directory, or set CALAGOPUS_ALLOW_ALL_DIR=true to allow \
                 any local directory.",
                probe.display(),
                self.describe(),
                self.cwd.display()
            ),
        })
    }

    fn contains(&self, path: &Path) -> bool {
        self.allow_dirs
            .iter()
            .any(|dir| path_starts_with(path, dir))
    }
}

/// Platform-aware path equality. Windows paths compare case-insensitively.
fn path_eq(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

/// Platform-aware prefix check. Windows paths compare case-insensitively.
fn path_starts_with(path: &Path, root: &Path) -> bool {
    if cfg!(windows) {
        let path = path.to_string_lossy().to_lowercase();
        let root = root.to_string_lossy().to_lowercase();
        path == root
            || path.starts_with(&format!("{root}\\"))
            || path.starts_with(&format!("{root}/"))
    } else {
        path.starts_with(root)
    }
}

/// Collapse `.` and `..` segments lexically, without touching the filesystem.
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

/// Canonicalize the longest existing prefix of `path` and re-append the rest.
///
/// `C:\allowed\new\dir\file.txt` where `C:\allowed` exists and `new` does not yields
/// `C:\allowed\new\dir\file.txt` with `C:\allowed` canonicalized — which is exactly the
/// part symlink checks need to see.
fn canonicalize_existing_prefix(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if existing.exists() {
            break;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => {
                tail.push(name.to_os_string());
                existing = parent.to_path_buf();
            }
            _ => break,
        }
    }

    let mut resolved = std::fs::canonicalize(&existing).unwrap_or(existing);
    for part in tail.iter().rev() {
        resolved.push(part);
    }
    strip_verbatim(resolved)
}

/// Drop Windows' verbatim (`\\?\`) prefix that `canonicalize` adds.
///
/// Paths shown to a user should be the ordinary form they typed, and containment checks
/// compare string forms, so every canonical path in this module is normalized the same way.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy().into_owned();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest.to_string());
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox() -> (LocalSandbox, PathBuf) {
        let dir = crate::testutil::scratch_dir("sandbox");
        let sandbox =
            LocalSandbox::with_cwd(std::slice::from_ref(&dir), false, dir.clone()).unwrap();
        (sandbox, dir)
    }

    #[test]
    fn allows_paths_inside_an_allowed_dir() {
        let (sandbox, dir) = sandbox();
        let resolved = sandbox.resolve_output("downloads/server.jar").unwrap();
        let canonical_dir = strip_verbatim(std::fs::canonicalize(&dir).unwrap());

        assert!(
            resolved.starts_with(&canonical_dir),
            "{} is not inside {}",
            resolved.display(),
            canonical_dir.display()
        );
        // Paths handed back to a caller must be the ordinary form, not the extended-length
        // form `canonicalize` produces on Windows.
        assert!(
            !resolved.to_string_lossy().starts_with(r"\\?\"),
            "leaked a verbatim path: {}",
            resolved.display()
        );
        assert!(!sandbox.describe().contains(r"\\?\"));
    }

    #[test]
    fn resolves_relative_paths_against_cwd_not_allow_dir() {
        let allow = crate::testutil::scratch_dir("allow-only");
        let cwd = crate::testutil::scratch_dir("cwd-only");

        // cwd is NOT in allow_dirs: relative paths resolve against cwd and are refused,
        // while absolute paths inside allow_dirs succeed.
        let strict =
            LocalSandbox::with_cwd(std::slice::from_ref(&allow), false, cwd.clone()).unwrap();
        let err = strict.resolve_output("downloads/server.jar").unwrap_err();
        let message = err.to_string();
        assert!(message.contains("outside the allowed area"), "{message}");
        assert!(message.contains("CALAGOPUS_ALLOW_DIR"), "{message}");

        let abs_in_allow = allow.join("downloads").join("server.jar");
        let resolved = strict
            .resolve_output(&abs_in_allow.to_string_lossy())
            .unwrap();
        assert!(resolved.starts_with(strip_verbatim(std::fs::canonicalize(&allow).unwrap())));

        // When cwd IS also in allow_dirs (e.g. CALAGOPUS_AUTO_ALLOW_CWD=true), relative
        // paths still resolve against cwd — NOT against allow_dirs[0].
        let with_cwd =
            LocalSandbox::with_cwd(&[allow.clone(), cwd.clone()], false, cwd.clone()).unwrap();
        let resolved = with_cwd.resolve_output("downloads/server.jar").unwrap();
        let canonical_cwd = strip_verbatim(std::fs::canonicalize(&cwd).unwrap());
        assert!(
            resolved.starts_with(&canonical_cwd),
            "expected relative path to resolve under cwd {}, got {}",
            canonical_cwd.display(),
            resolved.display()
        );
    }

    #[test]
    fn deduplicates_allowed_directories() {
        let dir = crate::testutil::scratch_dir("dedup");
        let sandbox =
            LocalSandbox::with_cwd(&[dir.clone(), dir.clone()], false, dir.clone()).unwrap();
        assert_eq!(sandbox.allow_dirs.len(), 1);
    }

    #[test]
    fn rejects_escaping_paths() {
        let (sandbox, _dir) = sandbox();
        assert!(sandbox.resolve_output("../escape.txt").is_err());
        assert!(sandbox.resolve_output("nested/../../escape.txt").is_err());
    }

    #[test]
    fn rejects_absolute_paths_outside_allowed_dirs() {
        let (sandbox, _dir) = sandbox();
        let outside = if cfg!(windows) {
            "C:\\Windows\\System32\\drivers\\etc\\hosts"
        } else {
            "/etc/hosts"
        };
        assert!(sandbox.resolve_output(outside).is_err());
    }

    #[test]
    fn allow_all_dir_mode_allows_anything() {
        let cwd = crate::testutil::scratch_dir("any");
        let sandbox = LocalSandbox::with_cwd(&[], true, cwd).unwrap();
        assert!(sandbox.resolve_output("../outside.txt").is_ok());
        assert!(sandbox.describe().contains("CALAGOPUS_ALLOW_ALL_DIR"));
    }

    #[test]
    fn normalizes_dot_segments() {
        let normalized = lexical_normalize(Path::new("/a/./b/../c"));
        assert!(
            normalized.to_string_lossy().ends_with("a/c")
                || normalized.to_string_lossy().ends_with("a\\c")
        );
    }
}
