//! `jwt` built-in module: JSON Web Token signing, verification and decoding.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsArray;
use boa_engine::property::Attribute;
use boa_engine::{Context, JsObject, JsResult, JsString, JsValue, js_string};
use serde_json::{Map, Value};
use time::OffsetDateTime;

use crate::builtins::crypto::ecdsa::{self, EcAlgorithm, EcSignatureFormat};
use crate::builtins::crypto::option_bool;
use crate::builtins::crypto::rsa::{self, RsaHash};
use crate::builtins::encoding::{Encoding, check_sync_size};
use crate::builtins::hash::hmac_bytes;
use crate::builtins::{
    arg_string, error, is_plain_object, module_object, native_function, option_encoding,
    option_string, option_value, options_object, type_error,
};

const SIGN_OPTIONS: &[&str] = &[
    "algorithm",
    "keyEncoding",
    "expiresIn",
    "notBefore",
    "issuer",
    "subject",
    "audience",
    "header",
];

const VERIFY_OPTIONS: &[&str] = &[
    "algorithms",
    "keyEncoding",
    "clockToleranceSeconds",
    "issuer",
    "audience",
];

const DECODE_OPTIONS: &[&str] = &["complete"];

/// Maximum integer exactly representable as a JS `number`.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Algorithm {
    Hs256,
    Hs384,
    Hs512,
    Rs256,
    Rs384,
    Rs512,
    Es256,
    Es384,
    Es512,
}

impl Algorithm {
    fn canonical(self) -> &'static str {
        match self {
            Self::Hs256 => "HS256",
            Self::Hs384 => "HS384",
            Self::Hs512 => "HS512",
            Self::Rs256 => "RS256",
            Self::Rs384 => "RS384",
            Self::Rs512 => "RS512",
            Self::Es256 => "ES256",
            Self::Es384 => "ES384",
            Self::Es512 => "ES512",
        }
    }

    fn parse_option(name: &str) -> Option<Self> {
        match name.trim().to_ascii_uppercase().as_str() {
            "HS256" => Some(Self::Hs256),
            "HS384" => Some(Self::Hs384),
            "HS512" => Some(Self::Hs512),
            "RS256" => Some(Self::Rs256),
            "RS384" => Some(Self::Rs384),
            "RS512" => Some(Self::Rs512),
            "ES256" => Some(Self::Es256),
            "ES384" => Some(Self::Es384),
            "ES512" => Some(Self::Es512),
            _ => None,
        }
    }

    /// Token header algorithms must exactly match the canonical uppercase name.
    fn from_header(name: &str) -> Option<Self> {
        match name {
            "HS256" => Some(Self::Hs256),
            "HS384" => Some(Self::Hs384),
            "HS512" => Some(Self::Hs512),
            "RS256" => Some(Self::Rs256),
            "RS384" => Some(Self::Rs384),
            "RS512" => Some(Self::Rs512),
            "ES256" => Some(Self::Es256),
            "ES384" => Some(Self::Es384),
            "ES512" => Some(Self::Es512),
            _ => None,
        }
    }

    fn is_hs(self) -> bool {
        matches!(self, Self::Hs256 | Self::Hs384 | Self::Hs512)
    }

    fn hmac_name(self) -> Option<&'static str> {
        match self {
            Self::Hs256 => Some("sha256"),
            Self::Hs384 => Some("sha384"),
            Self::Hs512 => Some("sha512"),
            _ => None,
        }
    }

    fn rsa_hash(self) -> Option<RsaHash> {
        match self {
            Self::Rs256 => Some(RsaHash::Sha256),
            Self::Rs384 => Some(RsaHash::Sha384),
            Self::Rs512 => Some(RsaHash::Sha512),
            _ => None,
        }
    }

    fn ec_algorithm(self) -> Option<EcAlgorithm> {
        match self {
            Self::Es256 => Some(EcAlgorithm::Es256),
            Self::Es384 => Some(EcAlgorithm::Es384),
            Self::Es512 => Some(EcAlgorithm::Es512),
            _ => None,
        }
    }
}

#[derive(Debug)]
struct Audience {
    values: Vec<String>,
    is_array: bool,
}

struct ParsedToken {
    header: Map<String, Value>,
    payload: Map<String, Value>,
    signature_segment: String,
    signature_bytes: Vec<u8>,
    signing_input: String,
}

