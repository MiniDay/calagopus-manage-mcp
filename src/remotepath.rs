//! Remote (server-side) POSIX path handling.
//!
//! The panel and the node daemon speak POSIX paths (`/plugins/config.yml`) regardless of
//! what the panel itself runs on, so paths are normalized here and never handed to
//! `std::path` except when mapping them onto a local destination.

use crate::error::{PanelError, Result};

/// Normalize a caller-supplied remote path.
///
/// Backslashes become `/`, a leading `/` is added if missing, repeated slashes and `.`
/// segments collapse, and any `..` segment is rejected outright — the panel's own ignore
/// rules are the only thing standing between a client and the server's data, and a
/// traversal has no legitimate use in this toolset.
pub fn normalize(path: &str) -> Result<String> {
    if path.contains('\0') {
        return Err(PanelError::Invalid {
            detail: "remote paths may not contain NUL bytes".to_string(),
        });
    }

    let converted = path.replace('\\', "/");
    let segments: Vec<&str> = converted
        .split('/')
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .collect();

    for segment in &segments {
        if *segment == ".." {
            return Err(PanelError::Invalid {
                detail: format!(
                    "remote path `{path}` contains a `..` segment, which this tool refuses to resolve"
                ),
            });
        }
    }

    if segments.is_empty() {
        return Ok("/".to_string());
    }
    Ok(format!("/{}", segments.join("/")))
}

/// The directory containing `path`. The parent of `/` is `/`.
#[must_use]
pub fn parent(path: &str) -> String {
    let normalized = normalize(path).unwrap_or_else(|_| "/".to_string());
    match normalized.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(index) => normalized[..index].to_string(),
    }
}

/// The final component of `path`, or `""` for the root.
#[must_use]
pub fn basename(path: &str) -> String {
    let normalized = normalize(path).unwrap_or_else(|_| "/".to_string());
    match normalized.rfind('/') {
        Some(index) => normalized[index + 1..].to_string(),
        None => normalized,
    }
}

/// Join a directory and a child name.
#[must_use]
pub fn join(directory: &str, name: &str) -> String {
    let directory = normalize(directory).unwrap_or_else(|_| "/".to_string());
    if directory == "/" {
        format!("/{name}")
    } else {
        format!("{directory}/{name}")
    }
}

/// Every ancestor of `path`, from the root down to and including `path` itself.
/// `/a/b` yields `["/a", "/a/b"]`.
#[must_use]
pub fn ancestors(path: &str) -> Vec<String> {
    let normalized = match normalize(path) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    let mut result = Vec::new();
    let mut current = String::new();
    for segment in normalized.split('/').filter(|s| !s.is_empty()) {
        current.push('/');
        current.push_str(segment);
        result.push(current.clone());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_paths() {
        assert_eq!(normalize("/").unwrap(), "/");
        assert_eq!(normalize("").unwrap(), "/");
        assert_eq!(normalize("plugins").unwrap(), "/plugins");
        assert_eq!(normalize("/plugins//a/./b/").unwrap(), "/plugins/a/b");
        assert_eq!(normalize("\\plugins\\a").unwrap(), "/plugins/a");
    }

    #[test]
    fn rejects_traversal() {
        assert!(normalize("/plugins/../../etc/shadow").is_err());
        assert!(normalize("..").is_err());
    }

    #[test]
    fn splits_paths() {
        assert_eq!(parent("/plugins/config.yml"), "/plugins");
        assert_eq!(parent("/plugins"), "/");
        assert_eq!(parent("/"), "/");
        assert_eq!(basename("/plugins/config.yml"), "config.yml");
        assert_eq!(basename("/"), "");
        assert_eq!(join("/", "config.yml"), "/config.yml");
        assert_eq!(join("/plugins", "config.yml"), "/plugins/config.yml");
    }

    #[test]
    fn lists_ancestors() {
        assert_eq!(ancestors("/a/b/c"), vec!["/a", "/a/b", "/a/b/c"]);
        assert!(ancestors("/").is_empty());
    }
}
