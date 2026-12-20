use std::os::unix::fs::PermissionsExt;

use super::*;

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
fn image_paste_uploads_png_over_ssh_lease_and_pastes_remote_path() {
    let Some(fixture) = Fixture::isolated(
        "native_ssh::image_paste::image_paste_uploads_png_over_ssh_lease_and_pastes_remote_path",
    ) else {
        return;
    };
    fixture.connect();
    fixture.attach("review", "image-paste-ssh-ready");

    let snapshot = fixture.workspace.snapshot();
    assert!(snapshot.supports_tmux_image_paste());
    let WorkspaceContent::Terminal {
        presentation_id, ..
    } = snapshot.content()
    else {
        panic!("expected attached remote tmux terminal");
    };
    let presentation_id = *presentation_id;

    let payload = b"\x89PNG\r\n\x1a\nremote-ssh-image-paste-payload".to_vec();
    fixture
        .workspace
        .paste_tmux_image(presentation_id, payload.clone())
        .unwrap();

    let mut staged_path = None;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        let (events, _) = fixture.workspace.drain_events();
        for event in events {
            if let WorkspaceEvent::Error(message) = event {
                panic!("remote image paste failed: {message}");
            }
        }
        let pane = fixture.tmux(&["capture-pane", "-p", "-J", "-t", "=review:"]);
        if let Some(found) = pane.split_whitespace().find(|token| {
            token.contains("/.ghosthub/paste-images/paste-") && token.strip_suffix(".png").is_some()
        }) {
            staged_path = Some(found.to_owned());
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    let staged_path = staged_path.expect("remote staged path appeared in tmux pane");
    let expected_dir = fixture
        .root
        .join("home")
        .join(".ghosthub")
        .join("paste-images");
    let path = Path::new(&staged_path);
    assert_eq!(path.parent(), Some(expected_dir.as_path()));
    assert_eq!(
        std::fs::read(path).expect("read remote staged png"),
        payload
    );
    let file_mode = std::fs::metadata(path)
        .expect("file metadata")
        .permissions()
        .mode()
        & 0o777;
    let dir_mode = std::fs::metadata(&expected_dir)
        .expect("dir metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(file_mode, 0o600);
    assert_eq!(dir_mode, 0o700);
}
