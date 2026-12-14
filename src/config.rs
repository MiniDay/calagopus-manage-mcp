//! Runtime configuration, read from environment variables.
//!
//! Everything the server needs is supplied through the MCP client's `env` block, so a
//! user only has to paste a panel URL and an API key to get a working tool.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Default per-request timeout for panel API calls.
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// Files at or below this size are fetched through the single-request `files/contents`
/// endpoint; larger ones go through the signed download URL and are streamed.
const DEFAULT_INLINE_DOWNLOAD_LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Config {
    /// Panel base URL, normalized: no trailing slash, no trailing `/api`.
    pub panel_url: String,
    /// User API key sent as `Authorization: Bearer …`.
    pub api_key: String,
    /// Timeout applied to ordinary API calls.
    pub timeout: Duration,
    /// Connect timeout, also used as the read timeout for streamed transfers.
    pub connect_timeout: Duration,
    /// Accept self-signed / otherwise invalid TLS certificates.
    pub insecure_tls: bool,
    /// Directories that local file paths must stay inside (security allowlist).
    pub allow_dirs: Vec<PathBuf>,
    /// Always include the process working directory in `allow_dirs`, even when
    /// `CALAGOPUS_ALLOW_DIR` is non-empty.
    pub auto_allow_cwd: bool,
    /// Allow operating on any local directory (disables the allowlist). Off unless explicitly requested.
    pub allow_all_dir: bool,
    /// Only register read-only tools.
    pub read_only: bool,
    /// Verify that the panel is reachable and the key is accepted before serving.
    pub verify_on_startup: bool,
    /// Server used when a tool call omits `server`.
    pub default_server: Option<String>,
    /// Size threshold for the inline download path.
    pub inline_download_limit: u64,
    /// Hard cap on the number of files a single transfer may touch.
    pub max_transfer_files: u64,
    /// Chunk size used for resumable uploads.
    pub upload_chunk_size: u64,
}

impl Config {
    /// Read configuration from the process environment.
    pub fn from_env() -> Result<Self, String> {
        let raw_url = env_var("CALAGOPUS_URL").ok_or_else(|| {
            missing(
                "CALAGOPUS_URL",
                "the panel's base URL, e.g. https://panel.example.com",
            )
        })?;
        let panel_url = normalize_panel_url(&raw_url)?;

        let api_key = env_var("CALAGOPUS_API_KEY").ok_or_else(|| {
            missing(
                "CALAGOPUS_API_KEY",
                "an API key created in Account → API Keys",
            )
        })?;
        if api_key.len() < 8 {
            return Err(format!(
                "CALAGOPUS_API_KEY looks too short ({} characters). A Calagopus key is 48 characters \
                 (`c7sp_` plus 43); paste the full value shown when the key was created.",
                api_key.chars().count()
            ));
        }

        let allow_all_dir = env_bool("CALAGOPUS_ALLOW_ALL_DIR", false);
        let auto_allow_cwd = env_bool("CALAGOPUS_AUTO_ALLOW_CWD", false);
        let raw_allow_dir = env_var("CALAGOPUS_ALLOW_DIR");
        let home = home_dir();
        let cwd = std::env::current_dir().map_err(|e| {
            format!("could not determine the working directory for local path resolution: {e}")
        })?;
        let allow_dirs = resolve_allow_dirs(
            raw_allow_dir.as_deref(),
            auto_allow_cwd,
            &cwd,
            home.as_deref(),
        )?;

        let default_server = env_var("CALAGOPUS_DEFAULT_SERVER");

        Ok(Config {
            panel_url,
            api_key,
            timeout: Duration::from_millis(
                env_u64("CALAGOPUS_TIMEOUT_MS", DEFAULT_TIMEOUT_MS).max(1_000),
            ),
            connect_timeout: Duration::from_millis(
                env_u64("CALAGOPUS_CONNECT_TIMEOUT_MS", 15_000).max(1_000),
            ),
            insecure_tls: env_bool("CALAGOPUS_INSECURE_TLS", false),
            allow_dirs,
            auto_allow_cwd,
            allow_all_dir,
            read_only: env_bool("CALAGOPUS_READ_ONLY", false),
            verify_on_startup: !env_bool("CALAGOPUS_SKIP_STARTUP_CHECK", false),
            default_server,
            inline_download_limit: env_u64(
                "CALAGOPUS_INLINE_DOWNLOAD_LIMIT_BYTES",
                DEFAULT_INLINE_DOWNLOAD_LIMIT,
            ),
            max_transfer_files: env_u64("CALAGOPUS_MAX_TRANSFER_FILES", 5_000).max(1),
            upload_chunk_size: env_u64("CALAGOPUS_UPLOAD_CHUNK_BYTES", 8 * 1024 * 1024)
                .clamp(64 * 1024, 95 * 1024 * 1024),
        })
    }

