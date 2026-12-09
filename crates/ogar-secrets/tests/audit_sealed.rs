//! The signed audit chain and the sealed provider. Synthetic data only.

use ogar_secrets::audit::{
    ChainBreak, ChainEntry, ChainedAudit, MemoryChain, canonical, verify_chain,
};
use ogar_secrets::sealed::seal;
use ogar_secrets::{
    AccessRecord, AuditSink, CredentialKind, CredentialProvider, OutcomeClass, ProviderError,
    RefusalReason, RunDigest, SealedProvider,
};

const SEED: [u8; 32] = [7; 32];

fn record(i: u64) -> AccessRecord {
    AccessRecord {
        at: 1_800_000_000 + i,
        subject: "wl-a".to_string(),
        tenant: 1001,
        consumer: "sentinel-rs".to_string(),
        kind: CredentialKind::GraphApp,
        version: Some(2),
        path: Some("kv/data/lab/tenants/1001/sentinel-rs/graph/app".to_string()),
        outcome: if i.is_multiple_of(2) {
            OutcomeClass::Released
        } else {
            OutcomeClass::Refused(RefusalReason::ApprovalSpent)
        },
        approval_id: [i as u8; 16],
        approver: "ok-a".to_string(),
        approver_auth_time: 1_800_000_000 - 60,
        self_approved: false,
        run: RunDigest::of(b"Get-SyntheticLicenses.ps1 v1"),
    }
}

fn chain(n: u64) -> (Vec<ChainEntry>, [u8; 32]) {
    let a = ChainedAudit::new(&SEED, MemoryChain::new());
    for i in 0..n {
        a.record(record(i)).expect("recorded");
    }
    (a.writer().entries(), a.public_key())
}

/// Disable control: hash without `prev` (deletion would go unnoticed).
#[test]
fn c1_an_intact_chain_verifies() {
    let (e, pk) = chain(5);
    assert_eq!(verify_chain(&e, &pk), Ok(5));
    assert_eq!(e[0].prev, [0; 48]);
    assert_eq!(e[3].prev, e[2].hash);
}

#[test]
fn c2_an_edited_record_is_caught() {
    let (mut e, pk) = chain(4);
    // Flip one byte inside the subject of entry 2.
    let at = 1 + 8 + 4;
    e[2].record[at] ^= 0x01;
    assert_eq!(verify_chain(&e, &pk), Err(ChainBreak::Hash(2)));
    // Re-hashing the edit does not help without the key.
    let (mut e2, _) = chain(4);
    e2[2].record[at] ^= 0x01;
    let mut buf = b"ogar-secrets audit v1\0".to_vec();
    buf.extend_from_slice(&e2[2].seq.to_le_bytes());
    buf.extend_from_slice(&e2[2].prev);
    buf.extend_from_slice(&e2[2].record);
    e2[2].hash = ogar_encryption::hash::sha384(&buf);
    assert_eq!(verify_chain(&e2, &pk), Err(ChainBreak::Signature(2)));
}

#[test]
fn c3_deleted_and_reordered_entries_are_caught() {
    let (e, pk) = chain(4);
    let mut deleted = e.clone();
    deleted.remove(1);
    assert_eq!(verify_chain(&deleted, &pk), Err(ChainBreak::Sequence(1)));
    let mut swapped = e.clone();
    swapped.swap(1, 2);
    assert!(verify_chain(&swapped, &pk).is_err());
    // A deleted entry with the sequence renumbered still breaks the link.
    let mut renumbered = deleted;
    renumbered[1].seq = 1;
    renumbered[2].seq = 2;
    assert!(matches!(
        verify_chain(&renumbered, &pk),
        Err(ChainBreak::Hash(1) | ChainBreak::Link(1))
    ));
}

#[test]
fn c4_another_key_does_not_verify() {
    let (e, _) = chain(2);
    let other = ChainedAudit::new(&[8; 32], MemoryChain::new()).public_key();
    assert_eq!(verify_chain(&e, &other), Err(ChainBreak::Signature(0)));
}

/// Disable control: advance the head before the write (a failed write would
/// leave a gap the next entry links over).
#[test]
fn c5_a_failed_write_reports_and_does_not_advance() {
    let a = ChainedAudit::new(&SEED, MemoryChain::failing());
    assert!(a.record(record(0)).is_err());
    assert_eq!(a.head(), (0, [0; 48]));
}

#[test]
fn c6_resume_continues_the_same_chain() {
    let (mut e, pk) = chain(3);
    let b = ChainedAudit::resume(&SEED, MemoryChain::new(), e.last().expect("entry"));
    b.record(record(3)).expect("recorded");
    e.extend(b.writer().entries());
    assert_eq!(verify_chain(&e, &pk), Ok(4));
}

#[test]
fn c7_canonical_bytes_differ_by_every_field_that_matters() {
    let base = canonical(&record(0));
    let mut variants = Vec::new();
    let mut r = record(0);
    r.approver = "ok-b".into();
    variants.push(r);
    let mut r = record(0);
    r.tenant = 1002;
    variants.push(r);
    let mut r = record(0);
    r.outcome = OutcomeClass::Refused(RefusalReason::SelfApproval);
    variants.push(r);
    let mut r = record(0);
    r.run = RunDigest::of(b"other");
    variants.push(r);
    let mut r = record(0);
    r.version = None;
    variants.push(r);
    let mut r = record(0);
    r.self_approved = true;
    variants.push(r);
    for v in variants {
        assert_ne!(canonical(&v), base, "{v:?}");
    }
    assert_eq!(canonical(&record(0)), base);
}

