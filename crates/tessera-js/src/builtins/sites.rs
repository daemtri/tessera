//! `sites` built-in module: forwards calls to the host-provided capability.

use std::sync::Arc;

use boa_engine::{
    Context, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue, js_string,
};
use serde_json::Value;

use crate::builtins::{error, is_plain_object, module_object, native_function, type_error};
use crate::module::HostState;
use crate::response::truncate_chars;
use crate::sites::{SitesCapability, SitesError};

fn plain_object(value: &JsValue, name: &str, context: &mut Context) -> JsResult<JsObject> {
    let Some(object) = value.as_object() else {
        return Err(type_error(&format!("{name} must be a plain object")));
    };
    if value.is_callable() || object.is_array() || !is_plain_object(&object, context) {
        return Err(type_error(&format!("{name} must be a plain object")));
    }
    Ok(object)
}

fn json_stringify(value: &JsValue, context: &mut Context) -> JsResult<String> {
    let json = context.intrinsics().objects().json();
    let stringify = json.get(js_string!("stringify"), context)?;
    let Some(function) = stringify.as_object().filter(JsObject::is_callable) else {
        return Err(type_error("params is not JSON serializable"));
    };
    let result = function
        .call(&JsValue::undefined(), &[value.clone()], context)
        .map_err(|_| type_error("params is not JSON serializable"))?;
    let Some(text) = result.as_string() else {
        return Err(type_error("params is not JSON serializable"));
    };
    Ok(text.to_std_string_lossy())
}

fn parse_params(args: &[JsValue], context: &mut Context) -> JsResult<Value> {
    let Some(value) = args.get(1) else {
        return Ok(serde_json::json!({}));
    };
    if value.is_null_or_undefined() {
        return Ok(serde_json::json!({}));
    }
    plain_object(value, "params", context)?;
    let text = json_stringify(value, context)?;
    let parsed: Value =
        serde_json::from_str(&text).map_err(|_| type_error("params must be JSON serializable"))?;
    if !parsed.is_object() {
        return Err(type_error("params must serialize to a JSON object"));
    }
    Ok(parsed)
}

fn native_call(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let method = args
        .first()
        .and_then(JsValue::as_string)
        .map(|text| text.to_std_string_lossy())
        .filter(|text| !text.is_empty())
        .ok_or_else(|| type_error("method must be a non-empty string"))?;
    let params = parse_params(args, context)?;

    let (capability, active) = match context.get_data::<HostState>() {
        Some(state) => (state.sites.clone(), state.current_op.get().is_some()),
        None => (None, false),
    };
    if !active {
        return Err(error("sites is only available during an operation"));
    }
    let Some(capability) = capability else {
        return Err(error("sites is not available"));
    };

    match capability.call(&method, &params) {
        Ok(value) => JsValue::from_json(&value, context),
        Err(err) => {
            let SitesError { code, message } = err;
            let mut text = format!("{code}: {message}");
            if text.chars().count() > 512 {
                text = truncate_chars(&text, 509);
            }
            let object = JsNativeError::error()
                .with_message(text)
                .into_opaque(context);
            object.set(js_string!("code"), JsString::from(code), false, context)?;
            Err(JsError::from_opaque(JsValue::from(object)))
        }
    }
}

/// Build the `sites` module exports object.
pub(crate) fn build(
    context: &mut Context,
    _capability: Arc<dyn SitesCapability>,
) -> JsResult<JsValue> {
    let call = native_function(context, "call", 2, native_call);
    Ok(module_object(context, vec![("call", call)]))
}
