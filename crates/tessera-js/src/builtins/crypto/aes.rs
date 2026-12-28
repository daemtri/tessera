//! AES-CBC and AES-GCM helpers for the `crypto` built-in module.

use aes_gcm::aead::consts::U12;
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes128Gcm, Aes256Gcm, KeyInit, Nonce};
use boa_engine::{Context, JsResult, JsString, JsValue};
use cbc::cipher::block_padding::{NoPadding, Pkcs7};
use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};

use crate::builtins::encoding::{Encoding, check_sync_size};
use crate::builtins::{
    error, module_object, native_function, option_encoding, option_string, options_object,
};

use super::{fill_random, option_bool, required_option_string};

type Aes192Gcm = aes_gcm::AesGcm<aes_gcm::aes::Aes192, U12>;

const CBC_OPTIONS: &[&str] = &[
    "key",
    "iv",
    "data",
    "keyEncoding",
    "ivEncoding",
    "dataEncoding",
    "outputEncoding",
    "padding",
];

const GCM_ENCRYPT_OPTIONS: &[&str] = &[
    "key",
    "data",
    "aad",
    "keyEncoding",
    "dataEncoding",
    "aadEncoding",
    "outputEncoding",
];

const GCM_DECRYPT_OPTIONS: &[&str] = &[
    "key",
    "nonce",
    "ciphertext",
    "tag",
    "aad",
    "keyEncoding",
    "nonceEncoding",
    "ciphertextEncoding",
    "tagEncoding",
    "aadEncoding",
    "outputEncoding",
];

macro_rules! cbc_encrypt_variant {
    ($cipher:ty, $key:expr, $iv:expr, $data:expr, $padding:expr) => {{
        type Enc = cbc::Encryptor<$cipher>;
        let cipher =
            Enc::new_from_slices($key, $iv).map_err(|_| error("invalid key length"))?;
        if $padding {
            Ok::<Vec<u8>, boa_engine::JsError>(cipher.encrypt_padded_vec_mut::<Pkcs7>($data))
        } else {
            Ok::<Vec<u8>, boa_engine::JsError>(cipher.encrypt_padded_vec_mut::<NoPadding>($data))
        }
    }};
}

macro_rules! cbc_decrypt_variant {
    ($cipher:ty, $key:expr, $iv:expr, $data:expr, $padding:expr) => {{
        type Dec = cbc::Decryptor<$cipher>;
        let cipher =
            Dec::new_from_slices($key, $iv).map_err(|_| error("invalid key length"))?;
        if $padding {
            cipher
                .decrypt_padded_vec_mut::<Pkcs7>($data)
                .map_err(|_| error("decryption failed"))
        } else {
            cipher
                .decrypt_padded_vec_mut::<NoPadding>($data)
                .map_err(|_| error("decryption failed"))
        }
    }};
}

macro_rules! gcm_encrypt_variant {
    ($cipher:ty, $key:expr, $nonce:expr, $data:expr, $aad:expr) => {{
        let cipher = <$cipher>::new_from_slice($key).map_err(|_| error("invalid key length"))?;
        let nonce = Nonce::<U12>::from_slice($nonce);
        cipher
            .encrypt(
                nonce,
                Payload {
                    msg: $data,
                    aad: $aad,
                },
            )
            .map_err(|_| error("encryption failed"))
    }};
}

macro_rules! gcm_decrypt_variant {
    ($cipher:ty, $key:expr, $nonce:expr, $data:expr, $aad:expr) => {{
        let cipher = <$cipher>::new_from_slice($key).map_err(|_| error("invalid key length"))?;
        let nonce = Nonce::<U12>::from_slice($nonce);
        cipher
            .decrypt(
                nonce,
                Payload {
                    msg: $data,
                    aad: $aad,
                },
            )
            .map_err(|_| error("decryption failed"))
    }};
}

