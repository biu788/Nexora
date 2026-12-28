//! Local credentials are scoped to the Windows user, endpoint
//! and pinned relay public key. Only the encrypted blob is persisted.
use crate::{
    protocol::address,
    store::{digest, existing, hex, save},
};
use anyhow::{Result, ensure};
use std::{
    fs, io,
    path::{Path, PathBuf},
    ptr, slice,
};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};

pub struct Credentials {
    pub(crate) dir: PathBuf,
    pub(crate) host: String,
    pub(crate) port: u16,
}

impl Credentials {
    pub fn new(base: &Path, raw: &str) -> Result<Self> {
        let (host, port) = address(raw)?;
        let dir = base
            .join("profiles")
            .join(hex(&digest(format!("{host}:{port}"))));
        Ok(Self { dir, host, port })
    }
    pub fn admin(&self) -> Credential<'_> {
        Credential {
            server: self,
            purpose: "admin",
        }
    }
    pub fn password(&self) -> Credential<'_> {
        Credential {
            server: self,
            purpose: "password",
        }
    }
}

pub struct Credential<'a> {
    server: &'a Credentials,
    purpose: &'static str,
}
impl Credential<'_> {
    fn path(&self) -> PathBuf {
        self.server.dir.join(format!("{}.key", self.purpose))
    }
    pub fn remembered(&self) -> bool {
        self.path().is_file()
    }
    pub fn forget(&self) -> Result<()> {
        match fs::remove_file(self.path()) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => Ok(result?),
        }
    }
    /// Return the value and whether it needs saving after a successful login.
    pub fn resolve(&self, draft: String) -> Result<(String, bool)> {
        if draft.is_empty() {
            Ok((self.recall()?, false))
        } else {
            Ok((draft, true))
        }
    }
    pub fn remember(&self, key: &str) -> Result<()> {
        ensure!(!key.is_empty() && key.len() <= 256, "凭据长度无效");
        let protected = self.transform(key.as_bytes(), true)?;
        save(&self.path(), &protected)
    }
    pub fn recall(&self) -> Result<String> {
        let Some(blob) = existing(&self.path())? else {
            return Ok(String::new());
        };
        let bytes = self.transform(&blob, false)?;
        ensure!(!bytes.is_empty() && bytes.len() <= 256, "凭据长度无效");
        Ok(String::from_utf8(bytes)?)
    }
    fn transform(&self, input: &[u8], protect: bool) -> Result<Vec<u8>> {
        let pin = fs::read(self.server.dir.join("server.pin"))?;
        ensure!(pin.len() == 32, "服务器身份无效");
        let binding = format!(
            "Nexora/{}/v1/{}:{}/{}",
            self.purpose,
            self.server.host,
            self.server.port,
            hex(&pin)
        );
        let data = |s: &[u8]| -> Result<CRYPT_INTEGER_BLOB> {
            Ok(CRYPT_INTEGER_BLOB {
                cbData: s.len().try_into()?,
                pbData: s.as_ptr().cast_mut(),
            })
        };
        let src = data(input)?;
        let entropy = data(binding.as_bytes())?;
        let mut out = CRYPT_INTEGER_BLOB::default();
        // DPAPI is synchronous and returns a LocalAlloc buffer. No machine
        // scope flag, user interaction or plain-text fallback.
        unsafe {
            let success = if protect {
                CryptProtectData(
                    &src,
                    ptr::null(),
                    &entropy,
                    ptr::null(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            } else {
                CryptUnprotectData(
                    &src,
                    ptr::null_mut(),
                    &entropy,
                    ptr::null(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            };
            if success == 0 {
                return Err(io::Error::last_os_error().into());
            }
            ensure!(!out.pbData.is_null(), "DPAPI 返回空数据");
            let bytes = slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
            let result = bytes.to_vec();
            if !protect {
                for b in bytes {
                    ptr::write_volatile(b, 0);
                }
            }
            LocalFree(out.pbData.cast());
            Ok(result)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remember_is_per_server_and_forget_only_removes_the_key() -> Result<()> {
        let base = tempfile::tempdir()?;
        let get = |raw| Credentials::new(base.path(), raw);
        let server = get(" Example.test ")?;
        assert_eq!((server.host.as_str(), server.port), ("example.test", 2304));
        assert_eq!(
            server.dir,
            base.path()
                .join("profiles")
                .join(hex(&digest("example.test:2304")))
        );
        let k = server.admin();
        let pin = server.dir.join("server.pin");
        assert!(k.recall()?.is_empty());
        assert!(k.remember("demo-private-value").is_err());
        save(&pin, &[1; 32])?;
        k.remember("demo-private-value")?;
        assert!(!String::from_utf8_lossy(&fs::read(k.path())?).contains("demo-private-value"));
        assert_eq!(
            get("example.TEST:2304")?.admin().recall()?,
            "demo-private-value"
        );
        let password = server.password();
        fs::copy(k.path(), password.path())?;
        assert!(password.recall().is_err());
        password.remember("secret 一")?;
        assert_eq!(password.recall()?, "secret 一");
        assert!(!String::from_utf8_lossy(&fs::read(password.path())?).contains("secret 一"));
        assert_eq!(
            password.resolve(String::new())?,
            ("secret 一".into(), false)
        );
        let typed = "  other  ".to_string();
        assert_eq!(password.resolve(typed.clone())?, (typed, true));
        assert_eq!(password.recall()?, "secret 一");
        password.forget()?;
        assert_eq!(k.recall()?, "demo-private-value");
        let other_server = get("example.test:2310")?;
        let other = other_server.admin();
        assert!(!other.remembered());
        save(&other_server.dir.join("server.pin"), &[1; 32])?;
        fs::copy(k.path(), other.path())?;
        assert!(other.recall().is_err());
        save(&pin, &[2; 32])?;
        assert!(k.recall().is_err());
        k.remember("replacement")?;
        assert_eq!(k.recall()?, "replacement");
        k.forget()?;
        assert!(pin.exists() && !k.remembered() && other.remembered());
        Ok(())
    }
}
