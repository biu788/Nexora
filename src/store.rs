use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

pub fn base() -> Result<PathBuf> {
    Ok(std::env::current_exe()?
        .parent()
        .context("程序目录不可用")?
        .to_owned())
}
pub fn lock(dir: &Path) -> Result<File> {
    fs::create_dir_all(dir)?;
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("nexora.lock"))?;
    f.try_lock().context("此目录已有 Nexora 实例运行")?;
    Ok(f)
}
pub fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("无效路径")?;
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{:032x}.tmp", rand::random::<u128>()));
    let mut file = File::create_new(&tmp)?;
    let r = (|| -> Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        ensure!(fs::read(&tmp)? == bytes, "写入校验失败");
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if r.is_err() {
        let _ = fs::remove_file(tmp);
    }
    r.with_context(|| format!("无法写入 {}", path.display()))
}
pub fn existing(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
pub fn json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    existing(path)?
        .map(|v| serde_json::from_slice(&v))
        .transpose()
        .with_context(|| format!("文件损坏 {}", path.display()))
}
pub fn write_json(path: &Path, x: &impl Serialize) -> Result<()> {
    save(path, &serde_json::to_vec_pretty(x)?)
}
pub fn config<T: Serialize + DeserializeOwned + Default>(dir: &Path) -> Result<T> {
    let path = dir.join("config.toml");
    if let Some(b) = existing(&path)? {
        // TOML's diagnostic includes the offending line, which may contain credentials.
        let text = std::str::from_utf8(&b)?;
        return toml::from_str(text).map_err(|err| {
            if let Some(span) = err.span() {
                let line = b[..span.start.min(b.len())]
                    .iter()
                    .filter(|&&v| v == b'\n')
                    .count()
                    + 1;
                anyhow::anyhow!("config.toml 格式错误，请检查第 {line} 行")
            } else {
                anyhow::anyhow!("config.toml 格式错误，请检查配置项")
            }
        });
    }
    let x = T::default();
    save_config(dir, &x)?;
    Ok(x)
}
pub fn save_config(dir: &Path, x: &impl Serialize) -> Result<()> {
    save(
        &dir.join("config.toml"),
        toml::to_string_pretty(x)?.as_bytes(),
    )
}
pub fn log(dir: &Path, msg: &str) {
    let logs = dir.join("logs");
    let _ = fs::create_dir_all(&logs);
    let p = logs.join("nexora.log");
    if fs::metadata(&p).is_ok_and(|m| m.len() > 1024 * 1024) {
        let _ = fs::rename(&p, logs.join("previous.log"));
    }
    if let Ok(mut f) = OpenOptions::new().append(true).create(true).open(p) {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let _ = writeln!(f, "[{t}] {msg}");
    }
}
pub fn digest(data: impl AsRef<[u8]>) -> [u8; 32] {
    Sha256::digest(data).into()
}
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preferences {
    pub address: String,
    pub nickname: String,
    pub english: bool,
    pub light: bool,
    pub close_to_tray: bool,
    pub width: u32,
    pub height: u32,
}
impl Preferences {
    pub const MIN_WIDTH: u32 = 400;
    pub const MIN_HEIGHT: u32 = 600;

    pub fn save_if_changed(&self, dir: &Path, saved: &mut Self) -> Result<()> {
        if self != saved {
            save_config(dir, self)?;
            saved.clone_from(self);
        }
        Ok(())
    }
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            address: String::new(),
            nickname: String::new(),
            english: false,
            light: false,
            close_to_tray: true,
            width: Self::MIN_WIDTH,
            height: Self::MIN_HEIGHT,
        }
    }
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub listen: std::net::SocketAddrV4,
    pub subnet: crate::protocol::Subnet,
    pub max_members: u8,
    #[serde(default)]
    pub password: String,
    pub admin_key: String,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            listen: std::net::SocketAddrV4::new(
                std::net::Ipv4Addr::UNSPECIFIED,
                crate::protocol::DEFAULT_PORT,
            ),
            subnet: Default::default(),
            max_members: 128,
            password: String::new(),
            admin_key: hex(&rand::random::<[u8; 32]>()),
        }
    }
}
