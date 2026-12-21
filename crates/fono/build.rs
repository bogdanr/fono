// SPDX-License-Identifier: GPL-3.0-only

//! Build script for the `fono` binary.
//!
//! Its sole job today is a Windows-only link fix for the ONNX Runtime
//! (`ort`) static archive pulled in by the `tts-local` / `wakeword-onnx`
//! features.
//!
//! ## Why the second `onnxruntime.lib` reference is needed
//!
//! `ort-sys` links the merged ONNX Runtime archive once
//! (`cargo:rustc-link-lib=static=onnxruntime`). That archive contains
//! circular references *between its own members* — onnxruntime's core
//! objects reference the bundled FetchContent dependencies (onnx,
//! protobuf, abseil, flatbuffers, cpuinfo) and vice-versa.
//!
//! On Linux (`ld`) and macOS (`libtool`) the archive links fine because
//! those linkers resolve archive members iteratively. MSVC's `link.exe`
//! instead pulls archive members on-demand in a **single pass** and never
//! revisits a member it has already scanned, so those intra-archive cycles
//! surface as `LNK1120` "unresolved external symbol" for symbols that are
//! demonstrably present *and* in the archive's linker index.
//!
//! The standard, size-safe MSVC remedy is to place the archive on the link
//! line a **second time**: the extra pass resolves the cycle, and normal
//! dead-strip still runs (unlike `/WHOLEARCHIVE`, which would force every
//! member — including dormant test/interop objects — into the binary and
//! bloat it). Adding the second reference here costs only ~3 MiB in the
//! shipped binary versus the non-TTS build.
//!
//! We emit the bare name `onnxruntime.lib` (not an absolute path) so the
//! fix is independent of how `ort-sys` obtained the library: the linker
//! resolves it against the `/LIBPATH` search directory `ort-sys` already
//! adds via its own `cargo:rustc-link-search`, whether the lib was
//! pre-fetched (`ORT_LIB_LOCATION`) or downloaded by `ort-sys` itself.

fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" && std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc") {
        windows_resources::emit();
    }
    let links_ort = std::env::var_os("CARGO_FEATURE_TTS_LOCAL").is_some()
        || std::env::var_os("CARGO_FEATURE_WAKEWORD_ONNX").is_some();

    if target_os == "windows" && links_ort {
        // Second reference to the ONNX Runtime archive, appended after all
        // rlibs (including `ort-sys`), giving `link.exe` a second
        // resolution pass over the merged archive's intra-archive cycles.
        println!("cargo:rustc-link-arg-bins=onnxruntime.lib");
    }
}

/// The icon and version details Explorer, the Start menu, Settings > Apps
/// and Task Manager show for `fono.exe`.
///
/// Written straight to a compiled resource file (`.res`), which MSVC's
/// `link.exe` takes as an input like an object file. That needs neither
/// `rc.exe` (only on PATH inside a Visual Studio prompt) nor a build
/// crate. The layouts are Win32's own: the `.res` entry header, the
/// `RT_GROUP_ICON` directory, and `VS_VERSIONINFO`.
mod windows_resources {
    use std::path::PathBuf;

    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    const RT_VERSION: u16 = 16;
    const LANG_EN_US: u16 = 0x0409;

    pub fn emit() {
        let manifest =
            PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets it"));
        let ico_path = manifest.join("../../packaging/assets/fono.ico");
        println!("cargo:rerun-if-changed={}", ico_path.display());
        let ico = std::fs::read(&ico_path).expect("packaging/assets/fono.ico");

        let mut res = Vec::new();
        // A .res file opens with an empty entry.
        entry(&mut res, 0, 0, 0, &[]);
        let (images, group) = icon_resources(&ico);
        for (i, image) in images.iter().enumerate() {
            entry(&mut res, RT_ICON, (i + 1) as u16, 0x1010, image);
        }
        entry(&mut res, RT_GROUP_ICON, 1, 0x1030, &group);
        entry(&mut res, RT_VERSION, 1, 0x0030, &version_info());

        let out =
            PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets it")).join("fono.res");
        std::fs::write(&out, res).expect("write fono.res");
        println!("cargo:rustc-link-arg-bins={}", out.display());
    }

    fn pad4(buf: &mut Vec<u8>) {
        while !buf.len().is_multiple_of(4) {
            buf.push(0);
        }
    }

