//! On Windows, puts the icon and the program details (name, author, version) into the `.exe`,
//! so Explorer, Task Manager and the startup list show them. It writes the resource file
//! itself: no resource compiler needed, and nothing changes for Linux builds.
use std::{env, fs, path::PathBuf};

include!("src/logo.rs");

fn main() {
    println!("cargo:rerun-if-changed=src/logo.rs");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PLAINSIGHT_ICON_DIR");
    if let Ok(dir) = env::var("PLAINSIGHT_ICON_DIR")
        && !dir.is_empty()
    {
        let root = PathBuf::from(dir);
        for n in [32, 48, 64, 128, 256] {
            let sub = root.join(format!("hicolor/{n}x{n}/apps"));
            fs::create_dir_all(&sub).unwrap();
            fs::write(sub.join("plainsight.png"), png(n, &logo(n))).unwrap();
        }
    }
    let windows = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    if !windows || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let gui_res = out_dir.join("plainsight.res");
    fs::write(&gui_res, resources("Plainsight", "plainsight")).unwrap();
    let cli_res = out_dir.join("pmon.res");
    fs::write(&cli_res, resources("Plainsight CLI", "pmon")).unwrap();
    // The Microsoft linker takes a .res file as it is; scope each to its own binary.
    println!("cargo:rustc-link-arg-bin=plainsight={}", gui_res.display());
    println!("cargo:rustc-link-arg-bin=pmon={}", cli_res.display());
}

const SIZES: [usize; 6] = [16, 24, 32, 48, 64, 256];

fn resources(desc: &str, internal: &str) -> Vec<u8> {
    let mut res = Vec::new();
    // A .res file starts with an empty entry.
    entry(&mut res, 0, 0, &[]);
    let mut group = Vec::new();
    group.extend(0u16.to_le_bytes());
    group.extend(1u16.to_le_bytes());
    group.extend((SIZES.len() as u16).to_le_bytes());
    for (i, &n) in SIZES.iter().enumerate() {
        let png = png(n, &logo(n));
        let id = i as u16 + 1;
        entry(&mut res, 3, id, &png);
        let side = if n >= 256 { 0 } else { n as u8 };
        group.extend([side, side, 0, 0]);
        group.extend(1u16.to_le_bytes());
        group.extend(32u16.to_le_bytes());
        group.extend((png.len() as u32).to_le_bytes());
        group.extend(id.to_le_bytes());
    }
    entry(&mut res, 14, 1, &group);
    entry(&mut res, 16, 1, &version(desc, internal));
    res
}

/// One resource: its header, then the data, padded to 4 bytes.
fn entry(res: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    res.extend((data.len() as u32).to_le_bytes());
    res.extend(32u32.to_le_bytes());
    res.extend([0xFF, 0xFF]);
    res.extend(kind.to_le_bytes());
    res.extend([0xFF, 0xFF]);
    res.extend(name.to_le_bytes());
    res.extend(0u32.to_le_bytes());
    // Moveable, pure; English (US) for the real entries.
    let (flags, lang) = if kind == 0 { (0u16, 0u16) } else { (0x30, 0x0409) };
    res.extend(flags.to_le_bytes());
    res.extend(lang.to_le_bytes());
    res.extend(0u32.to_le_bytes());
    res.extend(0u32.to_le_bytes());
    res.extend(data);
    pad(res);
}

fn pad(v: &mut Vec<u8>) {
    while !v.len().is_multiple_of(4) {
        v.push(0);
    }
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// A block of the version information: its length, key, value and children.
fn block(key: &str, value: &[u8], value_len: u16, text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0, 0];
    b.extend(value_len.to_le_bytes());
    b.extend(u16::from(text).to_le_bytes());
    b.extend(wide(key));
    pad(&mut b);
    b.extend(value);
    for c in children {
        pad(&mut b);
        b.extend(c);
    }
    let len = b.len() as u16;
    b[..2].copy_from_slice(&len.to_le_bytes());
    b
}

fn version(desc: &str, internal: &str) -> Vec<u8> {
    let v: Vec<u32> =
        env!("CARGO_PKG_VERSION").split('.').map(|p| p.parse().unwrap_or(0)).collect();
    let (ms, ls) = ((v[0] << 16) | v[1], v[2] << 16);
    let mut fixed = Vec::new();
    for n in [0xFEEF04BD, 0x0001_0000, ms, ls, ms, ls, 0x3F, 0, 0x0004_0004, 1, 0, 0, 0] {
        fixed.extend(u32::to_le_bytes(n));
    }
    let text = |k: &str, v: &str| {
        let value = wide(v);
        block(k, &value, (value.len() / 2) as u16, true, &[])
    };
    let release = env!("CARGO_PKG_VERSION");
    let strings = [
        text("CompanyName", "NistorDev"),
        text("FileDescription", desc),
        text("FileVersion", release),
        text("InternalName", internal),
        text("LegalCopyright", "Copyright (C) 2026 NistorDev (GPL-3.0-or-later)"),
        text("ProductName", "Plainsight"),
        text("ProductVersion", release),
    ];
    let table = block("040904b0", &[], 0, true, &strings);
    let info = block("StringFileInfo", &[], 0, true, &[table]);
    let lang: Vec<u8> = [0x0409u16, 0x04b0].iter().flat_map(|n| n.to_le_bytes()).collect();
    let var = block("Translation", &lang, 4, false, &[]);
    let vars = block("VarFileInfo", &[], 0, true, &[var]);
    block("VS_VERSION_INFO", &fixed, fixed.len() as u16, false, &[info, vars])
}

/// A PNG without compression: the icon is small, and no library is needed.
fn png(n: usize, rgba: &[u8]) -> Vec<u8> {
    let mut raw = Vec::new();
    for row in rgba.chunks(n * 4) {
        raw.push(0);
        raw.extend(row);
    }
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push(u8::from(i + 1 == blocks.len()));
        z.extend((b.len() as u16).to_le_bytes());
        z.extend((!(b.len() as u16)).to_le_bytes());
        z.extend(*b);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    z.extend(((b << 16) | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend(data);
        out.extend(&body);
        out.extend(crc(&body).to_be_bytes());
    };
    let mut head = Vec::new();
    head.extend((n as u32).to_be_bytes());
    head.extend((n as u32).to_be_bytes());
    head.extend([8, 6, 0, 0, 0]);
    chunk(b"IHDR", &head);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

fn crc(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &x in data {
        c ^= u32::from(x);
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}
