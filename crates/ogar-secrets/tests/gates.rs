//! Gate tests for the tenant credential broker. Synthetic data only.

use std::cell::RefCell;

use lance_graph_contract::rbac::{ActorId, ClassGrant, OpMask, RoleId};
use lance_graph_contract::rbac_plug::{RbacAuthority, RbacBinding, RbacPlug};
use ogar_auth::federation::{
    AssertionVerifier, TrustedIssuers, VerifiedClaims, VerifiedLogin, establish,
};
use ogar_auth::identity::{ExternalIdentity, ExternalSubject, Issuer};
use ogar_auth::user::{AuthStrength, LocalUserStore, ProviderId, User, UserId};
use ogar_rbac::{GrantSource, OgarRbac};
use ogar_secrets::{
    AccessRecord, ApprovalPolicy, ApprovalRefusal, ApprovalScope, ApprovalUse, AuditError,
    AuditSink, Broker, BrokerOutcome, CredentialGrant, CredentialKind, CredentialRequest,
    GrantRefusal, InMemoryProvider, MemoryLedger, OutcomeClass, Redacted, RefusalReason,
    ReleaseApproval, RunDigest, Separation, Spend, TenantSecretBroker, UnavailableReason,
};
use ogar_vocab::class_ids::{CREDENTIAL_APPROVAL, CRM_COMPANY, TENANT_CREDENTIAL};

const ISS: &str = "https://zitadel.lab.example";
const PROV: ProviderId = ProviderId("zitadel");
const NOW: u64 = 1_800_000_000;

const SENTINEL: RbacPlug = RbacPlug {
    consumer: "sentinel-rs",
    classids: &[TENANT_CREDENTIAL, CREDENTIAL_APPROVAL, CRM_COMPANY],
    roles: &["credential-reader", "approver", "analyst"],
};
const PORTAL: RbacPlug = RbacPlug {
    consumer: "report-rs",
    ..SENTINEL
};
const NO_CRED: RbacPlug = RbacPlug {
    classids: &[CRM_COMPANY],
    ..SENTINEL
};
const NO_APPROVAL: RbacPlug = RbacPlug {
    classids: &[TENANT_CREDENTIAL, CRM_COMPANY],
    ..SENTINEL
};

struct Grants {
    reader: Vec<ClassGrant>,
    approver: Vec<ClassGrant>,
    analyst: Vec<ClassGrant>,
}
impl GrantSource for Grants {
    fn roles_of(&self, _actor: ActorId<'_>) -> &[RoleId] {
        &[]
    }
    fn grants_of(&self, role: RoleId) -> &[ClassGrant] {
        match role {
            "credential-reader" => &self.reader,
            "approver" => &self.approver,
            "analyst" => &self.analyst,
            _ => &[],
        }
    }
    fn defines_role(&self, role: RoleId) -> bool {
        matches!(role, "credential-reader" | "approver" | "analyst")
    }
}

fn authority() -> OgarRbac<Grants> {
    OgarRbac::new(Grants {
        reader: vec![ClassGrant::new(TENANT_CREDENTIAL, OpMask::ACT)],
        approver: vec![ClassGrant::new(CREDENTIAL_APPROVAL, OpMask::ACT)],
        analyst: vec![ClassGrant::new(CRM_COMPANY, OpMask::READ)],
    })
}

fn bind(plug: &RbacPlug) -> RbacBinding {
    authority().bind(plug).expect("green bind")
}

fn ident(sub: &str) -> ExternalIdentity {
    ExternalIdentity::new(
        Issuer::new(ISS).expect("issuer"),
        ExternalSubject::new(sub).expect("subject"),
    )
}

