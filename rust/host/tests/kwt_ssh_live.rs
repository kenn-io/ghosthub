use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use host::{
    CancellationToken, KwtBundle, KwtSshExecutable, RemoteTmuxConfig, RemoteTmuxHost,
    SshExecutable, SshTarget, StdCommandRunner,
};
use sha2::{Digest, Sha256};

struct IsolatedController {
    root: PathBuf,
    kwt_home: PathBuf,
    controller: KwtSshExecutable,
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
#[ignore = "requires an explicitly staged native KWT controller"]
fn pinned_controller_resolves_the_native_ssh_contract() {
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
        "ghosthub-kwt-ssh-live-{}-{}",
        std::process::id(),
        hex::encode(nonce)
    ));
    let helper_root = root.join("helpers");
    let kwt_home = root.join("kwt-home");
    fs::create_dir_all(&kwt_home).expect("create isolated KWT_HOME");

    let controller =
        KwtSshExecutable::activate(&bundle, &helper_root).expect("activate native controller");
    let isolated = IsolatedController {
        root,
        kwt_home,
        controller,
    };
    let ssh = SshExecutable::system().expect("system OpenSSH client");

    let hostname = std::env::var("GHOSTHUB_SSH_RESOLVE_TARGET")
        .unwrap_or_else(|_| "example.invalid".to_owned());
    let requested = SshTarget::new(hostname, None, None).expect("valid target");
    let config = RemoteTmuxConfig::new(
        "ssh:preview",
        "Preview",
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

    let route = host
        .resolve_route(&CancellationToken::new())
        .expect("resolve route through pinned KWT without WSL");

    assert_eq!(route.logical_target(), &requested);
    assert_eq!(route.projection_policy(), "kwt.openssh.projection.v2");
    assert_eq!(route.route_identity().len(), 64);
    assert!(!route.targets().is_empty());
    assert_eq!(
        route
            .targets()
            .last()
            .map(host::SshResolvedTarget::logical_target),
        Some(&requested)
    );
    assert!(
        fs::read_dir(&isolated.kwt_home)
            .expect("inspect isolated KWT_HOME")
            .next()
            .is_some(),
        "isolated KWT_HOME must own controller state"
    );
}
