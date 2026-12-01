//! Exposes the git commit as `MOE_GIT` ("unknown" outside a checkout), for --version and Settings,
//! and embeds the Windows application icon resource into `moe.exe`.
use std::path::PathBuf;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn write_res_entry(buf: &mut Vec<u8>, res_type: u16, res_id: u16, mem_flags: u16, data: &[u8]) {
    let data_size = u32::try_from(data.len()).expect("resource fits in u32");
    buf.extend_from_slice(&data_size.to_le_bytes());
    buf.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    buf.extend_from_slice(&0xFFFFu16.to_le_bytes());
    buf.extend_from_slice(&res_type.to_le_bytes());
    buf.extend_from_slice(&0xFFFFu16.to_le_bytes());
    buf.extend_from_slice(&res_id.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    buf.extend_from_slice(&mem_flags.to_le_bytes());
    buf.extend_from_slice(&0x0409u16.to_le_bytes()); // LanguageId (en-US)
    buf.extend_from_slice(&0u32.to_le_bytes()); // Version
    buf.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    buf.extend_from_slice(data);
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

fn embed_windows_icon() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let png_path = manifest_dir.join("../../assets/moe-mark.png");
    println!("cargo:rerun-if-changed={}", png_path.display());

    let png = std::fs::read(&png_path).expect("read assets/moe-mark.png");
    assert!(png.len() >= 24 && &png[..8] == b"\x89PNG\r\n\x1a\n", "invalid PNG header in moe-mark.png");
    let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    let dim_byte = |n: u32| -> u8 { if n >= 256 { 0 } else { u8::try_from(n).unwrap_or(0) } };

    let mut res = Vec::with_capacity(64 + png.len() + 64);
    // Standard 32-bit .res empty resource header (DWORD DataSize=0, DWORD HeaderSize=32, etc.).
    res.extend_from_slice(&0u32.to_le_bytes());
    res.extend_from_slice(&32u32.to_le_bytes());
    res.extend_from_slice(&0xFFFFu16.to_le_bytes());
    res.extend_from_slice(&0u16.to_le_bytes());
    res.extend_from_slice(&0xFFFFu16.to_le_bytes());
    res.extend_from_slice(&0u16.to_le_bytes());
    res.extend_from_slice(&0u32.to_le_bytes());
    res.extend_from_slice(&0u16.to_le_bytes());
    res.extend_from_slice(&0u16.to_le_bytes());
    res.extend_from_slice(&0u32.to_le_bytes());
    res.extend_from_slice(&0u32.to_le_bytes());

    // RT_ICON = 3, resource ID = 1 (PNG-compressed Vista+ icon entry).
    write_res_entry(&mut res, 3, 1, 0x1010, &png);

    // GRPICONDIR (6 bytes) + 1x GRPICONDIRENTRY (14 bytes) pointing to icon ID 1.
    let mut group_dir = Vec::with_capacity(20);
    group_dir.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    group_dir.extend_from_slice(&1u16.to_le_bytes()); // idType (1 = icon)
    group_dir.extend_from_slice(&1u16.to_le_bytes()); // idCount
    group_dir.push(dim_byte(width));
    group_dir.push(dim_byte(height));
    group_dir.push(0); // bColorCount
    group_dir.push(0); // bReserved
    group_dir.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
    group_dir.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
    group_dir.extend_from_slice(&u32::try_from(png.len()).expect("png fits in u32").to_le_bytes());
    group_dir.extend_from_slice(&1u16.to_le_bytes()); // nID

    // RT_GROUP_ICON = 14, resource ID = 1 (matched by Explorer & gpui-pre-windows `load_icon()`).
    write_res_entry(&mut res, 14, 1, 0x1030, &group_dir);

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let res_path = out_dir.join("moe.res");
    std::fs::write(&res_path, &res).expect("write moe.res");
    println!("cargo:rustc-link-arg-bin=moe={}", res_path.display());
}

fn main() {
    let commit = git(&["rev-parse", "--short=9", "HEAD"]).unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=MOE_GIT={commit}");
    // HEAD is a symbolic ref and does not change on commit; logs/HEAD is appended by every commit, checkout and reset.
    for path in ["HEAD", "logs/HEAD"] {
        if let Some(p) = git(&["rev-parse", "--git-path", path]) {
            println!("cargo:rerun-if-changed={p}");
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
    embed_windows_icon();
}
