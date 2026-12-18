//! Updating from GitHub Releases. The repo address is put into the program at compile time.
//! The download is done by `curl`, found in Windows 10+ and in almost any Linux.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Start after an update: waits for the old window to close.
pub const AFTER: &str = "--actualizat";
/// A check that the downloaded program starts on this computer.
pub const PROBE: &str = "--versiune";
const API: &str = "https://api.github.com";
const SITE: &str = "https://github.com";

/// "name/repo"; uses `PLAINSIGHT_REPO` if set at compile time, otherwise `repository` from Cargo.toml.
pub fn repo() -> &'static str {
    if let Some(r) = option_env!("PLAINSIGHT_REPO") {
        return r;
    }
    env!("CARGO_PKG_REPOSITORY")
        .trim_end_matches('/')
        .strip_prefix("https://github.com/")
        .unwrap_or("")
}

/// True when running from an immutable `/nix/store/...` path (updates must go through Nix).
pub fn is_nix_install() -> bool {
    std::env::current_exe().ok().is_some_and(|p| p.starts_with("/nix/store"))
}

/// Web URL for a specific GitHub Release tag or the latest release page.
pub fn release_url(version: Option<&str>) -> String {
    let r = repo();
    if r.is_empty() {
        return String::new();
    }
    match version {
        Some(v) => format!("{SITE}/{r}/releases/tag/v{}", v.trim_start_matches('v')),
        None => format!("{SITE}/{r}/releases/latest"),
    }
}

#[derive(Clone, Debug, Deserialize)]
struct Asset {
    name: String,
    size: u64,
    #[serde(default)]
    digest: Option<String>,
    browser_download_url: String,
}

#[derive(Clone, Debug, Deserialize)]
struct Answer {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub notes: String,
    assets: Vec<Asset>,
}

fn number(v: &str) -> Option<[u32; 3]> {
    let mut p = v.trim().trim_start_matches('v').split('.').map(|x| x.parse().ok());
    let out = [p.next()??, p.next()??, p.next()??];
    p.next().is_none().then_some(out)
}

fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
    #[cfg(windows)]
    let mut c = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new(crate::sys::system32("curl.exe"));
        // No black window.
        c.creation_flags(0x0800_0000);
        c
    };
    #[cfg(not(windows))]
    let mut c = Command::new("curl");
    // `-q`: the settings in .curlrc could turn off the certificate check.
    c.args(["-q", "-sSfL", "--path-as-is", "--connect-timeout", "15"]);
    if !cfg!(test) {
        c.args(["--proto", "=https", "--proto-redir", "=https"]);
    }
    let o = c.args(args).output().map_err(|e| format!("curl: {e}"))?;
    if o.status.success() {
        return Ok(o.stdout);
    }
    let e = String::from_utf8_lossy(&o.stderr).trim().to_owned();
    Err(if e.is_empty() { "the download failed".into() } else { e })
}

