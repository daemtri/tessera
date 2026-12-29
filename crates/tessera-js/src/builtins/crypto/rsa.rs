//! RSA PKCS#1 v1.5 signatures for the `crypto` built-in module.

use boa_engine::{Context, JsResult, JsString, JsValue};
use rand_core::OsRng;
use rsa::pkcs1::{DecodeRsaPrivateKey, DecodeRsaPublicKey};
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey};
use rsa::{Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey};
use sha2::{Digest, Sha256, Sha384, Sha512};

use crate::builtins::encoding::{Encoding, check_sync_size};
use crate::builtins::{
    error, module_object, native_function, option_encoding, option_string, options_object,
    type_error,
};

use super::{certificate_spki_der, check_rust_size, pem_label, required_option_string};

const RSA_SIGN_OPTIONS: &[&str] = &[
    "privateKeyPem",
    "data",
    "algorithm",
    "dataEncoding",
    "outputEncoding",
];

const RSA_VERIFY_OPTIONS: &[&str] = &[
    "publicKeyPem",
    "data",
    "signature",
    "algorithm",
    "dataEncoding",
    "signatureEncoding",
];

/// Supported RSA digest algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RsaHash {
    Sha256,
    Sha384,
    Sha512,
}

fn parse_rsa_hash(value: &str) -> Option<RsaHash> {
    match value.trim().to_ascii_lowercase().as_str() {
        "rsa-sha256" => Some(RsaHash::Sha256),
        "rsa-sha384" => Some(RsaHash::Sha384),
        "rsa-sha512" => Some(RsaHash::Sha512),
        _ => None,
    }
}

fn parse_private_key(pem: &str) -> Result<RsaPrivateKey, String> {
    check_rust_size(pem.len(), "private key")?;
    let label = pem_label(pem)?;
    let trimmed = pem.trim();
    match label {
        "RSA PRIVATE KEY" => RsaPrivateKey::from_pkcs1_pem(trimmed)
            .map_err(|_| "invalid RSA private key".to_string()),
        "PRIVATE KEY" => RsaPrivateKey::from_pkcs8_pem(trimmed)
            .map_err(|_| "invalid RSA private key".to_string()),
        "ENCRYPTED PRIVATE KEY" => Err("encrypted private keys are not supported".to_string()),
        _ => Err("unsupported RSA private key format".to_string()),
    }
}

fn parse_public_key(pem: &str) -> Result<RsaPublicKey, String> {
    check_rust_size(pem.len(), "public key")?;
    let label = pem_label(pem)?;
    let trimmed = pem.trim();
    match label {
        "RSA PUBLIC KEY" => {
            RsaPublicKey::from_pkcs1_pem(trimmed).map_err(|_| "invalid RSA public key".to_string())
        }
        "PUBLIC KEY" => RsaPublicKey::from_public_key_pem(trimmed)
            .map_err(|_| "invalid RSA public key".to_string()),
        "CERTIFICATE" => {
            let spki = certificate_spki_der(trimmed)?;
            RsaPublicKey::from_public_key_der(&spki)
                .map_err(|_| "invalid RSA public key".to_string())
        }
        _ => Err("unsupported RSA public key format".to_string()),
    }
}

fn sign_with_hash(
    hash: RsaHash,
    private_key: &RsaPrivateKey,
    data: &[u8],
) -> Result<Vec<u8>, String> {
    let (digest, scheme) = match hash {
        RsaHash::Sha256 => (Sha256::digest(data).to_vec(), Pkcs1v15Sign::new::<Sha256>()),
        RsaHash::Sha384 => (Sha384::digest(data).to_vec(), Pkcs1v15Sign::new::<Sha384>()),
        RsaHash::Sha512 => (Sha512::digest(data).to_vec(), Pkcs1v15Sign::new::<Sha512>()),
    };
    let mut rng = OsRng;
    private_key
        .sign_with_rng(&mut rng, scheme, &digest)
        .map_err(|_| "RSA signing failed".to_string())
}

