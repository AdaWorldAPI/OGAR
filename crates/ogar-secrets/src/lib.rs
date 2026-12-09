//! `ogar-secrets` — the tenant credential broker contract.
//!
//! The chain, top to bottom:
//!
//! ```text
//!   ZITADEL
//!     -> ogar-auth    VerifiedLogin        (who is this workload)
//!     -> ogar-rbac    authorize_identity   (ACT on tenant_credential?)
//!     -> CredentialGrant                   (proof of that decision)
//!   + a person, MFA within policy
//!     -> ReleaseApproval                   (dual control, one run or one schedule)
//!     -> TenantSecretBroker::release       (builds the path itself)
//!     -> CredentialProvider                (sealed store, Vault, OpenBao, Key Vault)
//!     -> AuditSink                         (no audit line, no secret)
//! ```
//!
//! # Dual control
//!
//! A workload grant alone releases nothing. Every release also needs a
//! [`ReleaseApproval`] from a different person, who signed in with MFA
//! recently and holds the approver role; see [`approval`]. The approval names
//! the tenant, consumer, credential kind and [`RunDigest`] it is for, and the
//! request must match all of them.
//!
//! # No audit, no secret
//!
//! [`AuditSink::record`] returns a result. When recording fails the broker
//! withholds the credential and answers [`UnavailableReason::AuditUnavailable`].
//! [`audit::ChainedAudit`] signs every line into a hash chain an auditor can
//! verify offline.
//!
//! # What is not here
//!
//! - No network, no Vault client, no async, no serde, no env access.
//! - No identity, role or tenant type of its own. Tenant is `User.tenant`,
//!   identity is `VerifiedLogin`, roles are the `RbacBinding`.
//!
//! # Not a `KeyRef`
//!
//! `ogar_auth::user::KeyRef` points at a user's cryptographic material. This
//! crate releases a tenant's source credential to a workload. It shares the
//! non-disclosure rule of `KeyRef`, not its type.
//!
//! # Who can get a grant
//!
//! A human session's decision never becomes a grant. A grant needs ACT on the
//! `tenant_credential` concept, and a policy gives that only to workload
//! principals. Keep one workload principal per tenant: `IdentityActors` scopes
//! every membership to the user's own tenant, so that tenant is the one the
//! credential belongs to.
//!
//! # The request names nothing
//!
//! A [`CredentialRequest`] has a kind and a version. It has no tenant, no
//! consumer and no path. The broker takes those from the grant.
//!
//! ```compile_fail
//! use ogar_secrets::{CredentialKind, CredentialRequest, RunDigest};
//! let _ = CredentialRequest {
//!     kind: CredentialKind::GraphApp,
//!     version: None,
//!     run: RunDigest::of(b"script"),
//!     tenant: 1002,
//! };
//! ```
//!
//! ```
//! use ogar_secrets::{CredentialKind, CredentialRequest, RunDigest};
//! let r = CredentialRequest {
//!     kind: CredentialKind::GraphApp,
//!     version: None,
//!     run: RunDigest::of(b"script"),
//! };
//! assert_eq!(r.kind.source(), "graph");
//! ```
//!
//! A grant cannot be built by hand either:
//!
//! ```compile_fail
//! use ogar_secrets::CredentialGrant;
//! let _ = CredentialGrant {
//!     tenant: 1,
//!     consumer: String::new(),
//!     subject: String::new(),
//!     verifier: "x",
//! };
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod approval;
pub mod audit;
pub mod http;
pub mod memory;
pub mod sealed;

use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, Mutex};

use lance_graph_contract::rbac::{ClassId, Operation};
use lance_graph_contract::rbac_plug::RbacBinding;
use ogar_auth::federation::VerifiedLogin;
use ogar_rbac::authorize_identity;

pub use approval::{
    APPROVE_ACTION, ApprovalPolicy, ApprovalRefusal, ApprovalScope, ApprovalUse, ReleaseApproval,
    RunDigest, approval_class,
};
pub use memory::InMemoryProvider;
pub use sealed::SealedProvider;
/// Re-exported so callers can name the type of [`CredentialMaterial::secret`].
pub use zeroize::Zeroizing;

/// The action name asked of `ogar-rbac`. An ACT grant permits every action
/// name on a class, so the pin that matters is the class.
pub const RELEASE_ACTION: &str = "release_credential";

