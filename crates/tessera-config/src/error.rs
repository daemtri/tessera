use std::path::Path;

/// Errors produced while parsing or validating Tessera configuration.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{path}: {message}")]
    Invalid { path: String, message: String },
    #[error("解析 TOML 失败（语法或类型错误）")]
    Toml(#[from] toml::de::Error),
    #[error("读取 {path} 失败: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

impl ConfigError {
    pub fn invalid(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Invalid {
            path: path.into(),
            message: message.into(),
        }
    }

    pub fn toml(source: toml::de::Error) -> Self {
        Self::Toml(source)
    }

    pub fn io(path: &Path, source: std::io::Error) -> Self {
        Self::Io {
            path: path.display().to_string(),
            source,
        }
    }

    /// Return a log-safe summary that omits offending source lines, raw
    /// values and other content that may contain secrets or DSNs.
    pub fn sanitized(&self) -> String {
        match self {
            Self::Invalid { path, message } => format!("{path}: {message}"),
            Self::Toml(source) => match source.span() {
                Some(span) => format!("TOML 解析失败（语法或类型错误，位置 {}）", span.start),
                None => "TOML 解析失败（语法或类型错误）".to_string(),
            },
            Self::Io { path, .. } => format!("读取 {path} 失败"),
        }
    }
}
