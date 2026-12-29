//! ECDSA signatures for the `crypto` built-in module.

use boa_engine::{Context, JsResult, JsString, JsValue};
use p256::ecdsa::signature::{Signer, Verifier};
use p256::pkcs8::{DecodePrivateKey, DecodePublicKey};

use crate::builtins::encoding::{Encoding, check_sync_size};
use crate::builtins::{
    error, module_object, native_function, option_encoding, option_string, options_object,
    type_error,
};

use super::{certificate_spki_der, check_rust_size, pem_label, required_option_string};

const ECDSA_SIGN_OPTIONS: &[&str] = &[
    "privateKeyPem",
    "data",
    "algorithm",
    "format",
    "dataEncoding",
    "outputEncoding",
];

const ECDSA_VERIFY_OPTIONS: &[&str] = &[
    "publicKeyPem",
    "data",
    "signature",
    "algorithm",
    "format",
    "dataEncoding",
    "signatureEncoding",
];

/// Supported ECDSA curves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EcAlgorithm {
    Es256,
    Es384,
    Es512,
}

/// Supported ECDSA signature encodings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EcSignatureFormat {
    Ieee,
    Der,
}

fn parse_ec_algorithm(value: &str) -> Option<EcAlgorithm> {
    match value.trim().to_ascii_lowercase().as_str() {
        "es256" => Some(EcAlgorithm::Es256),
        "es384" => Some(EcAlgorithm::Es384),
        "es512" => Some(EcAlgorithm::Es512),
        _ => None,
    }
}

fn parse_ec_format(value: &str) -> Option<EcSignatureFormat> {
    match value.trim().to_ascii_lowercase().as_str() {
        "ieee" => Some(EcSignatureFormat::Ieee),
        "der" => Some(EcSignatureFormat::Der),
        _ => None,
    }
}

macro_rules! sign_variant {
    ($curve:ident, $pem:expr, $data:expr, $format:expr) => {{
        let pem = $pem;
        let label = pem_label(pem)?;
        let trimmed = pem.trim();
        let secret = match label {
            "EC PRIVATE KEY" => $curve::SecretKey::from_sec1_pem(trimmed)
                .map_err(|_| "invalid EC private key".to_string())?,
            "PRIVATE KEY" => <$curve::SecretKey as DecodePrivateKey>::from_pkcs8_pem(trimmed)
                .map_err(|_| "invalid EC private key".to_string())?,
            "ENCRYPTED PRIVATE KEY" => {
                return Err("encrypted private keys are not supported".to_string());
            }
            _ => return Err("unsupported EC private key format".to_string()),
        };
        let signing_key = $curve::ecdsa::SigningKey::from(&secret);
        let signature: $curve::ecdsa::Signature = signing_key
            .try_sign($data)
            .map_err(|_| "EC signing failed".to_string())?;
        match $format {
            EcSignatureFormat::Ieee => Ok(signature.to_vec()),
            EcSignatureFormat::Der => Ok(signature.to_der().to_bytes().to_vec()),
        }
    }};
}

macro_rules! verify_variant {
    ($curve:ident, $pem:expr, $data:expr, $signature:expr, $format:expr) => {{
        let pem = $pem;
        let label = pem_label(pem)?;
        let trimmed = pem.trim();
        let verifying_key = match label {
            "PUBLIC KEY" => {
                <$curve::ecdsa::VerifyingKey as DecodePublicKey>::from_public_key_pem(trimmed)
                    .map_err(|_| "invalid EC public key".to_string())?
            }
            "CERTIFICATE" => {
                let spki = certificate_spki_der(trimmed)?;
                <$curve::ecdsa::VerifyingKey as DecodePublicKey>::from_public_key_der(&spki)
                    .map_err(|_| "invalid EC public key".to_string())?
            }
            _ => return Err("unsupported EC public key format".to_string()),
        };
        let parsed = match $format {
            EcSignatureFormat::Ieee => $curve::ecdsa::Signature::from_slice($signature),
            EcSignatureFormat::Der => $curve::ecdsa::Signature::from_der($signature),
        };
        let Ok(signature) = parsed else {
            return Ok(false);
        };
        Ok(verifying_key.verify($data, &signature).is_ok())
    }};
}

