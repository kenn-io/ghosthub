use std::{fs, path::Path};

use contracts::{Manifest, PlatformTag};
use model::link_policy::{FileBase, FileTarget, LinkDecision, LinkHost, LinkKind, Refusal, decide};
use serde::Deserialize;

const FIXTURE_ID: &str = "links.open-target.v1";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    schema_version: u32,
    notes: String,
    cases: Vec<Case>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    kind: String,
    host: String,
    input: String,
    expected: Expected,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Expected {
    action: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    candidates: Option<Vec<String>>,
    #[serde(default)]
    authority: Option<String>,
}

fn expected_decision(case: &Case) -> LinkDecision {
    let expected = &case.expected;
    match expected.action.as_str() {
        "external" => LinkDecision::OpenExternally(expected.url.clone().expect("external url")),
        "refuse" => LinkDecision::Refuse(match expected.reason.as_deref() {
            Some("scheme") => Refusal::Scheme,
            Some("host") => Refusal::Host,
            Some("invalid") => Refusal::Invalid,
            other => panic!("case {}: unknown reason {other:?}", case.id),
        }),
        "preview" => LinkDecision::Preview(FileTarget {
            base: match expected.base.as_deref() {
                Some("root") => FileBase::Root,
                Some("home") => FileBase::Home,
                Some("working-directory") => FileBase::WorkingDirectory,
                other => panic!("case {}: unknown base {other:?}", case.id),
            },
            candidates: expected.candidates.clone().expect("preview candidates"),
            authority: expected.authority.clone(),
        }),
        other => panic!("case {}: unknown action {other}", case.id),
    }
}

#[test]
fn link_decisions_satisfy_the_shared_contract() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("contracts");
    let manifest = Manifest::load(&root).expect("load contract manifest");
    let mut run = manifest.suite(
        "links-open-target",
        &[PlatformTag::Posix, PlatformTag::Windows],
    );
    let path = run.consume(FIXTURE_ID).expect("consume link fixture");
    let fixture: Fixture = serde_json::from_str(&fs::read_to_string(path).expect("read fixture"))
        .expect("parse strict link fixture");
    assert_eq!(fixture.schema_version, 1);
    assert!(!fixture.notes.is_empty());

    for case in &fixture.cases {
        let kind = match case.kind.as_str() {
            "unknown" => LinkKind::Matched,
            "osc8" => LinkKind::Osc8,
            other => panic!("case {}: unknown kind {other}", case.id),
        };
        let host = match case.host.as_str() {
            "local" => LinkHost::Local,
            "remote" => LinkHost::Remote,
            "remote-no-files" => LinkHost::RemoteNoFiles,
            other => panic!("case {}: unknown host {other}", case.id),
        };
        assert_eq!(
            decide(&case.input, kind, host),
            expected_decision(case),
            "case {} violates the shared link contract",
            case.id,
        );
    }

    run.finish().expect("all link fixtures consumed");
}
