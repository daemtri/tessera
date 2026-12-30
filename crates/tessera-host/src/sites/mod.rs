//! Host-side confined workspace backing the `sites` JS capability.

pub(crate) mod capability;
pub(crate) mod config;
pub(crate) mod policy;
pub(crate) mod transaction;
pub(crate) mod upload;
pub(crate) mod validate;
pub(crate) mod workspace;

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub(crate) const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_TEXT_EDIT_BYTES: usize = 512 * 1024;
pub(crate) const MAX_SITE_FILES: usize = 512;
pub(crate) const MAX_SITE_TOTAL_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_UPLOAD_TOTAL_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const UPLOAD_CHUNK_BYTES: usize = 512 * 1024;
pub(crate) const UPLOAD_STALE_AFTER: Duration = Duration::from_secs(3600);

static UNIQUE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Process-unique token used for internal temporary and trash directory names.
pub(crate) fn unique_token() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let sequence = UNIQUE_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:x}-{:x}-{sequence:x}", std::process::id())
}

#[allow(unused_imports)]
pub(crate) use capability::ScopedSitesCapability;
#[allow(unused_imports)]
pub(crate) use config::{DomainDraft, SiteDraft, parse_draft};
#[allow(unused_imports)]
pub(crate) use policy::{is_editable_file, validate_site_file_path, validate_site_id};
#[allow(unused_imports)]
pub(crate) use transaction::{ChangeSet, apply_change_set};
#[allow(unused_imports)]
pub(crate) use upload::{UploadFile, UploadSession};
#[allow(unused_imports)]
pub(crate) use validate::validate_snapshot;
#[allow(unused_imports)]
pub(crate) use workspace::SitesWorkspace;