/// Stub verifier: the input string is the subject. A few subjects carry a
/// weaker login: `stale-a` signed in three hours ago, `nomfa-a` with one
/// factor, `notime-a` without `auth_time`. Everyone else: MFA a minute ago.
struct Stub;
impl AssertionVerifier for Stub {
    type Input = str;
    type Error = ();
    const ID: &'static str = "stub";
    fn verify(&self, _t: &TrustedIssuers, input: &str) -> Result<VerifiedClaims, ()> {
        let (strength, auth_time) = match input {
            "stale-a" => (AuthStrength::MultiFactor, Some(NOW - 3 * 3600)),
            "nomfa-a" => (AuthStrength::SingleFactor, Some(NOW - 60)),
            "notime-a" => (AuthStrength::MultiFactor, None),
            _ => (AuthStrength::MultiFactor, Some(NOW - 60)),
        };
        Ok(VerifiedClaims {
            identity: ident(input),
            strength,
            email: None,
            auth_time,
        })
    }
}

fn user(id: u64, subject: &str, tenant: u64, roles: &[&str]) -> User {
    User {
        id: UserId(id),
        subject: subject.to_string(),
        tenant,
        roles: roles.iter().map(|r| (*r).to_string()).collect(),
        memberships: vec![],
        bindings: vec![],
        key_refs: vec![],
    }
}

fn login(subject: &str) -> VerifiedLogin {
    let mut store = LocalUserStore::new();
    let people: [(u64, &str, u64, &[&str]); 10] = [
        (1, "wl-a", 1001, &["credential-reader"]),
        (2, "wl-b", 1002, &["credential-reader"]),
        (3, "analyst-a", 1001, &["analyst"]),
        (4, "ok-a", 1001, &["approver"]),
        (5, "ok-b", 1002, &["approver"]),
        (6, "stale-a", 1001, &["approver"]),
        (7, "nomfa-a", 1001, &["approver"]),
        (8, "notime-a", 1001, &["approver"]),
        (9, "both-a", 1001, &["credential-reader", "approver"]),
        (10, "reader-only-a", 1001, &["credential-reader"]),
    ];
    for (id, sub, tenant, roles) in people {
        store.insert(user(id, sub, tenant, roles));
        store.bind_external(UserId(id), ident(sub)).unwrap();
    }
    let mut trusted = TrustedIssuers::new();
    trusted.insert(Issuer::new(ISS).unwrap(), PROV).unwrap();
    establish(&Stub, &trusted, subject, &store).expect("login")
}

fn grant(subject: &str, plug: &RbacPlug) -> CredentialGrant {
    CredentialGrant::authorize(&bind(plug), &login(subject)).expect("grant")
}

fn run_digest() -> RunDigest {
    RunDigest::of(b"Get-SyntheticLicenses.ps1 v1")
}

fn scope(kind: CredentialKind, uses: ApprovalUse) -> ApprovalScope {
    ApprovalScope {
        kind,
        run: run_digest(),
        uses,
        ttl_secs: 600,
    }
}

fn approve(
    approver: &str,
    plug: &RbacPlug,
    kind: CredentialKind,
    uses: ApprovalUse,
) -> ReleaseApproval {
    ReleaseApproval::authorize(
        &bind(plug),
        &login(approver),
        scope(kind, uses),
        NOW,
        &ApprovalPolicy::STRICT,
    )
    .expect("approval")
}

#[derive(Default)]
struct Sink(RefCell<Vec<AccessRecord>>);
impl AuditSink for Sink {
    fn record(&self, r: AccessRecord) -> Result<(), AuditError> {
        self.0.borrow_mut().push(r);
        Ok(())
    }
}

fn seeded() -> InMemoryProvider {
    InMemoryProvider::new()
        .with_secret(
            "kv/data/lab/tenants/1001/sentinel-rs/graph/app",
            1,
            "synthetic-secret-A-v1",
        )
        .with_secret(
            "kv/data/lab/tenants/1001/sentinel-rs/graph/app",
            2,
            "synthetic-secret-A-v2",
        )
        .with_secret(
            "kv/data/lab/tenants/1002/sentinel-rs/graph/app",
            1,
            "synthetic-secret-B-v1",
        )
        .with_secret(
            "kv/data/lab/tenants/1001/report-rs/graph/app",
            1,
            "synthetic-secret-portal-v1",
        )
}

fn broker(p: InMemoryProvider) -> Broker<InMemoryProvider, Sink> {
    Broker::new("lab", p, Sink::default(), MemoryLedger::new()).expect("environment")
}

