//! Built-in CommonJS modules and shared JS option/error helpers.

pub(crate) mod crypto;
pub(crate) mod encoding;
pub(crate) mod hash;
pub(crate) mod http;
pub(crate) mod http_client;
pub(crate) mod jwt;
pub(crate) mod sites;
pub(crate) mod url;

use boa_engine::native_function::NativeFunctionPointer;
use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::{Attribute, PropertyKey};
use boa_engine::{
    Context, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction,
    js_string,
};

use encoding::Encoding;

pub(crate) fn type_error(message: &str) -> JsError {
    JsNativeError::typ().with_message(message.to_owned()).into()
}

pub(crate) fn error(message: &str) -> JsError {
    JsNativeError::error()
        .with_message(message.to_owned())
        .into()
}

/// Load a built-in module by its bare name.
pub(crate) fn load(name: &str, context: &mut Context) -> JsResult<JsValue> {
    match name {
        "crypto" => crypto::build(context),
        "hash" => hash::build(context),
        "http" => http::build(context),
        "jwt" => jwt::build(context),
        "url" => url::build(context),
        "sites" => {
            let capability = context
                .get_data::<crate::module::HostState>()
                .and_then(|state| state.sites.clone());
            match capability {
                Some(capability) => sites::build(context, capability),
                None => Err(error("unknown builtin module")),
            }
        }
        _ => Err(error("unknown builtin module")),
    }
}

/// Build a named native function object for a built-in module namespace.
pub(crate) fn native_function(
    context: &mut Context,
    name: &str,
    length: usize,
    function: NativeFunctionPointer,
) -> JsValue {
    FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(function))
        .name(JsString::from(name))
        .length(length)
        .constructor(false)
        .build()
        .into()
}

/// Build a plain object whose own properties are enumerable, writable and configurable.
/// The prelude freezes built-in module objects before caching them.
pub(crate) fn module_object(context: &mut Context, properties: Vec<(&str, JsValue)>) -> JsValue {
    let mut builder = ObjectInitializer::new(context);
    for (name, value) in properties {
        builder.property(js_string!(name), value, Attribute::all());
    }
    builder.build().into()
}

/// Extract a required string argument.
pub(crate) fn arg_string(args: &[JsValue], index: usize, name: &str) -> JsResult<String> {
    let message = format!("{name} must be a string");
    let Some(value) = args.get(index) else {
        return Err(type_error(&message));
    };
    value
        .as_string()
        .map(|text| text.to_std_string_lossy())
        .ok_or_else(|| type_error(&message))
}

pub(crate) fn is_plain_object(object: &JsObject, context: &mut Context) -> bool {
    let Some(prototype) = object.prototype() else {
        return true;
    };
    prototype == context.intrinsics().constructors().object().prototype()
}

fn safe_option_name(name: &str) -> String {
    name.chars()
        .take(64)
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
                ch
            } else {
                '?'
            }
        })
        .collect()
}

/// Validate an optional options object and reject unknown own fields.
pub(crate) fn options_object(
    value: Option<&JsValue>,
    allowed: &[&str],
    context: &mut Context,
) -> JsResult<Option<JsObject>> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_null_or_undefined() {
        return Ok(None);
    }
    let Some(object) = value.as_object() else {
        return Err(type_error("options must be an object"));
    };
    if value.is_callable() || object.is_array() || !is_plain_object(&object, context) {
        return Err(type_error("options must be a plain object"));
    }
    for key in object.own_property_keys(context)? {
        let name = match key {
            PropertyKey::String(text) => text.to_std_string_lossy(),
            PropertyKey::Index(index) => index.get().to_string(),
            PropertyKey::Symbol(_) => continue,
        };
        if !allowed.iter().any(|candidate| name.as_str() == *candidate) {
            return Err(type_error(&format!(
                "unknown option: {}",
                safe_option_name(&name)
            )));
        }
    }
    Ok(Some(object))
}

/// Read an own option field, treating omitted, `undefined` and `null` values as absent.
pub(crate) fn option_value(
    options: Option<&JsObject>,
    name: &str,
    context: &mut Context,
) -> JsResult<Option<JsValue>> {
    let Some(object) = options else {
        return Ok(None);
    };
    let key = JsString::from(name);
    if !object.has_own_property(key.clone(), context)? {
        return Ok(None);
    }
    let value = object.get(key, context)?;
    if value.is_null_or_undefined() {
        Ok(None)
    } else {
        Ok(Some(value))
    }
}

/// Read an optional string option field with a default value.
pub(crate) fn option_string(
    options: Option<&JsObject>,
    name: &str,
    default: Option<&str>,
    context: &mut Context,
) -> JsResult<Option<String>> {
    match option_value(options, name, context)? {
        Some(value) => match value.as_string() {
            Some(text) => Ok(Some(text.to_std_string_lossy())),
            None => Err(type_error(&format!("option {name} must be a string"))),
        },
        None => Ok(default.map(ToOwned::to_owned)),
    }
}

/// Read an optional encoding option field.
pub(crate) fn option_encoding(
    options: Option<&JsObject>,
    name: &str,
    default: Option<&str>,
    context: &mut Context,
) -> JsResult<Option<Encoding>> {
    let Some(value) = option_string(options, name, default, context)? else {
        return Ok(None);
    };
    Ok(Some(Encoding::parse(&value, name)?))
}