fn parse_cbc_options(
    args: &[JsValue],
    context: &mut Context,
    default_data_encoding: Encoding,
    default_output_encoding: Encoding,
) -> JsResult<(Vec<u8>, Vec<u8>, Vec<u8>, Encoding, bool)> {
    let options = options_object(args.first(), CBC_OPTIONS, context)?;
    let options = options.as_ref();
    let key_text = required_option_string(options, "key", context)?;
    let iv_text = required_option_string(options, "iv", context)?;
    let data_text = required_option_string(options, "data", context)?;
    let key_encoding =
        option_encoding(options, "keyEncoding", Some("utf8"), context)?.unwrap_or(Encoding::Utf8);
    let iv_encoding =
        option_encoding(options, "ivEncoding", Some("utf8"), context)?.unwrap_or(Encoding::Utf8);
    let data_encoding =
        option_encoding(options, "dataEncoding", None, context)?.unwrap_or(default_data_encoding);
    let output_encoding =
        option_encoding(options, "outputEncoding", None, context)?.unwrap_or(default_output_encoding);
    let padding = option_bool(options, "padding", true, context)?;
    let key = key_encoding.decode(&key_text, "key")?;
    let iv = iv_encoding.decode(&iv_text, "iv")?;
    let data = data_encoding.decode(&data_text, "data")?;
    if !matches!(key.len(), 16 | 24 | 32) {
        return Err(error("invalid key length"));
    }
    if iv.len() != 16 {
        return Err(error("invalid iv length"));
    }
    Ok((key, iv, data, output_encoding, padding))
}

fn native_cbc_encrypt(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (key, iv, data, output_encoding, padding) =
        parse_cbc_options(args, context, Encoding::Utf8, Encoding::Base64)?;
    if !padding && (data.is_empty() || data.len() % 16 != 0) {
        return Err(error(
            "data length must be a non-empty multiple of 16 when padding is disabled",
        ));
    }
    let ciphertext = match key.len() {
        16 => cbc_encrypt_variant!(aes::Aes128, &key, &iv, &data, padding)?,
        24 => cbc_encrypt_variant!(aes::Aes192, &key, &iv, &data, padding)?,
        32 => cbc_encrypt_variant!(aes::Aes256, &key, &iv, &data, padding)?,
        _ => return Err(error("invalid key length")),
    };
    let encoded = output_encoding.encode(&ciphertext, "output")?;
    check_sync_size(encoded.len(), "output")?;
    Ok(JsValue::from(JsString::from(encoded)))
}

fn native_cbc_decrypt(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (key, iv, data, output_encoding, padding) =
        parse_cbc_options(args, context, Encoding::Base64, Encoding::Utf8)?;
    if data.is_empty() || data.len() % 16 != 0 {
        return Err(error("invalid ciphertext length"));
    }
    let plaintext = match key.len() {
        16 => cbc_decrypt_variant!(aes::Aes128, &key, &iv, &data, padding)?,
        24 => cbc_decrypt_variant!(aes::Aes192, &key, &iv, &data, padding)?,
        32 => cbc_decrypt_variant!(aes::Aes256, &key, &iv, &data, padding)?,
        _ => return Err(error("invalid key length")),
    };
    let encoded = output_encoding.encode(&plaintext, "output")?;
    check_sync_size(encoded.len(), "output")?;
    Ok(JsValue::from(JsString::from(encoded)))
}

fn native_gcm_encrypt(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let options = options_object(args.first(), GCM_ENCRYPT_OPTIONS, context)?;
    let options = options.as_ref();
    let key_text = required_option_string(options, "key", context)?;
    let data_text = required_option_string(options, "data", context)?;
    let aad_text = option_string(options, "aad", Some(""), context)?.unwrap_or_default();
    let key_encoding =
        option_encoding(options, "keyEncoding", Some("utf8"), context)?.unwrap_or(Encoding::Utf8);
    let data_encoding =
        option_encoding(options, "dataEncoding", Some("utf8"), context)?.unwrap_or(Encoding::Utf8);
    let aad_encoding =
        option_encoding(options, "aadEncoding", Some("utf8"), context)?.unwrap_or(Encoding::Utf8);
    let output_encoding =
        option_encoding(options, "outputEncoding", Some("base64"), context)?
            .unwrap_or(Encoding::Base64);
    let key = key_encoding.decode(&key_text, "key")?;
    let data = data_encoding.decode(&data_text, "data")?;
    let aad = aad_encoding.decode(&aad_text, "aad")?;
    if !matches!(key.len(), 16 | 24 | 32) {
        return Err(error("invalid key length"));
    }
    let mut nonce = [0u8; 12];
    fill_random(&mut nonce)?;
    let mut encrypted = match key.len() {
        16 => gcm_encrypt_variant!(Aes128Gcm, &key, &nonce, &data, &aad)?,
        24 => gcm_encrypt_variant!(Aes192Gcm, &key, &nonce, &data, &aad)?,
        32 => gcm_encrypt_variant!(Aes256Gcm, &key, &nonce, &data, &aad)?,
        _ => return Err(error("invalid key length")),
    };
    if encrypted.len() < 16 {
        return Err(error("encryption failed"));
    }
    let tag = encrypted.split_off(encrypted.len() - 16);
    let nonce_encoded = output_encoding.encode(&nonce, "nonce")?;
    let ciphertext_encoded = output_encoding.encode(&encrypted, "ciphertext")?;
    let tag_encoded = output_encoding.encode(&tag, "tag")?;
    Ok(module_object(
        context,
        vec![
            ("nonce", JsValue::from(JsString::from(nonce_encoded))),
            (
                "ciphertext",
                JsValue::from(JsString::from(ciphertext_encoded)),
            ),
            ("tag", JsValue::from(JsString::from(tag_encoded))),
        ],
    ))
}

