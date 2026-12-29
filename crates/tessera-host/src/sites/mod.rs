//! Host-side confined workspace backing the `sites` JS capability.

pub(crate) mod policy;
pub(crate) mod workspace;

use std::time::Duration;

pub(crate) const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_TEXT_EDIT_BYTES: usize = 512 * 1024;
pub(crate) const MAX_SITE_FILES: usize = 512;
pub(crate) const MAX_SITE_TOTAL_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_UPLOAD_TOTAL_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const UPLOAD_CHUNK_BYTES: usize = 512 * 1024;
pub(crate) const UPLOAD_STALE_AFTER: Duration = Duration::from_secs(3600);

#[allow(unused_imports)]
pub(crate) use policy::{is_editable_file, validate_site_file_path, validate_site_id};
#[allow(unused_imports)]
pub(crate) use workspace::SitesWorkspace;
