//! Strict byte/string encoding conversions shared by built-in modules.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD};
use boa_engine::JsResult;

use crate::builtins::{error, type_error};

/// Maximum size in bytes for a single synchronous tool input or output.
pub(crate) const MAX_SYNC_BYTES: usize = 16 * 1024 * 1024;

pub(crate) fn check_sync_size(len: usize, field: &str) -> JsResult<()> {
    if len > MAX_SYNC_BYTES {
        return Err(error(&format!("{field} exceeds 16 MiB limit")));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Encoding {
    Utf8,
    Hex,
    Base64,
    Base64Url,
}

impl Encoding {
    /// Parse an encoding name (trimmed, ASCII case-insensitive; `utf-8` aliases `utf8`).
    pub(crate) fn parse(name: &str, field: &str) -> JsResult<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "utf8" | "utf-8" => Ok(Self::Utf8),
            "hex" => Ok(Self::Hex),
            "base64" => Ok(Self::Base64),
            "base64url" => Ok(Self::Base64Url),
            _ => Err(type_error(&format!("invalid {field} encoding"))),
        }
    }

    /// Decode a JS string into bytes using this encoding as the input encoding.
    pub(crate) fn decode(self, data: &str, field: &str) -> JsResult<Vec<u8>> {
        check_sync_size(data.len(), field)?;
        let bytes = match self {
            Self::Utf8 => data.as_bytes().to_vec(),
            Self::Hex => decode_hex(data)?,
            Self::Base64 => STANDARD
                .decode(data)
                .map_err(|_| error("invalid base64 input"))?,
            Self::Base64Url => decode_base64url(data)?,
        };
        check_sync_size(bytes.len(), field)?;
        Ok(bytes)
    }

    /// Encode bytes into a JS string using this encoding as the output encoding.
    pub(crate) fn encode(self, data: &[u8], field: &str) -> JsResult<String> {
        check_sync_size(data.len(), field)?;
        let estimated = match self {
            Self::Utf8 => data.len(),
            Self::Hex => data.len().saturating_mul(2),
            Self::Base64 => data.len().saturating_add(2).div_ceil(3).saturating_mul(4),
            Self::Base64Url => data.len().saturating_mul(4).saturating_add(2) / 3,
        };
        check_sync_size(estimated, field)?;
        let encoded = match self {
            Self::Utf8 => std::str::from_utf8(data)
                .map_err(|_| error("invalid utf8 data"))?
                .to_string(),
            Self::Hex => hex::encode(data),
            Self::Base64 => STANDARD.encode(data),
            Self::Base64Url => URL_SAFE_NO_PAD.encode(data),
        };
        check_sync_size(encoded.len(), field)?;
        Ok(encoded)
    }
}

fn decode_hex(data: &str) -> JsResult<Vec<u8>> {
    if data.len() % 2 != 0 || !data.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(error("invalid hex input"));
    }
    hex::decode(data).map_err(|_| error("invalid hex input"))
}

fn decode_base64url(data: &str) -> JsResult<Vec<u8>> {
    if !data.contains('=') {
        return URL_SAFE_NO_PAD
            .decode(data)
            .map_err(|_| error("invalid base64url input"));
    }
    let trimmed = data.trim_end_matches('=');
    let padding = data.len() - trimmed.len();
    let remainder = trimmed.len() % 4;
    let expected_padding = (4 - remainder) % 4;
    if padding > 2
        || trimmed.contains('=')
        || data.len() % 4 != 0
        || remainder == 0
        || expected_padding != padding
    {
        return Err(error("invalid base64url input"));
    }
    URL_SAFE
        .decode(data)
        .map_err(|_| error("invalid base64url input"))
}