// ── Sealed provider ───────────────────────────────────────────────────────

const KEK: [u8; 32] = [42; 32];
const PATH_A: &str = "kv/data/lab/tenants/1001/sentinel-rs/graph/app";
const PATH_B: &str = "kv/data/lab/tenants/1002/sentinel-rs/graph/app";

fn path(p: &str) -> ogar_secrets::SecretPath {
    ogar_secrets::SecretPath::parse(p).expect("valid path")
}

fn opened(p: &SealedProvider, at: &str, v: Option<u32>) -> Result<(u32, String), ProviderError> {
    p.fetch(&path(at), v)
        .map(|m| (m.version, m.secret.expose().as_str().to_owned()))
}

#[test]
fn s1_round_trip_and_latest_version() {
    let mut p = SealedProvider::new(KEK);
    p.put(PATH_A, 1, "synthetic-secret-A-v1").unwrap();
    p.put(PATH_A, 2, "synthetic-secret-A-v2").unwrap();
    assert_eq!(
        opened(&p, PATH_A, Some(1)),
        Ok((1, "synthetic-secret-A-v1".into()))
    );
    assert_eq!(
        opened(&p, PATH_A, None),
        Ok((2, "synthetic-secret-A-v2".into()))
    );
    assert_eq!(
        opened(&p, PATH_A, Some(3)),
        Err(ProviderError::VersionNotFound)
    );
    assert_eq!(opened(&p, PATH_B, None), Err(ProviderError::NotFound));
}

#[test]
fn s2_blobs_hold_no_plaintext() {
    let mut p = SealedProvider::new(KEK);
    p.put(PATH_A, 1, "synthetic-secret-A-v1").unwrap();
    for (_, _, b) in p.blobs() {
        assert!(!b.windows(9).any(|w| w == b"synthetic"));
    }
    assert!(!format!("{p:?}").contains("42"));
}

/// Disable control: drop the path from the associated data.
#[test]
fn s3_a_blob_moved_to_another_tenant_does_not_open() {
    let blob = seal(&KEK, PATH_A, 1, b"synthetic-secret-A-v1").unwrap();
    let moved = SealedProvider::new(KEK).with_blob(PATH_B, 1, blob.clone());
    assert_eq!(
        opened(&moved, PATH_B, Some(1)),
        Err(ProviderError::Integrity)
    );
    let relabelled = SealedProvider::new(KEK).with_blob(PATH_A, 2, blob.clone());
    assert_eq!(
        opened(&relabelled, PATH_A, Some(2)),
        Err(ProviderError::Integrity)
    );
    let right = SealedProvider::new(KEK).with_blob(PATH_A, 1, blob);
    assert_eq!(
        opened(&right, PATH_A, Some(1)),
        Ok((1, "synthetic-secret-A-v1".into()))
    );
}

#[test]
fn s4_wrong_key_and_tampering_fail_closed() {
    let blob = seal(&KEK, PATH_A, 1, b"synthetic-secret-A-v1").unwrap();
    let wrong = SealedProvider::new([43; 32]).with_blob(PATH_A, 1, blob.clone());
    assert_eq!(
        opened(&wrong, PATH_A, Some(1)),
        Err(ProviderError::Integrity)
    );
    let mut flipped = blob.clone();
    let last = flipped.len() - 1;
    flipped[last] ^= 1;
    let p = SealedProvider::new(KEK).with_blob(PATH_A, 1, flipped);
    assert_eq!(opened(&p, PATH_A, Some(1)), Err(ProviderError::Integrity));
    let p = SealedProvider::new(KEK).with_blob(PATH_A, 1, blob[..10].to_vec());
    assert_eq!(opened(&p, PATH_A, Some(1)), Err(ProviderError::Integrity));
}

#[test]
fn s5_each_seal_uses_a_fresh_nonce() {
    let a = seal(&KEK, PATH_A, 1, b"same").unwrap();
    let b = seal(&KEK, PATH_A, 1, b"same").unwrap();
    assert_ne!(a, b);
}

/// Disable control: drop `prev` from the hashed bytes. Two chains signed with
/// the same key (a restarted log, a fork) must not be splicable: an entry from
/// one, relinked into the other at the same position, fails.
#[test]
fn c8_an_entry_from_another_chain_cannot_be_grafted() {
    let (a, pk) = chain(3);
    let b = ChainedAudit::new(&SEED, MemoryChain::new());
    for i in 10..13 {
        b.record(record(i)).expect("recorded");
    }
    let b = b.writer().entries();
    let mut spliced = a.clone();
    let mut graft = b[2].clone();
    graft.prev = a[1].hash;
    spliced[2] = graft;
    assert_eq!(verify_chain(&spliced, &pk), Err(ChainBreak::Hash(2)));
    assert_eq!(verify_chain(&a, &pk), Ok(3));
}

#[test]
fn s6_released_secret_is_held_by_a_zeroizing_owner() {
    let mut p = SealedProvider::new(KEK);
    p.put(PATH_A, 1, "synthetic-secret-A-v1").unwrap();
    let m = p.fetch(&path(PATH_A), None).unwrap();
    // Type pin: if the field goes back to a plain `String`, which nothing
    // wipes on drop, this stops compiling.
    let held: &ogar_secrets::Zeroizing<String> = m.secret.expose();
    assert_eq!(held.as_str(), "synthetic-secret-A-v1");
}
