//! AES-256-GCM and secure random bytes through the operating system (Windows CNG / BCrypt), so
//! Miny needs no cryptography dependency. Correctness is pinned by the published GCM test vectors
//! in the tests below.

pub const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 12;
pub const TAG_LEN: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CryptoError {
    /// The platform crypto service failed (or this platform has none).
    Unavailable,
    /// The message was changed, or the key / associated data do not match.
    Authentication,
    /// Input too short or too long for the operation.
    BadLength,
}

#[cfg(windows)]
mod imp {
    use super::{CryptoError, KEY_LEN, NONCE_LEN, TAG_LEN};
    use core::ffi::c_void;
    use core::ptr::{null, null_mut};

    #[repr(C)]
    struct AuthInfo {
        cb_size: u32,
        info_version: u32,
        nonce: *mut u8,
        cb_nonce: u32,
        auth_data: *mut u8,
        cb_auth_data: u32,
        tag: *mut u8,
        cb_tag: u32,
        mac_context: *mut u8,
        cb_mac_context: u32,
        cb_aad: u32,
        cb_data: u64,
        flags: u32,
    }

    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptOpenAlgorithmProvider(
            algorithm: *mut *mut c_void,
            alg_id: *const u16,
            implementation: *const u16,
            flags: u32,
        ) -> i32;
        fn BCryptCloseAlgorithmProvider(algorithm: *mut c_void, flags: u32) -> i32;
        fn BCryptSetProperty(
            object: *mut c_void,
            property: *const u16,
            input: *const u8,
            cb_input: u32,
            flags: u32,
        ) -> i32;
        fn BCryptGetProperty(
            object: *mut c_void,
            property: *const u16,
            output: *mut u8,
            cb_output: u32,
            cb_result: *mut u32,
            flags: u32,
        ) -> i32;
        fn BCryptGenerateSymmetricKey(
            algorithm: *mut c_void,
            key: *mut *mut c_void,
            key_object: *mut u8,
            cb_key_object: u32,
            secret: *const u8,
            cb_secret: u32,
            flags: u32,
        ) -> i32;
        fn BCryptDestroyKey(key: *mut c_void) -> i32;
        fn BCryptEncrypt(
            key: *mut c_void,
            input: *const u8,
            cb_input: u32,
            padding: *const c_void,
            iv: *mut u8,
            cb_iv: u32,
            output: *mut u8,
            cb_output: u32,
            cb_result: *mut u32,
            flags: u32,
        ) -> i32;
        fn BCryptDecrypt(
            key: *mut c_void,
            input: *const u8,
            cb_input: u32,
            padding: *const c_void,
            iv: *mut u8,
            cb_iv: u32,
            output: *mut u8,
            cb_output: u32,
            cb_result: *mut u32,
            flags: u32,
        ) -> i32;
        fn BCryptGenRandom(algorithm: *mut c_void, buffer: *mut u8, cb_buffer: u32, flags: u32)
        -> i32;
        fn BCryptHash(
            algorithm: *mut c_void,
            secret: *const u8,
            cb_secret: u32,
            input: *const u8,
            cb_input: u32,
            output: *mut u8,
            cb_output: u32,
        ) -> i32;
    }

    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    const STATUS_AUTH_TAG_MISMATCH: i32 = 0xC000_A002_u32 as i32;

    /// Pseudo handle for the SHA-256 provider (`BCRYPT_HMAC_SHA256_ALG_HANDLE`).
    const HMAC_SHA256_ALG_HANDLE: usize = 0x0000_00b1;

    pub fn hmac_sha256(key: &[u8], data: &[u8]) -> Result<[u8; 32], CryptoError> {
        let key_len = u32::try_from(key.len()).map_err(|_| CryptoError::BadLength)?;
        let data_len = u32::try_from(data.len()).map_err(|_| CryptoError::BadLength)?;
        let empty = [0u8; 1];
        let mut out = [0u8; 32];
        // SAFETY: the pseudo handle needs no cleanup; key, data and output pointers are valid for
        // the lengths passed (a dummy byte stands in for empty slices, with length 0).
        let status = unsafe {
            BCryptHash(
                HMAC_SHA256_ALG_HANDLE as *mut c_void,
                if key.is_empty() { empty.as_ptr() } else { key.as_ptr() },
                key_len,
                if data.is_empty() { empty.as_ptr() } else { data.as_ptr() },
                data_len,
                out.as_mut_ptr(),
                32,
            )
        };
        if status >= 0 {
            Ok(out)
        } else {
            Err(CryptoError::Unavailable)
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn random_bytes(buf: &mut [u8]) -> Result<(), CryptoError> {
        let len = u32::try_from(buf.len()).map_err(|_| CryptoError::BadLength)?;
        // SAFETY: `buf` is valid for `len` writable bytes; a null algorithm handle together with
        // the system-preferred-RNG flag is the documented way to ask for OS randomness.
        let status = unsafe {
            BCryptGenRandom(null_mut(), buf.as_mut_ptr(), len, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
        };
        if status >= 0 {
            Ok(())
        } else {
            Err(CryptoError::Unavailable)
        }
    }

    /// An AES-GCM key handle that is always released.
    struct GcmKey {
        provider: *mut c_void,
        key: *mut c_void,
        // Kept alive for as long as the key handle uses it.
        _key_object: Vec<u8>,
    }

    impl GcmKey {
        fn new(secret: &[u8; KEY_LEN]) -> Result<Self, CryptoError> {
            let mut provider: *mut c_void = null_mut();
            let aes = wide("AES");
            // SAFETY: out-pointer and NUL-terminated wide string are valid for the call.
            if unsafe { BCryptOpenAlgorithmProvider(&mut provider, aes.as_ptr(), null(), 0) } < 0 {
                return Err(CryptoError::Unavailable);
            }
            let result = Self::with_provider(provider, secret);
            if result.is_err() {
                // SAFETY: `provider` was opened above and is not used afterwards.
                unsafe { BCryptCloseAlgorithmProvider(provider, 0) };
            }
            result
        }

        fn with_provider(provider: *mut c_void, secret: &[u8; KEY_LEN]) -> Result<Self, CryptoError> {
            let mode_prop = wide("ChainingMode");
            let mode = wide("ChainingModeGCM");
            // SAFETY: the value is the NUL-terminated wide string including its terminator, as
            // BCryptSetProperty requires for this property.
            let status = unsafe {
                BCryptSetProperty(
                    provider,
                    mode_prop.as_ptr(),
                    mode.as_ptr().cast::<u8>(),
                    (mode.len() * 2) as u32,
                    0,
                )
            };
            if status < 0 {
                return Err(CryptoError::Unavailable);
            }
            let length_prop = wide("ObjectLength");
            let mut object_len: u32 = 0;
            let mut written: u32 = 0;
            // SAFETY: the output buffer is a `u32` and its size is passed as 4.
            let status = unsafe {
                BCryptGetProperty(
                    provider,
                    length_prop.as_ptr(),
                    (&mut object_len as *mut u32).cast::<u8>(),
                    4,
                    &mut written,
                    0,
                )
            };
            if status < 0 || object_len == 0 {
                return Err(CryptoError::Unavailable);
            }
            let mut key_object = vec![0u8; object_len as usize];
            let mut key: *mut c_void = null_mut();
            // SAFETY: `key_object` outlives the key handle (it is stored next to it) and is
            // exactly `object_len` bytes; `secret` is KEY_LEN readable bytes.
            let status = unsafe {
                BCryptGenerateSymmetricKey(
                    provider,
                    &mut key,
                    key_object.as_mut_ptr(),
                    object_len,
                    secret.as_ptr(),
                    KEY_LEN as u32,
                    0,
                )
            };
            if status < 0 {
                return Err(CryptoError::Unavailable);
            }
            Ok(Self {
                provider,
                key,
                _key_object: key_object,
            })
        }
    }

    impl Drop for GcmKey {
        fn drop(&mut self) {
            // SAFETY: both handles were created in `new` / `with_provider` and are released once.
            unsafe {
                BCryptDestroyKey(self.key);
                BCryptCloseAlgorithmProvider(self.provider, 0);
            }
        }
    }

    pub fn seal(
        key: &[u8; KEY_LEN],
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        plaintext: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let data_len = u32::try_from(plaintext.len()).map_err(|_| CryptoError::BadLength)?;
        let aad_len = u32::try_from(aad.len()).map_err(|_| CryptoError::BadLength)?;
        let gcm = GcmKey::new(key)?;
        let mut nonce_copy = *nonce;
        let mut tag = [0u8; TAG_LEN];
        let mut aad_copy = aad.to_vec();
        let dummy = [0u8; 1];
        let mut out = vec![0u8; plaintext.len()];
        let mut info = AuthInfo {
            cb_size: core::mem::size_of::<AuthInfo>() as u32,
            info_version: 1,
            nonce: nonce_copy.as_mut_ptr(),
            cb_nonce: NONCE_LEN as u32,
            auth_data: aad_copy.as_mut_ptr(),
            cb_auth_data: aad_len,
            tag: tag.as_mut_ptr(),
            cb_tag: TAG_LEN as u32,
            mac_context: null_mut(),
            cb_mac_context: 0,
            cb_aad: 0,
            cb_data: 0,
            flags: 0,
        };
        let input = if plaintext.is_empty() { dummy.as_ptr() } else { plaintext.as_ptr() };
        let mut written: u32 = 0;
        // SAFETY: every pointer in `info` refers to a live local buffer of the stated size;
        // `out` has room for `data_len` bytes; `input` is valid for `data_len` bytes.
        let status = unsafe {
            BCryptEncrypt(
                gcm.key,
                input,
                data_len,
                (&mut info as *mut AuthInfo).cast::<c_void>(),
                null_mut(),
                0,
                if out.is_empty() { null_mut() } else { out.as_mut_ptr() },
                data_len,
                &mut written,
                0,
            )
        };
        if status < 0 || written as usize != plaintext.len() {
            return Err(CryptoError::Unavailable);
        }
        out.extend_from_slice(&tag);
        Ok(out)
    }

    pub fn open(
        key: &[u8; KEY_LEN],
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        sealed: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        if sealed.len() < TAG_LEN {
            return Err(CryptoError::BadLength);
        }
        let (ciphertext, tag_bytes) = sealed.split_at(sealed.len() - TAG_LEN);
        let data_len = u32::try_from(ciphertext.len()).map_err(|_| CryptoError::BadLength)?;
        let aad_len = u32::try_from(aad.len()).map_err(|_| CryptoError::BadLength)?;
        let gcm = GcmKey::new(key)?;
        let mut nonce_copy = *nonce;
        let mut tag = [0u8; TAG_LEN];
        tag.copy_from_slice(tag_bytes);
        let mut aad_copy = aad.to_vec();
        let dummy = [0u8; 1];
        let mut out = vec![0u8; ciphertext.len()];
        let mut info = AuthInfo {
            cb_size: core::mem::size_of::<AuthInfo>() as u32,
            info_version: 1,
            nonce: nonce_copy.as_mut_ptr(),
            cb_nonce: NONCE_LEN as u32,
            auth_data: aad_copy.as_mut_ptr(),
            cb_auth_data: aad_len,
            tag: tag.as_mut_ptr(),
            cb_tag: TAG_LEN as u32,
            mac_context: null_mut(),
            cb_mac_context: 0,
            cb_aad: 0,
            cb_data: 0,
            flags: 0,
        };
        let input = if ciphertext.is_empty() { dummy.as_ptr() } else { ciphertext.as_ptr() };
        let mut written: u32 = 0;
        // SAFETY: as in `seal`; the tag buffer is TAG_LEN bytes and BCrypt verifies it before
        // reporting success.
        let status = unsafe {
            BCryptDecrypt(
                gcm.key,
                input,
                data_len,
                (&mut info as *mut AuthInfo).cast::<c_void>(),
                null_mut(),
                0,
                if out.is_empty() { null_mut() } else { out.as_mut_ptr() },
                data_len,
                &mut written,
                0,
            )
        };
        if status == STATUS_AUTH_TAG_MISMATCH {
            return Err(CryptoError::Authentication);
        }
        if status < 0 || written as usize != ciphertext.len() {
            return Err(CryptoError::Unavailable);
        }
        Ok(out)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{CryptoError, KEY_LEN, NONCE_LEN};

    pub fn random_bytes(_buf: &mut [u8]) -> Result<(), CryptoError> {
        Err(CryptoError::Unavailable)
    }

    pub fn hmac_sha256(_key: &[u8], _data: &[u8]) -> Result<[u8; 32], CryptoError> {
        Err(CryptoError::Unavailable)
    }

    pub fn seal(
        _key: &[u8; KEY_LEN],
        _nonce: &[u8; NONCE_LEN],
        _aad: &[u8],
        _plaintext: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        Err(CryptoError::Unavailable)
    }

    pub fn open(
        _key: &[u8; KEY_LEN],
        _nonce: &[u8; NONCE_LEN],
        _aad: &[u8],
        _sealed: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        Err(CryptoError::Unavailable)
    }
}

/// Fill `buf` with cryptographically secure random bytes.
pub fn random_bytes(buf: &mut [u8]) -> Result<(), CryptoError> {
    imp::random_bytes(buf)
}

/// HMAC-SHA256 (RFC 2104) through the operating system.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> Result<[u8; 32], CryptoError> {
    imp::hmac_sha256(key, data)
}

/// A fresh random array.
pub fn random_array<const N: usize>() -> Result<[u8; N], CryptoError> {
    let mut out = [0u8; N];
    random_bytes(&mut out)?;
    Ok(out)
}

/// Encrypt `plaintext`; the result is the ciphertext followed by the 16-byte tag.
/// A nonce must never be used twice with the same key.
///
/// `plaintext` must not be empty: Windows CNG skips authentication entirely for zero-length data
/// (it returns an all-zero tag and accepts any tag when decrypting), so an empty message would be
/// unauthenticated. Every Miny message carries at least a timestamp, so this never limits real use.
pub fn seal(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if plaintext.is_empty() {
        return Err(CryptoError::BadLength);
    }
    imp::seal(key, nonce, aad, plaintext)
}

/// Verify and decrypt a `seal` result (see `seal` for why empty messages are refused).
pub fn open(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    sealed: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if sealed.len() <= TAG_LEN {
        return Err(CryptoError::BadLength);
    }
    imp::open(key, nonce, aad, sealed)
}

pub fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 15) as usize] as char);
    }
    out
}

pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    bytes
        .chunks(2)
        .map(|pair| Some(nibble(pair[0])? << 4 | nibble(pair[1])?))
        .collect()
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding.
pub fn to_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Strict standard base64 (padding required, no whitespace, canonical trailing bits).
pub fn from_base64(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let value = |c: u8| B64.iter().position(|&x| x == c).map(|i| i as u32);
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let last = bytes.len() / 4 - 1;
    for (i, quad) in bytes.chunks(4).enumerate() {
        let pad = quad.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && i != last) {
            return None;
        }
        let mut n = 0u32;
        for (j, &c) in quad.iter().enumerate() {
            let v = if j >= 4 - pad { if c == b'=' { 0 } else { return None } } else { value(c)? };
            n = (n << 6) | v;
        }
        let triple = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        let keep = 3 - pad;
        // Reject non-canonical encodings (nonzero bits that padding discards).
        if triple[keep..].iter().any(|&b| b != 0) {
            return None;
        }
        out.extend_from_slice(&triple[..keep]);
    }
    Some(out)
}

#[cfg(test)]
mod base64_tests {
    use super::*;

    #[test]
    fn matches_rfc4648_vectors_and_round_trips() {
        for (plain, enc) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(to_base64(plain.as_bytes()), enc);
            if !enc.is_empty() {
                assert_eq!(from_base64(enc).unwrap(), plain.as_bytes());
            }
        }
        let all: Vec<u8> = (0..=255u8).collect();
        assert_eq!(from_base64(&to_base64(&all)).unwrap(), all);
    }

    #[test]
    fn rejects_malformed_input() {
        for bad in ["", "Zg", "Zg=", "Zg===", "Z=g=", "Zm9v\n", "Zm 9", "Zh==", "Zm9=", "Zm9v====", "=Zm9", "Zm-v"] {
            assert!(from_base64(bad).is_none(), "{bad:?} must be rejected");
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    const ZERO_KEY: [u8; KEY_LEN] = [0; KEY_LEN];
    const ZERO_NONCE: [u8; NONCE_LEN] = [0; NONCE_LEN];

    // Test case 14 of "The Galois/Counter Mode of Operation (GCM)" (McGrew & Viega):
    // AES-256, all-zero key and IV, one zero block.
    #[test]
    fn matches_the_published_gcm_vector_without_aad() {
        let block = seal(&ZERO_KEY, &ZERO_NONCE, &[], &[0u8; 16]).unwrap();
        assert_eq!(
            to_hex(&block),
            "cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919"
        );
        assert_eq!(open(&ZERO_KEY, &ZERO_NONCE, &[], &block).unwrap(), vec![0u8; 16]);
    }

    // Test case 16 of the same document (AES-256 with associated data); the sealed value was also
    // reproduced independently with OpenSSL (Node.js crypto).
    #[test]
    fn matches_the_published_gcm_vector_with_aad() {
        let key: [u8; KEY_LEN] = from_hex(
            "feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308",
        )
        .unwrap()
        .try_into()
        .unwrap();
        let nonce: [u8; NONCE_LEN] = from_hex("cafebabefacedbaddecaf888").unwrap().try_into().unwrap();
        let aad = from_hex("feedfacedeadbeeffeedfacedeadbeefabaddad2").unwrap();
        let plain = from_hex(
            "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72\
             1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39",
        )
        .unwrap();
        let expected = "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa\
                        8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662\
                        76fc6ece0f4e1768cddf8853bb2d551b";
        let sealed = seal(&key, &nonce, &aad, &plain).unwrap();
        assert_eq!(to_hex(&sealed), expected);
        assert_eq!(open(&key, &nonce, &aad, &sealed).unwrap(), plain);
        assert_eq!(open(&key, &nonce, b"other aad", &sealed), Err(CryptoError::Authentication));
    }

    // RFC 4231 test cases 1 and 2.
    #[test]
    fn hmac_sha256_matches_rfc_4231() {
        let one = hmac_sha256(&[0x0b; 20], b"Hi There").unwrap();
        assert_eq!(to_hex(&one), "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7");
        let two = hmac_sha256(b"Jefe", b"what do ya want for nothing?").unwrap();
        assert_eq!(to_hex(&two), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }

    #[test]
    fn empty_messages_are_refused_because_cng_would_not_authenticate_them() {
        assert_eq!(seal(&ZERO_KEY, &ZERO_NONCE, b"aad", &[]), Err(CryptoError::BadLength));
        // A forged "empty message with any tag" must not be accepted.
        assert_eq!(open(&ZERO_KEY, &ZERO_NONCE, b"aad", &[9u8; TAG_LEN]), Err(CryptoError::BadLength));
        assert_eq!(open(&ZERO_KEY, &ZERO_NONCE, b"aad", &[]), Err(CryptoError::BadLength));
    }

    #[test]
    fn round_trips_with_associated_data_and_odd_lengths() {
        let key: [u8; KEY_LEN] = random_array().unwrap();
        for len in [1usize, 15, 16, 17, 1000, 70_000] {
            let nonce: [u8; NONCE_LEN] = random_array().unwrap();
            let plain: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let sealed = seal(&key, &nonce, b"header", &plain).unwrap();
            assert_eq!(sealed.len(), len + TAG_LEN);
            assert_eq!(open(&key, &nonce, b"header", &sealed).unwrap(), plain);
        }
    }

    #[test]
    fn any_tampering_wrong_key_nonce_or_aad_is_rejected() {
        let key: [u8; KEY_LEN] = random_array().unwrap();
        let nonce: [u8; NONCE_LEN] = random_array().unwrap();
        let sealed = seal(&key, &nonce, b"aad", b"gizli mesaj").unwrap();

        for i in 0..sealed.len() {
            let mut bad = sealed.clone();
            bad[i] ^= 1;
            assert_eq!(open(&key, &nonce, b"aad", &bad), Err(CryptoError::Authentication), "byte {i}");
        }
        let mut other_key = key;
        other_key[0] ^= 1;
        assert_eq!(open(&other_key, &nonce, b"aad", &sealed), Err(CryptoError::Authentication));
        let mut other_nonce = nonce;
        other_nonce[11] ^= 1;
        assert_eq!(open(&key, &other_nonce, b"aad", &sealed), Err(CryptoError::Authentication));
        assert_eq!(open(&key, &nonce, b"AAD", &sealed), Err(CryptoError::Authentication));
        assert_eq!(open(&key, &nonce, b"aad", &sealed[..sealed.len() - 1]), Err(CryptoError::Authentication));
        assert_eq!(open(&key, &nonce, b"aad", &[1, 2, 3]), Err(CryptoError::BadLength));
    }

    #[test]
    fn random_bytes_differ_and_are_not_all_zero() {
        let a: [u8; 32] = random_array().unwrap();
        let b: [u8; 32] = random_array().unwrap();
        assert_ne!(a, b);
        assert_ne!(a, [0u8; 32]);
    }

    #[test]
    fn hex_round_trips_and_rejects_garbage() {
        let bytes = [0u8, 1, 0xab, 0xff];
        assert_eq!(to_hex(&bytes), "0001abff");
        assert_eq!(from_hex("0001ABFF").unwrap(), bytes);
        assert!(from_hex("abc").is_none());
        assert!(from_hex("zz").is_none());
    }
}
