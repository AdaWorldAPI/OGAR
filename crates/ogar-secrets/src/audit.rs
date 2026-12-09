//! A tamper-evident audit trail: every [`AccessRecord`] becomes one signed link
//! of a SHA-384 hash chain.
//!
//! Each [`ChainEntry`] holds its sequence number, the hash of the previous
//! entry, and the record's canonical bytes. Its own hash is
//! `SHA-384(seq ‖ prev ‖ record)` and is signed with Ed25519. [`verify_chain`]
//! needs only the entries and the public key, so an auditor can check a trail
//! offline:
//!
//! - an edited record changes its hash, which no longer matches its signature;
//! - a deleted or reordered entry breaks the `prev` link or the sequence;
//! - a forged entry cannot carry a valid signature without the private key.
//!
//! What it cannot show by itself: that the *last* entries were not cut off.
//! Publish the head (sequence and hash, [`ChainedAudit::head`]) somewhere the
//! writer cannot rewrite, for example the provider's own audit log or a ticket.
//!
//! The canonical bytes are written by hand (no serde) and never carry a secret:
//! [`AccessRecord`] has no field for one.

use std::sync::Mutex;

use ogar_encryption::hash::sha384;
use ogar_encryption::sign::{Keypair, PUBLIC_KEY_LEN, SIGNATURE_LEN, verify};

use crate::{
    AccessRecord, AuditError, AuditSink, CredentialKind, OutcomeClass, RefusalReason,
    UnavailableReason,
};

/// The domain-separation prefix of every hashed entry.
const DOMAIN: &[u8] = b"ogar-secrets audit v1\0";

/// One link of the chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainEntry {
    /// 0 for the first entry, then +1.
    pub seq: u64,
    /// The previous entry's hash; all zero for the first.
    pub prev: [u8; 48],
    /// The record's canonical bytes ([`canonical`]).
    pub record: Vec<u8>,
    /// `SHA-384(DOMAIN ‖ seq ‖ prev ‖ record)`.
    pub hash: [u8; 48],
    /// Ed25519 over `hash`.
    pub signature: [u8; SIGNATURE_LEN],
}

/// Where chain entries are stored. Return `Err` unless the entry is durable.
pub trait ChainWriter {
    /// Append one entry.
    ///
    /// # Errors
    ///
    /// [`AuditError`] when the entry was not stored.
    fn append(&self, e: &ChainEntry) -> Result<(), AuditError>;
}

/// Keeps entries in memory (tests, and a buffer in front of a durable store).
#[derive(Debug, Default)]
pub struct MemoryChain {
    entries: Mutex<Vec<ChainEntry>>,
    fail: bool,
}

impl MemoryChain {
    /// An empty chain.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A chain whose every append fails (to test "no audit, no secret").
    #[must_use]
    pub fn failing() -> Self {
        Self {
            entries: Mutex::default(),
            fail: true,
        }
    }

    /// A copy of the stored entries.
    #[must_use]
    pub fn entries(&self) -> Vec<ChainEntry> {
        self.entries.lock().map(|e| e.clone()).unwrap_or_default()
    }
}

impl ChainWriter for MemoryChain {
    fn append(&self, e: &ChainEntry) -> Result<(), AuditError> {
        if self.fail {
            return Err(AuditError);
        }
        self.entries.lock().map_err(|_| AuditError)?.push(e.clone());
        Ok(())
    }
}

/// An [`AuditSink`] that signs every record into a hash chain.
pub struct ChainedAudit<W: ChainWriter> {
    key: Keypair,
    head: Mutex<(u64, [u8; 48])>,
    writer: W,
}

impl<W: ChainWriter> ChainedAudit<W> {
    /// A new chain, signing with the key derived from `seed`. Keep the seed in
    /// the secret store; publish [`ChainedAudit::public_key`].
    #[must_use]
    pub fn new(seed: &[u8; 32], writer: W) -> Self {
        Self {
            key: Keypair::from_seed(seed),
            head: Mutex::new((0, [0; 48])),
            writer,
        }
    }

    /// Continue an existing chain after its last verified entry.
    #[must_use]
    pub fn resume(seed: &[u8; 32], writer: W, last: &ChainEntry) -> Self {
        Self {
            key: Keypair::from_seed(seed),
            head: Mutex::new((last.seq + 1, last.hash)),
            writer,
        }
    }

    /// The key an auditor verifies with.
    #[must_use]
    pub fn public_key(&self) -> [u8; PUBLIC_KEY_LEN] {
        self.key.public_key()
    }

    /// The next sequence number and the hash of the last entry.
    #[must_use]
    pub fn head(&self) -> (u64, [u8; 48]) {
        self.head.lock().map(|h| *h).unwrap_or((0, [0; 48]))
    }

    /// The writer (for test inspection).
    #[must_use]
    pub fn writer(&self) -> &W {
        &self.writer
    }
}

fn entry_hash(seq: u64, prev: &[u8; 48], record: &[u8]) -> [u8; 48] {
    let mut buf = Vec::with_capacity(DOMAIN.len() + 8 + 48 + record.len());
    buf.extend_from_slice(DOMAIN);
    buf.extend_from_slice(&seq.to_le_bytes());
    buf.extend_from_slice(prev);
    buf.extend_from_slice(record);
    sha384(&buf)
}

