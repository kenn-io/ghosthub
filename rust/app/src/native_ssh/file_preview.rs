use std::os::unix::fs::PermissionsExt;

use workspace::{LinkKind, Refusal, TerminalFilePreviewState, TerminalLinkAction};

use super::*;

fn synthetic_png_bytes() -> Vec<u8> {
    // Valid 1x1 blue PNG with exact CRC checksums.
    vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, // signature
        0x00, 0x00, 0x00, 0x0D, // IHDR length
        0x49, 0x48, 0x44, 0x52, // IHDR
        0x00, 0x00, 0x00, 0x01, // width 1
        0x00, 0x00, 0x00, 0x01, // height 1
        0x08, 0x02, 0x00, 0x00, 0x00, // 8-bit RGB
        0x90, 0x77, 0x53, 0xDE, // IHDR CRC
        0x00, 0x00, 0x00, 0x0C, // IDAT length
        0x49, 0x44, 0x41, 0x54, // IDAT
        0x08, 0xD7, 0x63, 0x60, 0x60, 0xF8, 0x0F, 0x00, 0x01, 0x04, 0x01, 0x00, // zlib
        0x5D, 0x69, 0x9C, 0x3D, // IDAT CRC
        0x00, 0x00, 0x00, 0x00, // IEND length
        0x49, 0x45, 0x4E, 0x44, // IEND
        0xAE, 0x42, 0x60, 0x82, // IEND CRC
    ]
}

fn synthetic_pdf_bytes() -> Vec<u8> {
    use std::fmt::Write as _;

    let objects: [&str; 4] = [
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Contents 4 0 R >>\nendobj\n",
        "4 0 obj\n<< /Length 39 >>\nstream\n0.15 0.45 0.85 rg 20 20 160 80 re f\nendstream\nendobj\n",
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for obj in objects {
        offsets.push(pdf.len());
        pdf.push_str(obj);
    }
    let xref_offset = pdf.len();
    pdf.push_str("xref\n0 5\n0000000000 65535 f \n");
    for offset in offsets {
        let _ = writeln!(pdf, "{offset:010} 00000 n ");
    }
    let _ = write!(
        pdf,
        "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"
    );
    pdf.into_bytes()
}

fn assert_private_preview_fetch(
    workspace: &Workspace,
    presentation_id: u64,
    input: &str,
    kind: LinkKind,
    expected_bytes: &[u8],
) {
    let TerminalLinkAction::Preview(preview) =
        workspace.route_terminal_link(presentation_id, input, kind, None)
    else {
        panic!("expected preview action for {input}");
    };
    let settled = preview
        .wait_until_settled(Duration::from_secs(15))
        .expect("preview settled");
    let TerminalFilePreviewState::Ready {
        path: copy_path,
        byte_count,
        ..
    } = settled
    else {
        panic!("expected ready preview for {input}, got {settled:?}");
    };
    assert_eq!(byte_count, expected_bytes.len() as u64);
    assert_eq!(
        std::fs::read(&copy_path).expect("read preview copy"),
        expected_bytes
    );
    let folder = copy_path.parent().expect("preview folder").to_path_buf();
    assert_eq!(
        std::fs::metadata(&folder)
            .expect("folder meta")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(&copy_path)
            .expect("file meta")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    drop(preview);
    assert!(!folder.exists(), "preview folder must be removed on close");
}

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
fn remote_file_links_fetch_png_and_pdf_over_ssh_into_private_folders_and_enforce_link_policy() {
    let Some(fixture) = Fixture::isolated(
        "native_ssh::file_preview::remote_file_links_fetch_png_and_pdf_over_ssh_into_private_folders_and_enforce_link_policy",
    ) else {
        return;
    };
    fixture.connect();
    fixture.attach("review", "file-preview-ssh-ready");

    let snapshot = fixture.workspace.snapshot();
    let WorkspaceContent::Terminal {
        presentation_id, ..
    } = snapshot.content()
    else {
        panic!("expected attached remote tmux terminal");
    };
    let presentation_id = *presentation_id;

    assert!(matches!(
        fixture.workspace.route_terminal_link(
            presentation_id,
            "https://example.com/report",
            LinkKind::Osc8,
            None,
        ),
        TerminalLinkAction::OpenExternally(url) if url == "https://example.com/report"
    ));
    assert!(matches!(
        fixture.workspace.route_terminal_link(
            presentation_id,
            "vscode://file/etc/hosts",
            LinkKind::Osc8,
            None,
        ),
        TerminalLinkAction::Refused(Refusal::Scheme)
    ));

    let remote_dir = fixture.root.join("home").join("preview-artifacts");
    std::fs::create_dir_all(&remote_dir).expect("create remote artifacts dir");
    let png_path = remote_dir.join("loss.png");
    let pdf_path = remote_dir.join("summary.pdf");
    let png_bytes = synthetic_png_bytes();
    let pdf_bytes = synthetic_pdf_bytes();
    std::fs::write(&png_path, &png_bytes).expect("write remote png");
    std::fs::write(&pdf_path, &pdf_bytes).expect("write remote pdf");

    assert_private_preview_fetch(
        &fixture.workspace,
        presentation_id,
        &format!("file://{}", png_path.display()),
        LinkKind::Osc8,
        &png_bytes,
    );
    assert_private_preview_fetch(
        &fixture.workspace,
        presentation_id,
        &format!("file://{}", pdf_path.display()),
        LinkKind::Osc8,
        &pdf_bytes,
    );

    let wrong_authority = format!("file://other-host.invalid{}", png_path.display());
    let TerminalLinkAction::Preview(bad_auth) = fixture.workspace.route_terminal_link(
        presentation_id,
        &wrong_authority,
        LinkKind::Osc8,
        None,
    ) else {
        panic!("expected preview for authority check");
    };
    let settled = bad_auth
        .wait_until_settled(Duration::from_secs(15))
        .expect("authority check settled");
    assert!(
        matches!(settled, TerminalFilePreviewState::Failed(ref msg) if msg.contains("different computer")),
        "expected authority mismatch error, got {settled:?}"
    );
    drop(bad_auth);

    fixture
        .workspace
        .send_key(KeyInput::text(
            format!("cd '{}' && printf 'cwd-ready\\n'", remote_dir.display()),
            Modifiers::default(),
        ))
        .unwrap();
    fixture
        .workspace
        .send_key(KeyInput::named(NamedKey::Enter, Modifiers::default()))
        .unwrap();
    fixture.wait(|_| fixture.terminal_text().contains("cwd-ready"));

    assert_private_preview_fetch(
        &fixture.workspace,
        presentation_id,
        "loss.png",
        LinkKind::Matched,
        &png_bytes,
    );
}