/// The full classid of the `tenant_credential` concept (no app prefix).
#[must_use]
pub fn credential_class() -> ClassId {
    lance_graph_contract::render_classid(0x0000, ogar_vocab::class_ids::TENANT_CREDENTIAL)
}

/// The label rule for one path segment: non-empty, at most 128 bytes, ASCII
/// alphanumeric or `-` `_` `.`, and not made only of dots (so never `.`/`..`).
pub(crate) fn is_safe_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !s.bytes().all(|b| b == b'.')
}

/// Why [`CredentialGrant::authorize`] gave no grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantRefusal {
    /// The binding's plug does not declare the `tenant_credential` concept.
    NotPlugged,
    /// `ogar-rbac` did not answer Allow (Deny or Escalate).
    Denied,
    /// The consumer name fails the label rule.
    InvalidConsumer,
}

/// Proof that `ogar-rbac` admitted one verified workload to release credentials
/// of its own tenant, for one consumer. Private fields, one constructor.
#[derive(Debug, Clone)]
pub struct CredentialGrant {
    tenant: u64,
    consumer: String,
    subject: String,
    verifier: &'static str,
}

impl CredentialGrant {
    /// The only constructor.
    ///
    /// Steps, in order:
    /// 1. `binding.plugged(credential_class())` must succeed, else
    ///    [`GrantRefusal::NotPlugged`]. (A plug that does not declare the
    ///    concept cannot gate it; this is checked on the binding itself.)
    /// 2. `authorize_identity` on `credential_class()` with
    ///    `Operation::Act { action: RELEASE_ACTION }` must Allow, else
    ///    [`GrantRefusal::Denied`].
    /// 3. The tenant is `User.tenant` (the kernel scopes every membership to
    ///    it); the consumer is `binding.consumer()` and must pass the label
    ///    rule, else [`GrantRefusal::InvalidConsumer`].
    ///
    /// There is no extra check on an acting party. `establish` never produces a
    /// delegated login, and `IdentityActors` gives an acting party no role.
    ///
    /// # Errors
    ///
    /// A [`GrantRefusal`] naming the step that refused.
    pub fn authorize(
        binding: &RbacBinding,
        workload: &VerifiedLogin,
    ) -> Result<Self, GrantRefusal> {
        binding
            .plugged(credential_class())
            .map_err(|_| GrantRefusal::NotPlugged)?;
        let user = workload.authenticated_user();
        let d = authorize_identity(
            binding,
            user,
            credential_class(),
            Operation::Act {
                action: RELEASE_ACTION,
            },
        );
        if !d.decision.is_allowed() {
            return Err(GrantRefusal::Denied);
        }
        let consumer = binding.consumer();
        if !is_safe_label(consumer) {
            return Err(GrantRefusal::InvalidConsumer);
        }
        Ok(Self {
            tenant: user.user.tenant,
            consumer: consumer.to_string(),
            subject: user.user.subject.clone(),
            verifier: workload.verifier_id(),
        })
    }

    /// The tenant the credential belongs to.
    #[must_use]
    pub fn tenant(&self) -> u64 {
        self.tenant
    }

    /// The consumer the grant is for.
    #[must_use]
    pub fn consumer(&self) -> &str {
        &self.consumer
    }

    /// The workload's subject.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// The id of the verifier that accepted the workload's login.
    #[must_use]
    pub fn verifier_id(&self) -> &'static str {
        self.verifier
    }
}

/// Which source credential is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialKind {
    /// A graph app credential.
    GraphApp,
    /// An ARM workload credential.
    ArmWorkload,
    /// A collector auth credential.
    CollectorAuth,
    /// A certificate.
    Certificate,
}

impl CredentialKind {
    /// The source path segment.
    #[must_use]
    pub const fn source(self) -> &'static str {
        match self {
            Self::GraphApp => "graph",
            Self::ArmWorkload => "arm",
            Self::CollectorAuth => "collector",
            Self::Certificate => "certificate",
        }
    }

    /// The service path segment.
    #[must_use]
    pub const fn service(self) -> &'static str {
        match self {
            Self::GraphApp => "app",
            Self::ArmWorkload => "workload",
            Self::CollectorAuth => "auth",
            Self::Certificate => "cert",
        }
    }
}

/// What a caller may ask for. No tenant, no consumer, no path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CredentialRequest {
    /// Which credential.
    pub kind: CredentialKind,
    /// A specific version, or the latest when `None`.
    pub version: Option<u32>,
    /// The definition being run; must equal the approval's.
    pub run: RunDigest,
}

