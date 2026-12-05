use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=QUICKLIME_VERSION");
    emit_git_rerun_hints();

    let version = resolve_version();
    println!("cargo:rustc-env=QUICKLIME_VERSION={version}");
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
