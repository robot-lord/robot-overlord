//! The approval key's and the bound key's bytes from the end-to-end
//! vectors (`crates/e2e/vectors/v1.json`), signed with P-256 here: the
//! crypto core has no P-256, so this is where its signatures are pinned.
//! The keys are the fixed seeds the vectors name; RFC 6979 makes each
//! signature one fixed value.

use rlord_relay_proto::auth::{verify, Identity};

fn unhex(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2));
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn vectors() -> serde_json::Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../e2e/vectors/v1.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn bytes(v: &serde_json::Value, section: &str, name: &str) -> Vec<u8> {
    unhex(v["outputs"][section][name].as_str().unwrap())
}

/// (section, case, seed, the pinned signature).
const PINNED: &[(&str, &str, u8, &str)] = &[
    (
        "grants",
        "software",
        0x91,
        "6a9bae940c6ab0ad3a55e224a8f1694e1ef57340fd29fa14b441ac7c4e0e978b5b1e33f258741e1997b9837a8f14767a7071a0fbee470165607c4237c3778d2b",
    ),
    (
        "grants",
        "bound_presence",
        0x91,
        "db1c52496a0cc9e021590448a4eca313476df36a64e6820e759747dc5ac0ef94c805f2c644c1a4acaf5aeb4cc43568879914c3f5973915c3187c2ada9050e1b1",
    ),
    (
        "grants",
        "never_types",
        0x91,
        "fddd46049e3e9b23d2399f6b78dda6ac72cb74edcb4625c926a4a2a91166c2d7cc808a51d226b57bb9516387b2d160966e8a54df78cbc29ee45a1f5c19514927",
    ),
    (
        "grants",
        "attested",
        0x91,
        "d666c81dabb82d8a7a91ab4ed37cfda8de464804707de1b3327b39f873ee3407388f26b79b6da070de8dfd9565698f51957770de00a9c2afd58d7b98898f5dd7",
    ),
    (
        "bound",
        "pair",
        0x92,
        "7e8d1af4bf62ed363c74d6def996cc118595f5fd81471275c9121eada51d626635fc7b03dbea79da7b669005f4c06dbbb195a0729ec957efff23222d2acc4318",
    ),
    (
        "bound",
        "live",
        0x92,
        "348a51c0221182ae9805618ff51796bd89eef576732d5331594b6f8cdfdd37bc4e300f191cb3dfad4b931d395fe52f9d008c60988c6cb045389554d1b0a1f378",
    ),
    (
        "bound",
        "request",
        0x92,
        "78053e57c407b7952f98ae62594f126e57a742e4e457f581893c6c054d011f39c6b23bb85bb7c7e47558af40910bbfbbd94b104958ce41f421991367b60d1418",
    ),
];

#[test]
fn the_vectors_keys_are_the_seeds() {
    let v = vectors();
    for (name, seed) in [
        ("approval_public", 0x91),
        ("bound_public", 0x92),
        ("device_relay_public", 0x93),
    ] {
        let id = Identity::from_seed([seed; 32]).unwrap();
        assert_eq!(v["inputs"][name].as_str().unwrap(), hex(&id.public()));
    }
}

#[test]
fn signatures_over_the_vectors_are_pinned() {
    let v = vectors();
    let mut all = Vec::new();
    for &(section, case, seed, pinned) in PINNED {
        let id = Identity::from_seed([seed; 32]).unwrap();
        let msg = bytes(&v, section, case);
        let sig = id.sign(&msg);
        assert_eq!(hex(&sig), pinned, "{section}.{case}");
        assert!(verify(&id.public(), &msg, &sig));
        all.push((id.public(), msg, sig));
    }
    // A signature holds for its own bytes only.
    for (i, (public, _, sig)) in all.iter().enumerate() {
        for (j, (_, msg, _)) in all.iter().enumerate() {
            assert_eq!(verify(public, msg, sig), i == j);
        }
    }
}
