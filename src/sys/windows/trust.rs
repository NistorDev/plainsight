//! The digital signature: the one in the file or, for Windows files, the one in the catalogs.
//! Everything local: no revocation checks over the internet.
use super::*;
use windows_sys::Win32::Security::{
    Cryptography::{Catalog::*, *},
    WinTrust::*,
};

/// True only when `exe` actually lives inside the real `%ProgramFiles%\WindowsApps\` folder.
fn is_windows_apps(exe: &str) -> bool {
    let Ok(pf) = service::program_files() else { return false };
    let apps = pf.join("WindowsApps");
    let norm = |p: &Path| {
        let s = p.to_string_lossy().to_lowercase();
        s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
    };
    let (Ok(exe_c), Ok(apps_c)) = (std::fs::canonicalize(exe), std::fs::canonicalize(&apps)) else {
        return false;
    };
    let mut prefix = norm(&apps_c);
    if !prefix.ends_with('\\') {
        prefix.push('\\');
    }
    norm(&exe_c).starts_with(&prefix)
}

pub fn signature(exe: &str) -> Signature {
    let Ok(file) = std::fs::File::open(exe) else { return Signature::default() };
    let path = wide(exe);
    unsafe {
        let mut info: WINTRUST_FILE_INFO = zeroed();
        info.cbStruct = size_of::<WINTRUST_FILE_INFO>() as u32;
        info.pcwszFilePath = path.as_ptr();
        let (code, signer) = verify(WTD_CHOICE_FILE, (&raw mut info).cast());
        if code == 0 {
            return Signature { trust: Trust::Good, signer };
        }
        if let Some(s) = catalog(&file, &path) {
            return s;
        }
        let none = [TRUST_E_NOSIGNATURE, TRUST_E_SUBJECT_FORM_UNKNOWN, TRUST_E_PROVIDER_UNKNOWN];
        // For Store apps the package is signed, and Windows guards their folder.
        if none.contains(&code) && is_windows_apps(exe) {
            return Signature { trust: Trust::Good, signer: "Microsoft Store package".into() };
        }
        let trust = if none.contains(&code) { Trust::None } else { Trust::Bad };
        Signature { trust, signer }
    }
}

/// The code from WinVerifyTrust and the signer's name.
unsafe fn verify(choice: u32, info: *mut c_void) -> (i32, String) {
    unsafe {
        let mut d: WINTRUST_DATA = zeroed();
        d.cbStruct = size_of::<WINTRUST_DATA>() as u32;
        d.dwUIChoice = WTD_UI_NONE;
        d.fdwRevocationChecks = WTD_REVOKE_NONE;
        d.dwUnionChoice = choice;
        // All variants of the union are pointers.
        d.Anonymous.pFile = info.cast();
        d.dwStateAction = WTD_STATEACTION_VERIFY;
        d.dwProvFlags = WTD_CACHE_ONLY_URL_RETRIEVAL;
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let code = WinVerifyTrust(INVALID_HANDLE_VALUE as _, &mut action, (&raw mut d).cast());
        let mut name = String::new();
        let prov = WTHelperProvDataFromStateData(d.hWVTStateData);
        if !prov.is_null() {
            let s = WTHelperGetProvSignerFromChain(prov, 0, 0, 0);
            if !s.is_null() && (*s).csCertChain > 0 {
                let mut buf = [0u16; 256];
                let cert = (*(*s).pasCertChain).pCert;
                let kind = CERT_NAME_SIMPLE_DISPLAY_TYPE;
                CertGetNameStringW(cert, kind, 0, null(), buf.as_mut_ptr(), 256);
                name = from_buf(&buf);
            }
        }
        d.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(INVALID_HANDLE_VALUE as _, &mut action, (&raw mut d).cast());
        (code, name)
    }
}