/// Sign `data` with an ECDSA private key using the requested signature format.
pub(crate) fn sign(
    algorithm: EcAlgorithm,
    private_key_pem: &str,
    data: &[u8],
    format: EcSignatureFormat,
) -> Result<Vec<u8>, String> {
    check_rust_size(private_key_pem.len(), "private key")?;
    check_rust_size(data.len(), "data")?;
    match algorithm {
        EcAlgorithm::Es256 => sign_variant!(p256, private_key_pem, data, format),
        EcAlgorithm::Es384 => sign_variant!(p384, private_key_pem, data, format),
        EcAlgorithm::Es512 => sign_variant!(p521, private_key_pem, data, format),
    }
}

/// Verify an ECDSA signature. Malformed signatures return `Ok(false)`.
pub(crate) fn verify(
    algorithm: EcAlgorithm,
    public_key_pem: &str,
    data: &[u8],
    signature: &[u8],
    format: EcSignatureFormat,
) -> Result<bool, String> {
    check_rust_size(public_key_pem.len(), "public key")?;
    check_rust_size(data.len(), "data")?;
    check_rust_size(signature.len(), "signature")?;
    match algorithm {
        EcAlgorithm::Es256 => verify_variant!(p256, public_key_pem, data, signature, format),
        EcAlgorithm::Es384 => verify_variant!(p384, public_key_pem, data, signature, format),
        EcAlgorithm::Es512 => verify_variant!(p521, public_key_pem, data, signature, format),
    }
}

fn native_ecdsa_sign(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let options = options_object(args.first(), ECDSA_SIGN_OPTIONS, context)?;
    let options = options.as_ref();
    let private_key_pem = required_option_string(options, "privateKeyPem", context)?;
    let data_text = required_option_string(options, "data", context)?;
    let algorithm = option_string(options, "algorithm", Some("ES256"), context)?
        .unwrap_or_else(|| "ES256".to_string());
    let algorithm =
        parse_ec_algorithm(&algorithm).ok_or_else(|| type_error("unsupported ECDSA algorithm"))?;
    let format = option_string(options, "format", Some("ieee"), context)?
        .unwrap_or_else(|| "ieee".to_string());
    let format =
        parse_ec_format(&format).ok_or_else(|| type_error("invalid ECDSA signature format"))?;
    let data_encoding =
        option_encoding(options, "dataEncoding", Some("utf8"), context)?.unwrap_or(Encoding::Utf8);
    let output_encoding = option_encoding(options, "outputEncoding", Some("base64"), context)?
        .unwrap_or(Encoding::Base64);
    let data = data_encoding.decode(&data_text, "data")?;
    let signature =
        sign(algorithm, &private_key_pem, &data, format).map_err(|message| error(&message))?;
    let encoded = output_encoding.encode(&signature, "output")?;
    check_sync_size(encoded.len(), "output")?;
    Ok(JsValue::from(JsString::from(encoded)))
}

fn native_ecdsa_verify(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let options = options_object(args.first(), ECDSA_VERIFY_OPTIONS, context)?;
    let options = options.as_ref();
    let public_key_pem = required_option_string(options, "publicKeyPem", context)?;
    let data_text = required_option_string(options, "data", context)?;
    let signature_text = required_option_string(options, "signature", context)?;
    let algorithm = option_string(options, "algorithm", Some("ES256"), context)?
        .unwrap_or_else(|| "ES256".to_string());
    let algorithm =
        parse_ec_algorithm(&algorithm).ok_or_else(|| type_error("unsupported ECDSA algorithm"))?;
    let format = option_string(options, "format", Some("ieee"), context)?
        .unwrap_or_else(|| "ieee".to_string());
    let format =
        parse_ec_format(&format).ok_or_else(|| type_error("invalid ECDSA signature format"))?;
    let data_encoding =
        option_encoding(options, "dataEncoding", Some("utf8"), context)?.unwrap_or(Encoding::Utf8);
    let signature_encoding =
        option_encoding(options, "signatureEncoding", Some("base64"), context)?
            .unwrap_or(Encoding::Base64);
    let data = data_encoding.decode(&data_text, "data")?;
    let signature = signature_encoding.decode(&signature_text, "signature")?;
    let valid = verify(algorithm, &public_key_pem, &data, &signature, format)
        .map_err(|message| error(&message))?;
    Ok(JsValue::from(valid))
}

/// Build the `crypto.ecdsa` namespace object.
pub(crate) fn build(context: &mut Context) -> JsResult<JsValue> {
    let sign = native_function(context, "sign", 1, native_ecdsa_sign);
    let verify = native_function(context, "verify", 1, native_ecdsa_verify);
    Ok(module_object(
        context,
        vec![("sign", sign), ("verify", verify)],
    ))
}
