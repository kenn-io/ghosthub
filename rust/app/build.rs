use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

fn validate_linux_helper(bytes: &[u8], architecture: &str, revision: &str) -> Result<(), String> {
    if bytes.len() < 20 || bytes[..4] != *b"\x7fELF" || bytes[4] != 2 || bytes[5] != 1 {
        return Err("staged KWT helper is not a 64-bit little-endian ELF".to_owned());
    }
    let expected_machine = match architecture {
        "amd64" => 62_u16,
        "arm64" => 183_u16,
        _ => {
            return Err(format!(
                "unsupported KWT helper architecture: {architecture}"
            ));
        }
    };
    let actual_machine = u16::from_le_bytes([bytes[18], bytes[19]]);
    if actual_machine != expected_machine {
        return Err(format!(
            "staged KWT helper does not match linux-{architecture}"
        ));
    }
    if !bytes
        .windows(revision.len())
        .any(|window| window == revision.as_bytes())
    {
        return Err(format!(
            "staged KWT helper does not contain pinned revision {revision}"
        ));
    }
    Ok(())
}

fn validate_windows_controller(
    bytes: &[u8],
    architecture: &str,
    revision: &str,
) -> Result<(), String> {
    if bytes.len() < 64 || bytes[..2] != *b"MZ" {
        return Err("staged KWT controller is not a PE executable".to_owned());
    }
    let pe_offset = u32::from_le_bytes(
        bytes[0x3c..0x40]
            .try_into()
            .expect("PE offset has a fixed width"),
    ) as usize;
    if pe_offset
        .checked_add(6)
        .is_none_or(|minimum| minimum > bytes.len())
        || bytes[pe_offset..pe_offset + 4] != *b"PE\0\0"
    {
        return Err("staged KWT controller is not a PE executable".to_owned());
    }
    let expected_machine = match architecture {
        "amd64" => 0x8664_u16,
        "arm64" => 0xaa64_u16,
        _ => {
            return Err(format!(
                "unsupported KWT controller architecture: {architecture}"
            ));
        }
    };
    let actual_machine = u16::from_le_bytes([bytes[pe_offset + 4], bytes[pe_offset + 5]]);
    if actual_machine != expected_machine {
        return Err(format!(
            "staged KWT controller does not match windows-{architecture}"
        ));
    }
    validate_revision(bytes, revision, "controller")
}

fn validate_remote_helper(
    bytes: &[u8],
    os: &str,
    architecture: &str,
    revision: &str,
) -> Result<(), String> {
    if os == "linux" {
        return validate_linux_helper(bytes, architecture, revision);
    }
    let cpu = match architecture {
        "amd64" => 0x0100_0007_u32,
        "arm64" => 0x0100_000c_u32,
        _ => return Err("unsupported remote KWT architecture".to_owned()),
    };
    if bytes.len() < 32
        || bytes[..4] != [0xcf, 0xfa, 0xed, 0xfe]
        || u32::from_le_bytes(bytes[4..8].try_into().expect("Mach-O CPU field")) != cpu
    {
        return Err(format!(
            "staged KWT helper does not match darwin-{architecture}"
        ));
    }
    validate_revision(bytes, revision, "remote helper")
}

fn validate_revision(bytes: &[u8], revision: &str, kind: &str) -> Result<(), String> {
    if !bytes
        .windows(revision.len())
        .any(|window| window == revision.as_bytes())
    {
        return Err(format!(
            "staged KWT {kind} does not contain pinned revision {revision}"
        ));
    }
    Ok(())
}

fn stage_bundle(
    candidate: Option<&Path>,
    bundled: &Path,
    validate: impl FnOnce(&[u8]) -> Result<(), String>,
) -> (bool, String) {
    let Some(path) = candidate.filter(|path| path.is_file()) else {
        fs::write(bundled, []).expect("write empty KWT bundle marker");
        return (false, String::new());
    };
    let bytes = fs::read(path).expect("read staged KWT helper");
    validate(&bytes).unwrap_or_else(|error| panic!("reject staged KWT helper: {error}"));
    fs::write(bundled, &bytes).expect("stage KWT helper in Cargo output");
    (true, hex::encode(Sha256::digest(&bytes)))
}

