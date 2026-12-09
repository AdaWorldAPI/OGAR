//! Dual control: a person's MFA-backed approval of a credential release.
//!
//! A [`CredentialGrant`](crate::CredentialGrant) proves that a *workload* may
//! release its tenant's credential. On its own it releases nothing: the broker
//! also requires a [`ReleaseApproval`], made by a *person* who
//!
//! 1. holds ACT on the `credential_approval` concept in the binding (a role the
//!    policy gives to approvers, never to workloads);
//! 2. signed in with more than one factor ([`AuthStrength::MultiFactor`], which
//!    `ogar-oidc` derives from the token's `amr`);
//! 3. signed in recently: the login's `auth_time` is present and no older than
//!    [`ApprovalPolicy::max_auth_age_secs`] (step-up freshness).
//!
//! An approval names exactly what it approves: the tenant and consumer (from
//! the approver's login and the binding), the credential kind, and the
//! [`RunDigest`] of the definition being run (a script version, a flow, a
//! schedule). It expires, and [`ApprovalUse::Once`] approvals are spent by the
//! first release. The broker refuses an approval made by the workload's own
//! subject (no self-approval).
//!
//! An approval cannot be built by hand:
//!
//! ```compile_fail
//! use ogar_secrets::ReleaseApproval;
//! let _ = ReleaseApproval { id: [0; 16] };
//! ```

use lance_graph_contract::rbac::{ClassId, Operation};
use lance_graph_contract::rbac_plug::RbacBinding;
use ogar_auth::federation::VerifiedLogin;
use ogar_auth::user::AuthStrength;
use ogar_rbac::authorize_identity;

use crate::{CredentialKind, is_safe_label};

/// The action name asked of `ogar-rbac` on the approval concept.
pub const APPROVE_ACTION: &str = "approve_release";

/// The full classid of the `credential_approval` concept (no app prefix).
#[must_use]
pub fn approval_class() -> ClassId {
    lance_graph_contract::render_classid(0x0000, ogar_vocab::class_ids::CREDENTIAL_APPROVAL)
}

/// The SHA-384 of the definition a release is for: a script's bytes, a flow
/// definition, a schedule. The approval and the release request must name the
/// same digest, so an approval for one script never releases for another.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct RunDigest([u8; 48]);

impl RunDigest {
    /// The digest of `definition`.
    #[must_use]
    pub fn of(definition: &[u8]) -> Self {
        Self(ogar_encryption::hash::sha384(definition))
    }

    /// A digest computed elsewhere (for example stored with a schedule).
    #[must_use]
    pub const fn from_bytes(b: [u8; 48]) -> Self {
        Self(b)
    }

    /// The raw digest.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 48] {
        &self.0
    }
}

impl core::fmt::Debug for RunDigest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("RunDigest(")?;
        for b in &self.0[..8] {
            write!(f, "{b:02x}")?;
        }
        f.write_str("…)")
    }
}

/// How often one approval may be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalUse {
    /// One release, for one interactive run.
    Once,
    /// Every release until expiry, for a scheduled task (run-as, like a task
    /// scheduler's stored principal). Bounded by
    /// [`ApprovalPolicy::max_schedule_ttl_secs`].
    Schedule,
}

/// What a person approves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalScope {
    /// The credential kind the release may ask for.
    pub kind: CredentialKind,
    /// The definition the release is for.
    pub run: RunDigest,
    /// Once, or for a schedule.
    pub uses: ApprovalUse,
    /// Lifetime in seconds from `now`; must be positive and within policy.
    pub ttl_secs: u64,
}

/// The limits an approval is checked against. The deployment chooses them; the
/// defaults in [`ApprovalPolicy::STRICT`] are deliberately short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalPolicy {
    /// The approver's `auth_time` may be at most this old.
    pub max_auth_age_secs: u64,
    /// The longest lifetime of an [`ApprovalUse::Once`] approval.
    pub max_once_ttl_secs: u64,
    /// The longest lifetime of an [`ApprovalUse::Schedule`] approval.
    pub max_schedule_ttl_secs: u64,
}

impl ApprovalPolicy {
    /// MFA within 15 minutes; a run approval lives 15 minutes; a schedule
    /// approval at most 90 days.
    pub const STRICT: Self = Self {
        max_auth_age_secs: 15 * 60,
        max_once_ttl_secs: 15 * 60,
        max_schedule_ttl_secs: 90 * 24 * 3600,
    };
}