    /// A short, non-reversible fingerprint of the API key, for diagnostics.
    pub fn key_hint(&self) -> String {
        let prefix: String = self.api_key.chars().take(8).collect();
        format!("{prefix}… ({} chars)", self.api_key.chars().count())
    }
    /// Whether the key matches the shape Calagopus generates (`c7sp_` + 43 characters).
    ///
    /// Only used to warn: forks and future versions could change the format, so a
    /// mismatch is reported rather than rejected.
    pub fn key_looks_valid(&self) -> bool {
        self.api_key.starts_with("c7sp_") && self.api_key.chars().count() == 48
    }

    /// A configuration that never talks to a panel, for `--list-tools`.
    ///
    /// Listing the compiled-in tool catalogue is a pure diagnostic, so it must not depend
    /// on credentials being present. `CALAGOPUS_READ_ONLY` is still honoured, because it
    /// changes which tools are registered.
    pub fn placeholder() -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self {
            panel_url: "http://panel.invalid".to_string(),
            api_key: format!("c7sp_{}", "0".repeat(43)),
            timeout: Duration::from_millis(DEFAULT_TIMEOUT_MS),
            connect_timeout: Duration::from_millis(15_000),
            insecure_tls: false,
            allow_dirs: vec![cwd],
            auto_allow_cwd: false,
            allow_all_dir: false,
            read_only: env_bool("CALAGOPUS_READ_ONLY", false),
            verify_on_startup: true,
            default_server: env_var("CALAGOPUS_DEFAULT_SERVER"),
            inline_download_limit: DEFAULT_INLINE_DOWNLOAD_LIMIT,
            max_transfer_files: 5_000,
            upload_chunk_size: 8 * 1024 * 1024,
        }
    }
}

fn missing(name: &str, what: &str) -> String {
    format!(
        "{name} is not set. Set it to {what}, in the `env` block of your MCP server configuration."
    )
}

