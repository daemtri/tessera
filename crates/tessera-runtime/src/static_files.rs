use std::io::Read;
use std::path::{Component, Path};
use std::time::UNIX_EPOCH;

use bytes::Bytes;
use http::header::{
    ALLOW, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, ETAG, IF_NONE_MATCH, LAST_MODIFIED,
};
use http::{HeaderMap, HeaderValue, Method, StatusCode};

use crate::{RuntimeRequest, RuntimeResponse};

/// A URL prefix mapped to a directory relative to the site directory.
#[derive(Debug, Clone)]
pub struct StaticMount {
    pub prefix: String,
    pub dir: String,
}

/// Errors produced when constructing or serving static files.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StaticError {
    #[error("invalid static mount: {0}")]
    InvalidMount(String),
    #[error("static file I/O error: {0}")]
    Io(String),
}

struct ResolvedMount {
    prefix: String,
    dir: cap_std::fs::Dir,
}

/// Static file server bound to a site directory and its mounts.
pub struct StaticFiles {
    mounts: Vec<ResolvedMount>,
}

impl std::fmt::Debug for StaticFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StaticFiles")
            .field(
                "mounts",
                &self.mounts.iter().map(|m| &m.prefix).collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl StaticFiles {
    /// Build a static file service for `site_dir` with the given mounts.
    pub fn new(site_dir: &Path, mounts: &[StaticMount]) -> Result<Self, StaticError> {
        let site_canon = std::fs::canonicalize(site_dir)
            .map_err(|e| StaticError::InvalidMount(format!("site dir: {e}")))?;
        if !site_canon.is_dir() {
            return Err(StaticError::InvalidMount(
                "site dir is not a directory".into(),
            ));
        }

        let mut seen = std::collections::HashSet::new();
        let mut resolved = Vec::with_capacity(mounts.len());
        for mount in mounts {
            validate_prefix(&mount.prefix)?;
            if !seen.insert(mount.prefix.clone()) {
                return Err(StaticError::InvalidMount(format!(
                    "duplicate prefix {}",
                    mount.prefix
                )));
            }

            let rel = Path::new(&mount.dir);
            if rel.is_absolute()
                || rel
                    .components()
                    .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
            {
                return Err(StaticError::InvalidMount(format!(
                    "dir must be a relative path inside the site: {}",
                    mount.dir
                )));
            }
            let joined = site_canon.join(rel);
            let dir_canon = std::fs::canonicalize(&joined)
                .map_err(|e| StaticError::InvalidMount(format!("dir {}: {e}", mount.dir)))?;
            if !dir_canon.starts_with(&site_canon) || !dir_canon.is_dir() {
                return Err(StaticError::InvalidMount(format!(
                    "dir must be a directory inside the site: {}",
                    mount.dir
                )));
            }
            let dir = cap_std::fs::Dir::open_ambient_dir(&dir_canon, cap_std::ambient_authority())
                .map_err(|e| StaticError::InvalidMount(format!("open dir {}: {e}", mount.dir)))?;
            resolved.push(ResolvedMount {
                prefix: mount.prefix.clone(),
                dir,
            });
        }

        resolved.sort_by_key(|m| std::cmp::Reverse(m.prefix.len()));
        Ok(Self { mounts: resolved })
    }

    /// Serve a static file request, returning `None` when no mount matches.
    pub fn serve(&self, req: &RuntimeRequest) -> Result<Option<RuntimeResponse>, StaticError> {
        let raw_path = req.uri.path();
        let decoded = percent_encoding::percent_decode_str(raw_path)
            .decode_utf8()
            .map_err(|_| ())
            .ok();
        let Some(decoded) = decoded else {
            return Ok(None);
        };
        if decoded.contains('\\') || decoded.contains('\0') {
            return Ok(None);
        }
        let segments: Vec<&str> = decoded.split('/').collect();
        if segments.contains(&"..") {
            return Ok(None);
        }

        let Some((mount, rel)) = self.match_mount(&decoded) else {
            return Ok(None);
        };

        if req.method != Method::GET && req.method != Method::HEAD {
            let mut headers = HeaderMap::new();
            headers.insert(ALLOW, HeaderValue::from_static("GET, HEAD"));
            return Ok(Some(RuntimeResponse {
                status: StatusCode::METHOD_NOT_ALLOWED,
                headers,
                body: Bytes::new(),
            }));
        }

        let rel = rel.trim_matches('/');
        let mut candidates = Vec::new();
        if rel.is_empty() {
            candidates.push("index.html".to_string());
        } else {
            candidates.push(rel.to_string());
            candidates.push(format!("{rel}/index.html"));
            candidates.push(format!("{rel}.html"));
        }

        let mut found: Option<(String, cap_std::fs::File, cap_std::fs::Metadata)> = None;
        for candidate in candidates {
            if !is_contained_regular_file(&mount.dir, &candidate)? {
                continue;
            }
            match mount.dir.open(&candidate) {
                Ok(file) => {
                    let meta = file
                        .metadata()
                        .map_err(|e| StaticError::Io(e.to_string()))?;
                    if meta.is_file() {
                        found = Some((candidate, file, meta));
                        break;
                    }
                }
                Err(e) if is_skippable_open_error(&e) => {}
                Err(e) => return Err(StaticError::Io(e.to_string())),
            }
        }

        let Some((candidate, mut file, meta)) = found else {
            return Ok(None);
        };
        let len = meta.len();
        let modified = meta
            .modified()
            .map_err(|e| StaticError::Io(e.to_string()))?
            .into_std();
        let mtime_nanos = modified
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let etag = format!("\"{:x}-{:x}\"", mtime_nanos, len);

        let mut headers = HeaderMap::new();
        let content_type = mime_guess::from_path(&candidate).first_or_octet_stream();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_str(content_type.essence_str())
                .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
        );
        headers.insert(
            ETAG,
            HeaderValue::from_str(&etag)
                .unwrap_or_else(|_| HeaderValue::from_static("\"invalid\"")),
        );
        if let Ok(v) = HeaderValue::from_str(&httpdate::fmt_http_date(modified)) {
            headers.insert(LAST_MODIFIED, v);
        }
        let cache = if candidate.ends_with(".html") {
            "no-cache"
        } else {
            "public, max-age=3600"
        };
        headers.insert(CACHE_CONTROL, HeaderValue::from_static(cache));

        let if_none_match = req
            .headers
            .get(IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .map(|v| {
                v.split(',').map(str::trim).any(|token| {
                    token == "*" || token == etag || token.strip_prefix("W/") == Some(etag.as_str())
                })
            })
            .unwrap_or(false);
        if if_none_match {
            return Ok(Some(RuntimeResponse {
                status: StatusCode::NOT_MODIFIED,
                headers,
                body: Bytes::new(),
            }));
        }

        headers.insert(CONTENT_LENGTH, HeaderValue::from(len));
        if req.method == Method::HEAD {
            return Ok(Some(RuntimeResponse {
                status: StatusCode::OK,
                headers,
                body: Bytes::new(),
            }));
        }

        let mut body = Vec::with_capacity(len as usize);
        file.read_to_end(&mut body)
            .map_err(|e| StaticError::Io(e.to_string()))?;
        headers.insert(CONTENT_LENGTH, HeaderValue::from(body.len()));
        Ok(Some(RuntimeResponse {
            status: StatusCode::OK,
            headers,
            body: Bytes::from(body),
        }))
    }

    fn match_mount<'a>(&'a self, path: &'a str) -> Option<(&'a ResolvedMount, &'a str)> {
        for mount in &self.mounts {
            if path == mount.prefix {
                return Some((mount, ""));
            }
            if mount.prefix.ends_with('/') {
                if let Some(rest) = path.strip_prefix(&mount.prefix) {
                    return Some((mount, rest));
                }
            } else if let Some(rest) = path.strip_prefix(&mount.prefix)
                && let Some(rest) = rest.strip_prefix('/')
            {
                return Some((mount, rest));
            }
        }
        None
    }
}

