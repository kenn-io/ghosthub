use std::time::Duration;

use model::DiagnosticKind;

use crate::HostError;
use crate::remote::shell_quoted_argument;

pub const IMAGE_PASTE_RESULT_MARKER: &str = "GHOSTHUB_IMAGE_PASTE";

const BASE_TIMEOUT_MILLIS: u128 = 30_000;
const MAX_TIMEOUT_MILLIS: u128 = 600_000;
const BYTES_PER_SECOND: u128 = 65_536;
const MAX_DIAGNOSTIC_CHARS: usize = 400;

/// Scale the upload timeout with image size (30s base + 1s per 64 KiB, capped at 10 minutes).
#[must_use]
pub fn upload_timeout(byte_count: usize) -> Duration {
    let allowance_millis = (byte_count as u128).saturating_mul(1_000) / BYTES_PER_SECOND;
    let total_millis = BASE_TIMEOUT_MILLIS
        .saturating_add(allowance_millis)
        .min(MAX_TIMEOUT_MILLIS);
    let millis = u64::try_from(total_millis).unwrap_or(600_000);
    Duration::from_millis(millis)
}

/// Generate a fresh random PNG filename matching `paste-*.png`.
///
/// # Errors
/// Returns a transport error if the OS random generator fails.
pub fn generate_file_name() -> Result<String, HostError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| {
        HostError::new(
            DiagnosticKind::Transport,
            format!("generate image paste filename: {error}"),
        )
    })?;
    // Format as RFC 4122 UUID v4 so staged filenames match macOS Ghosthub.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let encoded = hex::encode(bytes);
    Ok(format!(
        "paste-{}-{}-{}-{}-{}.png",
        &encoded[0..8],
        &encoded[8..12],
        &encoded[12..16],
        &encoded[16..20],
        &encoded[20..32]
    ))
}

/// Build the POSIX shell script that stages PNG bytes from stdin into
/// `~/.ghosthub/paste-images/` (or an explicit directory), pruning staged PNGs
/// older than 7 days and emitting `GHOSTHUB_IMAGE_PASTE\t<path>`.
///
/// # Errors
/// Returns an error if `file_name` is not a safe `paste-*.png` basename.
pub fn stage_command(file_name: &str, image_directory: Option<&str>) -> Result<String, HostError> {
    validate_file_name(file_name)?;
    let quoted_name = shell_quoted_argument(file_name);
    let quoted_marker = shell_quoted_argument(IMAGE_PASTE_RESULT_MARKER);
    let (home_guard, directory_assignment) = match image_directory {
        Some(directory) => (String::new(), shell_quoted_argument(directory)),
        None => (
            "case \"${HOME:-}\" in\n  /*) ;;\n  *) printf '%s\\n' 'HOME is unset or not an absolute path' >&2; exit 78 ;;\nesac\n".to_owned(),
            "\"$HOME/.ghosthub/paste-images\"".to_owned(),
        ),
    };
    Ok(format!(
        "umask 077\n\
         {home_guard}\
         ghosthub_image_dir={directory_assignment}\n\
         mkdir -p -- \"$ghosthub_image_dir\" || exit $?\n\
         chmod 700 \"$ghosthub_image_dir\" || exit $?\n\
         find \"$ghosthub_image_dir\" -type f -name 'paste-*.png' -mtime +7 -delete >/dev/null 2>&1 || :\n\
         ghosthub_image_path=\"$ghosthub_image_dir\"/{quoted_name}\n\
         if cat > \"$ghosthub_image_path\"; then\n\
           chmod 600 \"$ghosthub_image_path\" || exit $?\n\
           printf '\\n%s\\t%s\\n' {quoted_marker} \"$ghosthub_image_path\"\n\
         else\n\
           ghosthub_status=$?\n\
           rm -f -- \"$ghosthub_image_path\"\n\
           exit \"$ghosthub_status\"\n\
         fi"
    ))
}

/// Extract and validate the staged image path emitted by `stage_command`.
#[must_use]
pub fn staged_path(output: &str, file_name: &str) -> Option<String> {
    if validate_file_name(file_name).is_err() {
        return None;
    }
    let prefix = format!("{IMAGE_PASTE_RESULT_MARKER}\t");
    let suffix = format!("/{file_name}");
    let line = output.lines().rfind(|line| line.starts_with(&prefix))?;
    let path = &line[prefix.len()..];
    if !path.starts_with('/') || !path.ends_with(&suffix) || path.chars().any(char::is_control) {
        return None;
    }
    Some(path.to_owned())
}

#[must_use]
pub(crate) fn normalized_diagnostic(raw: &str) -> String {
    let mut result = String::new();
    let mut count = 0_usize;
    for word in raw.split_whitespace() {
        if count > 0 {
            if count >= MAX_DIAGNOSTIC_CHARS {
                break;
            }
            result.push(' ');
            count += 1;
        }
        for ch in word.chars() {
            if count >= MAX_DIAGNOSTIC_CHARS {
                break;
            }
            result.push(ch);
            count += 1;
        }
        if count >= MAX_DIAGNOSTIC_CHARS {
            break;
        }
    }
    result
}

#[must_use]
pub(crate) fn format_paste_failure(diagnostic: &str) -> String {
    let mut message = "Ghosthub could not paste the clipboard image into the session.".to_owned();
    let detail = normalized_diagnostic(diagnostic);
    if !detail.is_empty() {
        message.push(' ');
        message.push_str(&detail);
    }
    message
}

