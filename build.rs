use std::path::{Path, PathBuf};
use std::process::Command;

const FORMAT_ICON_RESOURCES: &[(u16, &str)] = &[
    (101, "jpg"),
    (102, "png"),
    (103, "gif"),
    (104, "webp"),
    (105, "jxl"),
    (106, "avif"),
    (107, "heic"),
    (108, "bmp"),
    (109, "tif"),
    (110, "svg"),
    (111, "ico"),
    (112, "tga"),
    (113, "pcx"),
    (114, "pnm"),
    (115, "qoi"),
    (116, "exr"),
    (117, "hdr"),
    (118, "dds"),
    (119, "raw"),
    (120, "jxr"),
    (121, "img"),
];

fn main() {
    println!("cargo:rerun-if-env-changed=QUICKLIME_VERSION");
    emit_git_rerun_hints();

    let version = resolve_version();
    println!("cargo:rustc-env=QUICKLIME_VERSION={version}");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_resources(&version);
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            for dll in ["mfplat.dll", "winspool.drv", "mscms.dll"] {
                println!("cargo:rustc-link-arg=/DELAYLOAD:{dll}");
            }
            println!("cargo:rustc-link-lib=delayimp");
        }
    }
}

fn emit_git_rerun_hints() {
    let head = Path::new(".git/HEAD");
    if head.exists() {
        println!("cargo:rerun-if-changed=.git/HEAD");
        if let Ok(contents) = std::fs::read_to_string(head)
            && let Some(ref_rel) = contents.trim().strip_prefix("ref: ")
        {
            let ref_path = Path::new(".git").join(ref_rel);
            if ref_path.exists() {
                println!("cargo:rerun-if-changed={}", ref_path.display());
            }
        }
    }

    for path in [".git/refs/tags", ".git/packed-refs"] {
        if Path::new(path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }
}

fn resolve_version() -> String {
    if let Ok(env_ver) = std::env::var("QUICKLIME_VERSION") {
        let trimmed = env_ver.trim();
        if !trimmed.is_empty() {
            return normalize_release_version(trimmed);
        }
    }

    if let Some(tag_desc) = git_output(&["describe", "--tags"]) {
        return normalize_release_version(&tag_desc);
    }

    if let Some(sha) = git_output(&["rev-parse", "--short", "HEAD"]) {
        return format!("dev-{sha}");
    }

    "dev".to_string()
}

fn normalize_release_version(raw: &str) -> String {
    if raw.starts_with(|ch: char| ch.is_ascii_digit()) {
        format!("v{raw}")
    } else {
        raw.to_string()
    }
}

fn git_output(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(windows)]
fn embed_windows_resources(version: &str) {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());

    let app_ico = manifest_dir.join("assets/icons/quicklime.ico");
    println!("cargo:rerun-if-changed={}", app_ico.display());

    let mut rc = String::new();
    rc.push_str(&format!("1 ICON \"{}\"\n", rc_path_escape(&app_ico)));

    for &(id, key) in FORMAT_ICON_RESOURCES {
        let fmt_ico = manifest_dir.join(format!("assets/icons/formats/{key}.ico"));
        println!("cargo:rerun-if-changed={}", fmt_ico.display());
        rc.push_str(&format!("{id} ICON \"{}\"\n", rc_path_escape(&fmt_ico)));
    }

    let (v1, v2, v3, v4) = parse_win32_version_quad(version);
    let ver_escaped = version.replace('"', "\"\"");
    rc.push_str(&format!(
        r#"
1 VERSIONINFO
FILEVERSION {v1},{v2},{v3},{v4}
PRODUCTVERSION {v1},{v2},{v3},{v4}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "Quicklime Image & Archive Viewer\0"
            VALUE "FileVersion", "{ver_escaped}\0"
            VALUE "InternalName", "quicklime\0"
            VALUE "OriginalFilename", "quicklime.exe\0"
            VALUE "ProductName", "Quicklime\0"
            VALUE "ProductVersion", "{ver_escaped}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    ));

    let rc_path = out_dir.join("quicklime.rc");
    std::fs::write(&rc_path, rc).expect("write quicklime.rc");
    embed_resource::compile(&rc_path, embed_resource::NONE)
        .manifest_required()
        .expect("compile Windows resource file");
}

#[cfg(not(windows))]
fn embed_windows_resources(_version: &str) {}

#[cfg(windows)]
fn rc_path_escape(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(windows)]
fn parse_win32_version_quad(version: &str) -> (u16, u16, u16, u16) {
    let trimmed = version.strip_prefix('v').unwrap_or(version);
    if trimmed.starts_with("dev") {
        return (0, 0, 0, 0);
    }
    let core = trimmed.split('-').next().unwrap_or(trimmed);
    let mut parts = [0u16; 4];
    for (idx, seg) in core.split('.').take(4).enumerate() {
        parts[idx] = seg.parse::<u16>().unwrap_or(0);
    }
    (parts[0], parts[1], parts[2], parts[3])
}
