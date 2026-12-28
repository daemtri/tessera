//! `hash` built-in module: digest and HMAC helpers.

use boa_engine::{Context, JsResult, JsString, JsValue};
use hmac::{Hmac, Mac};
use md5::Md5;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};

use crate::builtins::encoding::{Encoding, check_sync_size};
use crate::builtins::{
    arg_string, error, module_object, native_function, option_encoding, options_object, type_error,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Algorithm {
    Md5,
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

fn parse_algorithm(name: &str) -> Option<Algorithm> {
    match name.trim().to_ascii_lowercase().as_str() {
        "md5" => Some(Algorithm::Md5),
        "sha1" => Some(Algorithm::Sha1),
        "sha256" => Some(Algorithm::Sha256),
        "sha384" => Some(Algorithm::Sha384),
        "sha512" => Some(Algorithm::Sha512),
        _ => None,
    }
}

fn digest_algorithm(algorithm: Algorithm, data: &[u8]) -> Vec<u8> {
    match algorithm {
        Algorithm::Md5 => Md5::digest(data).to_vec(),
        Algorithm::Sha1 => Sha1::digest(data).to_vec(),
        Algorithm::Sha256 => Sha256::digest(data).to_vec(),
        Algorithm::Sha384 => Sha384::digest(data).to_vec(),
        Algorithm::Sha512 => Sha512::digest(data).to_vec(),
    }
}

fn hmac_algorithm(algorithm: Algorithm, key: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    macro_rules! hmac_digest {
        ($digest:ty) => {{
            let mut mac =
                <Hmac<$digest>>::new_from_slice(key).map_err(|_| "invalid hmac key".to_string())?;
            mac.update(data);
            Ok(mac.finalize().into_bytes().to_vec())
        }};
    }
    match algorithm {
        Algorithm::Md5 => hmac_digest!(Md5),
        Algorithm::Sha1 => hmac_digest!(Sha1),
        Algorithm::Sha256 => hmac_digest!(Sha256),
        Algorithm::Sha384 => hmac_digest!(Sha384),
        Algorithm::Sha512 => hmac_digest!(Sha512),
    }
}

/// Compute a raw digest for one of the supported algorithms.
pub(crate) fn digest_bytes(algorithm: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let Some(algorithm) = parse_algorithm(algorithm) else {
        return Err("unsupported hash algorithm".to_string());
    };
    Ok(digest_algorithm(algorithm, data))
}

/// Compute a raw HMAC for one of the supported algorithms.
pub(crate) fn hmac_bytes(algorithm: &str, key: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let Some(algorithm) = parse_algorithm(algorithm) else {
        return Err("unsupported hash algorithm".to_string());
    };
    hmac_algorithm(algorithm, key, data)
}

fn parse_js_algorithm(name: &str) -> JsResult<Algorithm> {
    parse_algorithm(name).ok_or_else(|| type_error("unsupported hash algorithm"))
}

fn native_digest(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let algorithm_name = arg_string(args, 0, "algorithm")?;
    parse_js_algorithm(&algorithm_name)?;
    let data = arg_string(args, 1, "data")?;
    let options = options_object(args.get(2), &["inputEncoding", "outputEncoding"], context)?;
    let input_encoding = option_encoding(options.as_ref(), "inputEncoding", Some("utf8"), context)?
        .unwrap_or(Encoding::Utf8);
    let output_encoding =
        option_encoding(options.as_ref(), "outputEncoding", Some("hex"), context)?
            .unwrap_or(Encoding::Hex);
    let input = input_encoding.decode(&data, "data")?;
    let digest = digest_bytes(&algorithm_name, &input)
        .map_err(|_| type_error("unsupported hash algorithm"))?;
    let encoded = output_encoding.encode(&digest, "output")?;
    check_sync_size(encoded.len(), "output")?;
    Ok(JsValue::from(JsString::from(encoded)))
}

fn native_hmac(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let algorithm_name = arg_string(args, 0, "algorithm")?;
    parse_js_algorithm(&algorithm_name)?;
    let key = arg_string(args, 1, "key")?;
    let data = arg_string(args, 2, "data")?;
    let options = options_object(
        args.get(3),
        &["keyEncoding", "inputEncoding", "outputEncoding"],
        context,
    )?;
    let key_encoding = option_encoding(options.as_ref(), "keyEncoding", Some("utf8"), context)?
        .unwrap_or(Encoding::Utf8);
    let input_encoding = option_encoding(options.as_ref(), "inputEncoding", Some("utf8"), context)?
        .unwrap_or(Encoding::Utf8);
    let output_encoding =
        option_encoding(options.as_ref(), "outputEncoding", Some("hex"), context)?
            .unwrap_or(Encoding::Hex);
    let key_bytes = key_encoding.decode(&key, "key")?;
    let data_bytes = input_encoding.decode(&data, "data")?;
    let mac = hmac_bytes(&algorithm_name, &key_bytes, &data_bytes)
        .map_err(|_| error("failed to compute hmac"))?;
    let encoded = output_encoding.encode(&mac, "output")?;
    check_sync_size(encoded.len(), "output")?;
    Ok(JsValue::from(JsString::from(encoded)))
}

/// Build the `hash` module exports object.
pub(crate) fn build(context: &mut Context) -> JsResult<JsValue> {
    let digest = native_function(context, "digest", 3, native_digest);
    let hmac = native_function(context, "hmac", 4, native_hmac);
    Ok(module_object(
        context,
        vec![("digest", digest), ("hmac", hmac)],
    ))
}