fn verify_with_hash(
    hash: RsaHash,
    public_key: &RsaPublicKey,
    data: &[u8],
    signature: &[u8],
) -> bool {
    let (digest, scheme) = match hash {
        RsaHash::Sha256 => (Sha256::digest(data).to_vec(), Pkcs1v15Sign::new::<Sha256>()),
        RsaHash::Sha384 => (Sha384::digest(data).to_vec(), Pkcs1v15Sign::new::<Sha384>()),
        RsaHash::Sha512 => (Sha512::digest(data).to_vec(), Pkcs1v15Sign::new::<Sha512>()),
    };
    public_key.verify(scheme, &digest, signature).is_ok()
}

/// Sign `data` with an RSA PKCS#1 v1.5 private key.
pub(crate) fn sign(hash: RsaHash, private_key_pem: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    check_rust_size(data.len(), "data")?;
    let private_key = parse_private_key(private_key_pem)?;
    sign_with_hash(hash, &private_key, data)
}

/// Verify an RSA PKCS#1 v1.5 signature. Malformed signatures return `Ok(false)`.
pub(crate) fn verify(
    hash: RsaHash,
    public_key_pem: &str,
    data: &[u8],
    signature: &[u8],
) -> Result<bool, String> {
    check_rust_size(data.len(), "data")?;
    check_rust_size(signature.len(), "signature")?;
    let public_key = parse_public_key(public_key_pem)?;
    Ok(verify_with_hash(hash, &public_key, data, signature))
}

fn native_rsa_sign(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let options = options_object(args.first(), RSA_SIGN_OPTIONS, context)?;
    let options = options.as_ref();
    let private_key_pem = required_option_string(options, "privateKeyPem", context)?;
    let data_text = required_option_string(options, "data", context)?;
    let algorithm = option_string(options, "algorithm", Some("RSA-SHA256"), context)?
        .unwrap_or_else(|| "RSA-SHA256".to_string());
    let hash = parse_rsa_hash(&algorithm).ok_or_else(|| type_error("unsupported RSA algorithm"))?;
    let data_encoding =
        option_encoding(options, "dataEncoding", Some("utf8"), context)?.unwrap_or(Encoding::Utf8);
    let output_encoding = option_encoding(options, "outputEncoding", Some("base64"), context)?
        .unwrap_or(Encoding::Base64);
    let data = data_encoding.decode(&data_text, "data")?;
    let signature = sign(hash, &private_key_pem, &data).map_err(|message| error(&message))?;
    let encoded = output_encoding.encode(&signature, "output")?;
    check_sync_size(encoded.len(), "output")?;
    Ok(JsValue::from(JsString::from(encoded)))
}

fn native_rsa_verify(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let options = options_object(args.first(), RSA_VERIFY_OPTIONS, context)?;
    let options = options.as_ref();
    let public_key_pem = required_option_string(options, "publicKeyPem", context)?;
    let data_text = required_option_string(options, "data", context)?;
    let signature_text = required_option_string(options, "signature", context)?;
    let algorithm = option_string(options, "algorithm", Some("RSA-SHA256"), context)?
        .unwrap_or_else(|| "RSA-SHA256".to_string());
    let hash = parse_rsa_hash(&algorithm).ok_or_else(|| type_error("unsupported RSA algorithm"))?;
    let data_encoding =
        option_encoding(options, "dataEncoding", Some("utf8"), context)?.unwrap_or(Encoding::Utf8);
    let signature_encoding =
        option_encoding(options, "signatureEncoding", Some("base64"), context)?
            .unwrap_or(Encoding::Base64);
    let data = data_encoding.decode(&data_text, "data")?;
    let signature = signature_encoding.decode(&signature_text, "signature")?;
    let valid =
        verify(hash, &public_key_pem, &data, &signature).map_err(|message| error(&message))?;
    Ok(JsValue::from(valid))
}

/// Build the `crypto.rsa` namespace object.
pub(crate) fn build(context: &mut Context) -> JsResult<JsValue> {
    let sign = native_function(context, "sign", 1, native_rsa_sign);
    let verify = native_function(context, "verify", 1, native_rsa_verify);
    Ok(module_object(
        context,
        vec![("sign", sign), ("verify", verify)],
    ))
}