fn req(kind: CredentialKind, version: Option<u32>) -> CredentialRequest {
    CredentialRequest {
        kind,
        version,
        run: run_digest(),
    }
}

fn graph(version: Option<u32>) -> CredentialRequest {
    req(CredentialKind::GraphApp, version)
}

/// Release with a matching schedule approval from the grant tenant's approver.
fn rel<P: ogar_secrets::CredentialProvider>(
    b: &Broker<P, Sink>,
    g: &CredentialGrant,
    plug: &RbacPlug,
    r: CredentialRequest,
) -> BrokerOutcome {
    let approver = if g.tenant() == 1001 { "ok-a" } else { "ok-b" };
    b.release(
        g,
        &approve(approver, plug, r.kind, ApprovalUse::Schedule),
        r,
        NOW,
    )
}

fn released(o: BrokerOutcome) -> String {
    match o {
        BrokerOutcome::Released(m) => m.secret.expose().as_str().to_owned(),
        other => panic!("expected Released, got {other:?}"),
    }
}

fn refused(o: BrokerOutcome) -> RefusalReason {
    match o {
        BrokerOutcome::Refused(r) => r,
        other => panic!("expected Refused, got {other:?}"),
    }
}

// ── The original broker gates, now under dual control ─────────────────────

/// Disable control: build the path from a request-supplied tenant instead of the grant.
#[test]
fn v0_tenant_a_releases_only_its_own_credential() {
    let b = broker(seeded());
    let a = released(rel(&b, &grant("wl-a", &SENTINEL), &SENTINEL, graph(None)));
    assert_eq!(a, "synthetic-secret-A-v2");
    assert!(
        b.provider()
            .calls()
            .iter()
            .all(|p| p.contains("/tenants/1001/")),
        "calls: {:?}",
        b.provider().calls()
    );
    let bv = released(rel(&b, &grant("wl-b", &SENTINEL), &SENTINEL, graph(None)));
    assert_eq!(bv, "synthetic-secret-B-v1");
    assert_ne!(a, bv);
}

/// Disable control: remove the portal-only path from the fixture (the broker must not reach it).
#[test]
fn v2_sentinel_workload_cannot_reach_portal_secret() {
    let only_portal = InMemoryProvider::new().with_secret(
        "kv/data/lab/tenants/1001/report-rs/graph/app",
        1,
        "synthetic-secret-portal-v1",
    );
    let b = broker(only_portal);
    let o = rel(&b, &grant("wl-a", &SENTINEL), &SENTINEL, graph(None));
    assert!(matches!(
        o,
        BrokerOutcome::Unavailable(UnavailableReason::NotFound)
    ));
    assert!(
        b.provider()
            .calls()
            .iter()
            .all(|p| !p.contains("report-rs"))
    );
    // The same fixture does release for the portal consumer: the test can fail.
    let ok = rel(&b, &grant("wl-a", &PORTAL), &PORTAL, graph(None));
    assert_eq!(released(ok), "synthetic-secret-portal-v1");
}

/// Disable control: map a missing path or version to an empty Released.
#[test]
fn v3_missing_credential_is_unavailable_not_empty() {
    let b = broker(seeded());
    let g = grant("wl-a", &SENTINEL);
    let o = rel(&b, &g, &SENTINEL, req(CredentialKind::Certificate, None));
    assert!(matches!(
        o,
        BrokerOutcome::Unavailable(UnavailableReason::NotFound)
    ));
    let o = rel(&b, &g, &SENTINEL, graph(Some(9)));
    assert!(matches!(
        o,
        BrokerOutcome::Unavailable(UnavailableReason::VersionNotFound)
    ));
}