/// A validated logical path:
/// `kv/data/<environment>/tenants/<tenant>/<consumer>/<source>/<service>`.
/// The provider maps it to its own mount. Built only inside the broker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretPath {
    segments: Vec<String>,
    joined: String,
}

impl SecretPath {
    fn build(
        environment: &str,
        tenant: u64,
        consumer: &str,
        source: &str,
        service: &str,
    ) -> Option<Self> {
        let tenant = tenant.to_string();
        let tail = [environment, &tenant, consumer, source, service];
        if !tail.iter().all(|s| is_safe_label(s)) {
            return None;
        }
        let segments: Vec<String> = [
            "kv",
            "data",
            environment,
            "tenants",
            &tenant,
            consumer,
            source,
            service,
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        let joined = segments.join("/");
        Some(Self { segments, joined })
    }

    /// Read a path string back (for a provider loading stored blobs, or a
    /// conformance test). Accepts only the shape the broker builds, with every
    /// segment passing the label rule and a numeric tenant.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        let seg: Vec<&str> = s.split('/').collect();
        let [kv, data, env, tenants, tenant, consumer, source, service] = seg.as_slice() else {
            return None;
        };
        if *kv != "kv" || *data != "data" || *tenants != "tenants" {
            return None;
        }
        let tenant: u64 = tenant.parse().ok()?;
        // Rebuilding and comparing refuses a tenant written as "01001".
        let p = Self::build(env, tenant, consumer, source, service)?;
        (p.joined == s).then_some(p)
    }

    /// The path as one string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.joined
    }

    /// The path segments.
    #[must_use]
    pub fn segments(&self) -> &[String] {
        &self.segments
    }
}

impl fmt::Display for SecretPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.joined)
    }
}

/// Holds a value and never prints it.
///
/// No `Serialize`, no `PartialEq`. `Clone` only when `T` is.
pub struct Redacted<T>(T);

impl<T> Redacted<T> {
    /// Wrap a value.
    #[must_use]
    pub fn new(v: T) -> Self {
        Self(v)
    }

    /// The one accessor. Never call it from logging or audit code.
    #[must_use]
    pub fn expose(&self) -> &T {
        &self.0
    }
}

impl<T: Clone> Clone for Redacted<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> fmt::Debug for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl<T> fmt::Display for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// A released credential.
#[derive(Debug, Clone)]
pub struct CredentialMaterial {
    /// The version that was released.
    pub version: u32,
    /// The secret. Redacted in every format, and wiped when dropped: the
    /// buffer is zeroized when the material goes away, whether it was used
    /// or withheld (for example after a failed audit record).
    pub secret: Redacted<Zeroizing<String>>,
}

/// Why the broker refused before asking the provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalReason {
    /// The built path failed the label rule.
    InvalidPath,
    /// The environment name failed the label rule.
    InvalidEnvironment,
    /// The approval has expired.
    ApprovalExpired,
    /// The approval is for another tenant.
    ApprovalTenantMismatch,
    /// The approval is for another consumer.
    ApprovalConsumerMismatch,
    /// The approval is for another credential kind.
    ApprovalKindMismatch,
    /// The approval is for another definition.
    ApprovalRunMismatch,
    /// A one-run approval was already used.
    ApprovalSpent,
    /// The approver is the workload itself.
    SelfApproval,
}

/// Why no credential came back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnavailableReason {
    /// No secret at the path.
    NotFound,
    /// The path exists; the version does not.
    VersionNotFound,
    /// The provider could not be reached.
    ProviderDown,
    /// The provider is sealed.
    Sealed,
    /// The provider refused the broker itself.
    PermissionDenied,
    /// The stored credential failed its integrity check (tampered or wrong key).
    Integrity,
    /// The audit line could not be written, so the credential was withheld.
    AuditUnavailable,
    /// The approval ledger could not be read or written.
    LedgerUnavailable,
}

/// The result of a release. No variant is an empty success.
#[derive(Debug)]
pub enum BrokerOutcome {
    /// The credential.
    Released(CredentialMaterial),
    /// Refused before the provider was asked.
    Refused(RefusalReason),
    /// The provider did not return a credential.
    Unavailable(UnavailableReason),
}

/// What a provider can fail with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderError {
    /// No secret at the path.
    NotFound,
    /// The path exists; the version does not.
    VersionNotFound,
    /// The provider could not be reached.
    Unreachable,
    /// The provider is sealed.
    Sealed,
    /// The provider refused the broker.
    PermissionDenied,
    /// The stored credential failed its integrity check.
    Integrity,
}

