//! What is in the recycle bin: where it left from, when, and how it comes back.
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

/// Something deleted but still on the disk.
#[derive(Clone, Debug, PartialEq)]
pub struct Gone {
    /// Where it was.
    pub from: PathBuf,
    /// Where the content is now.
    pub data: PathBuf,
    /// The file in which the system remembers `from`.
    pub info: PathBuf,
    pub size: u64,
    /// When it was deleted, in Unix seconds.
    pub t: i64,
    pub dir: bool,
}

/// The first free name: a file that appeared meanwhile is never overwritten.
fn vacant(want: &Path) -> PathBuf {
    let stem = want.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ext = want.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let more = (1..).map(|i| match i {
        1 => want.with_file_name(format!("{stem} (recovered){ext}")),
        i => want.with_file_name(format!("{stem} (recovered {i}){ext}")),
    });
    let free = |p: &PathBuf| matches!(fs::symlink_metadata(p), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
    std::iter::once(want.to_owned()).chain(more).find(free).unwrap()
}

fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Puts the item back; returns the place where it ended up.
pub fn restore(g: &Gone) -> Result<PathBuf, String> {
    let name = g.from.file_name().unwrap_or_default().to_string_lossy();
    let fail = |e: std::io::Error| format!("{name}: {e}");
    let safe =
        g.from.is_absolute() && !g.from.components().any(|c| matches!(c, Component::ParentDir));
    let up = g.from.parent().filter(|_| safe);
    let up = up.ok_or_else(|| format!("{name}: I do not know where it was"))?;
    fs::create_dir_all(up).map_err(fail)?;
    let to = vacant(&g.from);
    if let Err(e) = fs::rename(&g.data, &to) {
        // On Linux the bin in /home also holds files that came from other disks.
        if e.kind() != std::io::ErrorKind::CrossesDevices {
            return Err(fail(e));
        }
        if g.dir {
            if let Err(e) = copy_dir_all(&g.data, &to) {
                let _ = fs::remove_dir_all(&to);
                return Err(fail(e));
            }
            fs::remove_dir_all(&g.data).map_err(fail)?;
        } else {
            if let Err(e) = fs::copy(&g.data, &to) {
                let _ = fs::remove_file(&to);
                return Err(fail(e));
            }
            fs::remove_file(&g.data).map_err(fail)?;
        }
    }
    let _ = fs::remove_file(&g.info);
    Ok(to)
}

/// Permanently deletes an item from the bin.
pub fn purge(g: &Gone) -> Result<(), String> {
    let name = g.from.file_name().unwrap_or_default().to_string_lossy();
    let dir = fs::symlink_metadata(&g.data).is_ok_and(|m| m.is_dir());
    let r = if dir { fs::remove_dir_all(&g.data) } else { fs::remove_file(&g.data) };
    r.map_err(|e| format!("{name}: {e}"))?;
    let _ = fs::remove_file(&g.info);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restoring_overwrites_nothing() {
        let d = std::env::temp_dir().join(format!("pmon-bin-{}", std::process::id()));
        fs::create_dir_all(d.join("bin")).unwrap();
        let put = |n: &str, text: &str| {
            let (data, info) = (d.join("bin").join(n), d.join("bin").join(format!("{n}.info")));
            fs::write(&data, text).unwrap();
            fs::write(&info, "x").unwrap();
            let from = d.join("papers").join("old").join("sheet.txt");
            Gone { from, data, info, size: 1, t: 0, dir: false }
        };
        // The folder it left from no longer exists: it is created again.
        let a = put("a", "the first");
        assert_eq!(restore(&a).unwrap(), a.from);
        assert!(!a.data.exists() && !a.info.exists());
        let b = put("b", "the second");
        let to = restore(&b).unwrap();
        assert_eq!(to.file_name().unwrap(), "sheet (recovered).txt");
        assert_eq!(fs::read_to_string(&a.from).unwrap(), "the first");
        assert_eq!(fs::read_to_string(to).unwrap(), "the second");
        let c = put("c", "the third");
        assert_eq!(restore(&c).unwrap().file_name().unwrap(), "sheet (recovered 2).txt");
        assert!(restore(&c).is_err(), "no longer in the bin");
        let e = put("e", "gone");
        purge(&e).unwrap();
        assert!(!e.data.exists() && !e.info.exists() && a.from.exists());
        let lost = Gone { from: "relative.txt".into(), ..put("f", "x") };
        assert!(restore(&lost).is_err() && lost.data.exists());
        let escaped =
            Gone { from: d.join("papers").join("..").join("escape.txt"), ..put("g", "x") };
        assert!(restore(&escaped).is_err() && escaped.data.exists());
        fs::remove_dir_all(d).unwrap();
    }
}