/// Disable control: derive Debug on the secret wrapper without redaction.
#[test]
fn v4_secret_never_in_debug_display_audit() {
    let b = broker(seeded());
    let g = grant("wl-a", &SENTINEL);
    let o = rel(&b, &g, &SENTINEL, graph(None));
    let shown = format!("{o:?}");
    assert!(shown.contains("[redacted]"), "{shown}");
    assert!(!shown.contains("synthetic-secret"));
    let r = Redacted::new("synthetic-secret-x".to_string());
    assert_eq!(format!("{r}"), "[redacted]");
    assert_eq!(format!("{r:?}"), "[redacted]");
    let _ = rel(&b, &g, &SENTINEL, graph(Some(9)));
    for rec in b.audit().0.borrow().iter() {
        assert!(!format!("{rec:?}").contains("synthetic-secret"));
    }
    assert!(!format!("{g:?}").contains("synthetic-secret"));
}

/// Disable control: drop the label rule on the environment name.
#[test]
fn v4_dot_segments_are_refused() {
    let bad = Broker::new(
        "..",
        InMemoryProvider::new(),
        Sink::default(),
        MemoryLedger::new(),
    )
    .err();
    assert_eq!(bad, Some(RefusalReason::InvalidEnvironment));
    assert!(
        Broker::new(
            "lab",
            InMemoryProvider::new(),
            Sink::default(),
            MemoryLedger::new()
        )
        .is_ok()
    );
}

/// Disable control: remove ACT on tenant_credential from the analyst check (give analyst the grant).
#[test]
fn v6_human_session_yields_no_grant() {
    let r = CredentialGrant::authorize(&bind(&SENTINEL), &login("analyst-a"));
    assert_eq!(r.err(), Some(GrantRefusal::Denied));
    // An approver is a person too: approving does not make a grant.
    let r = CredentialGrant::authorize(&bind(&SENTINEL), &login("ok-a"));
    assert_eq!(r.err(), Some(GrantRefusal::Denied));
}

/// Disable control: remove the `plugged` check (the kernel would still deny, as Denied).
#[test]
fn v6_binding_without_credential_concept_yields_no_grant() {
    let r = CredentialGrant::authorize(&bind(&NO_CRED), &login("wl-a"));
    assert_eq!(r.err(), Some(GrantRefusal::NotPlugged));
}

/// Disable control: drop the label rule on the consumer name.
#[test]
fn v4_consumer_name_outside_the_label_rule_yields_no_grant() {
    const BAD: RbacPlug = RbacPlug {
        consumer: "../report-rs",
        ..SENTINEL
    };
    let r = CredentialGrant::authorize(&bind(&BAD), &login("wl-a"));
    assert_eq!(r.err(), Some(GrantRefusal::InvalidConsumer));
}

/// Disable control: map ProviderDown/Sealed to a Released value.
#[test]
fn v7_provider_down_fails_closed() {
    let g = grant("wl-a", &SENTINEL);
    let down = broker(seeded().with_down(true));
    assert!(matches!(
        rel(&down, &g, &SENTINEL, graph(None)),
        BrokerOutcome::Unavailable(UnavailableReason::ProviderDown)
    ));
    let sealed = broker(seeded().with_sealed(true));
    assert!(matches!(
        rel(&sealed, &g, &SENTINEL, graph(None)),
        BrokerOutcome::Unavailable(UnavailableReason::Sealed)
    ));
}

/// Disable control: add an env fallback to the crate source.
#[test]
fn v7_crate_has_no_env_access() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut seen = 0;
    for entry in std::fs::read_dir(dir).expect("src") {
        let path = entry.expect("entry").path();
        if path.extension().is_some_and(|e| e == "rs") {
            let text = std::fs::read_to_string(&path).expect("read");
            // Built at run time so this file's own text never matches itself.
            let a = ["std", "::", "env"].concat();
            let b = ["env", "::", "var"].concat();
            assert!(!text.contains(&a), "{path:?}");
            assert!(!text.contains(&b), "{path:?}");
            seen += 1;
        }
    }
    assert!(seen >= 5, "scanned {seen} files");
}