fn native_gcm_decrypt(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let options = options_object(args.first(), GCM_DECRYPT_OPTIONS, context)?;
    let options = options.as_ref();
    let key_text = required_option_string(options, "key", context)?;
    let nonce_text = required_option_string(options, "nonce", context)?;
    let ciphertext_text = required_option_string(options, "ciphertext", context)?;
    let tag_text = required_option_string(options, "tag", context)?;
    let aad_text = option_string(options, "aad", Some(""), context)?.unwrap_or_default();
    let key_encoding =
        option_encoding(options, "keyEncoding", Some("utf8"), context)?.unwrap_or(Encoding::Utf8);
    let nonce_encoding =
        option_encoding(options, "nonceEncoding", Some("base64"), context)?
            .unwrap_or(Encoding::Base64);
    let ciphertext_encoding =
        option_encoding(options, "ciphertextEncoding", Some("base64"), context)?
            .unwrap_or(Encoding::Base64);
    let tag_encoding =
        option_encoding(options, "tagEncoding", Some("base64"), context)?.unwrap_or(Encoding::Base64);
    let aad_encoding =
        option_encoding(options, "aadEncoding", Some("utf8"), context)?.unwrap_or(Encoding::Utf8);
    let output_encoding =
        option_encoding(options, "outputEncoding", Some("utf8"), context)?.unwrap_or(Encoding::Utf8);
    let key = key_encoding.decode(&key_text, "key")?;
    let nonce = nonce_encoding.decode(&nonce_text, "nonce")?;
    let mut ciphertext = ciphertext_encoding.decode(&ciphertext_text, "ciphertext")?;
    let tag = tag_encoding.decode(&tag_text, "tag")?;
    let aad = aad_encoding.decode(&aad_text, "aad")?;
    if !matches!(key.len(), 16 | 24 | 32) {
        return Err(error("invalid key length"));
    }
    if nonce.len() != 12 {
        return Err(error("invalid nonce length"));
    }
    if tag.len() != 16 {
        return Err(error("invalid tag length"));
    }
    ciphertext.extend_from_slice(&tag);
    let plaintext = match key.len() {
        16 => gcm_decrypt_variant!(Aes128Gcm, &key, &nonce, &ciphertext, &aad)?,
        24 => gcm_decrypt_variant!(Aes192Gcm, &key, &nonce, &ciphertext, &aad)?,
        32 => gcm_decrypt_variant!(Aes256Gcm, &key, &nonce, &ciphertext, &aad)?,
        _ => return Err(error("invalid key length")),
    };
    let encoded = output_encoding.encode(&plaintext, "output")?;
    check_sync_size(encoded.len(), "output")?;
    Ok(JsValue::from(JsString::from(encoded)))
}

/// Build the `crypto.aes` namespace object.
pub(crate) fn build(context: &mut Context) -> JsResult<JsValue> {
    let cbc_encrypt = native_function(context, "encrypt", 1, native_cbc_encrypt);
    let cbc_decrypt = native_function(context, "decrypt", 1, native_cbc_decrypt);
    let cbc = module_object(
        context,
        vec![("encrypt", cbc_encrypt), ("decrypt", cbc_decrypt)],
    );
    let gcm_encrypt = native_function(context, "encrypt", 1, native_gcm_encrypt);
    let gcm_decrypt = native_function(context, "decrypt", 1, native_gcm_decrypt);
    let gcm = module_object(
        context,
        vec![("encrypt", gcm_encrypt), ("decrypt", gcm_decrypt)],
    );
    Ok(module_object(
        context,
        vec![("cbc", cbc), ("gcm", gcm)],
    ))
}