/// Walk every component without following symlinks. Any symlink (whether it
/// points inside or outside the mount) is refused; cap-std still guards the
/// subsequent open against races and escaping paths.
fn is_contained_regular_file(dir: &cap_std::fs::Dir, candidate: &str) -> Result<bool, StaticError> {
    let path = Path::new(candidate);
    let components: Vec<Component<'_>> = path.components().collect();
    if components.is_empty() {
        return Ok(false);
    }
    let mut prefix = std::path::PathBuf::new();
    for (idx, component) in components.iter().enumerate() {
        prefix.push(component.as_os_str());
        let meta = match dir.symlink_metadata(&prefix) {
            Ok(meta) => meta,
            Err(e) if is_skippable_open_error(&e) => return Ok(false),
            Err(e) => return Err(StaticError::Io(e.to_string())),
        };
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            return Ok(false);
        }
        if idx + 1 == components.len() {
            return Ok(meta.is_file());
        }
        if !file_type.is_dir() {
            return Ok(false);
        }
    }
    Ok(false)
}

fn is_skippable_open_error(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::NotFound
            | std::io::ErrorKind::PermissionDenied
            | std::io::ErrorKind::IsADirectory
            | std::io::ErrorKind::NotADirectory
    ) || e.raw_os_error() == Some(267) // Windows ERROR_DIRECTORY from symlink probes.
}

fn validate_prefix(prefix: &str) -> Result<(), StaticError> {
    if prefix.is_empty() || !prefix.starts_with('/') {
        return Err(StaticError::InvalidMount(format!(
            "prefix must start with '/': {prefix:?}"
        )));
    }
    if prefix.starts_with("/api") {
        return Err(StaticError::InvalidMount(format!(
            "prefix must not start with /api: {prefix}"
        )));
    }
    if prefix.contains(['?', '#', '\\', '\0']) || prefix.contains("..") || prefix.contains("//") {
        return Err(StaticError::InvalidMount(format!(
            "prefix contains forbidden characters: {prefix:?}"
        )));
    }
    Ok(())
}
