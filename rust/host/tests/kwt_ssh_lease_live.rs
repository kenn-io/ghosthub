use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use host::{
    CancellationToken, KwtBundle, KwtSshExecutable, RemoteTmuxConfig, RemoteTmuxHost,
    SshExecutable, SshLeaseMode, SshPromptKind, SshTarget, StdCommandRunner,
};
use sha2::{Digest, Sha256};

struct IsolatedController {
    root: PathBuf,
    kwt_home: PathBuf,
    controller: KwtSshExecutable,
}

impl IsolatedController {
    fn activate_staged() -> Self {
        let staged = PathBuf::from(
            std::env::var_os("GHOSTHUB_KWT_CONTROLLER_BUNDLE_TEST")
                .expect("set GHOSTHUB_KWT_CONTROLLER_BUNDLE_TEST to the native helper"),
        );
        let revision =
            fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../KWT_REVISION"))
                .expect("read KWT_REVISION")
                .trim()
                .to_owned();
        let bytes = fs::read(&staged).expect("read staged native KWT helper");
        let digest = hex::encode(Sha256::digest(&bytes));
        let bundle = KwtBundle::new(revision, digest, bytes).expect("valid native KWT bundle");

        let mut nonce = [0_u8; 8];
        getrandom::fill(&mut nonce).expect("generate fixture nonce");
        let root = std::env::temp_dir().join(format!(
            "ghosthub-kwt-ssh-lease-live-{}-{}",
            std::process::id(),
            hex::encode(nonce)
        ));
        let helper_root = root.join("helpers");
        let kwt_home = root.join("kwt-home");
        fs::create_dir_all(&kwt_home).expect("create isolated KWT_HOME");

        let controller =
            KwtSshExecutable::activate(&bundle, &helper_root).expect("activate native controller");
        Self {
            root,
            kwt_home,
            controller,
        }
    }
}

impl Drop for IsolatedController {
    fn drop(&mut self) {
        let _ignored = Command::new(self.controller.as_os_str())
            .env("KWT_HOME", &self.kwt_home)
            .args(["daemon", "stop"])
            .output();
        let _ignored = fs::remove_dir_all(&self.root);
    }
}

#[test]
#[ignore = "requires a staged native KWT controller and a configured loopback SSH target"]
fn pinned_controller_acquires_native_lease_and_runs_ssh() {
    let target_host = std::env::var("GHOSTHUB_SSH_LEASE_TARGET")
        .expect("set GHOSTHUB_SSH_LEASE_TARGET to the loopback OpenSSH host alias");
    let isolated = IsolatedController::activate_staged();
    let ssh = SshExecutable::system().expect("system OpenSSH client");

    let requested = SshTarget::new(target_host, None, None).expect("valid target");
    let config = RemoteTmuxConfig::new(
        "ssh:loopback",
        "Loopback",
        requested.clone(),
        "/usr/bin/tmux",
        None,
    )
    .expect("valid remote config");
    let host = RemoteTmuxHost::new(
        config,
        &isolated.controller,
        &ssh,
        &isolated.kwt_home,
        StdCommandRunner,
    );

    let cancellation = CancellationToken::new();
    let route = host
        .resolve_route(&cancellation)
        .expect("resolve route through pinned KWT without WSL");

    let mut host_key_prompts = 0_u32;
    let lease = host
        .acquire_lease(
            &route,
            &cancellation,
            |prompt| {
                assert_eq!(
                    prompt.kind(),
                    SshPromptKind::HostKey,
                    "unexpected non-host-key prompt: {}",
                    prompt.message()
                );
                host_key_prompts += 1;
                Ok("yes".to_owned())
            },
            |_| {},
        )
        .expect("acquire native SSH lease without WSL");

    assert_eq!(
        host_key_prompts, 1,
        "first connection must review and accept the unknown host key"
    );
    let expected_mode = if cfg!(windows) {
        SshLeaseMode::Masterless
    } else {
        SshLeaseMode::Multiplexed
    };
    assert_eq!(lease.result().mode(), expected_mode);

    let output = Command::new(ssh.as_os_str())
        .args(lease.result().arguments())
        .args([
            "-n",
            "-T",
            "--",
            requested.hostname(),
            "echo GHOSTHUB_NATIVE_SSH_OK",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("run system OpenSSH with leased arguments");
    assert!(
        output.status.success(),
        "system OpenSSH failed with status {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("GHOSTHUB_NATIVE_SSH_OK"),
        "unexpected SSH stdout: {stdout:?}"
    );
    lease.release().expect("release first native SSH lease");

    // Subsequent acquisition must reuse the persisted host key with no prompt.
    let second_lease = host
        .acquire_lease(
            &route,
            &cancellation,
            |prompt| {
                panic!(
                    "unexpected prompt after host key was trusted: {}",
                    prompt.message()
                )
            },
            |_| {},
        )
        .expect("re-acquire native SSH lease without prompts");
    assert_eq!(second_lease.result().mode(), expected_mode);
    second_lease
        .release()
        .expect("release second native SSH lease");
}