/// Disable control: skip `audit.record` on a path (counts would drop).
#[test]
fn audit_records_every_outcome() {
    let b = broker(seeded());
    let g = grant("wl-a", &SENTINEL);
    let _ = rel(&b, &g, &SENTINEL, graph(None));
    let _ = rel(&b, &g, &SENTINEL, graph(Some(9)));
    let _ = rel(&b, &g, &SENTINEL, req(CredentialKind::GraphApp, None));
    let stale = approve(
        "ok-a",
        &SENTINEL,
        CredentialKind::GraphApp,
        ApprovalUse::Once,
    );
    let _ = b.release(&g, &stale, graph(None), stale.expires_at());
    let recs = b.audit().0.borrow();
    assert_eq!(recs.len(), 4);
    assert_eq!(recs[0].outcome, OutcomeClass::Released);
    assert_eq!(recs[0].version, Some(2));
    assert_eq!(
        recs[1].outcome,
        OutcomeClass::Unavailable(UnavailableReason::VersionNotFound)
    );
    assert_eq!(
        recs[3].outcome,
        OutcomeClass::Refused(RefusalReason::ApprovalExpired)
    );
    assert!(recs.iter().all(|r| r.tenant == 1001 && r.subject == "wl-a"));
    assert!(recs.iter().all(|r| r.consumer == "sentinel-rs"));
    assert!(
        recs.iter()
            .all(|r| r.approver == "ok-a" && r.approver_auth_time == NOW - 60)
    );
    assert!(recs.iter().all(|r| r.run == run_digest()));
}

/// Disable control: make the provider ignore the requested version.
#[test]
fn released_values_differ_by_version() {
    let b = broker(seeded());
    let g = grant("wl-a", &SENTINEL);
    let v1 = released(rel(&b, &g, &SENTINEL, graph(Some(1))));
    let v2 = released(rel(&b, &g, &SENTINEL, graph(Some(2))));
    let latest = released(rel(&b, &g, &SENTINEL, graph(None)));
    assert_ne!(v1, v2);
    assert_eq!(latest, v2);
}

// ── Making an approval ────────────────────────────────────────────────────

fn try_approve(
    approver: &str,
    plug: &RbacPlug,
    s: ApprovalScope,
) -> Result<ReleaseApproval, ApprovalRefusal> {
    ReleaseApproval::authorize(
        &bind(plug),
        &login(approver),
        s,
        NOW,
        &ApprovalPolicy::STRICT,
    )
}

/// Disable control: drop the role check (an analyst or a workload could approve).
#[test]
fn a1_only_the_approver_role_can_approve() {
    let s = scope(CredentialKind::GraphApp, ApprovalUse::Once);
    assert!(try_approve("ok-a", &SENTINEL, s).is_ok());
    assert_eq!(
        try_approve("analyst-a", &SENTINEL, s).err(),
        Some(ApprovalRefusal::Denied)
    );
    assert_eq!(
        try_approve("wl-a", &SENTINEL, s).err(),
        Some(ApprovalRefusal::Denied)
    );
    assert_eq!(
        try_approve("ok-a", &NO_APPROVAL, s).err(),
        Some(ApprovalRefusal::NotPlugged)
    );
}

/// Disable control: drop the strength check (a password-only login could approve).
#[test]
fn a2_single_factor_cannot_approve() {
    let s = scope(CredentialKind::GraphApp, ApprovalUse::Once);
    assert_eq!(
        try_approve("nomfa-a", &SENTINEL, s).err(),
        Some(ApprovalRefusal::NotMultiFactor)
    );
}

/// Disable control: drop the freshness check (a three-hour-old login could approve).
#[test]
fn a3_mfa_must_be_recent_and_stated() {
    let s = scope(CredentialKind::GraphApp, ApprovalUse::Once);
    assert_eq!(
        try_approve("stale-a", &SENTINEL, s).err(),
        Some(ApprovalRefusal::AuthTooOld)
    );
    assert_eq!(
        try_approve("notime-a", &SENTINEL, s).err(),
        Some(ApprovalRefusal::AuthTimeMissing)
    );
    // The same stale login passes a policy that allows four hours: the check binds.
    let lax = ApprovalPolicy {
        max_auth_age_secs: 4 * 3600,
        ..ApprovalPolicy::STRICT
    };
    assert!(ReleaseApproval::authorize(&bind(&SENTINEL), &login("stale-a"), s, NOW, &lax).is_ok());
}

