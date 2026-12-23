//! Persistent storage of paired devices and their keys. The file is protected with Windows DPAPI
//! (bound to the current Windows user, with an application-specific extra secret), so the keys are
//! never on disk in the clear and a copy of the file is useless on another account or machine.

use std::path::Path;

use crate::access::{Device, DeviceBook, DeviceId, DeviceState, Level};
use crate::channel::Key;
use crate::crypto;
use crate::json::{self, Value};

const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_DEVICES: usize = 32;
const FORMAT_VERSION: u64 = 1;

/// A paired device as stored: identity, permission level and its key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredDevice {
    pub id: DeviceId,
    pub name: String,
    pub level: Level,
    pub key: Key,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stored {
    pub next_id: DeviceId,
    pub devices: Vec<StoredDevice>,
}

impl Stored {
    /// Build the device book that goes with the stored devices.
    pub fn book(&self) -> DeviceBook {
        DeviceBook::restore(
            self.next_id,
            self.devices
                .iter()
                .map(|d| Device { id: d.id, name: d.name.clone(), state: DeviceState::Active(d.level) })
                .collect(),
        )
    }
}

/// Plain (unprotected) encoding; only ever written through [`protect`].
pub fn encode(stored: &Stored) -> String {
    let devices = stored
        .devices
        .iter()
        .map(|d| {
            Value::object(vec![
                ("id", Value::uint(d.id)),
                ("name", Value::str(d.name.clone())),
                ("level", Value::str(d.level.as_str())),
                ("key", Value::str(crypto::to_base64(&d.key))),
            ])
        })
        .collect();
    json::to_string(&Value::object(vec![
        ("v", Value::uint(FORMAT_VERSION)),
        ("next", Value::uint(stored.next_id)),
        ("devices", Value::Array(devices)),
    ]))
}

pub fn decode(text: &str) -> Option<Stored> {
    let v = json::parse(text, MAX_FILE_BYTES).ok()?;
    if v.get("v")?.as_u64()? != FORMAT_VERSION {
        return None;
    }
    let Value::Array(items) = v.get("devices")? else {
        return None;
    };
    if items.len() > MAX_DEVICES {
        return None;
    }
    let mut devices = Vec::new();
    for item in items {
        let key: Key = crypto::from_base64(item.get("key")?.as_str()?)?.try_into().ok()?;
        let id = item.get("id")?.as_u64()?;
        if id == 0 || devices.iter().any(|d: &StoredDevice| d.id == id) {
            return None;
        }
        devices.push(StoredDevice {
            id,
            name: item.get("name")?.as_str()?.to_owned(),
            level: Level::parse(item.get("level")?.as_str()?)?,
            key,
        });
    }
    Some(Stored { next_id: v.get("next")?.as_u64()?, devices })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// DPAPI failed, or this platform has none.
    Protect,
    Io,
}

#[cfg(windows)]
mod dpapi {
    use super::StoreError;
    use core::ffi::c_void;
    use core::ptr::null_mut;

    #[repr(C)]
    struct DataBlob {
        len: u32,
        data: *mut u8,
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            data_in: *const DataBlob,
            description: *const u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            data_in: *const DataBlob,
            description: *mut *mut u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(mem: *mut c_void) -> *mut c_void;
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
    /// Extra secret mixed into the protection so other programs of the same user cannot simply
    /// call `CryptUnprotectData` on the file.
    const ENTROPY: &[u8] = b"miny-remote-devices-v1";

    fn blob(bytes: &[u8]) -> Result<DataBlob, StoreError> {
        Ok(DataBlob {
            len: u32::try_from(bytes.len()).map_err(|_| StoreError::Protect)?,
            data: bytes.as_ptr().cast_mut(),
        })
    }