fn parse_algorithm_option(name: &str) -> JsResult<Algorithm> {
    Algorithm::parse_option(name).ok_or_else(|| type_error("unsupported JWT algorithm"))
}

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
        return Err(type_error("value is not JSON serializable"));
    };
    let result = function
        .call(&JsValue::undefined(), &[value.clone()], context)
        .map_err(|_| type_error("value is not JSON serializable"))?;
    let Some(text) = result.as_string() else {
        return Err(type_error("value is not JSON serializable"));
    };
    Ok(text.to_std_string_lossy())
}

fn stringify_object(
    value: &JsValue,
    name: &str,
    context: &mut Context,
) -> JsResult<Map<String, Value>> {
    let text = json_stringify(value, context)
        .map_err(|_| type_error(&format!("{name} must be JSON serializable")))?;
    check_sync_size(text.len(), name)?;
    let parsed: Value = serde_json::from_str(&text)
        .map_err(|_| type_error(&format!("{name} must serialize to a JSON object")))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err(type_error(&format!(
            "{name} must serialize to a JSON object"
        ))),
    }
}

fn parse_audience_value(value: &JsValue, name: &str, context: &mut Context) -> JsResult<Audience> {
    if let Some(text) = value.as_string() {
        let text = text.to_std_string_lossy();
        check_sync_size(text.len(), name)?;
        return Ok(Audience {
            values: vec![text],
            is_array: false,
        });
    }
    let Some(array_object) = value.as_object().filter(|object| object.is_array()) else {
        return Err(type_error(&format!(
            "option {name} must be a string or string array"
        )));
    };
    let array = JsArray::from_object(array_object)?;
    let length = array.length(context)?;
    let mut values = Vec::new();
    for index in 0..length {
        let item = array.get(index as u32, context)?;
        let Some(text) = item.as_string() else {
            return Err(type_error(&format!(
                "option {name} must contain only strings"
            )));
        };
        let text = text.to_std_string_lossy();
        check_sync_size(text.len(), name)?;
        values.push(text);
    }
    Ok(Audience {
        values,
        is_array: true,
    })
}

fn parse_duration_string(input: &str) -> Option<u64> {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut index = 0usize;
    let mut total = 0u64;
    while index < bytes.len() {
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == start {
            return None;
        }
        let mut amount = 0u64;
        for &digit in &bytes[start..index] {
            amount = amount
                .checked_mul(10)?
                .checked_add(u64::from(digit - b'0'))?;
        }
        let Some(&unit) = bytes.get(index) else {
            return None;
        };
        index += 1;
        let multiplier = match unit {
            b's' => 1u64,
            b'm' => 60,
            b'h' => 3600,
            b'd' => 86_400,
            _ => return None,
        };
        total = total.checked_add(amount.checked_mul(multiplier)?)?;
    }
    Some(total)
}

fn parse_duration(value: &JsValue, name: &str) -> JsResult<i64> {
    let invalid = || {
        type_error(&format!(
            "option {name} must be a non-negative integer or duration string"
        ))
    };
    let total = if let Some(number) = value.as_number() {
        if !number.is_finite() || number.fract() != 0.0 || number < 0.0 || number > MAX_SAFE_INTEGER
        {
            return Err(invalid());
        }
        number as u64
    } else if let Some(text) = value.as_string() {
        parse_duration_string(&text.to_std_string_lossy()).ok_or_else(invalid)?
    } else {
        return Err(invalid());
    };
    i64::try_from(total).map_err(|_| type_error(&format!("option {name} is too large")))
}

fn parse_duration_option(
    options: Option<&JsObject>,
    name: &str,
    require_positive: bool,
    context: &mut Context,
) -> JsResult<Option<i64>> {
    let Some(value) = option_value(options, name, context)? else {
        return Ok(None);
    };
    let total = parse_duration(&value, name)?;
    if require_positive && total <= 0 {
        return Err(type_error(&format!("option {name} must be greater than 0")));
    }
    Ok(Some(total))
}

fn parse_algorithms_option(
    options: Option<&JsObject>,
    context: &mut Context,
) -> JsResult<Vec<Algorithm>> {
    let Some(value) = option_value(options, "algorithms", context)? else {
        return Ok(vec![Algorithm::Hs256]);
    };
    if let Some(text) = value.as_string() {
        return Ok(vec![parse_algorithm_option(&text.to_std_string_lossy())?]);
    }
    let Some(array_object) = value.as_object().filter(|object| object.is_array()) else {
        return Err(type_error(
            "option algorithms must be a string or string array",
        ));
    };
    let array = JsArray::from_object(array_object)?;
    let length = array.length(context)?;
    let mut algorithms = Vec::new();
    for index in 0..length {
        let item = array.get(index as u32, context)?;
        let Some(text) = item.as_string() else {
            return Err(type_error(
                "option algorithms must be a string or string array",
            ));
        };
        algorithms.push(parse_algorithm_option(&text.to_std_string_lossy())?);
    }
    Ok(algorithms)
}