/// Disable control: drop the lifetime bound (a run approval could live a year).
#[test]
fn a4_lifetime_is_bounded_per_use() {
    let once_long = ApprovalScope {
        ttl_secs: 16 * 60,
        ..scope(CredentialKind::GraphApp, ApprovalUse::Once)
    };
    assert_eq!(
        try_approve("ok-a", &SENTINEL, once_long).err(),
        Some(ApprovalRefusal::InvalidLifetime)
    );
    // The same length is fine for a schedule.
    let sched = ApprovalScope {
        uses: ApprovalUse::Schedule,
        ..once_long
    };
    assert!(try_approve("ok-a", &SENTINEL, sched).is_ok());
    let sched_too_long = ApprovalScope {
        ttl_secs: 91 * 24 * 3600,
        ..sched
    };
    assert_eq!(
        try_approve("ok-a", &SENTINEL, sched_too_long).err(),
        Some(ApprovalRefusal::InvalidLifetime)
    );
    let zero = ApprovalScope {
        ttl_secs: 0,
        ..sched
    };
    assert_eq!(
        try_approve("ok-a", &SENTINEL, zero).err(),
        Some(ApprovalRefusal::InvalidLifetime)
    );
}

#[test]
fn a5_approval_ids_differ() {
    let s = scope(CredentialKind::GraphApp, ApprovalUse::Once);
    let a = try_approve("ok-a", &SENTINEL, s).unwrap();
    let b = try_approve("ok-a", &SENTINEL, s).unwrap();
    assert_ne!(a.id(), b.id());
}

// ── Releasing with an approval ────────────────────────────────────────────

/// Disable control: remove any one arm of `approval_mismatch`.
#[test]
fn r1_approval_must_match_tenant_consumer_kind_run_and_time() {
    let b = broker(seeded());
    let g = grant("wl-a", &SENTINEL);
    let sched = |who: &str, plug: &RbacPlug, kind| approve(who, plug, kind, ApprovalUse::Schedule);
    // Matching approval releases (the positive twin of every refusal below).
    let ok = sched("ok-a", &SENTINEL, CredentialKind::GraphApp);
    assert_eq!(
        released(b.release(&g, &ok, graph(None), NOW)),
        "synthetic-secret-A-v2"
    );
    // Another tenant's approver.
    let other = sched("ok-b", &SENTINEL, CredentialKind::GraphApp);
    assert_eq!(
        refused(b.release(&g, &other, graph(None), NOW)),
        RefusalReason::ApprovalTenantMismatch
    );
    // Another consumer.
    let portal = sched("ok-a", &PORTAL, CredentialKind::GraphApp);
    assert_eq!(
        refused(b.release(&g, &portal, graph(None), NOW)),
        RefusalReason::ApprovalConsumerMismatch
    );
    // Another kind.
    let cert = sched("ok-a", &SENTINEL, CredentialKind::Certificate);
    assert_eq!(
        refused(b.release(&g, &cert, graph(None), NOW)),
        RefusalReason::ApprovalKindMismatch
    );
    // Another script.
    let tampered = CredentialRequest {
        run: RunDigest::of(b"Get-SyntheticLicenses.ps1 v2"),
        ..graph(None)
    };
    assert_eq!(
        refused(b.release(&g, &ok, tampered, NOW)),
        RefusalReason::ApprovalRunMismatch
    );
    // Expired: the last valid second releases, the expiry second does not.
    assert!(matches!(
        b.release(&g, &ok, graph(None), ok.expires_at() - 1),
        BrokerOutcome::Released(_)
    ));
    assert_eq!(
        refused(b.release(&g, &ok, graph(None), ok.expires_at())),
        RefusalReason::ApprovalExpired
    );
}

/// Disable control: drop the self-approval check.
#[test]
fn r2_the_workload_cannot_approve_itself() {
    let b = broker(seeded());
    let g = grant("both-a", &SENTINEL);
    let own = approve(
        "both-a",
        &SENTINEL,
        CredentialKind::GraphApp,
        ApprovalUse::Once,
    );
    assert_eq!(
        refused(b.release(&g, &own, graph(None), NOW)),
        RefusalReason::SelfApproval
    );
    let other = approve(
        "ok-a",
        &SENTINEL,
        CredentialKind::GraphApp,
        ApprovalUse::Once,
    );
    assert!(matches!(
        b.release(&g, &other, graph(None), NOW),
        BrokerOutcome::Released(_)
    ));
}

