//! Installing a newer release from LiveCraft. Only a copy that the installer
//! put in place for this user replaces itself, and only with an installer
//! listed in checksums signed by one of the keys in `packaging/update-keys.txt`.
//! Their private halves are kept off GitHub, so whoever changes a release
//! there cannot sign it. Anything else is left to the person, through the
//! release's page.

use crate::update;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// Far above any installer so far, far below a disk filled by mistake.
const MAX_SETUP: u64 = 512 << 20;
const MAX_SUMS: u64 = 64 << 10;
const KEYS: &str = include_str!("../packaging/update-keys.txt");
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
    folder().join(&update::setup_names(version)[0])
}

/// The public keys of a list: one per line in hex, `#` starts a comment.
fn keys(list: &str) -> Vec<[u8; 32]> {
    list.lines().filter_map(|line| update::hex32(line.split('#').next()?.trim())).collect()
}

/// Whether this copy can replace itself.
#[cfg(windows)]
pub fn able() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let installed = crate::platform::registry::get(UNINSTALL_KEY, "InstallLocation");
    let here = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    if !installed.is_some_and(|dir| same_folder(&here, Path::new(&dir))) {
        return Err(t!("install.not_installed").into());
    }
    if keys(KEYS).is_empty() {
        return Err(t!("install.no_key").into());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn able() -> Result<(), String> {
    Err(t!("install.windows_only").into())
}

#[cfg(windows)]
fn same_folder(a: &Path, b: &Path) -> bool {
    let full = |p: &Path| std::fs::canonicalize(p).ok().map(|p| p.to_string_lossy().to_lowercase());
    full(a).is_some_and(|a| Some(a) == full(b))
}

/// The installer that signed checksums give for `version`, and its SHA-256.
/// The list names the version, so an older signed list cannot stand in for it.
fn signed_sum(
    sums: &[u8],
    signature: &[u8],
    version: &str,
    keys: &[[u8; 32]],
) -> Result<(String, [u8; 32]), String> {
    use ring::signature::{ED25519, UnparsedPublicKey};
    if !keys.iter().any(|key| UnparsedPublicKey::new(&ED25519, key).verify(sums, signature).is_ok()) {
        return Err(t!("install.bad_signature").into());
    }
    let sums = std::str::from_utf8(sums).map_err(|e| e.to_string())?;
    update::installer_sum(sums, version).ok_or_else(|| t!("install.missing").into())
}

/// Downloads the installer of `version` unless it is already here, checks it
/// against the release's signed checksums, and says where it is. Blocks for as
/// long as the download takes: never on the window's thread.
pub fn download(version: &str, progress: &Progress) -> Result<PathBuf, String> {
    able()?;
    let agent = update::agent(update::CURRENT, WHOLE);
    let signature = small(&agent, version, update::SUMS_SIG).map_err(|e| match e {
        ureq::Error::StatusCode(404) => t!("install.unsigned").to_string(),
        e => e.to_string(),
    })?;
    let sums = small(&agent, version, update::SUMS).map_err(|e| e.to_string())?;
    let (name, expected) = signed_sum(&sums, &signature, version, &keys(KEYS))?;
    let path = installer(version);
    std::fs::create_dir_all(folder()).map_err(|e| e.to_string())?;
    if sha256(&path).ok() != Some(expected) {
        let part = path.with_extension("part");
        let got = fetch(&agent, &update::download_url(version, &name), &part, progress);
        if got.as_ref().ok() != Some(&expected) {
            let _ = std::fs::remove_file(&part);
            return Err(got.err().unwrap_or_else(|| t!("install.corrupt").into()));
        }
        std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
    }
    std::fs::write(path.with_extension("sums"), &sums).map_err(|e| e.to_string())?;
    std::fs::write(path.with_extension("sig"), &signature).map_err(|e| e.to_string())?;
    Ok(path)
}

/// A file of the release small enough to keep in memory.
fn small(agent: &ureq::Agent, version: &str, file: &str) -> Result<Vec<u8>, ureq::Error> {
    agent
        .get(&update::download_url(version, file))
        .call()?
        .body_mut()
        .with_config()
        .limit(MAX_SUMS)
        .read_to_vec()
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

/// The installer kept for the next start, checked again with the checksums and
/// signature kept beside it, as it sat in a folder since. One that fails is
/// removed.
pub fn check_again(version: &str) -> Result<PathBuf, String> {
    able()?;
    let path = installer(version);
    check_kept(&path, version, &keys(KEYS))?;
    Ok(path)
}

fn check_kept(path: &Path, version: &str, keys: &[[u8; 32]]) -> Result<(), String> {
    let check = || {
        let read = |extension| std::fs::read(path.with_extension(extension)).map_err(|e| e.to_string());
        let (_, expected) = signed_sum(&read("sums")?, &read("sig")?, version, keys)?;
        let got = sha256(path).map_err(|e| e.to_string())?;
        if got == expected { Ok(()) } else { Err(t!("install.corrupt").to_string()) }
    };
    check().inspect_err(|_| {
        for extension in ["exe", "sums", "sig"] {
            let _ = std::fs::remove_file(path.with_extension(extension));
        }
    })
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
        let kept = name.strip_prefix("LiveCraft-").and_then(|n| n.split_once("-windows-x64-setup."));
        let version = kept.and_then(|(v, _)| semver::Version::parse(v).ok());
        let stale = match (&version, &current) {
            _ if name.ends_with(".part") => true,
            (Some(v), Some(c)) => v.cmp_precedence(c) != std::cmp::Ordering::Greater,
            _ => false,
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
            "LiveCraft-0.2.0-windows-x64-setup.sums",
            "LiveCraft-0.2.0-windows-x64-setup.sig",
            "LiveCraft-0.3.0-windows-x64-setup.exe",
            "LiveCraft-0.3.0-windows-x64-setup.sig",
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
        assert_eq!(
            left,
            ["LiveCraft-0.3.0-windows-x64-setup.exe", "LiveCraft-0.3.0-windows-x64-setup.sig", "install.log"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Made by OpenSSL with a throwaway key, as `packaging/sign-release.ps1` signs.
    const OPENSSL_KEY: &str = "34ab7ab605b453ba9145ce9d02d93cbba0a640be2cc8c54909f8b5e785d6d2af";
    const OPENSSL_SIG: &str = "eb3093a51f6afdb5a3b2030a03fc942eda650e693b28e51ff3618b9b9e995d36\
        66216d8deedab23e74fdf9f0afb0ddb7a2f2ff55d39573cdd0697bb730ad960b";

    #[test]
    fn checksums_signed_by_openssl_are_accepted() {
        let sums = format!("{}  LiveCraft-0.2.0-windows-x64-unsigned-setup.exe\n", "ab".repeat(32));
        let (r, s) = OPENSSL_SIG.split_at(64);
        let sig = [update::hex32(r).unwrap(), update::hex32(s).unwrap()].concat();
        let known = keys(&format!("# a comment\n{OPENSSL_KEY} # main\r\n"));
        let found = signed_sum(sums.as_bytes(), &sig, "0.2.0", &known).unwrap();
        assert_eq!(found, ("LiveCraft-0.2.0-windows-x64-unsigned-setup.exe".into(), [0xab; 32]));
    }

    fn pair(seed: u8) -> (ring::signature::Ed25519KeyPair, [u8; 32]) {
        use ring::signature::{Ed25519KeyPair, KeyPair};
        let pair = Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap();
        let public = pair.public_key().as_ref().try_into().unwrap();
        (pair, public)
    }

    #[test]
    fn only_checksums_signed_by_a_known_key_are_read() {
        let (main, main_public) = pair(1);
        let (spare, spare_public) = pair(2);
        let (stranger, _) = pair(3);
        let known = [main_public, spare_public];
        let sums = format!("{}  LiveCraft-0.2.0-windows-x64-setup.exe\n", "ab".repeat(32));
        let read = |sums: &str, sig: &[u8], version| signed_sum(sums.as_bytes(), sig, version, &known);
        for key in [&main, &spare] {
            assert!(read(&sums, key.sign(sums.as_bytes()).as_ref(), "0.2.0").is_ok());
        }
        let refused = Err(t!("install.bad_signature").to_string());
        let signature = main.sign(sums.as_bytes());
        assert_eq!(read(&sums, stranger.sign(sums.as_bytes()).as_ref(), "0.2.0"), refused);
        assert_eq!(read(&sums.replacen('a', "c", 1), signature.as_ref(), "0.2.0"), refused);
        assert_eq!(read(&sums, &[], "0.2.0"), refused);
        assert_eq!(signed_sum(sums.as_bytes(), signature.as_ref(), "0.2.0", &[]), refused, "no key");
        let older = read(&sums, signature.as_ref(), "0.3.0");
        assert_eq!(older, Err(t!("install.missing").to_string()), "signed for an older version");
    }

    #[test]
    fn a_kept_installer_changed_since_is_removed() {
        let dir = std::env::temp_dir().join(format!("livecraft-kept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (key, public) = pair(1);
        let path = dir.join("LiveCraft-0.2.0-windows-x64-setup.exe");
        std::fs::write(&path, b"setup").unwrap();
        let hex: String = sha256(&path).unwrap().iter().map(|b| format!("{b:02x}")).collect();
        let sums = format!("{hex}  LiveCraft-0.2.0-windows-x64-setup.exe\n");
        std::fs::write(path.with_extension("sums"), &sums).unwrap();
        std::fs::write(path.with_extension("sig"), key.sign(sums.as_bytes())).unwrap();
        assert_eq!(check_kept(&path, "0.2.0", &[public]), Ok(()));
        std::fs::write(&path, b"other").unwrap();
        assert_eq!(check_kept(&path, "0.2.0", &[public]), Err(t!("install.corrupt").to_string()));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_line_of_the_key_list_is_a_key() {
        let lines = KEYS.lines().filter(|l| !l.split('#').next().unwrap().trim().is_empty());
        assert_eq!(keys(KEYS).len(), lines.count());
    }

    /// The real releases, by hand: `cargo test real_download -- --ignored --nocapture`.
    /// An alpha published before signatures has none, and its installer, fetched
    /// through GitHub's redirect, matches its checksum.
    #[test]
    #[ignore = "downloads from GitHub"]
    fn real_download_of_an_unsigned_alpha() {
        let version = "0.1.0-alpha.3";
        let agent = update::agent(update::CURRENT, WHOLE);
        assert!(matches!(small(&agent, version, update::SUMS_SIG), Err(ureq::Error::StatusCode(404))));
        let listed =
            String::from_utf8(small(&agent, version, update::SUMS).expect("GitHub answers")).unwrap();
        let (name, expected) = update::installer_sum(&listed, version).expect("listed");
        let dir = std::env::temp_dir().join(format!("livecraft-real-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let progress = Progress::default();
        let sum = fetch(&agent, &update::download_url(version, &name), &dir.join(&name), &progress).unwrap();
        assert_eq!(sum, expected);
        assert_eq!(progress.done.load(Ordering::Relaxed), progress.total.load(Ordering::Relaxed));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_copy_that_was_not_installed_does_not_replace_itself() {
        // The test program runs from target/, which no installer put there.
        assert!(able().is_err());
    }
}