fn parse_clock_tolerance(options: Option<&JsObject>, context: &mut Context) -> JsResult<i64> {
    let Some(value) = option_value(options, "clockToleranceSeconds", context)? else {
        return Ok(0);
    };
    let Some(number) = value.as_number() else {
        return Err(type_error(
            "option clockToleranceSeconds must be a non-negative integer",
        ));
    };
    if !number.is_finite() || number.fract() != 0.0 || number < 0.0 || number > MAX_SAFE_INTEGER {
        return Err(type_error(
            "option clockToleranceSeconds must be a non-negative integer",
        ));
    }
    i64::try_from(number as u64)
        .map_err(|_| type_error("option clockToleranceSeconds is too large"))
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn hs_key_bytes(encoding: Encoding, key: &str) -> JsResult<Vec<u8>> {
    let bytes = encoding.decode(key, "key")?;
    if bytes.is_empty() || contains_bytes(&bytes, b"-----BEGIN ") {
        return Err(error("invalid HS key"));
    }
    Ok(bytes)
}

fn constant_time_equal(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in left.iter().zip(right.iter()) {
        diff |= left ^ right;
    }
    std::hint::black_box(diff) == 0
}

fn decode_segment(segment: &str) -> Option<Vec<u8>> {
    if segment.is_empty()
        || segment.len() % 4 == 1
        || !segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return None;
    }
    URL_SAFE_NO_PAD.decode(segment).ok()
}

fn parse_json_object(bytes: &[u8]) -> Option<Map<String, Value>> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    match value {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn parse_token(token: &str) -> Result<ParsedToken, ()> {
    let segments: Vec<&str> = token.split('.').collect();
    if segments.len() != 3 {
        return Err(());
    }
    let (header_segment, payload_segment, signature_segment) =
        (segments[0], segments[1], segments[2]);
    if header_segment.is_empty() || payload_segment.is_empty() || signature_segment.is_empty() {
        return Err(());
    }
    let header_bytes = decode_segment(header_segment).ok_or(())?;
    let payload_bytes = decode_segment(payload_segment).ok_or(())?;
    let signature_bytes = decode_segment(signature_segment).ok_or(())?;
    let header = parse_json_object(&header_bytes).ok_or(())?;
    let payload = parse_json_object(&payload_bytes).ok_or(())?;
    let signing_input = format!("{header_segment}.{payload_segment}");
    Ok(ParsedToken {
        header,
        payload,
        signature_segment: signature_segment.to_string(),
        signature_bytes,
        signing_input,
    })
}

fn claim_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64().filter(|number| number.is_finite()),
        _ => None,
    }
}

fn validate_claims(
    payload: &Map<String, Value>,
    tolerance: i64,
    issuer: Option<&str>,
    audience: Option<&[String]>,
) -> JsResult<()> {
    let now = OffsetDateTime::now_utc().unix_timestamp() as f64;
    let tolerance = tolerance as f64;
    if let Some(exp) = payload.get("exp") {
        let exp = claim_number(exp).ok_or_else(|| error("JWT exp claim is invalid"))?;
        if now >= exp + tolerance {
            return Err(error("JWT token has expired"));
        }
    }
    if let Some(nbf) = payload.get("nbf") {
        let nbf = claim_number(nbf).ok_or_else(|| error("JWT nbf claim is invalid"))?;
        if now + tolerance < nbf {
            return Err(error("JWT token is not active yet"));
        }
    }
    if let Some(expected_issuer) = issuer {
        match payload.get("iss") {
            Some(Value::String(actual)) if actual == expected_issuer => {}
            _ => return Err(error("JWT issuer mismatch")),
        }
    }
    if let Some(expected_audience) = audience {
        let actual: Vec<&str> = match payload.get("aud") {
            Some(Value::String(text)) => vec![text.as_str()],
            Some(Value::Array(items)) => {
                let mut values = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        Value::String(text) => values.push(text.as_str()),
                        _ => return Err(error("JWT audience mismatch")),
                    }
                }
                values
            }
            _ => return Err(error("JWT audience mismatch")),
        };
        if !expected_audience
            .iter()
            .any(|expected| actual.iter().any(|candidate| candidate == expected))
        {
            return Err(error("JWT audience mismatch"));
        }
    }
    Ok(())
}