fn validate_file_name(file_name: &str) -> Result<(), HostError> {
    let valid_stem = file_name
        .strip_prefix("paste-")
        .and_then(|rest| rest.strip_suffix(".png"))
        .is_some_and(|stem| {
            !stem.is_empty()
                && stem
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        });
    if !valid_stem {
        return Err(HostError::new(
            DiagnosticKind::MalformedOutput,
            "image paste filename is invalid",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_timeout_scales_with_size_and_caps_at_ten_minutes() {
        assert_eq!(upload_timeout(0), Duration::from_secs(30));
        assert_eq!(upload_timeout(10 * 1_024 * 1_024), Duration::from_secs(190));
        assert_eq!(upload_timeout(usize::MAX), Duration::from_mins(10));
    }

    #[test]
    fn generate_file_name_produces_distinct_valid_paste_png_names() {
        let first = generate_file_name().expect("first name");
        let second = generate_file_name().expect("second name");
        assert_ne!(first, second);
        assert!(first.starts_with("paste-"));
        assert!(first.strip_suffix(".png").is_some());
        assert_eq!(
            first.len(),
            "paste-xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx.png".len()
        );
        assert!(validate_file_name(&first).is_ok());
    }

    #[test]
    fn staged_path_accepts_last_marker_line_and_rejects_mismatched_or_unsafe_paths() {
        let output = "shell banner\nGHOSTHUB_IMAGE_PASTE\t/tmp/old.png\nGHOSTHUB_IMAGE_PASTE\t/home/dev/my dir/.ghosthub/paste-images/paste-test.png\n";
        assert_eq!(
            staged_path(output, "paste-test.png").as_deref(),
            Some("/home/dev/my dir/.ghosthub/paste-images/paste-test.png")
        );
        assert_eq!(
            staged_path("GHOSTHUB_IMAGE_PASTE\t/tmp/other.png\n", "paste-test.png"),
            None
        );
        assert_eq!(
            staged_path(
                "GHOSTHUB_IMAGE_PASTE\trelative/paste-test.png\n",
                "paste-test.png"
            ),
            None
        );
        assert_eq!(
            staged_path(
                "GHOSTHUB_IMAGE_PASTE\t/tmp/\x1b[31m/paste-test.png\n",
                "paste-test.png"
            ),
            None
        );
        assert_eq!(
            staged_path(
                "GHOSTHUB_IMAGE_PASTE\t/tmp/a\t/paste-test.png\n",
                "paste-test.png"
            ),
            None
        );
    }

    #[test]
    fn stage_command_rejects_unsafe_file_names() {
        assert!(stage_command("../escape.png", None).is_err());
        assert!(stage_command("paste-foo/bar.png", None).is_err());
        assert!(stage_command("other.png", None).is_err());
        assert!(stage_command("paste-.png", None).is_err());
    }

    #[test]
    fn format_paste_failure_normalizes_and_bounds_diagnostic() {
        let long = "x".repeat(500);
        let formatted = format_paste_failure(&format!("  line1\n\t{long}  "));
        assert!(
            formatted.starts_with(
                "Ghosthub could not paste the clipboard image into the session. line1 "
            )
        );
        let detail = formatted
            .strip_prefix("Ghosthub could not paste the clipboard image into the session. ")
            .expect("detail suffix");
        assert_eq!(detail.chars().count(), MAX_DIAGNOSTIC_CHARS);
        assert_eq!(
            format_paste_failure("   \n\t "),
            "Ghosthub could not paste the clipboard image into the session."
        );
    }

    #[cfg(unix)]
    #[test]
    fn stage_command_writes_private_file_preserves_spaces_and_prunes_stale_images() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::{Command, Stdio};

        let temp = tempfile::tempdir().expect("tempdir");
        let image_dir = temp.path().join("paste images");
        std::fs::create_dir_all(&image_dir).expect("create image dir");

        let stale = image_dir.join("paste-stale.png");
        let fresh = image_dir.join("paste-fresh.png");
        let unrelated = image_dir.join("notes.txt");
        std::fs::write(&stale, b"stale").expect("write stale");
        std::fs::write(&fresh, b"fresh").expect("write fresh");
        std::fs::write(&unrelated, b"keep").expect("write unrelated");

        // Mark `stale` older than 8 days using touch -t (POSIX).
        let touch_status = Command::new("touch")
            .args(["-t", "202001010000", stale.to_str().expect("utf8 path")])
            .status()
            .expect("touch stale");
        assert!(touch_status.success());

        let payload = b"\x89PNG\r\n\x1a\nfake-image-bytes";
        let file_name = "paste-unit-test.png";
        let script = stage_command(file_name, Some(image_dir.to_str().expect("utf8 dir")))
            .expect("stage command");

        let mut child = Command::new("/bin/sh")
            .args(["-c", &script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn sh");
        std::io::Write::write_all(child.stdin.as_mut().expect("stdin"), payload)
            .expect("write payload");
        drop(child.stdin.take());
        let output = child.wait_with_output().expect("wait sh");
        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
        let target = image_dir.join(file_name);
        assert_eq!(
            staged_path(&stdout, file_name).as_deref(),
            Some(target.to_str().expect("utf8 target"))
        );
        assert_eq!(std::fs::read(&target).expect("read target"), payload);

        let dir_mode = std::fs::metadata(&image_dir)
            .expect("dir metadata")
            .permissions()
            .mode()
            & 0o777;
        let file_mode = std::fs::metadata(&target)
            .expect("file metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);

        assert!(!stale.exists(), "stale paste-*.png must be pruned");
        assert!(fresh.exists(), "recent paste-*.png must be kept");
        assert!(unrelated.exists(), "non-paste files must be kept");
    }
}
