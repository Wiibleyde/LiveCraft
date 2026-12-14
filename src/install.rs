//! Installing a newer release from LiveCraft. Only a copy that the installer
//! put in place for this user, and that is itself signed, replaces itself;
//! and only with an installer that matches the release's checksums and carries
//! a valid signature by the same publisher. Anything else is left to the
//! person, through the release's page.

use crate::update::{self, NotOffered};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// Far above any installer so far, far below a disk filled by mistake.
const MAX_SETUP: u64 = 512 << 20;
const MAX_SUMS: u64 = 64 << 10;
/// A slow link still gets there.
const WHOLE: Duration = Duration::from_secs(30 * 60);
/// Where the installer records itself; its AppId is in `livecraft.iss`.
#[cfg(windows)]
const UNINSTALL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{61DD6CEE-E51C-41F2-B2C0-AC12F6286D1D}_is1";

/// How far a download is, read by the window while it runs.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    /// Zero until the server says.
    pub total: AtomicU64,
    pub cancel: AtomicBool,
}

/// Installers wait here, apart from the roaming session: they are large and
/// belong to this machine.
pub fn folder() -> PathBuf {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    local.unwrap_or_else(crate::platform::config_dir).join("LiveCraft").join("updates")
}

fn installer(version: &str) -> PathBuf {
    folder().join(update::setup_name(version))
}

/// Whether this copy can replace itself, and if so who signed it: installers
/// are only accepted from that same publisher.
#[cfg(windows)]
pub fn able() -> Result<String, String> {
    use crate::platform::{registry, signature};
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let installed = registry::get(UNINSTALL_KEY, "InstallLocation");
    let here = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    if !installed.is_some_and(|dir| same_folder(&here, Path::new(&dir))) {
        return Err(t!("install.not_installed").into());
    }
    signature::signer(&exe).map_err(|e| t!("install.not_signed", error = e))
}

#[cfg(not(windows))]
pub fn able() -> Result<String, String> {
    Err(t!("install.windows_only").into())
}

#[cfg(windows)]
fn same_folder(a: &Path, b: &Path) -> bool {
    let full = |p: &Path| std::fs::canonicalize(p).ok().map(|p| p.to_string_lossy().to_lowercase());
    full(a).is_some_and(|a| Some(a) == full(b))
}

/// Downloads the installer of `version` unless it is already here, checks it
/// against the release's checksums and its signature, and says where it is.
/// Blocks for as long as the download takes: never on the window's thread.
pub fn download(version: &str, progress: &Progress) -> Result<PathBuf, String> {
    let publisher = able()?;
    let agent = update::agent(update::CURRENT, WHOLE);
    let expected = update::installer_sum(&sums(&agent, version)?, version).map_err(|e| match e {
        NotOffered::Unsigned => t!("install.unsigned").to_string(),
        NotOffered::Missing => t!("install.missing").to_string(),
    })?;
    let path = installer(version);
    if sha256(&path).ok() != Some(expected) {
        std::fs::create_dir_all(folder()).map_err(|e| e.to_string())?;
        let part = path.with_extension("part");
        let url = update::download_url(version, &update::setup_name(version));
        let got = fetch(&agent, &url, &part, progress);
        if got.as_ref().ok() != Some(&expected) {
            let _ = std::fs::remove_file(&part);
            return Err(got.err().unwrap_or_else(|| t!("install.corrupt").into()));
        }
        std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
    }
    verify(&path, &publisher)?;
    Ok(path)
}

fn sums(agent: &ureq::Agent, version: &str) -> Result<String, String> {
    agent
        .get(&update::download_url(version, update::SUMS))
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .with_config()
        .limit(MAX_SUMS)
        .read_to_string()
        .map_err(|e| e.to_string())
}

/// Downloads `url` into `to`, and gives its SHA-256.
fn fetch(agent: &ureq::Agent, url: &str, to: &Path, progress: &Progress) -> Result<[u8; 32], String> {
    let mut answer = agent.get(url).call().map_err(|e| e.to_string())?;
    let total = answer.headers().get("content-length").and_then(|v| v.to_str().ok()?.parse().ok());
    progress.total.store(total.unwrap_or(0), Ordering::Relaxed);
    save(answer.body_mut().with_config().limit(MAX_SETUP).reader(), to, progress)
}

/// Writes `body` to `to`, and gives its SHA-256.
fn save(mut body: impl Read, to: &Path, progress: &Progress) -> Result<[u8; 32], String> {
    let mut file = std::fs::File::create(to).map_err(|e| e.to_string())?;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 256 << 10];
    loop {
        if progress.cancel.load(Ordering::Relaxed) {
            return Err(t!("install.cancelled").into());
        }
        let n = body.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        progress.done.fetch_add(n as u64, Ordering::Relaxed);
    }
    file.sync_all().map_err(|e| e.to_string())?;
    Ok(hash.finish().as_ref().try_into().expect("SHA-256 is 32 bytes"))
}

fn sha256(path: &Path) -> std::io::Result<[u8; 32]> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 256 << 10];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finish().as_ref().try_into().expect("SHA-256 is 32 bytes"))
}

