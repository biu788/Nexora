use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    env,
    fs::{self, File},
    io::{Cursor, Read, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Command,
    ptr::null_mut,
};
use windows_sys::{Win32::System::Com::Urlmon::URLDownloadToFileW, core::w};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const ARCHIVE_HASH: &str = "07c256185d6ee3652e09fa55c0b673e2624b565e02c4b9091c79ca7d2f24ef51";
const APPS: &[&str] = &["-p", "nexora-client", "-p", "nexora-server"];

fn cargo(args: &[&str]) -> Result<String> {
    let result = Command::new(env!("CARGO"))
        .args(args)
        .arg("--locked")
        .stderr(std::process::Stdio::inherit())
        .output()?;
    ensure!(result.status.success(), "cargo {} failed", args[0]);
    Ok(String::from_utf8(result.stdout)?)
}

fn hash(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn wintun() -> Result<(Vec<u8>, Vec<u8>)> {
    let cache = Path::new(".local/wintun.zip");
    let downloaded = !cache.try_exists()?;
    let path = if downloaded {
        Path::new(".local/wintun.download")
    } else {
        cache
    };
    if downloaded {
        let dest: Vec<u16> = env::current_dir()?
            .join(path)
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let hr = unsafe {
            URLDownloadToFileW(
                null_mut(),
                w!("https://www.wintun.net/builds/wintun-0.14.1.zip"),
                dest.as_ptr(),
                0,
                null_mut(),
            )
        };
        ensure!(hr >= 0, "Wintun download failed: {hr:#x}");
    }
    let data = fs::read(path)?;
    ensure!(
        hash(&data) == ARCHIVE_HASH,
        "Unexpected Wintun archive SHA256"
    );
    if downloaded {
        fs::rename(path, cache)?;
    }
    let mut archive = ZipArchive::new(Cursor::new(data))?;
    let mut dll = Vec::new();
    let mut license = Vec::new();
    archive
        .by_name("wintun/bin/amd64/wintun.dll")?
        .read_to_end(&mut dll)?;
    ensure!(
        hash(&dll) == include_str!("../../build/wintun-amd64.sha256").trim(),
        "Unexpected Wintun x64 library SHA256"
    );
    archive
        .by_name("wintun/LICENSE.txt")?
        .read_to_end(&mut license)?;
    Ok((dll, license))
}

fn publish(name: &str, exe: &Path, notices: &[u8], extra: &[(&str, &[u8])]) -> Result<()> {
    let dir = Path::new("portable").join(name);
    fs::create_dir_all(&dir)?;
    let filename = format!("{name} {VERSION}.zip");
    let temp = Path::new(".local").join(&filename);
    let mut zip = ZipWriter::new(File::create(&temp)?);
    let binary = fs::read(exe).with_context(|| format!("Read {}", exe.display()))?;
    let exe_name = format!("{name}.exe");
    // Never enumerate the portable directories: they can contain user secrets.
    let files = [
        (exe_name.as_str(), binary.as_slice()),
        ("AGPL-3.0.txt", &include_bytes!("../../LICENSE")[..]),
        ("THIRD-PARTY.txt", notices),
    ];
    for (file, data) in files.into_iter().chain(extra.iter().copied()) {
        let dest = dir.join(file);
        fs::write(&dest, data)
            .with_context(|| format!("Update {} (close the application first)", dest.display()))?;
        zip.start_file(
            format!("{name}/{file}"),
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
        )?;
        zip.write_all(data)?;
    }
    zip.finish()?.sync_all()?;
    fs::rename(temp, &filename)?;
    println!("{}  {filename}", hash(&fs::read(&filename)?));
    Ok(())
}

fn main() -> Result<()> {
    env::set_current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap())?;
    fs::create_dir_all(".local")?;
    let (dll, license) = wintun()?;
    cargo(&[&["build", "--release"][..], APPS].concat())?;
    let metadata: serde_json::Value =
        serde_json::from_str(&cargo(&["metadata", "--format-version", "1", "--no-deps"])?)?;
    let release = PathBuf::from(
        metadata["target_directory"]
            .as_str()
            .context("Missing target directory")?,
    )
    .join("release");
    let tree = cargo(
        &[
            &[
                "tree",
                "--edges",
                "normal,build",
                "--prefix",
                "none",
                "--format",
                "{p}|{l}",
            ][..],
            APPS,
        ]
        .concat(),
    )?;
    let licenses: BTreeSet<_> = tree
        .lines()
        .filter(|s| s.contains(" v") && !s.starts_with("nexora"))
        .map(|s| s.trim_end_matches(" (*)"))
        .collect();
    fs::create_dir_all("portable")?;
    let mut notices = Vec::new();
    writeln!(
        notices,
        "Nexora {VERSION} - third-party dependencies (workspace)\nWintun 0.14.1 (client only) | LICENSE.txt"
    )?;
    for line in licenses {
        writeln!(notices, "{line}")?;
    }
    fs::write("portable/THIRD-PARTY.txt", &notices)?;
    fs::copy("docs/guide.md", "portable/README.md")?;
    publish(
        "Nexora",
        &release.join("Nexora.exe"),
        &notices,
        &[("wintun.dll", &dll), ("LICENSE.txt", &license)],
    )?;
    publish(
        "Nexora Server",
        &release.join("NexoraServer.exe"),
        &notices,
        &[],
    )
}
