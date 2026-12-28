use std::fs;
use std::path::Path;

use minijinja::{AutoEscape, Environment, Error, ErrorKind, Output, State, Value as JValue};
use serde_json::{Map, Value};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TemplateError {
    #[error("invalid template name: {0}")]
    InvalidName(String),
    #[error("template not found: {0}")]
    NotFound(String),
    #[error("template parse error: {0}")]
    Parse(String),
    #[error("template render error: {0}")]
    Render(String),
    #[error("template io error: {0}")]
    Io(String),
}

#[derive(Debug, Clone)]
pub struct RenderBase {
    pub base_url: String,
    pub asset_version: String,
    pub current_path: String,
    pub year: i32,
}

impl RenderBase {
    pub fn canonical(&self) -> String {
        format!(
            "{}{}",
            self.base_url.trim_end_matches('/'),
            self.current_path
        )
    }
}

pub struct TemplateSet {
    env: Environment<'static>,
}

fn html_formatter(out: &mut Output, state: &mut State, value: &JValue) -> Result<(), Error> {
    if value.is_safe() || matches!(state.auto_escape(), AutoEscape::None) {
        return write!(out, "{value}").map_err(Error::from);
    }
    let rendered = value.to_string();
    let mut escaped = String::with_capacity(rendered.len());
    for ch in rendered.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#x27;"),
            _ => escaped.push(ch),
        }
    }
    out.write_str(&escaped).map_err(Error::from)
}

fn is_valid_template_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() > ".html".len()
        && name.ends_with(".html")
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name.contains('\0')
}

impl TemplateSet {
    pub fn load(site_dir: &Path) -> Result<Self, TemplateError> {
        let mut env = Environment::new();
        env.set_auto_escape_callback(|_| AutoEscape::Html);
        env.set_formatter(html_formatter);

        let templates_dir = site_dir.join("templates");
        let entries = match fs::read_dir(&templates_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self { env });
            }
            Err(err) => {
                return Err(TemplateError::Io(format!(
                    "failed to read templates directory {}: {err}",
                    templates_dir.display()
                )));
            }
        };

        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| {
                TemplateError::Io(format!(
                    "failed to read entry in {}: {err}",
                    templates_dir.display()
                ))
            })?;
            let file_type = entry.file_type().map_err(|err| {
                TemplateError::Io(format!(
                    "failed to inspect {}: {err}",
                    entry.path().display()
                ))
            })?;
            if !file_type.is_file() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !is_valid_template_name(&name) {
                continue;
            }
            let path = entry.path();
            let source = fs::read_to_string(&path).map_err(|err| {
                TemplateError::Io(format!("failed to read {}: {err}", path.display()))
            })?;
            env.add_template_owned(name.clone(), source)
                .map_err(|err| TemplateError::Parse(format!("{name}: {err}")))?;
            names.push(name);
        }

        for name in &names {
            env.get_template(name)
                .map_err(|err| TemplateError::Parse(format!("{name}: {err}")))?;
        }

        Ok(Self { env })
    }

    pub fn render(
        &self,
        template: &str,
        data: &Value,
        base: &RenderBase,
    ) -> Result<String, TemplateError> {
        if !is_valid_template_name(template) {
            return Err(TemplateError::InvalidName(template.to_owned()));
        }

        let mut context = Map::new();
        context.insert("base_url".into(), Value::String(base.base_url.clone()));
        context.insert(
            "asset_version".into(),
            Value::String(base.asset_version.clone()),
        );
        context.insert(
            "current_path".into(),
            Value::String(base.current_path.clone()),
        );
        context.insert("canonical".into(), Value::String(base.canonical()));
        context.insert("year".into(), Value::from(base.year));
        if let Some(overrides) = data.as_object() {
            for (key, value) in overrides {
                context.insert(key.clone(), value.clone());
            }
        }

        let tmpl = self.env.get_template(template).map_err(|err| {
            if err.kind() == ErrorKind::TemplateNotFound {
                TemplateError::NotFound(template.to_owned())
            } else {
                TemplateError::Render(err.to_string())
            }
        })?;
        tmpl.render(minijinja::value::Serde(&context))
            .map_err(|err| TemplateError::Render(err.to_string()))
    }
}
