//! Minimal current-user registry adapter. Tests use an in-memory store and never touch the real registry.
use std::io;

pub trait Registry: Send + Sync {
    fn get(&self, subkey: &str, value: &str) -> io::Result<Option<String>>;
    fn set(&self, subkey: &str, value: &str, data: &str) -> io::Result<()>;
    #[allow(dead_code)]
    fn delete_value(&self, subkey: &str, value: &str) -> io::Result<()>;
    fn delete_tree(&self, subkey: &str) -> io::Result<()>;
}

#[derive(Default)]
pub struct SystemRegistry;

#[cfg(target_os = "windows")]
mod native {
    use super::{Registry, SystemRegistry};
    use std::io;
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE,
            RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW,
            RegQueryValueExW, RegSetValueExW,
        },
    };

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }
    fn status(code: u32) -> io::Result<()> {
        if code == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(code as i32))
        }
    }
    fn missing(code: u32) -> bool {
        code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND
    }

    impl Registry for SystemRegistry {
        fn get(&self, subkey: &str, value: &str) -> io::Result<Option<String>> {
            let subkey = wide(subkey);
            let name = wide(value);
            let mut key: HKEY = std::ptr::null_mut();
            // SAFETY: all pointers reference live, NUL-terminated UTF-16 buffers.
            let open = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    KEY_QUERY_VALUE,
                    &mut key,
                )
            };
            if missing(open) {
                return Ok(None);
            }
            status(open)?;
            let mut kind: REG_VALUE_TYPE = 0;
            let mut bytes = 0u32;
            // SAFETY: a null data pointer asks for the required byte count.
            let probe = unsafe {
                RegQueryValueExW(
                    key,
                    name.as_ptr(),
                    std::ptr::null(),
                    &mut kind,
                    std::ptr::null_mut(),
                    &mut bytes,
                )
            };
            if missing(probe) {
                // SAFETY: key was opened by this call.
                unsafe { RegCloseKey(key) };
                return Ok(None);
            }
            let result = status(probe).and_then(|()| {
                if kind != REG_SZ || bytes > 65_536 || bytes % 2 != 0 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let mut data = vec![0u16; (bytes as usize / 2).max(1)];
                let mut actual = bytes;
                // SAFETY: `data` is writable for the advertised byte count.
                status(unsafe {
                    RegQueryValueExW(
                        key,
                        name.as_ptr(),
                        std::ptr::null(),
                        &mut kind,
                        data.as_mut_ptr().cast(),
                        &mut actual,
                    )
                })?;
                if kind != REG_SZ || actual % 2 != 0 || actual as usize > data.len() * 2 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                data.truncate(actual as usize / 2);
                while data.last() == Some(&0) {
                    data.pop();
                }
                String::from_utf16(&data).map_err(|_| io::ErrorKind::InvalidData.into())
            });
            // SAFETY: key is live until this point.
            unsafe { RegCloseKey(key) };
            result.map(Some)
        }

        fn set(&self, subkey: &str, value: &str, data: &str) -> io::Result<()> {
            let subkey = wide(subkey);
            let name = wide(value);
            let mut key: HKEY = std::ptr::null_mut();
            let mut disposition = 0u32;
            // SAFETY: input pointers are NUL-terminated and `key` is writable.
            status(unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    std::ptr::null(),
                    0,
                    KEY_QUERY_VALUE | KEY_SET_VALUE,
                    std::ptr::null(),
                    &mut key,
                    &mut disposition,
                )
            })?;
            let data = wide(data);
            // SAFETY: `key` is open for writing and `data` has the advertised byte length.
            let result = status(unsafe {
                RegSetValueExW(
                    key,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    data.as_ptr().cast(),
                    (data.len() * 2) as u32,
                )
            });
            // SAFETY: key was opened by this call.
            unsafe { RegCloseKey(key) };
            result
        }

        fn delete_value(&self, subkey: &str, value: &str) -> io::Result<()> {
            let subkey = wide(subkey);
            let name = wide(value);
            let mut key: HKEY = std::ptr::null_mut();
            // SAFETY: inputs are NUL-terminated UTF-16 buffers.
            let open = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    KEY_SET_VALUE,
                    &mut key,
                )
            };
            if missing(open) {
                return Ok(());
            }
            status(open)?;
            // SAFETY: `key` is open for writing.
            let result = unsafe { RegDeleteValueW(key, name.as_ptr()) };
            // SAFETY: key was opened by this call.
            unsafe { RegCloseKey(key) };
            if missing(result) {
                Ok(())
            } else {
                status(result)
            }
        }

        fn delete_tree(&self, subkey: &str) -> io::Result<()> {
            let subkey = wide(subkey);
            // SAFETY: subkey is NUL-terminated; the target is always under HKEY_CURRENT_USER.
            let result = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, subkey.as_ptr()) };
            if missing(result) {
                Ok(())
            } else {
                status(result)
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
impl Registry for SystemRegistry {
    fn get(&self, _: &str, _: &str) -> io::Result<Option<String>> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn set(&self, _: &str, _: &str, _: &str) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn delete_value(&self, _: &str, _: &str) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn delete_tree(&self, _: &str) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
pub struct MemoryRegistry {
    values: std::sync::Mutex<std::collections::BTreeMap<(String, String), String>>,
}
#[cfg(test)]
impl MemoryRegistry {
    pub fn new() -> Self {
        Self {
            values: std::sync::Mutex::new(std::collections::BTreeMap::new()),
        }
    }
    pub fn with(subkey: &str, value: &str, data: &str) -> Self {
        let this = Self::new();
        this.set(subkey, value, data).unwrap();
        this
    }
    pub fn entries(&self) -> Vec<(String, String, String)> {
        self.values
            .lock()
            .unwrap()
            .iter()
            .map(|((k, v), d)| (k.clone(), v.clone(), d.clone()))
            .collect()
    }
}
#[cfg(test)]
impl Registry for MemoryRegistry {
    fn get(&self, subkey: &str, value: &str) -> io::Result<Option<String>> {
        Ok(self
            .values
            .lock()
            .unwrap()
            .get(&(subkey.to_owned(), value.to_owned()))
            .cloned())
    }
    fn set(&self, subkey: &str, value: &str, data: &str) -> io::Result<()> {
        self.values
            .lock()
            .unwrap()
            .insert((subkey.to_owned(), value.to_owned()), data.to_owned());
        Ok(())
    }
    fn delete_value(&self, subkey: &str, value: &str) -> io::Result<()> {
        self.values
            .lock()
            .unwrap()
            .remove(&(subkey.to_owned(), value.to_owned()));
        Ok(())
    }
    fn delete_tree(&self, subkey: &str) -> io::Result<()> {
        let prefix = format!("{subkey}\\");
        self.values
            .lock()
            .unwrap()
            .retain(|(key, _), _| key != subkey && !key.starts_with(&prefix));
        Ok(())
    }
}