fn native_sign(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let payload_value = args
        .first()
        .ok_or_else(|| type_error("payload must be a plain object"))?;
    plain_object(payload_value, "payload", context)?;
    let key = arg_string(args, 1, "key")?;
    check_sync_size(key.len(), "key")?;
    let options = options_object(args.get(2), SIGN_OPTIONS, context)?;

    let algorithm_name = option_string(options.as_ref(), "algorithm", Some("HS256"), context)?
        .unwrap_or_else(|| "HS256".to_string());
    let algorithm = parse_algorithm_option(&algorithm_name)?;
    let key_encoding_present = option_value(options.as_ref(), "keyEncoding", context)?.is_some();
    let key_encoding = option_encoding(options.as_ref(), "keyEncoding", Some("utf8"), context)?
        .unwrap_or(Encoding::Utf8);
    if !algorithm.is_hs() && key_encoding_present {
        return Err(type_error(
            "option keyEncoding is only supported for HS algorithms",
        ));
    }

    let expires_in = parse_duration_option(options.as_ref(), "expiresIn", true, context)?;
    let not_before = parse_duration_option(options.as_ref(), "notBefore", false, context)?;
    let issuer = option_string(options.as_ref(), "issuer", None, context)?;
    let subject = option_string(options.as_ref(), "subject", None, context)?;
    let audience = match option_value(options.as_ref(), "audience", context)? {
        Some(value) => Some(parse_audience_value(&value, "audience", context)?),
        None => None,
    };
    let header_extra = match option_value(options.as_ref(), "header", context)? {
        Some(value) => {
            plain_object(&value, "options.header", context)?;
            Some(stringify_object(&value, "options.header", context)?)
        }
        None => None,
    };
    let hs_key = if algorithm.is_hs() {
        Some(hs_key_bytes(key_encoding, &key)?)
    } else {
        None
    };

    let mut payload = stringify_object(payload_value, "payload", context)?;
    let now = OffsetDateTime::now_utc().unix_timestamp();
    if !payload.contains_key("iat") {
        payload.insert("iat".to_string(), Value::from(now));
    }
    if let Some(duration) = expires_in {
        let exp = now
            .checked_add(duration)
            .ok_or_else(|| type_error("option expiresIn is too large"))?;
        payload.insert("exp".to_string(), Value::from(exp));
    }
    if let Some(duration) = not_before {
        let nbf = now
            .checked_add(duration)
            .ok_or_else(|| type_error("option notBefore is too large"))?;
        payload.insert("nbf".to_string(), Value::from(nbf));
    }
    if let Some(issuer) = issuer {
        payload.insert("iss".to_string(), Value::String(issuer));
    }
    if let Some(subject) = subject {
        payload.insert("sub".to_string(), Value::String(subject));
    }
    if let Some(audience) = audience {
        let value = if audience.is_array {
            Value::Array(audience.values.into_iter().map(Value::String).collect())
        } else {
            Value::String(audience.values.into_iter().next().unwrap_or_default())
        };
        payload.insert("aud".to_string(), value);
    }

    let mut header = Map::new();
    header.insert("typ".to_string(), Value::String("JWT".to_string()));
    if let Some(extra) = header_extra {
        for (name, value) in extra {
            header.insert(name, value);
        }
    }
    header.insert(
        "alg".to_string(),
        Value::String(algorithm.canonical().to_string()),
    );

    let header_json = serde_json::to_string(&Value::Object(header))
        .map_err(|_| error("failed to encode JWT header"))?;
    let payload_json = serde_json::to_string(&Value::Object(payload))
        .map_err(|_| error("failed to encode JWT payload"))?;
    let header_encoded = URL_SAFE_NO_PAD.encode(header_json.as_bytes());
    let payload_encoded = URL_SAFE_NO_PAD.encode(payload_json.as_bytes());
    let signing_input = format!("{header_encoded}.{payload_encoded}");
    let signature = if let Some(hash_name) = algorithm.hmac_name() {
        let key_bytes = hs_key
            .as_deref()
            .ok_or_else(|| error("failed to sign JWT"))?;
        hmac_bytes(hash_name, key_bytes, signing_input.as_bytes())
            .map_err(|_| error("failed to sign JWT"))?
    } else if let Some(hash) = algorithm.rsa_hash() {
        rsa::sign(hash, &key, signing_input.as_bytes()).map_err(|message| error(&message))?
    } else if let Some(ec_algorithm) = algorithm.ec_algorithm() {
        ecdsa::sign(
            ec_algorithm,
            &key,
            signing_input.as_bytes(),
            EcSignatureFormat::Ieee,
        )
        .map_err(|message| error(&message))?
    } else {
        return Err(error("unsupported JWT algorithm"));
    };
    let signature_encoded = URL_SAFE_NO_PAD.encode(&signature);
    let token = format!("{signing_input}.{signature_encoded}");
    check_sync_size(token.len(), "token")?;
    Ok(JsValue::from(JsString::from(token)))
}