#[allow(clippy::too_many_lines)] // Stage the native controller and complete remote helper matrix together.
fn main() {
    for variable in [
        "GHOSTHUB_KWT_BUNDLE",
        "GHOSTHUB_KWT_CONTROLLER_BUNDLE",
        "GHOSTHUB_REQUIRE_KWT_BUNDLE",
        "GHOSTHUB_KWT_VARIANTS_DIR",
        "GHOSTHUB_BUILD_VERSION",
        "GHOSTHUB_BUILD_COMMIT",
        "GHOSTHUB_BUILD_CHANNEL",
        "GHOSTHUB_UPDATE_INDEX_URL",
    ] {
        println!("cargo:rerun-if-env-changed={variable}");
    }

    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("manifest directory"));
    let repo = manifest
        .parent()
        .and_then(Path::parent)
        .expect("app crate is nested under rust/");
    let target_os = env::var("CARGO_CFG_TARGET_OS").expect("target OS");
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").expect("target architecture");
    let architecture = match target_arch.as_str() {
        "aarch64" => Some("arm64"),
        "x86_64" => Some("amd64"),
        _ => None,
    };
    emit_build_identity(repo, &target_os, architecture.unwrap_or(&target_arch));

    let revision_path = repo.join("KWT_REVISION");
    println!("cargo:rerun-if-changed={}", revision_path.display());
    let revision = fs::read_to_string(&revision_path)
        .expect("read KWT_REVISION")
        .trim()
        .to_owned();
    assert!(
        revision.len() == 40
            && revision
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
        "KWT_REVISION must contain one 40-character Git revision"
    );
    let linux_configured = env::var_os("GHOSTHUB_KWT_BUNDLE").map(PathBuf::from);
    let variants = env::var_os("GHOSTHUB_KWT_VARIANTS_DIR")
        .map_or_else(|| repo.join(".build/kwt/variants"), PathBuf::from);
    let linux_candidate = linux_configured.or_else(|| {
        if target_os == "linux" {
            return Some(repo.join(".build/kwt/kwt"));
        }
        (target_os == "windows").then(|| {
            variants
                .join(format!("linux-{}", architecture.unwrap_or("unsupported")))
                .join("kwt")
        })
    });
    let controller_configured = env::var_os("GHOSTHUB_KWT_CONTROLLER_BUNDLE").map(PathBuf::from);
    let controller_candidate = controller_configured.or_else(|| {
        (target_os == "windows").then(|| {
            variants
                .join(format!("windows-{}", architecture.unwrap_or("unsupported")))
                .join("kwt")
        })
    });
    if let Some(path) = &linux_candidate {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    if let Some(path) = &controller_candidate {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("build output directory"));
    let (available, digest) = stage_bundle(
        linux_candidate
            .as_deref()
            .filter(|_| architecture.is_some()),
        &out.join("kwt"),
        |bytes| {
            validate_linux_helper(
                bytes,
                architecture.expect("candidate architecture was filtered"),
                &revision,
            )
        },
    );
    let (controller_available, controller_digest) = stage_bundle(
        controller_candidate
            .as_deref()
            .filter(|_| architecture.is_some()),
        &out.join("kwt-controller.exe"),
        |bytes| {
            validate_windows_controller(
                bytes,
                architecture.expect("candidate architecture was filtered"),
                &revision,
            )
        },
    );

    let release = matches!(target_os.as_str(), "linux" | "windows")
        && env::var("PROFILE").is_ok_and(|profile| profile == "release");
    stage_remote_bundles(&variants, &out, &revision, release);
    assert!(
        (available && (target_os != "windows" || controller_available))
            || !(release || env::var_os("GHOSTHUB_REQUIRE_KWT_BUNDLE").is_some()),
        "pinned KWT helpers are required; run make bootstrap-kwt on Linux or tools/build_rust_kwt.ps1 on Windows"
    );
    if (!available || !controller_available) && target_os == "windows" {
        println!(
            "cargo:warning=pinned KWT Linux and Windows helpers are not both staged; run tools/build_rust_kwt.ps1"
        );
    }
    println!("cargo:rustc-env=GHOSTHUB_KWT_AVAILABLE={available}");
    println!("cargo:rustc-env=GHOSTHUB_KWT_REVISION={revision}");
    println!("cargo:rustc-env=GHOSTHUB_KWT_SHA256={digest}");
    println!("cargo:rustc-env=GHOSTHUB_KWT_CONTROLLER_AVAILABLE={controller_available}");
    println!("cargo:rustc-env=GHOSTHUB_KWT_CONTROLLER_SHA256={controller_digest}");
}