impl<W: ChainWriter> AuditSink for ChainedAudit<W> {
    fn record(&self, r: AccessRecord) -> Result<(), AuditError> {
        // Holding the lock across the write keeps the chain linear.
        let mut head = self.head.lock().map_err(|_| AuditError)?;
        let (seq, prev) = *head;
        let record = canonical(&r);
        let hash = entry_hash(seq, &prev, &record);
        let entry = ChainEntry {
            seq,
            prev,
            record,
            hash,
            signature: self.key.sign(&hash),
        };
        self.writer.append(&entry)?;
        *head = (seq + 1, hash);
        Ok(())
    }
}

/// Where and how a chain failed verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainBreak {
    /// Entry `index` does not carry the expected sequence number.
    Sequence(usize),
    /// Entry `index` does not link to the previous entry's hash.
    Link(usize),
    /// Entry `index`'s hash does not match its contents.
    Hash(usize),
    /// Entry `index`'s signature does not verify.
    Signature(usize),
}

/// Verify a whole chain from its first entry. Returns the number of entries.
///
/// # Errors
///
/// The first [`ChainBreak`] found.
pub fn verify_chain(
    entries: &[ChainEntry],
    public_key: &[u8; PUBLIC_KEY_LEN],
) -> Result<usize, ChainBreak> {
    let mut prev = [0u8; 48];
    for (i, e) in entries.iter().enumerate() {
        if e.seq != i as u64 {
            return Err(ChainBreak::Sequence(i));
        }
        if e.prev != prev {
            return Err(ChainBreak::Link(i));
        }
        if entry_hash(e.seq, &e.prev, &e.record) != e.hash {
            return Err(ChainBreak::Hash(i));
        }
        if !verify(public_key, &e.hash, &e.signature) {
            return Err(ChainBreak::Signature(i));
        }
        prev = e.hash;
    }
    Ok(entries.len())
}

fn put_str(b: &mut Vec<u8>, s: &str) {
    b.extend_from_slice(&(s.len() as u32).to_le_bytes());
    b.extend_from_slice(s.as_bytes());
}

fn put_opt_u32(b: &mut Vec<u8>, v: Option<u32>) {
    match v {
        None => b.push(0),
        Some(v) => {
            b.push(1);
            b.extend_from_slice(&v.to_le_bytes());
        }
    }
}

const fn kind_code(k: CredentialKind) -> u8 {
    match k {
        CredentialKind::GraphApp => 1,
        CredentialKind::ArmWorkload => 2,
        CredentialKind::CollectorAuth => 3,
        CredentialKind::Certificate => 4,
    }
}

const fn outcome_code(o: OutcomeClass) -> (u8, u8) {
    match o {
        OutcomeClass::Released => (1, 0),
        OutcomeClass::Refused(r) => (
            2,
            match r {
                RefusalReason::InvalidPath => 1,
                RefusalReason::InvalidEnvironment => 2,
                RefusalReason::ApprovalExpired => 3,
                RefusalReason::ApprovalTenantMismatch => 4,
                RefusalReason::ApprovalConsumerMismatch => 5,
                RefusalReason::ApprovalKindMismatch => 6,
                RefusalReason::ApprovalRunMismatch => 7,
                RefusalReason::ApprovalSpent => 8,
                RefusalReason::SelfApproval => 9,
            },
        ),
        OutcomeClass::Unavailable(u) => (
            3,
            match u {
                UnavailableReason::NotFound => 1,
                UnavailableReason::VersionNotFound => 2,
                UnavailableReason::ProviderDown => 3,
                UnavailableReason::Sealed => 4,
                UnavailableReason::PermissionDenied => 5,
                UnavailableReason::Integrity => 6,
                UnavailableReason::AuditUnavailable => 7,
                UnavailableReason::LedgerUnavailable => 8,
            },
        ),
    }
}

/// The canonical bytes of a record: fixed field order, little-endian integers,
/// length-prefixed strings, one code byte per enum. Version byte first.
///
/// Version 2 appends `self_approved` (one byte, 0 or 1) after `run`.
#[must_use]
pub fn canonical(r: &AccessRecord) -> Vec<u8> {
    let mut b = Vec::with_capacity(256);
    b.push(2);
    b.extend_from_slice(&r.at.to_le_bytes());
    put_str(&mut b, &r.subject);
    b.extend_from_slice(&r.tenant.to_le_bytes());
    put_str(&mut b, &r.consumer);
    b.push(kind_code(r.kind));
    put_opt_u32(&mut b, r.version);
    match &r.path {
        None => b.push(0),
        Some(p) => {
            b.push(1);
            put_str(&mut b, p);
        }
    }
    let (o, why) = outcome_code(r.outcome);
    b.push(o);
    b.push(why);
    b.extend_from_slice(&r.approval_id);
    put_str(&mut b, &r.approver);
    b.extend_from_slice(&r.approver_auth_time.to_le_bytes());
    b.extend_from_slice(r.run.as_bytes());
    b.push(u8::from(r.self_approved));
    b
}