/// The backend seam: the sealed store here, Vault, OpenBao or Azure Key Vault
/// in adapter crates. It gets a validated path, never a grant.
pub trait CredentialProvider {
    /// Fetch `path` at `version` (latest when `None`).
    ///
    /// # Errors
    ///
    /// A [`ProviderError`] when no credential can be returned.
    fn fetch(
        &self,
        path: &SecretPath,
        version: Option<u32>,
    ) -> Result<CredentialMaterial, ProviderError>;
}

/// The class of an outcome, for audit. Carries no secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutcomeClass {
    /// A credential was released.
    Released,
    /// Refused before the provider.
    Refused(RefusalReason),
    /// The provider returned nothing.
    Unavailable(UnavailableReason),
}

/// One audit line, written for every release outcome. Carries no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessRecord {
    /// When the release was asked (Unix seconds, from the caller's clock).
    pub at: u64,
    /// The workload's subject.
    pub subject: String,
    /// The tenant the grant names.
    pub tenant: u64,
    /// The consumer the grant names.
    pub consumer: String,
    /// The kind asked for.
    pub kind: CredentialKind,
    /// The version released, or asked for when nothing was released.
    pub version: Option<u32>,
    /// The logical path, when one was built.
    pub path: Option<String>,
    /// What happened.
    pub outcome: OutcomeClass,
    /// The approval's id.
    pub approval_id: [u8; 16],
    /// The approving person's subject.
    pub approver: String,
    /// When the approver last authenticated (Unix seconds).
    pub approver_auth_time: u64,
    /// The definition the release was for.
    pub run: RunDigest,
    /// The approver is the person the grant was issued to: a one-person
    /// release, allowed only under [`Separation::AdminMayApproveOwn`].
    pub self_approved: bool,
}

/// Whether the person who asks for a credential may also approve it.
///
/// Who may approve at all is the RBAC binding's decision (ACT on
/// `credential_approval`, held by the service's `-admin` role); this setting
/// only decides whether an approver may approve their own run. MFA, sign-in
/// freshness and the approval's scope apply the same in both modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Separation {
    /// Two people: the approver must not be the person the grant was issued to.
    #[default]
    TwoPerson,
    /// An approver may approve their own run. For a tenant with one admin.
    /// Every such release carries `self_approved` in the audit record.
    AdminMayApproveOwn,
}

/// The audit sink could not record a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditError;

/// Where audit lines go.
pub trait AuditSink {
    /// Record one line. Takes `&self`; use interior mutability.
    ///
    /// # Errors
    ///
    /// [`AuditError`] when the line was not durably recorded. The broker then
    /// withholds the credential.
    fn record(&self, r: AccessRecord) -> Result<(), AuditError>;
}

/// Releases a credential for a grant and a matching approval.
pub trait TenantSecretBroker {
    /// Release the credential `request` names, for the grant's tenant only,
    /// when `approval` matches the grant and the request at time `now`.
    fn release(
        &self,
        grant: &CredentialGrant,
        approval: &ReleaseApproval,
        request: CredentialRequest,
        now: u64,
    ) -> BrokerOutcome;
}

/// What [`ApprovalLedger::spend`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spend {
    /// First use: the approval is now spent.
    Fresh,
    /// The approval was spent before.
    AlreadySpent,
    /// The ledger could not be read or written; the release is refused.
    Unavailable,
}

/// Where one-run approvals are marked as used.
///
/// Every broker that may see the same approval must share ONE ledger: the
/// broker instances of a service, and the same service after a restart. A
/// ledger that each broker keeps for itself lets a copied approval release once
/// per broker. Production ledgers are durable and shared (a database row keyed
/// by the approval id, kept until the approval's expiry);
/// [`MemoryLedger`] is shared only between brokers of one process.
pub trait ApprovalLedger {
    /// Mark `id` as used. `expires_at` lets a durable ledger forget the id
    /// once the approval could no longer release anyway.
    fn spend(&self, id: [u8; 16], expires_at: u64) -> Spend;
    /// Undo a [`Spend::Fresh`] whose release handed nothing out.
    fn unspend(&self, id: [u8; 16]);
}

/// A ledger in memory. Clones share the same set, so every broker built with
/// a clone sees every other's spends. Lost on restart: use a durable ledger
/// where approvals outlive the process.
#[derive(Debug, Clone, Default)]
pub struct MemoryLedger(Arc<Mutex<BTreeSet<[u8; 16]>>>);