fn stage_remote_bundles(variants: &Path, out: &Path, revision: &str, release: bool) {
    let mut remote_available = true;
    let mut remote_source = String::from(
        "fn bundled_remote_kwt() -> Vec<(host::RemoteKwtTarget, host::KwtBundle)> { vec![\n",
    );
    for (os, arch, variant) in [
        ("darwin", "amd64", "DarwinAmd64"),
        ("darwin", "arm64", "DarwinArm64"),
        ("linux", "amd64", "LinuxAmd64"),
        ("linux", "arm64", "LinuxArm64"),
    ] {
        let candidate = variants.join(format!("{os}-{arch}/kwt"));
        println!("cargo:rerun-if-changed={}", candidate.display());
        let bundled = out.join(format!("kwt-{os}-{arch}"));
        let (present, digest) = stage_bundle(Some(&candidate), &bundled, |bytes| {
            validate_remote_helper(bytes, os, arch, revision)
        });
        remote_available &= present;
        if present {
            let bundle_literal = format!("{:?}", bundled.to_str().expect("UTF-8 bundle path"));
            writeln!(remote_source, "(host::RemoteKwtTarget::{variant}, host::KwtBundle::new({revision:?}, {digest:?}, include_bytes!({bundle_literal}).as_slice()).expect(\"validated remote KWT bundle\")),").expect("write remote bundle source");
        }
    }
    remote_source.push_str("] }\n");
    fs::write(out.join("remote_kwt.rs"), remote_source).expect("write remote KWT bundle metadata");
    assert!(
        remote_available || !(release || env::var_os("GHOSTHUB_REQUIRE_KWT_BUNDLE").is_some()),
        "pinned remote KWT helpers are required; run make bootstrap-kwt-variants or tools/build_rust_kwt.ps1"
    );
}

fn read_git_head_commit(repo: &Path) -> Option<String> {
    let git_entry = repo.join(".git");
    let git_dir = if git_entry.is_dir() {
        git_entry
    } else if git_entry.is_file() {
        let pointer = fs::read_to_string(&git_entry).ok()?;
        let rel = pointer.trim().strip_prefix("gitdir:")?.trim();
        let path = PathBuf::from(rel);
        if path.is_absolute() {
            path
        } else {
            repo.join(path)
        }
    } else {
        return None;
    };
    let head_file = git_dir.join("HEAD");
    println!("cargo:rerun-if-changed={}", head_file.display());
    let head = fs::read_to_string(&head_file).ok()?;
    let head = head.trim();
    if let Some(reference) = head.strip_prefix("ref:") {
        let reference = reference.trim();
        let ref_path = git_dir.join(reference);
        if ref_path.is_file() {
            println!("cargo:rerun-if-changed={}", ref_path.display());
            if let Ok(commit) = fs::read_to_string(&ref_path) {
                let commit = commit.trim();
                if commit.len() >= 7 && commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return Some(commit.to_owned());
                }
            }
        }
        let packed_refs = git_dir.join("packed-refs");
        if let Ok(contents) = fs::read_to_string(&packed_refs) {
            for line in contents.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
                    continue;
                }
                if let Some((sha, name)) = line.split_once(' ')
                    && name.trim() == reference
                    && sha.len() >= 7
                    && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    return Some(sha.to_owned());
                }
            }
        }
        return None;
    }
    if head.len() >= 7 && head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Some(head.to_owned());
    }
    None
}

fn non_empty_env(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn emit_build_identity(repo: &Path, target_os: &str, target_arch: &str) {
    let release_version_path = repo.join("RELEASE_VERSION");
    println!("cargo:rerun-if-changed={}", release_version_path.display());
    let release_version = fs::read_to_string(&release_version_path)
        .expect("read RELEASE_VERSION")
        .trim()
        .to_owned();
    assert!(
        !release_version.is_empty(),
        "RELEASE_VERSION must not be empty"
    );

    let explicit_version = non_empty_env("GHOSTHUB_BUILD_VERSION");
    let version = explicit_version
        .clone()
        .unwrap_or_else(|| format!("{release_version}-dev"));
    let commit = non_empty_env("GHOSTHUB_BUILD_COMMIT")
        .or_else(|| read_git_head_commit(repo))
        .unwrap_or_default();
    let channel = non_empty_env("GHOSTHUB_BUILD_CHANNEL").unwrap_or_else(|| {
        if let Some(explicit) = explicit_version.as_deref() {
            if explicit.contains('-') {
                "unstable".to_owned()
            } else {
                "stable".to_owned()
            }
        } else {
            "dev".to_owned()
        }
    });
    let update_index_url = non_empty_env("GHOSTHUB_UPDATE_INDEX_URL").unwrap_or_default();

    println!("cargo:rustc-env=GHOSTHUB_BUILD_VERSION={version}");
    println!("cargo:rustc-env=GHOSTHUB_BUILD_COMMIT={commit}");
    println!("cargo:rustc-env=GHOSTHUB_BUILD_CHANNEL={channel}");
    println!("cargo:rustc-env=GHOSTHUB_BUILD_OS={target_os}");
    println!("cargo:rustc-env=GHOSTHUB_BUILD_ARCH={target_arch}");
    println!("cargo:rustc-env=GHOSTHUB_UPDATE_INDEX_URL={update_index_url}");
}