fn native_verify(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let token = arg_string(args, 0, "token")?;
    let key = arg_string(args, 1, "key")?;
    check_sync_size(token.len(), "token")?;
    check_sync_size(key.len(), "key")?;
    let options = options_object(args.get(2), VERIFY_OPTIONS, context)?;
    let algorithms = parse_algorithms_option(options.as_ref(), context)?;
    let key_encoding_present = option_value(options.as_ref(), "keyEncoding", context)?.is_some();
    let key_encoding = option_encoding(options.as_ref(), "keyEncoding", Some("utf8"), context)?
        .unwrap_or(Encoding::Utf8);
    let tolerance = parse_clock_tolerance(options.as_ref(), context)?;
    let issuer = option_string(options.as_ref(), "issuer", None, context)?;
    let audience = match option_value(options.as_ref(), "audience", context)? {
        Some(value) => Some(parse_audience_value(&value, "audience", context)?.values),
        None => None,
    };

    let parsed = parse_token(&token).map_err(|_| error("JWT token is malformed"))?;
    let algorithm_name = match parsed.header.get("alg") {
        Some(Value::String(name)) => name.as_str(),
        _ => return Err(error("JWT algorithm not allowed")),
    };
    let algorithm =
        Algorithm::from_header(algorithm_name).ok_or_else(|| error("JWT algorithm not allowed"))?;
    if key_encoding_present && !algorithm.is_hs() {
        return Err(type_error(
            "option keyEncoding is only supported for HS algorithms",
        ));
    }
    if !algorithms.contains(&algorithm) {
        return Err(error("JWT algorithm not allowed"));
    }

    let signature_valid = if let Some(hash_name) = algorithm.hmac_name() {
        let key_bytes = hs_key_bytes(key_encoding, &key)?;
        let expected = hmac_bytes(hash_name, &key_bytes, parsed.signing_input.as_bytes())
            .map_err(|_| error("JWT signature invalid"))?;
        constant_time_equal(&expected, &parsed.signature_bytes)
    } else if let Some(hash) = algorithm.rsa_hash() {
        rsa::verify(
            hash,
            &key,
            parsed.signing_input.as_bytes(),
            &parsed.signature_bytes,
        )
        .map_err(|message| error(&message))?
    } else if let Some(ec_algorithm) = algorithm.ec_algorithm() {
        ecdsa::verify(
            ec_algorithm,
            &key,
            parsed.signing_input.as_bytes(),
            &parsed.signature_bytes,
            EcSignatureFormat::Ieee,
        )
        .map_err(|message| error(&message))?
    } else {
        return Err(error("JWT algorithm not allowed"));
    };
    if !signature_valid {
        return Err(error("JWT signature invalid"));
    }

    validate_claims(
        &parsed.payload,
        tolerance,
        issuer.as_deref(),
        audience.as_deref(),
    )?;
    JsValue::from_json(&Value::Object(parsed.payload), context)
        .map_err(|_| error("JWT payload is invalid"))
}

fn native_decode(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let token = arg_string(args, 0, "token")?;
    check_sync_size(token.len(), "token")?;
    let options = options_object(args.get(1), DECODE_OPTIONS, context)?;
    let complete = option_bool(options.as_ref(), "complete", false, context)?;
    let parsed = parse_token(&token).map_err(|_| error("JWT token is malformed"))?;
    let payload = JsValue::from_json(&Value::Object(parsed.payload), context)
        .map_err(|_| error("JWT payload is invalid"))?;
    if !complete {
        return Ok(payload);
    }
    let header = JsValue::from_json(&Value::Object(parsed.header), context)
        .map_err(|_| error("JWT header is invalid"))?;
    let mut builder = ObjectInitializer::new(context);
    builder.property(js_string!("header"), header, Attribute::all());
    builder.property(js_string!("payload"), payload, Attribute::all());
    builder.property(
        js_string!("signature"),
        JsString::from(parsed.signature_segment),
        Attribute::all(),
    );
    Ok(builder.build().into())
}

/// Build the `jwt` module exports object.
pub(crate) fn build(context: &mut Context) -> JsResult<JsValue> {
    let sign = native_function(context, "sign", 3, native_sign);
    let verify = native_function(context, "verify", 3, native_verify);
    let decode = native_function(context, "decode", 2, native_decode);
    Ok(module_object(
        context,
        vec![("sign", sign), ("verify", verify), ("decode", decode)],
    ))
}
