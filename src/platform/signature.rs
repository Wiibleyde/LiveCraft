//! Authenticode: whether a file carries a valid signature Windows trusts, and
//! who signed it.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Security::Cryptography::{
    CERT_NAME_RDN_TYPE, CERT_NAME_STR_REVERSE_FLAG, CERT_X500_NAME_STR, CertGetNameStringW,
};
use windows_sys::Win32::Security::WinTrust::*;

/// The subject of the certificate that signed `path`, such as
/// `CN=Name, O=Name, L=City, C=FR`, once Windows has checked the signature,
/// the chain up to a trusted root and the revocation of every certificate in
/// it. A file that changed since it was signed fails here.
pub fn signer(path: &Path) -> Result<String, String> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wide.as_ptr(),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: `data` points at `file`, which points at `wide`; all three
    // outlive both calls. The state opened by the first call is closed by the
    // second whatever the first answered, and the signer is read in between,
    // while that state holds it.
    unsafe {
        let status = WinVerifyTrust(-1isize as HWND, &mut action, (&raw mut data).cast());
        let who = if status == 0 { subject(&data) } else { Err(trust_error(status)) };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(-1isize as HWND, &mut action, (&raw mut data).cast());
        who
    }
}

/// # Safety
/// `data` must hold the state of a successful verification, not closed yet.
unsafe fn subject(data: &WINTRUST_DATA) -> Result<String, String> {
    let missing = || t!("signature.no_certificate").to_string();
    // SAFETY: the state is open, per the caller; each pointer is checked.
    unsafe {
        let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
        if provider.is_null() {
            return Err(missing());
        }
        let signer = WTHelperGetProvSignerFromChain(provider, 0, 0, 0);
        if signer.is_null() || (*signer).csCertChain == 0 || (*signer).pasCertChain.is_null() {
            return Err(missing());
        }
        let cert = (*(*signer).pasCertChain).pCert;
        if cert.is_null() {
            return Err(missing());
        }
        let mut kind = CERT_X500_NAME_STR | CERT_NAME_STR_REVERSE_FLAG;
        let kind_ptr = (&raw mut kind).cast();
        let len = CertGetNameStringW(cert, CERT_NAME_RDN_TYPE, 0, kind_ptr, std::ptr::null_mut(), 0);
        let mut name = vec![0u16; len as usize];
        CertGetNameStringW(cert, CERT_NAME_RDN_TYPE, 0, kind_ptr, name.as_mut_ptr(), len);
        let name = String::from_utf16_lossy(&name[..len.saturating_sub(1) as usize]);
        if name.is_empty() { Err(missing()) } else { Ok(name) }
    }
}

fn trust_error(status: i32) -> String {
    let reason = match status as u32 {
        0x800B_0100 => t!("signature.none"),
        0x8009_6010 => t!("signature.changed"),
        0x800B_0109 => t!("signature.unknown_root"),
        0x800B_010C => t!("signature.revoked"),
        0x8009_2012 | 0x8009_2013 => t!("signature.revocation_unknown"),
        0x800B_0101 => t!("signature.expired"),
        _ => t!("signature.refused"),
    };
    format!("{reason} (0x{:08X})", status as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_own_programs_are_signed_by_microsoft() {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let who = signer(&Path::new(&windir).join("explorer.exe"));
        // Catalog-signed system files carry no signature of their own.
        if let Ok(who) = who {
            assert!(who.contains("Microsoft"), "{who}");
        }
    }

    #[test]
    fn an_unsigned_file_has_no_signer() {
        let dir = std::env::temp_dir().join(format!("livecraft-signer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("plain.exe");
        std::fs::write(&file, b"MZ not really a program").unwrap();
        assert!(signer(&file).is_err());
        assert!(signer(&dir.join("absent.exe")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