    fn u16le(buf: &mut Vec<u8>, v: u16) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn u32le(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    /// One `.res` entry with a numeric type and name.
    fn entry(res: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
        u32le(res, data.len() as u32);
        u32le(res, 32); // header size
        for id in [kind, name] {
            u16le(res, 0xFFFF);
            u16le(res, id);
        }
        u32le(res, 0); // data version
        u16le(res, flags);
        u16le(res, if kind == 0 { 0 } else { LANG_EN_US });
        u32le(res, 0); // version
        u32le(res, 0); // characteristics
        res.extend_from_slice(data);
        pad4(res);
    }

    /// The images of an `.ico` file and the `RT_GROUP_ICON` directory that
    /// names them by resource id (1, 2, ...) instead of file offset.
    fn icon_resources(ico: &[u8]) -> (Vec<Vec<u8>>, Vec<u8>) {
        let le16 = |at: usize| u16::from_le_bytes([ico[at], ico[at + 1]]);
        let le32 = |at: usize| u32::from_le_bytes(ico[at..at + 4].try_into().expect("4 bytes"));
        let count = le16(4);
        let mut group = Vec::new();
        u16le(&mut group, 0);
        u16le(&mut group, 1);
        u16le(&mut group, count);
        let mut images = Vec::new();
        for i in 0..usize::from(count) {
            let at = 6 + 16 * i;
            let (size, offset) = (le32(at + 8), le32(at + 12) as usize);
            images.push(ico[offset..offset + size as usize].to_vec());
            group.extend_from_slice(&ico[at..at + 12]); // sizes, colours, planes, bits, bytes
            u16le(&mut group, (i + 1) as u16);
        }
        (images, group)
    }

    /// A `VS_VERSIONINFO` node: header, key, value, then children, each
    /// on a 4-byte boundary. `text` marks a string value (its length is
    /// counted in characters, not bytes).
    fn node(key: &str, value: &[u8], text: bool, children: &[Vec<u8>]) -> Vec<u8> {
        let mut buf = vec![0; 6];
        for unit in key.encode_utf16().chain(std::iter::once(0)) {
            u16le(&mut buf, unit);
        }
        pad4(&mut buf);
        buf.extend_from_slice(value);
        for child in children {
            pad4(&mut buf);
            buf.extend_from_slice(child);
        }
        let value_len = if text { value.len() / 2 } else { value.len() };
        let total = buf.len() as u16;
        buf[0..2].copy_from_slice(&total.to_le_bytes());
        buf[2..4].copy_from_slice(&(value_len as u16).to_le_bytes());
        buf[4..6].copy_from_slice(&u16::from(text || value.is_empty()).to_le_bytes());
        buf
    }

    fn wide(s: &str) -> Vec<u8> {
        s.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect()
    }

    fn version_info() -> Vec<u8> {
        let part = |name: &str| -> u32 {
            std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(0)
        };
        let (major, minor, patch) = (
            part("CARGO_PKG_VERSION_MAJOR"),
            part("CARGO_PKG_VERSION_MINOR"),
            part("CARGO_PKG_VERSION_PATCH"),
        );
        let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();

        let mut fixed = Vec::new();
        for v in [
            0xFEEF_04BD,           // signature
            0x0001_0000,           // structure version
            (major << 16) | minor, // file version
            patch << 16,
            (major << 16) | minor, // product version
            patch << 16,
            0x3F,        // flags mask
            0,           // flags
            0x0004_0004, // VOS_NT_WINDOWS32
            1,           // VFT_APP
            0,
            0,
            0,
        ] {
            u32le(&mut fixed, v);
        }

        let strings: Vec<Vec<u8>> = [
            ("CompanyName", "Fono"),
            ("FileDescription", "Fono"),
            ("FileVersion", version.as_str()),
            ("InternalName", "fono"),
            ("LegalCopyright", "GPL-3.0-only"),
            ("OriginalFilename", "fono.exe"),
            ("ProductName", "Fono"),
            ("ProductVersion", version.as_str()),
        ]
        .iter()
        .map(|(k, v)| node(k, &wide(v), true, &[]))
        .collect();
        let table = node("040904b0", &[], true, &strings);
        let string_info = node("StringFileInfo", &[], true, &[table]);
        let mut translation = Vec::new();
        u16le(&mut translation, LANG_EN_US);
        u16le(&mut translation, 1200); // UTF-16
        let var_info =
            node("VarFileInfo", &[], true, &[node("Translation", &translation, false, &[])]);
        node("VS_VERSION_INFO", &fixed, false, &[string_info, var_info])
    }
}