impl MemoryLedger {
    /// An empty ledger.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl ApprovalLedger for MemoryLedger {
    fn spend(&self, id: [u8; 16], _expires_at: u64) -> Spend {
        let Ok(mut set) = self.0.lock() else {
            return Spend::Unavailable;
        };
        if set.insert(id) {
            Spend::Fresh
        } else {
            Spend::AlreadySpent
        }
    }

    fn unspend(&self, id: [u8; 16]) {
        if let Ok(mut s) = self.0.lock() {
            s.remove(&id);
        }
    }
}

/// The reference broker: builds the path from the grant, checks the
/// approval, asks the provider, audits every outcome.
pub struct Broker<P: CredentialProvider, A: AuditSink, L: ApprovalLedger = MemoryLedger> {
    environment: String,
    provider: P,
    audit: A,
    ledger: L,
    separation: Separation,
}

impl<P: CredentialProvider, A: AuditSink, L: ApprovalLedger> Broker<P, A, L> {
    /// A broker for one environment, in [`Separation::TwoPerson`] mode. `ledger` must be shared with every other
    /// broker that may see the same approvals (see [`ApprovalLedger`]).
    ///
    /// # Errors
    ///
    /// [`RefusalReason::InvalidEnvironment`] when the name fails the label rule.
    pub fn new(environment: &str, provider: P, audit: A, ledger: L) -> Result<Self, RefusalReason> {
        if !is_safe_label(environment) {
            return Err(RefusalReason::InvalidEnvironment);
        }
        Ok(Self {
            environment: environment.to_string(),
            provider,
            audit,
            ledger,
            separation: Separation::TwoPerson,
        })
    }

    /// The same broker with `separation` in force.
    #[must_use]
    pub fn with_separation(mut self, separation: Separation) -> Self {
        self.separation = separation;
        self
    }

    /// The separation mode in force.
    #[must_use]
    pub fn separation(&self) -> Separation {
        self.separation
    }

    /// The provider (for test inspection).
    #[must_use]
    pub fn provider(&self) -> &P {
        &self.provider
    }

    /// The audit sink (for test inspection).
    #[must_use]
    pub fn audit(&self) -> &A {
        &self.audit
    }
}

/// The approval check, in order. `None` when the approval matches.
fn approval_mismatch(
    grant: &CredentialGrant,
    approval: &ReleaseApproval,
    request: &CredentialRequest,
    now: u64,
    separation: Separation,
) -> Option<RefusalReason> {
    if now >= approval.expires_at() {
        Some(RefusalReason::ApprovalExpired)
    } else if approval.tenant() != grant.tenant {
        Some(RefusalReason::ApprovalTenantMismatch)
    } else if approval.consumer() != grant.consumer {
        Some(RefusalReason::ApprovalConsumerMismatch)
    } else if approval.kind() != request.kind {
        Some(RefusalReason::ApprovalKindMismatch)
    } else if approval.run() != request.run {
        Some(RefusalReason::ApprovalRunMismatch)
    } else if approval.approver() == grant.subject && separation == Separation::TwoPerson {
        Some(RefusalReason::SelfApproval)
    } else {
        None
    }
}

impl<P: CredentialProvider, A: AuditSink, L: ApprovalLedger> Broker<P, A, L> {
    /// Record `rec`; `Released` only survives a successful record.
    fn finish(&self, rec: AccessRecord, outcome: BrokerOutcome) -> BrokerOutcome {
        let released = matches!(outcome, BrokerOutcome::Released(_));
        match self.audit.record(rec) {
            Ok(()) => outcome,
            Err(AuditError) if released => {
                BrokerOutcome::Unavailable(UnavailableReason::AuditUnavailable)
            }
            Err(AuditError) => outcome,
        }
    }
}