/// Why [`ReleaseApproval::authorize`] gave no approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalRefusal {
    /// The binding's plug does not declare the `credential_approval` concept.
    NotPlugged,
    /// `ogar-rbac` did not answer Allow for the approver.
    Denied,
    /// The approver signed in with one factor or none.
    NotMultiFactor,
    /// The approver's login does not state `auth_time`.
    AuthTimeMissing,
    /// The approver's sign-in is older than the policy allows.
    AuthTooOld,
    /// `ttl_secs` is zero or longer than the policy allows for its use.
    InvalidLifetime,
    /// The consumer name fails the label rule.
    InvalidConsumer,
    /// No randomness for the approval id.
    Entropy,
}

/// A person's approval of a credential release. Private fields, one
/// constructor: [`ReleaseApproval::authorize`].
#[derive(Debug, Clone)]
pub struct ReleaseApproval {
    id: [u8; 16],
    approver: String,
    tenant: u64,
    consumer: String,
    auth_time: u64,
    issued_at: u64,
    expires_at: u64,
    kind: CredentialKind,
    run: RunDigest,
    uses: ApprovalUse,
}

impl ReleaseApproval {
    /// The only constructor. Checks, in order: the plug declares the
    /// approval concept; `ogar-rbac` allows ACT [`APPROVE_ACTION`] for the
    /// approver; the login is multi-factor; `auth_time` is present and
    /// `now - auth_time <= policy.max_auth_age_secs`; the lifetime is positive
    /// and within policy for its use; the consumer passes the label rule.
    ///
    /// # Errors
    ///
    /// An [`ApprovalRefusal`] naming the check that refused.
    pub fn authorize(
        binding: &RbacBinding,
        approver: &VerifiedLogin,
        scope: ApprovalScope,
        now: u64,
        policy: &ApprovalPolicy,
    ) -> Result<Self, ApprovalRefusal> {
        binding
            .plugged(approval_class())
            .map_err(|_| ApprovalRefusal::NotPlugged)?;
        let user = approver.authenticated_user();
        let d = authorize_identity(
            binding,
            user,
            approval_class(),
            Operation::Act {
                action: APPROVE_ACTION,
            },
        );
        if !d.decision.is_allowed() {
            return Err(ApprovalRefusal::Denied);
        }
        if user.auth.strength != AuthStrength::MultiFactor || !user.auth.authenticated {
            return Err(ApprovalRefusal::NotMultiFactor);
        }
        let auth_time = approver
            .auth_time()
            .ok_or(ApprovalRefusal::AuthTimeMissing)?;
        if now.saturating_sub(auth_time) > policy.max_auth_age_secs {
            return Err(ApprovalRefusal::AuthTooOld);
        }
        let max = match scope.uses {
            ApprovalUse::Once => policy.max_once_ttl_secs,
            ApprovalUse::Schedule => policy.max_schedule_ttl_secs,
        };
        if scope.ttl_secs == 0 || scope.ttl_secs > max {
            return Err(ApprovalRefusal::InvalidLifetime);
        }
        let consumer = binding.consumer();
        if !is_safe_label(consumer) {
            return Err(ApprovalRefusal::InvalidConsumer);
        }
        let mut id = [0u8; 16];
        getrandom::getrandom(&mut id).map_err(|_| ApprovalRefusal::Entropy)?;
        Ok(Self {
            id,
            approver: user.user.subject.clone(),
            tenant: user.user.tenant,
            consumer: consumer.to_string(),
            auth_time,
            issued_at: now,
            expires_at: now.saturating_add(scope.ttl_secs),
            kind: scope.kind,
            run: scope.run,
            uses: scope.uses,
        })
    }

    /// The approval's random id (recorded in the audit, spent for `Once`).
    #[must_use]
    pub fn id(&self) -> [u8; 16] {
        self.id
    }

    /// The approver's subject.
    #[must_use]
    pub fn approver(&self) -> &str {
        &self.approver
    }

    /// The approver's tenant: the only tenant this approval can release for.
    #[must_use]
    pub fn tenant(&self) -> u64 {
        self.tenant
    }

    /// The consumer it was made for.
    #[must_use]
    pub fn consumer(&self) -> &str {
        &self.consumer
    }

    /// When the approver last authenticated (Unix seconds).
    #[must_use]
    pub fn auth_time(&self) -> u64 {
        self.auth_time
    }

    /// When the approval was made (Unix seconds).
    #[must_use]
    pub fn issued_at(&self) -> u64 {
        self.issued_at
    }

    /// When the approval stops releasing (Unix seconds, exclusive).
    #[must_use]
    pub fn expires_at(&self) -> u64 {
        self.expires_at
    }

    /// The credential kind it approves.
    #[must_use]
    pub fn kind(&self) -> CredentialKind {
        self.kind
    }

    /// The definition it approves.
    #[must_use]
    pub fn run(&self) -> RunDigest {
        self.run
    }

    /// Once or for a schedule.
    #[must_use]
    pub fn uses(&self) -> ApprovalUse {
        self.uses
    }
}