fn catalog(file: &std::fs::File, path: &[u16]) -> Option<Signature> {
    use std::os::windows::io::AsRawHandle;
    for algorithm in ["SHA256", "SHA1"] {
        unsafe {
            let mut admin = 0;
            let alg = wide(algorithm);
            if CryptCATAdminAcquireContext2(&mut admin, null(), alg.as_ptr(), null(), 0) == 0 {
                continue;
            }
            let (mut hash, mut len) = ([0u8; 64], 64);
            let h = file.as_raw_handle();
            let hp = hash.as_mut_ptr();
            let ok = CryptCATAdminCalcHashFromFileHandle2(admin, h, &mut len, hp, 0) != 0;
            let cat = if ok {
                CryptCATAdminEnumCatalogFromHash(admin, hp, len, 0, null_mut())
            } else {
                0
            };
            let mut found = None;
            if cat != 0 {
                let mut ci: CATALOG_INFO = zeroed();
                ci.cbStruct = size_of::<CATALOG_INFO>() as u32;
                if CryptCATCatalogInfoFromContext(cat, &mut ci, 0) != 0 {
                    let digits = hash[..len as usize].iter().map(|b| format!("{b:02X}"));
                    let tag = wide(digits.collect::<String>());
                    let mut w: WINTRUST_CATALOG_INFO = zeroed();
                    w.cbStruct = size_of::<WINTRUST_CATALOG_INFO>() as u32;
                    w.pcwszCatalogFilePath = ci.wszCatalogFile.as_ptr();
                    w.pcwszMemberFilePath = path.as_ptr();
                    w.pcwszMemberTag = tag.as_ptr();
                    w.pbCalculatedFileHash = hash.as_mut_ptr();
                    w.cbCalculatedFileHash = len;
                    w.hCatAdmin = admin;
                    let (code, signer) = verify(WTD_CHOICE_CATALOG, (&raw mut w).cast());
                    let trust = if code == 0 { Trust::Good } else { Trust::Bad };
                    found = Some(Signature { trust, signer });
                }
                CryptCATAdminReleaseCatalogContext(admin, cat, 0);
            }
            CryptCATAdminReleaseContext(admin, 0);
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

pub fn signatures(files: &[String]) -> HashMap<String, Signature> {
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    };
    let next = AtomicUsize::new(0);
    let out = Mutex::new(HashMap::new());
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some(f) = files.get(next.fetch_add(1, Relaxed)) {
                    let sig = signature(f);
                    out.lock().unwrap().insert(f.clone(), sig);
                }
            });
        }
    });
    out.into_inner().unwrap()
}

/// On Windows one cannot learn who listens to the keyboard without a driver; see `security`.
pub fn keyboard_readers() -> Vec<u32> {
    Vec::new()
}

/// On-demand scan with the installed antivirus, report only: it deletes and moves nothing.
/// When ESET is installed, Windows turns Defender off, so ESET comes first.
pub fn antivirus(path: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let dir = service::program_files()?;
    let eset = dir.join(r"ESET\ESET Security\ecls.exe");
    let run = |tool: PathBuf, args: &[&str]| {
        let name = tool.display().to_string();
        let mut c = std::process::Command::new(tool);
        c.args(args).arg(path).creation_flags(CREATE_NO_WINDOW);
        let o = c.output().map_err(|e| format!("{name} does not start: {e}"))?;
        let text = String::from_utf8_lossy(&o.stdout).trim().to_owned();
        Ok::<_, String>((o.status.code(), text))
    };
    if eset.is_file() {
        let (code, text) = run(eset, &["/clean-mode=none", "/no-quarantine"])?;
        return match code {
            Some(0) => Ok("ESET found nothing.".into()),
            Some(1 | 50) => Err(format!("ESET found a threat:\n{text}")),
            _ => Err(format!("ESET could not scan the file:\n{text}")),
        };
    }
    let defender = dir.join(r"Windows Defender\MpCmdRun.exe");
    let (code, text) = run(defender, &["-Scan", "-ScanType", "3", "-DisableRemediation", "-File"])?;
    match code {
        Some(0) => Ok("Microsoft Defender found nothing.".into()),
        Some(2) if text.contains("Threat") => {
            Err(format!("Microsoft Defender found a threat:\n{text}"))
        }
        _ => Err(format!("The scan failed (is Defender off?):\n{text}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_apps_rejects_spoofed_subdir() {
        let dir = std::env::temp_dir()
            .join(format!("plainsight-spoof-{}", std::process::id()))
            .join("Program Files")
            .join("WindowsApps");
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("unsigned.exe");
        std::fs::write(&fake, b"not a real exe").unwrap();
        assert!(!is_windows_apps(&fake.display().to_string()));
        std::fs::remove_dir_all(dir.parent().unwrap().parent().unwrap()).unwrap();
    }
}