pub fn download(url: &str, to: &Path, max_mb: u64) -> Result<(), String> {
    if url.starts_with('-') || url.contains("..") {
        return Err("refusing unsafe download URL".into());
    }
    let max = (max_mb << 20).to_string();
    let file = to.display().to_string();
    curl(&["--max-time", "900", "--max-filesize", &max, "-o", &file, "--", url]).map(|_| ())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256(file: &Path) -> Result<String, String> {
    Ok(hex(&Sha256::digest(fs::read(file).map_err(|e| e.to_string())?)))
}

/// `None` if this version is the newest.
pub fn check() -> Result<Option<Release>, String> {
    check_at(API, SITE, repo(), VERSION)
}

fn check_at(api: &str, site: &str, repo: &str, have: &str) -> Result<Option<Release>, String> {
    let url = format!("{api}/repos/{repo}/releases/latest");
    let got = curl(&["--max-time", "30", "-A", "plainsight", "--", &url]).map_err(|e| {
        if e.contains("404") {
            "the repo has no published version or is private".to_owned()
        } else {
            e
        }
    })?;
    let a: Answer = serde_json::from_slice(&got).map_err(|e| format!("unexpected answer: {e}"))?;
    let new = number(&a.tag_name).ok_or(format!("version not understood: {}", a.tag_name))?;
    if Some(new) <= number(have) {
        return Ok(None);
    }
    let from = format!("{site}/{repo}/releases/download/").to_lowercase();
    let ours = |x: &Asset| {
        let u = x.browser_download_url.to_lowercase();
        u.starts_with(&from) && !u.contains("..") && !u.contains('\\')
    };
    Ok(Some(Release {
        version: a.tag_name.trim_start_matches('v').to_owned(),
        notes: a.body.unwrap_or_default(),
        assets: a.assets.into_iter().filter(ours).collect(),
    }))
}

/// The name of the file published for this system.
fn asset_name(program: &str) -> String {
    let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    let (os, end) = if cfg!(windows) { ("windows", ".exe") } else { ("linux", "") };
    format!("{program}-{os}-{arch}{end}")
}

fn beside(p: &Path, end: &str) -> PathBuf {
    let mut n = p.as_os_str().to_owned();
    n.push(end);
    n.into()
}

/// Downloads, checks and puts the new files in place. Returns the program to start.
pub fn install(r: &Release) -> Result<PathBuf, String> {
    if is_nix_install() {
        return Err("installed via Nix — update with nixos-rebuild or nix flake update".into());
    }
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let cli_asset = asset_name("pmon");
    let cli_short = if cfg!(windows) { "pmon.exe" } else { "pmon" };
    let mut todo = vec![(asset_name("plainsight"), me.clone())];
    for candidate in [cli_short, cli_asset.as_str()] {
        let term = me.with_file_name(candidate);
        if term.exists() {
            todo.push((cli_asset.clone(), term));
            break;
        }
    }
    install_files(r, &todo, PROBE)?;
    Ok(me)
}

fn install_files(r: &Release, todo: &[(String, PathBuf)], probe: &str) -> Result<(), String> {
    let drop_new = || todo.iter().for_each(|t| drop(fs::remove_file(new_of(&t.1))));
    if let Err(e) = todo.iter().try_for_each(|(name, to)| fetch(r, name, &new_of(to), probe)) {
        drop_new();
        return Err(e);
    }
    let mut done: Vec<&PathBuf> = Vec::new();
    for (_, to) in todo {
        let old = beside(to, ".vechi");
        let _ = fs::remove_file(&old);
        // A running program cannot be overwritten, but it can be renamed.
        let r = fs::rename(to, &old)
            .and_then(|_| fs::rename(new_of(to), to).inspect_err(|_| drop(fs::rename(&old, to))));
        if let Err(e) = r {
            // Everything back: the two programs stay at the same version.
            for d in done {
                let _ = fs::rename(d, new_of(d));
                let _ = fs::rename(beside(d, ".vechi"), d);
            }
            drop_new();
            return Err(format!("cannot replace the program: {e}"));
        }
        done.push(to);
    }
    Ok(())
}

/// On Windows a program must end in `.exe` to be started.
fn new_of(to: &Path) -> PathBuf {
    beside(to, if cfg!(windows) { ".new.exe" } else { ".new" })
}

fn fetch(r: &Release, name: &str, new: &Path, probe: &str) -> Result<(), String> {
    let a = r.assets.iter().find(|a| a.name == name);
    let a = a.ok_or(format!("version {} does not have {name}", r.version))?;
    let want = a.digest.as_deref().and_then(|d| d.strip_prefix("sha256:"));
    let want = want.ok_or("the checksum is missing")?;
    download(&a.browser_download_url, new, 300)?;
    let size = fs::metadata(new).map_err(|e| e.to_string())?.len();
    if size != a.size || sha256(new)? != want.to_lowercase() {
        return Err(format!("{name} arrived damaged"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(new, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    // A build that does not start here must not replace the good one.
    let mut cmd = Command::new(new);
    cmd.arg(probe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.output() {
        Ok(o) if o.status.success() => Ok(()),
        _ => Err(format!("{name} does not start on this computer")),
    }
}

/// The previous version, kept until it has closed.
pub fn tidy() {
    if let Ok(me) = std::env::current_exe() {
        let _ = fs::remove_file(beside(&me, ".vechi"));
        let end = if cfg!(windows) { ".exe.vechi" } else { ".vechi" };
        for n in ["plainsight", "pmon"] {
            let _ = fs::remove_file(me.with_file_name(format!("{n}{end}")));
        }
        for n in [asset_name("plainsight"), asset_name("pmon")] {
            let _ = fs::remove_file(me.with_file_name(format!("{n}.vechi")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread::JoinHandle,
    };

    /// A test GitHub on this computer; `ADDRESS` becomes its address.
    fn serve(json: String, program: Vec<u8>) -> (String, JoinHandle<()>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        let json = json.replace("ADDRESS", &at).into_bytes();
        let t = std::thread::spawn(move || {
            for c in l.incoming() {
                let mut c = c.unwrap();
                let mut b = [0; 4096];
                let n = c.read(&mut b).unwrap_or(0);
                let head = String::from_utf8_lossy(&b[..n]).into_owned();
                let (code, body): (_, &[u8]) = match head.split(' ').nth(1).unwrap_or("") {
                    "/done" => return,
                    "/repos/me/repo/releases/latest" => ("200 OK", &json),
                    "/me/repo/releases/download/v9.0.0/p" => ("200 OK", &program),
                    _ => ("404 Not Found", &[]),
                };
                let h = format!(
                    "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = c.write_all(h.as_bytes()).and_then(|_| c.write_all(body));
            }
        });
        (at, t)
    }

    #[test]
    fn versions() {
        assert!(number("v0.10.0") > number("0.9.9"));
        assert_eq!(number("0.4"), None);
        assert_eq!(number("v1.2.3-beta"), None);
        assert!(number(VERSION).is_some());
        assert!(!repo().is_empty());
        assert!(release_url(Some("0.7.3")).ends_with("/releases/tag/v0.7.3"));
        assert!(release_url(None).ends_with("/releases/latest"));
    }

    #[test]
    fn full_update() {
        let dir = std::env::temp_dir().join(format!("plainsight-act-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        // The "new" program is the test one itself: with `--help` it starts and exits cleanly.
        let program = fs::read(std::env::current_exe().unwrap()).unwrap();
        let asset = |name: &str, digest: &str, repo: &str| {
            format!(
                r#"{{"name":"{name}","size":{},"digest":"sha256:{digest}",
                "browser_download_url":"ADDRESS/{repo}/releases/download/v9.0.0/p"}}"#,
                program.len()
            )
        };
        let good = hex(&Sha256::digest(&program));
        let list = [
            asset("good", &good, "me/repo"),
            asset("damaged", &"0".repeat(64), "me/repo"),
            asset("foreign", &good, "other/repo"),
        ];
        let json = format!(r#"{{"tag_name":"v9.0.0","body":"new","assets":[{}]}}"#, list.join(","));
        let (at, t) = serve(json, program.clone());
        assert!(check_at(&at, &at, "me/repo", "9.0.0").unwrap().is_none());
        assert!(check_at(&at, &at, "me/missing", "0.1.0").unwrap_err().contains("private"));
        let r = check_at(&at, &at, "me/repo", "0.1.0").unwrap().unwrap();
        assert_eq!((r.version.as_str(), r.assets.len()), ("9.0.0", 2), "without another repo");

        let (to, other) = (dir.join("p.exe"), dir.join("q.exe"));
        fs::write(&to, "old").unwrap();
        let go = |list: &[(&str, &PathBuf)]| {
            let todo: Vec<_> = list.iter().map(|n| (n.0.to_string(), n.1.clone())).collect();
            install_files(&r, &todo, "--help")
        };
        for (bad, why) in [("damaged", "damaged"), ("foreign", "does not have")] {
            assert!(go(&[(bad, &to)]).unwrap_err().contains(why));
            assert_eq!(fs::read(&to).unwrap(), b"old");
            assert!(!new_of(&to).exists());
        }
        // The second is missing from the disk, so it cannot be replaced: the first goes back too.
        assert!(go(&[("good", &to), ("good", &other)]).is_err());
        assert_eq!(fs::read(&to).unwrap(), b"old");
        go(&[("good", &to)]).unwrap();
        assert_eq!(fs::read(&to).unwrap(), program);
        assert_eq!(fs::read(beside(&to, ".vechi")).unwrap(), b"old");
        let _ = curl(&[&format!("{at}/done")]);
        t.join().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn download_rejects_flags_and_traversal() {
        let to = std::env::temp_dir().join("plainsight-unused.tmp");
        assert!(download("-o/tmp/pwn", &to, 1).is_err());
        assert!(download("https://github.com/a/b/releases/download/../../c", &to, 1).is_err());
    }
}