/// One-admin mode: an approver may approve their own run, still with MFA,
/// still scoped, and the audit line says it was a one-person release.
/// Disable control: ignore the setting (the default refuses, so solo stays red).
#[test]
fn r8_admin_may_approve_own_run_when_enabled() {
    assert_eq!(broker(seeded()).separation(), Separation::TwoPerson);
    let b = broker(seeded()).with_separation(Separation::AdminMayApproveOwn);
    let g = grant("both-a", &SENTINEL);
    let own = approve(
        "both-a",
        &SENTINEL,
        CredentialKind::GraphApp,
        ApprovalUse::Once,
    );
    assert_eq!(
        released(b.release(&g, &own, graph(None), NOW)),
        "synthetic-secret-A-v2"
    );
    // Still one run: the same approval does not release again.
    assert_eq!(
        refused(b.release(&g, &own, graph(None), NOW)),
        RefusalReason::ApprovalSpent
    );
    // Still scoped: an own approval for another kind does not release.
    let cert = approve(
        "both-a",
        &SENTINEL,
        CredentialKind::Certificate,
        ApprovalUse::Once,
    );
    assert_eq!(
        refused(b.release(&g, &cert, graph(None), NOW)),
        RefusalReason::ApprovalKindMismatch
    );
    // Another person's approval is not marked as self-approved.
    let other = approve(
        "ok-a",
        &SENTINEL,
        CredentialKind::GraphApp,
        ApprovalUse::Once,
    );
    assert!(matches!(
        b.release(&g, &other, graph(None), NOW),
        BrokerOutcome::Released(_)
    ));
    let lines = b.audit().0.borrow();
    let flags: Vec<(OutcomeClass, bool)> =
        lines.iter().map(|r| (r.outcome, r.self_approved)).collect();
    assert_eq!(
        flags,
        vec![
            (OutcomeClass::Released, true),
            (OutcomeClass::Refused(RefusalReason::ApprovalSpent), true),
            (
                OutcomeClass::Refused(RefusalReason::ApprovalKindMismatch),
                true
            ),
            (OutcomeClass::Released, false),
        ]
    );
}

/// Disable control: skip `spend` (a run approval would release twice).
#[test]
fn r3_a_run_approval_releases_once_a_schedule_until_expiry() {
    let b = broker(seeded());
    let g = grant("wl-a", &SENTINEL);
    let once = approve(
        "ok-a",
        &SENTINEL,
        CredentialKind::GraphApp,
        ApprovalUse::Once,
    );
    assert!(matches!(
        b.release(&g, &once, graph(None), NOW),
        BrokerOutcome::Released(_)
    ));
    assert_eq!(
        refused(b.release(&g, &once, graph(None), NOW)),
        RefusalReason::ApprovalSpent
    );
    let sched = approve(
        "ok-a",
        &SENTINEL,
        CredentialKind::GraphApp,
        ApprovalUse::Schedule,
    );
    for t in [NOW, NOW + 100, NOW + 599] {
        assert!(matches!(
            b.release(&g, &sched, graph(None), t),
            BrokerOutcome::Released(_)
        ));
    }
}

/// Disable control: drop `unspend` (a provider outage would burn the approval).
#[test]
fn r4_a_failed_release_does_not_spend_the_approval() {
    let g = grant("wl-a", &SENTINEL);
    let once = approve(
        "ok-a",
        &SENTINEL,
        CredentialKind::GraphApp,
        ApprovalUse::Once,
    );
    let b = broker(seeded());
    assert!(matches!(
        b.release(&g, &once, graph(Some(9)), NOW),
        BrokerOutcome::Unavailable(UnavailableReason::VersionNotFound)
    ));
    assert!(matches!(
        b.release(&g, &once, graph(None), NOW),
        BrokerOutcome::Released(_)
    ));
}