fn env_var(name: &str) -> Option<String> {
    match std::env::var(name) {
        Ok(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Err(_) => None,
    }
}

fn env_bool(name: &str, default: bool) -> bool {
    match env_var(name) {
        Some(value) => matches!(
            value.to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        None => default,
    }
}

fn env_u64(name: &str, default: u64) -> u64 {
    match env_var(name) {
        Some(value) => value.parse().unwrap_or(default),
        None => default,
    }
}

/// Resolve the effective allowed local directories from `CALAGOPUS_ALLOW_DIR`,
/// `CALAGOPUS_AUTO_ALLOW_CWD`, and the process working directory `cwd`.
///
/// - When `CALAGOPUS_ALLOW_DIR` is unset or blank, `cwd` is used automatically.
/// - When `CALAGOPUS_AUTO_ALLOW_CWD` is true, `cwd` is always included regardless of whether
///   `CALAGOPUS_ALLOW_DIR` is empty.
fn resolve_allow_dirs(
    raw_allow_dir: Option<&str>,
    auto_allow_cwd: bool,
    cwd: &Path,
    home: Option<&Path>,
) -> Result<Vec<PathBuf>, String> {
    let Some(value) = raw_allow_dir.filter(|value| !value.trim().is_empty()) else {
        return Ok(vec![cwd.to_path_buf()]);
    };
    let mut dirs = parse_allow_dirs(value, home)?;
    if dirs.is_empty() {
        return Err(
            "CALAGOPUS_ALLOW_DIR contains only separators and whitespace. Specify at least one directory or leave it blank to use the working directory."
                .to_string(),
        );
    }
    if auto_allow_cwd {
        dirs.push(cwd.to_path_buf());
    }
    Ok(dirs)
}

/// Split `CALAGOPUS_ALLOW_DIR` into directories, expanding a leading `~`.
fn parse_allow_dirs(value: &str, home: Option<&Path>) -> Result<Vec<PathBuf>, String> {
    value
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| expand_dir(part, home))
        .collect()
}

/// Expand a leading `~` in one configured allowed directory.
///
/// Without this, `~/Minecraft` stays a *relative* path, and because the sandbox creates a
/// configured directory that does not exist yet it would silently make a directory literally
/// called `~` — a wrong answer instead of an error. Only `~` and `~/…` are expanded; `~user`
/// is left alone because another user's home cannot be resolved portably.
fn expand_dir(part: &str, home: Option<&Path>) -> Result<PathBuf, String> {
    let Some(rest) = part.strip_prefix('~') else {
        return Ok(PathBuf::from(part));
    };
    if !(rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\')) {
        return Ok(PathBuf::from(part));
    }

    let home = home.ok_or_else(|| {
        format!(
            "CALAGOPUS_ALLOW_DIR contains `{part}`, but neither HOME nor USERPROFILE is set, \
             so `~` cannot be expanded. Use an absolute path instead."
        )
    })?;
    let remainder = rest.trim_start_matches(['/', '\\']);
    if remainder.is_empty() {
        return Ok(home.to_path_buf());
    }
    Ok(home.join(remainder))
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// Normalize a user-supplied panel URL.
///
/// Accepts `panel.example.com`, `https://panel.example.com/`, `https://panel.example.com/api`
/// and turns them all into `https://panel.example.com`.
pub fn normalize_panel_url(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("CALAGOPUS_URL is empty".to_string());
    }

    // A bare host is far and away the most common mistake, so accept it instead of failing.
    let with_scheme = if raw.contains("://") {
        raw.to_string()
    } else {
        format!("https://{raw}")
    };

    let parsed = url::Url::parse(&with_scheme)
        .map_err(|e| format!("CALAGOPUS_URL is not a valid URL ({e}): {raw}"))?;

    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!(
                "CALAGOPUS_URL must use http or https, but uses `{other}`: {raw}"
            ));
        }
    }
    if parsed.host_str().is_none() {
        return Err(format!("CALAGOPUS_URL has no host: {raw}"));
    }

    let mut path = parsed.path().trim_end_matches('/').to_string();
    // Users routinely paste the API docs URL or append /api by habit.
    if let Some(stripped) = path.strip_suffix("/api") {
        path = stripped.to_string();
    }

    let mut normalized = format!(
        "{}://{}",
        parsed.scheme(),
        parsed.host_str().unwrap_or_default()
    );
    if let Some(port) = parsed.port() {
        normalized.push_str(&format!(":{port}"));
    }
    normalized.push_str(&path);
    Ok(normalized.trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_panel_urls() {
        assert_eq!(
            normalize_panel_url("panel.example.com").unwrap(),
            "https://panel.example.com"
        );
        assert_eq!(
            normalize_panel_url("https://panel.example.com/").unwrap(),
            "https://panel.example.com"
        );
        assert_eq!(
            normalize_panel_url("http://panel.example.com/api").unwrap(),
            "http://panel.example.com"
        );
        assert_eq!(
            normalize_panel_url("https://panel.example.com:8443/sub/api/").unwrap(),
            "https://panel.example.com:8443/sub"
        );
    }

    #[test]
    fn rejects_bad_panel_urls() {
        assert!(normalize_panel_url("").is_err());
        assert!(normalize_panel_url("ftp://panel.example.com").is_err());
    }

    #[test]
    fn parses_multiple_allow_dirs() {
        let dirs = parse_allow_dirs("Z:\\a ; D:\\b;;", None).unwrap();
        assert_eq!(dirs.len(), 2);
        assert_eq!(dirs[0], PathBuf::from("Z:\\a"));
        assert_eq!(dirs[1], PathBuf::from("D:\\b"));
    }

    #[test]
    fn rejects_separator_only_allow_dirs_before_adding_cwd() {
        for value in [";", ";;;", "  ; ; "] {
            for auto in [false, true] {
                let err =
                    resolve_allow_dirs(Some(value), auto, Path::new("/work"), None).unwrap_err();
                assert!(err.contains("CALAGOPUS_ALLOW_DIR"), "{err}");
            }
        }
    }

    #[test]
    fn resolves_allow_dirs_with_cwd_and_auto_allow_cwd() {
        let cwd = Path::new("/work/project");

        // Unset or empty CALAGOPUS_ALLOW_DIR automatically falls back to cwd.
        assert_eq!(
            resolve_allow_dirs(None, false, cwd, None).unwrap(),
            vec![PathBuf::from("/work/project")]
        );
        for blank in ["", "   "] {
            assert_eq!(
                resolve_allow_dirs(Some(blank), false, cwd, None).unwrap(),
                vec![cwd.to_path_buf()]
            );
        }

        // Non-empty CALAGOPUS_ALLOW_DIR with auto_allow_cwd=false does not add cwd.
        assert_eq!(
            resolve_allow_dirs(Some("/data/a;/data/b"), false, cwd, None).unwrap(),
            vec![PathBuf::from("/data/a"), PathBuf::from("/data/b")]
        );

        // Non-empty CALAGOPUS_ALLOW_DIR with auto_allow_cwd=true always includes cwd.
        assert_eq!(
            resolve_allow_dirs(Some("/data/a;/data/b"), true, cwd, None).unwrap(),
            vec![
                PathBuf::from("/data/a"),
                PathBuf::from("/data/b"),
                PathBuf::from("/work/project"),
            ]
        );

        // Empty CALAGOPUS_ALLOW_DIR with auto_allow_cwd=true includes cwd once.
        assert_eq!(
            resolve_allow_dirs(None, true, cwd, None).unwrap(),
            vec![PathBuf::from("/work/project")]
        );
    }

    #[test]
    fn expands_a_leading_tilde() {
        let home = Path::new("/home/u");

        assert_eq!(
            expand_dir("~/Minecraft", Some(home)).unwrap(),
            PathBuf::from("/home/u/Minecraft")
        );
        assert_eq!(
            expand_dir("~", Some(home)).unwrap(),
            PathBuf::from("/home/u")
        );
        assert_eq!(
            expand_dir("~/a/b", Some(home)).unwrap(),
            PathBuf::from("/home/u/a/b")
        );
        // Everything else is taken literally.
        assert_eq!(
            expand_dir("/abs/path", Some(home)).unwrap(),
            PathBuf::from("/abs/path")
        );
        assert_eq!(
            expand_dir("relative/dir", Some(home)).unwrap(),
            PathBuf::from("relative/dir")
        );
        assert_eq!(
            expand_dir("~someone/x", Some(home)).unwrap(),
            PathBuf::from("~someone/x")
        );
    }

    /// An unexpandable `~` must be an error, never a directory literally named `~`.
    #[test]
    fn refuses_to_expand_a_tilde_without_a_home() {
        let error = expand_dir("~/Minecraft", None).unwrap_err();
        assert!(error.contains("HOME"), "{error}");
        assert!(error.contains("CALAGOPUS_ALLOW_DIR"), "{error}");
        // A directory that does not use `~` is unaffected by the missing home.
        assert_eq!(
            expand_dir("/abs/path", None).unwrap(),
            PathBuf::from("/abs/path")
        );
    }
}
