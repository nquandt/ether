//! Certificates and removal entries, checked without a network.

use ether_trust::{
    CLOCK_MARGIN, CertBody, MAX_CERT_LIFE, Membership, OwnerKey, Removals, Spaces, TrustError,
    TrustRoot,
};

const NOW: u64 = 1_800_000_000;
const DEP: &str = "dep-1";

fn setup() -> (OwnerKey, TrustRoot) {
    let owner = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: DEP.into(),
        owners: vec![owner.id()],
    };
    (owner, trust)
}

fn body(node: &str) -> CertBody {
    CertBody::new(DEP, node, "mini-1", Spaces::All, NOW)
}

#[test]
fn a_cert_from_the_owner_checks() {
    let (owner, trust) = setup();
    let cert = owner.certify(&body("n1"));
    let b = cert
        .check(&trust, "n1", NOW + 10, &Removals::default())
        .unwrap();
    assert_eq!(b.name, "mini-1");
}

#[test]
fn a_cert_from_another_owner_is_refused() {
    let (_, trust) = setup();
    let other = OwnerKey::generate();
    let cert = other.certify(&body("n1"));
    assert_eq!(
        cert.check(&trust, "n1", NOW, &Removals::default()),
        Err(TrustError::UnknownSigner)
    );
}

#[test]
fn a_changed_cert_is_refused() {
    let (owner, trust) = setup();
    let cert = owner.certify(&body("n1"));
    let mut json = serde_json::to_value(&cert).unwrap();
    let text = json["body"]
        .as_str()
        .unwrap()
        .replace("\"all\"", "\"none\"")
        .replace("mini-1", "mini-2");
    json["body"] = text.into();
    let forged: ether_trust::Cert = serde_json::from_value(json).unwrap();
    assert_eq!(
        forged.check(&trust, "n1", NOW, &Removals::default()),
        Err(TrustError::BadSignature)
    );
}

#[test]
fn a_cert_works_only_for_its_own_node_and_deployment() {
    let (owner, trust) = setup();
    let cert = owner.certify(&body("n1"));
    assert_eq!(
        cert.check(&trust, "n2", NOW, &Removals::default()),
        Err(TrustError::OtherNode)
    );
    let other = TrustRoot {
        deployment: "dep-2".into(),
        owners: trust.owners.clone(),
    };
    assert!(matches!(
        cert.check(&other, "n1", NOW, &Removals::default()),
        Err(TrustError::OtherDeployment(_))
    ));
}

#[test]
fn a_cert_has_a_life() {
    let (owner, trust) = setup();
    let cert = owner.certify(&body("n1"));
    let none = Removals::default();
    assert_eq!(
        cert.check(&trust, "n1", NOW + MAX_CERT_LIFE, &none),
        Err(TrustError::Expired)
    );
    assert!(cert.check(&trust, "n1", NOW - CLOCK_MARGIN, &none).is_ok());
    assert_eq!(
        cert.check(&trust, "n1", NOW - CLOCK_MARGIN - 1, &none),
        Err(TrustError::NotYetValid)
    );
    let mut long = body("n1");
    long.expires = NOW + MAX_CERT_LIFE + 1;
    assert_eq!(
        owner.certify(&long).check(&trust, "n1", NOW, &none),
        Err(TrustError::TooLong)
    );
}

#[test]
fn a_removed_node_is_refused_until_the_entry_ends() {
    let (owner, trust) = setup();
    let cert = owner.certify(&body("n1"));
    let mut removals = Removals::default();
    let entry = owner.remove(DEP, "n1", NOW + 5);
    assert_eq!(
        removals.merge(&trust, std::slice::from_ref(&entry), NOW + 5),
        1
    );
    assert_eq!(
        removals.merge(&trust, &[entry], NOW + 5),
        0,
        "no duplicates"
    );
    assert_eq!(
        cert.check(&trust, "n1", NOW + 10, &removals),
        Err(TrustError::Removed)
    );

    // The entry outlives every cert that the node can have, then goes away.
    let end = NOW + 5 + MAX_CERT_LIFE + CLOCK_MARGIN;
    removals.prune(end - 1);
    assert_eq!(removals.len(), 1);
    removals.prune(end);
    assert!(removals.is_empty());
}

#[test]
fn a_removal_from_another_owner_is_ignored() {
    let (_, trust) = setup();
    let other = OwnerKey::generate();
    let mut removals = Removals::default();
    assert_eq!(
        removals.merge(&trust, &[other.remove(DEP, "n1", NOW)], NOW),
        0
    );
}

#[test]
fn spaces_limit_a_node() {
    let mut b = body("n1");
    assert!(b.allows("team-a"));
    b.spaces = Spaces::Only(vec!["team-a".into()]);
    assert!(b.allows("team-a"));
    assert!(!b.allows("sam"));
}

#[test]
fn a_membership_reads_back_from_text_and_the_owner_key_from_bytes() {
    let (owner, trust) = setup();
    let m = Membership {
        trust: trust.clone(),
        cert: owner.certify(&body("n1")),
    };
    let text = m.to_string();
    assert!(text.starts_with("ethermember1"));
    assert_eq!(text.parse::<Membership>().unwrap(), m);
    let again = OwnerKey::from_bytes(&owner.to_bytes()).unwrap();
    assert_eq!(again.id(), owner.id());
}