impl<P: CredentialProvider, A: AuditSink, L: ApprovalLedger> TenantSecretBroker
    for Broker<P, A, L>
{
    fn release(
        &self,
        grant: &CredentialGrant,
        approval: &ReleaseApproval,
        request: CredentialRequest,
        now: u64,
    ) -> BrokerOutcome {
        let mut rec = AccessRecord {
            at: now,
            subject: grant.subject.clone(),
            tenant: grant.tenant,
            consumer: grant.consumer.clone(),
            kind: request.kind,
            version: request.version,
            path: None,
            outcome: OutcomeClass::Refused(RefusalReason::InvalidPath),
            approval_id: approval.id(),
            approver: approval.approver().to_string(),
            approver_auth_time: approval.auth_time(),
            run: request.run,
            self_approved: approval.approver() == grant.subject,
        };
        if let Some(why) = approval_mismatch(grant, approval, &request, now, self.separation) {
            rec.outcome = OutcomeClass::Refused(why);
            return self.finish(rec, BrokerOutcome::Refused(why));
        }
        let Some(path) = SecretPath::build(
            &self.environment,
            grant.tenant,
            &grant.consumer,
            request.kind.source(),
            request.kind.service(),
        ) else {
            return self.finish(rec, BrokerOutcome::Refused(RefusalReason::InvalidPath));
        };
        rec.path = Some(path.as_str().to_string());
        let once = approval.uses() == ApprovalUse::Once;
        if once {
            match self.ledger.spend(approval.id(), approval.expires_at()) {
                Spend::Fresh => {}
                Spend::AlreadySpent => {
                    rec.outcome = OutcomeClass::Refused(RefusalReason::ApprovalSpent);
                    return self.finish(rec, BrokerOutcome::Refused(RefusalReason::ApprovalSpent));
                }
                Spend::Unavailable => {
                    let why = UnavailableReason::LedgerUnavailable;
                    rec.outcome = OutcomeClass::Unavailable(why);
                    return self.finish(rec, BrokerOutcome::Unavailable(why));
                }
            }
        }
        let outcome = match self.provider.fetch(&path, request.version) {
            Ok(material) => {
                rec.version = Some(material.version);
                rec.outcome = OutcomeClass::Released;
                BrokerOutcome::Released(material)
            }
            Err(e) => {
                let why = match e {
                    ProviderError::NotFound => UnavailableReason::NotFound,
                    ProviderError::VersionNotFound => UnavailableReason::VersionNotFound,
                    ProviderError::Unreachable => UnavailableReason::ProviderDown,
                    ProviderError::Sealed => UnavailableReason::Sealed,
                    ProviderError::PermissionDenied => UnavailableReason::PermissionDenied,
                    ProviderError::Integrity => UnavailableReason::Integrity,
                };
                rec.outcome = OutcomeClass::Unavailable(why);
                BrokerOutcome::Unavailable(why)
            }
        };
        let out = self.finish(rec, outcome);
        if once && !matches!(out, BrokerOutcome::Released(_)) {
            // Nothing was handed out: the person's approval stays usable
            // until it expires.
            self.ledger.unspend(approval.id());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_refuse_dots_empty_slashes_and_long() {
        for bad in [".", "..", "...", "", "a/b", "a b"] {
            assert!(!is_safe_label(bad), "{bad:?} must be refused");
        }
        assert!(!is_safe_label(&"a".repeat(129)));
        for ok in ["lab", "1001", "graph", "a.b", "a-b_c", &"a".repeat(128)] {
            assert!(is_safe_label(ok), "{ok:?} must pass");
        }
    }

    #[test]
    fn path_builder_refuses_any_bad_segment() {
        let p = SecretPath::build("lab", 1001, "sentinel-rs", "graph", "app").expect("valid");
        assert_eq!(p.as_str(), "kv/data/lab/tenants/1001/sentinel-rs/graph/app");
        assert_eq!(p.segments().len(), 8);
        assert!(SecretPath::build("..", 1001, "c", "graph", "app").is_none());
        assert!(SecretPath::build("lab", 1001, "..", "graph", "app").is_none());
        assert!(SecretPath::build("lab", 1001, "a/b", "graph", "app").is_none());
        assert!(SecretPath::build("lab", 1001, "c", "", "app").is_none());
    }

    #[test]
    fn parse_accepts_only_what_build_makes() {
        let p = "kv/data/lab/tenants/1001/sentinel-rs/graph/app";
        assert_eq!(SecretPath::parse(p).map(|x| x.joined), Some(p.to_string()));
        for bad in [
            "kv/data/lab/tenants/1001/sentinel-rs/graph",
            "kv/data/lab/tenants/1001/../graph/app",
            "kv/data/lab/users/1001/sentinel-rs/graph/app",
            "kv/data/lab/tenants/x1001/sentinel-rs/graph/app",
            "kv/data/lab/tenants/01001/sentinel-rs/graph/app",
            "kv/data/lab/tenants/1001/sentinel-rs/graph/app/extra",
        ] {
            assert!(SecretPath::parse(bad).is_none(), "{bad}");
        }
    }
}