/// An audit sink that can be switched off.
#[derive(Default)]
struct Flaky(std::cell::Cell<bool>);
impl AuditSink for Flaky {
    fn record(&self, _r: AccessRecord) -> Result<(), AuditError> {
        if self.0.get() {
            Err(AuditError)
        } else {
            Ok(())
        }
    }
}

/// Disable control: return the material when `record` fails; or drop `unspend`
/// on that path (the approval would be burnt by a release nobody received).
#[test]
fn r5_no_audit_no_secret() {
    let b =
        Broker::new("lab", seeded(), Flaky::default(), MemoryLedger::new()).expect("environment");
    let g = grant("wl-a", &SENTINEL);
    let once = approve(
        "ok-a",
        &SENTINEL,
        CredentialKind::GraphApp,
        ApprovalUse::Once,
    );
    b.audit().0.set(true);
    assert!(matches!(
        b.release(&g, &once, graph(None), NOW),
        BrokerOutcome::Unavailable(UnavailableReason::AuditUnavailable)
    ));
    // The provider was asked, so the withholding is the broker's, not a miss.
    assert_eq!(b.provider().calls().len(), 1);
    // Audit back: the same one-run approval still releases, exactly once.
    b.audit().0.set(false);
    assert!(matches!(
        b.release(&g, &once, graph(None), NOW),
        BrokerOutcome::Released(_)
    ));
    assert_eq!(
        refused(b.release(&g, &once, graph(None), NOW)),
        RefusalReason::ApprovalSpent
    );
}

/// Disable control: give each broker its own ledger instead of the shared one
/// (a copied one-run approval would release once per broker).
#[test]
fn r6_one_run_approval_is_spent_across_brokers_sharing_a_ledger() {
    let ledger = MemoryLedger::new();
    let first = Broker::new("lab", seeded(), Sink::default(), ledger.clone()).expect("environment");
    let second =
        Broker::new("lab", seeded(), Sink::default(), ledger.clone()).expect("environment");
    let g = grant("wl-a", &SENTINEL);
    let once = approve(
        "ok-a",
        &SENTINEL,
        CredentialKind::GraphApp,
        ApprovalUse::Once,
    );
    let copy = once.clone();
    assert!(matches!(
        first.release(&g, &once, graph(None), NOW),
        BrokerOutcome::Released(_)
    ));
    assert_eq!(
        refused(second.release(&g, &copy, graph(None), NOW)),
        RefusalReason::ApprovalSpent
    );
    // A broker rebuilt on the same ledger (a restart with a durable ledger)
    // refuses it too.
    let rebuilt = Broker::new("lab", seeded(), Sink::default(), ledger).expect("environment");
    assert_eq!(
        refused(rebuilt.release(&g, &copy, graph(None), NOW)),
        RefusalReason::ApprovalSpent
    );
}

struct DeadLedger;
impl ogar_secrets::ApprovalLedger for DeadLedger {
    fn spend(&self, _id: [u8; 16], _expires_at: u64) -> Spend {
        Spend::Unavailable
    }
    fn unspend(&self, _id: [u8; 16]) {}
}

/// Disable control: treat `Spend::Unavailable` as `Fresh`.
#[test]
fn r7_an_unreachable_ledger_fails_closed_for_one_run_approvals() {
    let b = Broker::new("lab", seeded(), Sink::default(), DeadLedger).expect("environment");
    let g = grant("wl-a", &SENTINEL);
    let once = approve(
        "ok-a",
        &SENTINEL,
        CredentialKind::GraphApp,
        ApprovalUse::Once,
    );
    assert!(matches!(
        b.release(&g, &once, graph(None), NOW),
        BrokerOutcome::Unavailable(UnavailableReason::LedgerUnavailable)
    ));
    assert!(b.provider().calls().is_empty());
    // A schedule approval does not consult the ledger.
    let sched = approve(
        "ok-a",
        &SENTINEL,
        CredentialKind::GraphApp,
        ApprovalUse::Schedule,
    );
    assert!(matches!(
        b.release(&g, &sched, graph(None), NOW),
        BrokerOutcome::Released(_)
    ));
}