#[cfg(windows)]
fn verify(path: &Path, publisher: &str) -> Result<(), String> {
    let signer =
        crate::platform::signature::signer(path).map_err(|e| t!("install.bad_signature", error = e))?;
    if signer == publisher { Ok(()) } else { Err(t!("install.other_publisher", publisher = signer)) }
}

#[cfg(not(windows))]
fn verify(_: &Path, _: &str) -> Result<(), String> {
    Err(t!("install.windows_only").into())
}

/// The installer kept for the next start, checked again: it sat in a folder
/// since, and the signature is what makes it safe to run. One that fails is
/// removed.
pub fn check_again(version: &str) -> Result<PathBuf, String> {
    let publisher = able()?;
    let path = installer(version);
    verify(&path, &publisher).inspect_err(|_| {
        let _ = std::fs::remove_file(&path);
    })?;
    Ok(path)
}

/// Starts the installer apart from LiveCraft, which then closes: the installer
/// waits for every LiveCraft of this person to end (`/UPDATE`), replaces the
/// program where it is and starts it again (`/RELAUNCH`).
#[cfg(windows)]
pub fn launch(path: &Path) -> Result<(), String> {
    let log = folder().join("install.log");
    let args = ["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/UPDATE=1", "/RELAUNCH=1"].map(String::from);
    let mut args = args.to_vec();
    args.push(format!("/LOG={}", log.display()));
    crate::platform::start_apart(path, &args).map_err(|e| t!("install.start_failed", error = e))
}

#[cfg(not(windows))]
pub fn launch(_: &Path) -> Result<(), String> {
    Err(t!("install.windows_only").into())
}

/// Removes installers this version no longer needs, and unfinished downloads.
pub fn forget_older(current: &str) {
    forget_older_in(&folder(), current);
}

fn forget_older_in(dir: &Path, current: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let current = semver::Version::parse(current).ok();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let version = name
            .strip_prefix("LiveCraft-")
            .and_then(|n| n.strip_suffix("-windows-x64-setup.exe"))
            .and_then(|v| semver::Version::parse(v).ok());
        let stale = match (&version, &current) {
            (Some(v), Some(c)) => v.cmp_precedence(c) != std::cmp::Ordering::Greater,
            _ => name.ends_with(".part"),
        };
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_is_hashed_as_it_is_written() {
        let dir = std::env::temp_dir().join(format!("livecraft-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let to = dir.join("setup.part");
        let progress = Progress::default();
        let body: &[u8] = b"abc";
        let sum = save(body, &to, &progress).unwrap();
        // The SHA-256 of "abc", from FIPS 180-2.
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let hex: String = sum.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, abc);
        assert_eq!(sha256(&to).unwrap(), sum);
        assert_eq!(progress.done.load(Ordering::Relaxed), 3);
        progress.cancel.store(true, Ordering::Relaxed);
        assert!(save(body, &to, &progress).is_err(), "cancelled");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn installers_already_installed_and_unfinished_downloads_are_removed() {
        let dir = std::env::temp_dir().join(format!("livecraft-forget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let names = [
            "LiveCraft-0.1.0-windows-x64-setup.exe",
            "LiveCraft-0.2.0-windows-x64-setup.exe",
            "LiveCraft-0.3.0-windows-x64-setup.exe",
            "LiveCraft-0.3.0-windows-x64-setup.part",
            "install.log",
        ];
        for name in names {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        forget_older_in(&dir, "0.2.0");
        let mut left: Vec<_> =
            std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["LiveCraft-0.3.0-windows-x64-setup.exe", "install.log"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real releases, by hand: `cargo test real_download -- --ignored --nocapture`.
    /// An alpha published unsigned is refused, and its installer, fetched through
    /// GitHub's redirect, matches its checksum.
    #[test]
    #[ignore = "downloads from GitHub"]
    fn real_download_of_an_unsigned_alpha() {
        let version = "0.1.0-alpha.3";
        let agent = update::agent(update::CURRENT, WHOLE);
        let listed = sums(&agent, version).expect("GitHub answers");
        assert_eq!(update::installer_sum(&listed, version), Err(NotOffered::Unsigned));
        let name = format!("LiveCraft-{version}-windows-x64-unsigned-setup.exe");
        let line = listed.lines().find(|l| l.ends_with(&name)).expect("listed");
        let dir = std::env::temp_dir().join(format!("livecraft-real-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let progress = Progress::default();
        let sum = fetch(&agent, &update::download_url(version, &name), &dir.join(&name), &progress).unwrap();
        let hex: String = sum.iter().map(|b| format!("{b:02x}")).collect();
        println!("{} bytes, {hex}", progress.done.load(Ordering::Relaxed));
        assert!(line.starts_with(&hex));
        assert_eq!(progress.done.load(Ordering::Relaxed), progress.total.load(Ordering::Relaxed));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_copy_that_was_not_installed_does_not_replace_itself() {
        // The test program runs from target/, which no installer put there.
        assert!(able().is_err());
    }
}
