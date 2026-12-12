//! Local path sandbox.
//!
//! This server reads and writes files on the machine running the MCP client, so every
//! local path is checked against a configured allow-list of directories before any I/O.
//! The check canonicalizes the deepest existing ancestor of the candidate path, which is
//! what makes it effective against symlinks pointing out of the allowed area.

use std::path::{Component, Path, PathBuf};

use crate::error::{PanelError, Result};

#[derive(Debug, Clone)]
pub struct LocalSandbox {
    roots: Vec<PathBuf>,
    unrestricted: bool,
}

impl LocalSandbox {
    /// Build a sandbox from configured roots.
    ///
    /// Roots are canonicalized once here, so a root reached through a symlink still
    /// matches paths that resolve through the same link.
    pub fn new(roots: &[PathBuf], unrestricted: bool) -> Result<Self> {
        let mut canonical = Vec::new();
        for root in roots {
            if !root.exists() {
                std::fs::create_dir_all(root).map_err(|e| PanelError::Local {
                    detail: format!(
                        "CALAGOPUS_LOCAL_ROOT {} does not exist and could not be created: {e}",
                        root.display()
                    ),
                })?;
            }
            let resolved = std::fs::canonicalize(root).map_err(|e| PanelError::Local {
                detail: format!("could not resolve {}: {e}", root.display()),
            })?;
            canonical.push(strip_verbatim(resolved));
        }
        Ok(Self {
            roots: canonical,
            unrestricted,
        })
    }

    /// Human-readable description of where local files may live.
    #[must_use]
    pub fn describe(&self) -> String {
        if self.unrestricted {
            return "unrestricted (CALAGOPUS_ALLOW_ANY_LOCAL_PATH is enabled)".to_string();
        }
        self.roots
            .iter()
            .map(|root| root.display().to_string())
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// The first root, used as the base for relative paths.
    #[must_use]
    pub fn primary_root(&self) -> Option<&Path> {
        self.roots.first().map(PathBuf::as_path)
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

    fn join_candidate(&self, candidate: &str) -> PathBuf {
        let path = Path::new(candidate);
        if path.is_absolute() {
            return path.to_path_buf();
        }
        match self.primary_root() {
            Some(root) => root.join(path),
            None => path.to_path_buf(),
        }
    }

    fn verify(&self, normalized: &Path, original: &str) -> Result<()> {
        if self.unrestricted || self.roots.is_empty() {
            return Ok(());
        }

        // Compare using the real location of the deepest existing ancestor, so a symlink
        // inside an allowed root cannot be used to escape it.
        let probe = canonicalize_existing_prefix(normalized);

        if self.contains(&probe) {
            return Ok(());
        }

        Err(PanelError::Local {
            detail: format!(
                "local path `{original}` resolves to {} which is outside the allowed area.\n\
                 Allowed: {}.\n\
                 Set CALAGOPUS_LOCAL_ROOT in the MCP server's env block to the directory you want \
                 this tool to work in (use `;` to allow several), or pass a path inside it.",
                probe.display(),
                self.describe()
            ),
        })
    }

    fn contains(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| path_starts_with(path, root))
    }
}

/// Require that `path` resolves inside `base`, then return it with `.` and `..` collapsed.
///
/// This is for tools whose own boundary is narrower than the configured [`LocalSandbox`]
/// roots — a log snapshot must stay inside the working directory whatever the roots are.
/// The candidate's longest existing prefix is canonicalized, so a symlink pointing out of
/// `base` is refused before anything is written to it.
pub fn ensure_within(base: &Path, path: &Path, label: &str) -> Result<PathBuf> {
    let normalized = lexical_normalize(path);
    let base = std::fs::canonicalize(base).map_err(|error| PanelError::Local {
        detail: format!("could not resolve {label} base {}: {error}", base.display()),
    })?;
    let base = strip_verbatim(base);

    let probe = canonicalize_existing_prefix(&normalized);
    if !path_starts_with(&probe, &base) {
        return Err(PanelError::Invalid {
            detail: format!(
                "`{label}` resolves to {} which is outside {}.\n\
                 Pass a relative path that stays inside it.",
                probe.display(),
                base.display()
            ),
        });
    }
    Ok(normalized)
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
        let root = crate::testutil::scratch_dir("sandbox");
        let sandbox = LocalSandbox::new(std::slice::from_ref(&root), false).unwrap();
        (sandbox, root)
    }

    #[test]
    fn allows_paths_inside_the_root() {
        let (sandbox, root) = sandbox();
        let resolved = sandbox.resolve_output("downloads/server.jar").unwrap();
        let canonical_root = strip_verbatim(std::fs::canonicalize(&root).unwrap());

        assert!(
            resolved.starts_with(&canonical_root),
            "{} is not inside {}",
            resolved.display(),
            canonical_root.display()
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
    fn rejects_escaping_paths() {
        let (sandbox, _root) = sandbox();
        assert!(sandbox.resolve_output("../escape.txt").is_err());
        assert!(sandbox.resolve_output("nested/../../escape.txt").is_err());
    }

    #[test]
    fn rejects_absolute_paths_outside_the_root() {
        let (sandbox, _root) = sandbox();
        let outside = if cfg!(windows) {
            "C:\\Windows\\System32\\drivers\\etc\\hosts"
        } else {
            "/etc/hosts"
        };
        assert!(sandbox.resolve_output(outside).is_err());
    }

    #[test]
    fn unrestricted_mode_allows_anything() {
        let root = crate::testutil::scratch_dir("any");
        let sandbox = LocalSandbox::new(&[root], true).unwrap();
        assert!(sandbox.resolve_output("../outside.txt").is_ok());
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