    fn take(out: DataBlob) -> Vec<u8> {
        // SAFETY: on success DPAPI returns a buffer of `len` bytes allocated with LocalAlloc.
        let bytes = unsafe { std::slice::from_raw_parts(out.data, out.len as usize) }.to_vec();
        // SAFETY: the buffer came from DPAPI and is released exactly once.
        unsafe { LocalFree(out.data.cast()) };
        bytes
    }

    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, StoreError> {
        if plain.is_empty() {
            return Err(StoreError::Protect);
        }
        let input = blob(plain)?;
        let entropy = blob(ENTROPY)?;
        let mut out = DataBlob { len: 0, data: null_mut() };
        // SAFETY: both input blobs point at live slices for the call; `out` receives the result.
        let ok = unsafe {
            CryptProtectData(&input, core::ptr::null(), &entropy, null_mut(), null_mut(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        if ok == 0 {
            return Err(StoreError::Protect);
        }
        Ok(take(out))
    }

    pub fn unprotect(sealed: &[u8]) -> Result<Vec<u8>, StoreError> {
        if sealed.is_empty() {
            return Err(StoreError::Protect);
        }
        let input = blob(sealed)?;
        let entropy = blob(ENTROPY)?;
        let mut out = DataBlob { len: 0, data: null_mut() };
        // SAFETY: as in `protect`; the description pointer is not requested.
        let ok = unsafe {
            CryptUnprotectData(&input, null_mut(), &entropy, null_mut(), null_mut(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        if ok == 0 {
            return Err(StoreError::Protect);
        }
        Ok(take(out))
    }
}

#[cfg(not(windows))]
mod dpapi {
    use super::StoreError;
    pub fn protect(_plain: &[u8]) -> Result<Vec<u8>, StoreError> {
        Err(StoreError::Protect)
    }
    pub fn unprotect(_sealed: &[u8]) -> Result<Vec<u8>, StoreError> {
        Err(StoreError::Protect)
    }
}

/// Protect and write atomically (temp file, then rename).
pub fn save(path: &Path, stored: &Stored) -> Result<(), StoreError> {
    let sealed = dpapi::protect(encode(stored).as_bytes())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|_| StoreError::Io)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, sealed).map_err(|_| StoreError::Io)?;
    std::fs::rename(&tmp, path).map_err(|_| {
        let _ = std::fs::remove_file(&tmp);
        StoreError::Io
    })
}

/// `Ok(None)` when no file exists; an unreadable or foreign file is an error (never silently
/// replaced, so a bad file cannot make Miny forget devices without the user noticing).
pub fn load(path: &Path) -> Result<Option<Stored>, StoreError> {
    let sealed = match std::fs::read(path) {
        Ok(bytes) if bytes.len() <= MAX_FILE_BYTES => bytes,
        Ok(_) => return Err(StoreError::Io),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(StoreError::Io),
    };
    let plain = dpapi::unprotect(&sealed)?;
    let text = String::from_utf8(plain).map_err(|_| StoreError::Protect)?;
    decode(&text).map(Some).ok_or(StoreError::Protect)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Stored {
        Stored {
            next_id: 5,
            devices: vec![
                StoredDevice { id: 1, name: "Galaxy A36".into(), level: Level::Observe, key: [7; 32] },
                StoredDevice { id: 3, name: "Tablet".into(), level: Level::Full, key: [9; 32] },
            ],
        }
    }

    #[test]
    fn encoding_round_trips() {
        assert_eq!(decode(&encode(&sample())).unwrap(), sample());
    }

    #[test]
    fn decoding_rejects_bad_files() {
        let good = encode(&sample());
        for bad in [
            "".to_owned(),
            "kirik".to_owned(),
            good.replace("\"v\":1", "\"v\":2"),
            good.replace("\"observe\"", "\"root\""),
            good.replace("\"id\":3", "\"id\":1"),
            good.replace("\"id\":3", "\"id\":0"),
        ] {
            assert!(decode(&bad).is_none(), "{bad}");
        }
        let short_key = good.replace(&crypto::to_base64(&[7u8; 32]), &crypto::to_base64(&[7u8; 16]));
        assert!(decode(&short_key).is_none());
    }

    #[test]
    fn the_book_keeps_ids_unique_after_a_restart() {
        let mut book = sample().book();
        assert_eq!(book.level_of(1), Some(Level::Observe));
        assert_eq!(book.level_of(3), Some(Level::Full));
        let id = book.request_pairing("Yeni").unwrap();
        assert!(id >= 5 && book.level_of(id).is_none(), "new device is pending with a fresh id");
        // Even a stale `next_id` cannot hand out an id that is already taken.
        let stale = Stored { next_id: 1, ..sample() };
        assert!(stale.book().next_id() > 3);
    }

    #[cfg(windows)]
    #[test]
    fn files_are_protected_not_plain_and_survive_a_reload() {
        let dir = std::env::temp_dir().join(format!("miny-store-test-{}", std::process::id()));
        let path = dir.join("remote.dat");
        assert_eq!(load(&path), Ok(None));
        save(&path, &sample()).unwrap();
        let raw = std::fs::read(&path).unwrap();
        let raw_text = String::from_utf8_lossy(&raw);
        assert!(!raw_text.contains("Galaxy") && !raw_text.contains(&crypto::to_base64(&[7u8; 32])), "no plain data on disk");
        assert_eq!(load(&path).unwrap().unwrap(), sample());

        // A damaged file is an error, not silently an empty list.
        let mut damaged = raw.clone();
        let mid = damaged.len() / 2;
        damaged[mid] ^= 0xff;
        std::fs::write(&path, damaged).unwrap();
        assert!(load(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
