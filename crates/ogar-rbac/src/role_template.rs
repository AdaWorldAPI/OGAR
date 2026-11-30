//! Role templates: which groups a declared assignment wants, and what a
//! declared lifecycle event (joiner, mover, leaver, re-entry) would change.
//!
//! The policy is an append-only log in the shape of
//! [`crate::group_policy::GroupRolePolicy`]: a version per change, provenance
//! per change, `as_of` replay. A template requires groups, inherits from
//! parent templates and may remove inherited groups. Resolution is
//! deterministic; a group one assigned template wants and an unrelated one
//! excludes is a [`Conflict`] and is neither added nor removed.
//!
//! The evaluators are pure. They take the observed memberships from the
//! caller, keep nothing, and make no claim on evidence that is not
//! [`Evidence::Full`]. A user with no declared assignment is never read as a
//! leaver, and a disabled account is not a leaver either: only a declared
//! [`LifecycleEvent::Leaver`] with evidence is.
//!
//! [`RoleTemplates::preview`] and [`RoleTemplates::lifecycle`] are reached
//! only through a [`PolicyPlug`] carrying [`PREVIEW_ROLE_TEMPLATE`] and
//! [`PREVIEW_LIFECYCLE`].

use crate::group_policy::GrantProvenance;
use crate::plug::{NotPlugged, PREVIEW_LIFECYCLE, PREVIEW_ROLE_TEMPLATE, PolicyPlug};
use ogar_dir_core::Guid128;
use std::collections::{BTreeMap, BTreeSet};

// ---------------------------------------------------------------------------------------
// Templates and their versioned policy
// ---------------------------------------------------------------------------------------

/// A template's policy key, e.g. `"employee"`. Never PII.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TemplateId(pub &'static str);

/// One role template: the groups it requires, what it inherits and what it removes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleTemplate {
    /// Policy key.
    pub id: TemplateId,
    /// Templates this one inherits from.
    pub parents: Vec<TemplateId>,
    /// Groups this template requires.
    pub grants: Vec<Guid128>,
    /// Inherited groups this template removes.
    pub excludes: Vec<Guid128>,
}

/// A version of the template policy: the number of changes applied. `TemplateVersion(0)` is the
/// empty policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TemplateVersion(pub u64);

/// One change to the policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TemplateChange {
    /// Define a template; an id already defined is REPLACED (a new version, never an edit of
    /// an old entry).
    Define(RoleTemplate),
    /// Retire a template.
    Retire(TemplateId),
}

/// A change as recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateEntry {
    /// The version this change produced.
    pub version: TemplateVersion,
    /// The change.
    pub change: TemplateChange,
    /// Who made it, why and when.
    pub provenance: GrantProvenance,
}

/// Why a policy change or read was refused. Nothing is recorded for a refused change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TemplateError {
    /// The policy has no such version.
    UnknownVersion(TemplateVersion),
    /// A retirement names a template the policy does not hold.
    UnknownTemplate(TemplateId),
    /// A definition whose parents lead back to the template itself.
    Cycle(TemplateId),
    /// A grant or exclude names the all-zero GUID, which means "absent".
    AbsentGroup,
}

/// The policy at one version: the templates in force.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TemplateSet {
    templates: BTreeMap<TemplateId, RoleTemplate>,
    /// Every group a template named at this version or before, including templates since
    /// redefined or retired. A group the policy once granted stays managed, so dropping it
    /// from the policy revokes it instead of leaving it held and unmanaged.
    managed: BTreeSet<Guid128>,
}

/// The append-only template policy.
#[derive(Clone, Debug, Default)]
pub struct TemplatePolicy {
    entries: Vec<TemplateEntry>,
}

impl TemplatePolicy {
    /// The empty policy.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The latest version (the number of entries).
    #[must_use]
    pub fn head(&self) -> TemplateVersion {
        TemplateVersion(self.entries.len() as u64)
    }

    /// Every change, in version order.
    #[must_use]
    pub fn history(&self) -> &[TemplateEntry] {
        &self.entries
    }

    /// Record `change` as the next version.
    ///
    /// # Errors
    ///
    /// [`TemplateError::AbsentGroup`] when a grant or exclude is the all-zero GUID;
    /// [`TemplateError::UnknownTemplate`] when a retirement names a template that is not in
    /// force at the head.
    pub fn apply(
        &mut self,
        change: TemplateChange,
        provenance: GrantProvenance,
    ) -> Result<TemplateVersion, TemplateError> {
        match &change {
            TemplateChange::Define(t) => {
                if t.grants.iter().chain(&t.excludes).any(Guid128::is_nil) {
                    return Err(TemplateError::AbsentGroup);
                }
                // Every recorded head is acyclic, so a cycle after this write runs through
                // `t`: refuse it when `t`'s parents lead back to `t`.
                let mut head = self.as_of(self.head())?;
                head.templates.insert(t.id, t.clone());
                if head.reaches(&t.parents, t.id) {
                    return Err(TemplateError::Cycle(t.id));
                }
            }
            TemplateChange::Retire(id) => {
                let head = self.as_of(self.head())?;
                if !head.templates.contains_key(id) {
                    return Err(TemplateError::UnknownTemplate(*id));
                }
            }
        }
        let version = TemplateVersion(self.entries.len() as u64 + 1);
        self.entries.push(TemplateEntry {
            version,
            change,
            provenance,
        });
        Ok(version)
    }

    /// The policy as of `v`, replayed from the log.
    ///
    /// # Errors
    ///
    /// [`TemplateError::UnknownVersion`] past [`Self::head`].
    pub fn as_of(&self, v: TemplateVersion) -> Result<TemplateSet, TemplateError> {
        let n = usize::try_from(v.0)
            .ok()
            .filter(|&n| n <= self.entries.len())
            .ok_or(TemplateError::UnknownVersion(v))?;
        let mut set = TemplateSet::default();
        for e in self.entries.iter().take(n) {
            match &e.change {
                TemplateChange::Define(t) => {
                    set.managed
                        .extend(t.grants.iter().chain(&t.excludes).copied());
                    set.templates.insert(t.id, t.clone());
                }
                TemplateChange::Retire(id) => {
                    set.templates.remove(id);
                }
            }
        }
        Ok(set)
    }
}

// ---------------------------------------------------------------------------------------
// Resolution: deterministic, with explicit conflicts
// ---------------------------------------------------------------------------------------

/// Why a set of assigned templates did not resolve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolveError {
    /// A parent chain returns to a template already on it.
    Cycle(TemplateId),
    /// An assigned template or a parent is not defined at this version.
    Unknown(TemplateId),
}

/// A group one assigned template wants and an unrelated one excludes. No winner is chosen:
/// the group is neither added nor removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    /// The group.
    pub group: Guid128,
    /// Assigned templates that have it in their effective set, sorted.
    pub wants: Vec<TemplateId>,
    /// Assigned templates that exclude it without having it, sorted.
    pub excludes: Vec<TemplateId>,
}

/// The outcome of resolving a user's assigned templates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolution {
    /// Groups the user should hold (conflicted groups excluded).
    pub desired: BTreeSet<Guid128>,
    /// Every group any template named at this policy version or before, including
    /// templates since redefined or retired. Groups outside it are never touched.
    pub managed: BTreeSet<Guid128>,
    /// Conflicts, sorted by group.
    pub conflicts: Vec<Conflict>,
    /// Which assigned template(s) want each desired group, sorted.
    pub via: BTreeMap<Guid128, Vec<TemplateId>>,
}

impl TemplateSet {
    /// The template in force under `id`.
    #[must_use]
    pub fn get(&self, id: &TemplateId) -> Option<&RoleTemplate> {
        self.templates.get(id)
    }

    /// The template ids in force, sorted.
    #[must_use]
    pub fn ids(&self) -> Vec<TemplateId> {
        self.templates.keys().copied().collect()
    }

    /// Whether `target` is among `from` or their ancestors.
    fn reaches(&self, from: &[TemplateId], target: TemplateId) -> bool {
        let mut seen = BTreeSet::new();
        let mut todo: Vec<TemplateId> = from.to_vec();
        while let Some(x) = todo.pop() {
            if x == target {
                return true;
            }
            if seen.insert(x)
                && let Some(tpl) = self.templates.get(&x)
            {
                todo.extend(tpl.parents.iter().copied());
            }
        }
        false
    }

    /// `t` plus all of its ancestors (templates not defined are skipped; `effective` has
    /// already refused those).
    fn closure(&self, t: TemplateId) -> BTreeSet<TemplateId> {
        let mut out = BTreeSet::new();
        let mut todo = vec![t];
        while let Some(x) = todo.pop() {
            if !out.insert(x) {
                continue;
            }
            if let Some(tpl) = self.templates.get(&x) {
                todo.extend(tpl.parents.iter().copied());
            }
        }
        out
    }

    /// `(grants(t) ∪ ⋃ effective(parent)) \ excludes(t)`, parents in sorted id order. The
    /// result is a set, so order cannot change it.
    fn effective(
        &self,
        id: TemplateId,
        stack: &mut Vec<TemplateId>,
        memo: &mut BTreeMap<TemplateId, BTreeSet<Guid128>>,
    ) -> Result<BTreeSet<Guid128>, ResolveError> {
        if let Some(done) = memo.get(&id) {
            return Ok(done.clone());
        }
        if stack.contains(&id) {
            return Err(ResolveError::Cycle(id));
        }
        let t = self.templates.get(&id).ok_or(ResolveError::Unknown(id))?;
        stack.push(id);
        let mut parents = t.parents.clone();
        parents.sort();
        parents.dedup();
        let mut set: BTreeSet<Guid128> = BTreeSet::new();
        for p in parents {
            set.extend(self.effective(p, stack, memo)?);
        }
        set.extend(t.grants.iter().copied());
        for x in &t.excludes {
            set.remove(x);
        }
        stack.pop();
        memo.insert(id, set.clone());
        Ok(set)
    }

    /// Resolve the templates assigned to one user.
    ///
    /// # Errors
    ///
    /// [`ResolveError::Cycle`] on a parent cycle, [`ResolveError::Unknown`] on an assigned
    /// template or a parent that is not defined.
    pub fn resolve(&self, assigned: &[TemplateId]) -> Result<Resolution, ResolveError> {
        let mut assigned: Vec<TemplateId> = assigned.to_vec();
        assigned.sort();
        assigned.dedup();

        let mut memo: BTreeMap<TemplateId, BTreeSet<Guid128>> = BTreeMap::new();
        let mut effective: BTreeMap<TemplateId, BTreeSet<Guid128>> = BTreeMap::new();
        let mut closure: BTreeMap<TemplateId, BTreeSet<TemplateId>> = BTreeMap::new();
        for &t in &assigned {
            let e = self.effective(t, &mut Vec::new(), &mut memo)?;
            effective.insert(t, e);
            closure.insert(t, self.closure(t));
        }

        // Conflicts: `t` wants g; an unrelated `u` excludes g in its closure and lacks it.
        let mut found: BTreeMap<Guid128, (BTreeSet<TemplateId>, BTreeSet<TemplateId>)> =
            BTreeMap::new();
        for &t in &assigned {
            for &u in &assigned {
                if t == u || closure[&u].contains(&t) || closure[&t].contains(&u) {
                    continue;
                }
                for g in &effective[&t] {
                    if effective[&u].contains(g) {
                        continue;
                    }
                    let excluded = closure[&u].iter().any(|x| {
                        self.templates
                            .get(x)
                            .is_some_and(|tpl| tpl.excludes.contains(g))
                    });
                    if excluded {
                        let entry = found.entry(*g).or_default();
                        entry.0.insert(t);
                        entry.1.insert(u);
                    }
                }
            }
        }
        let conflicts: Vec<Conflict> = found
            .into_iter()
            .map(|(group, (_, excludes))| Conflict {
                group,
                // Every assigned template that wants the group, related ones included; the
                // unrelated pair above only decides THAT there is a conflict.
                wants: assigned
                    .iter()
                    .copied()
                    .filter(|t| effective[t].contains(&group))
                    .collect(),
                excludes: excludes.into_iter().collect(),
            })
            .collect();
        let conflicted: BTreeSet<Guid128> = conflicts.iter().map(|c| c.group).collect();

        let mut desired: BTreeSet<Guid128> = BTreeSet::new();
        for e in effective.values() {
            desired.extend(e.iter().copied());
        }
        desired.retain(|g| !conflicted.contains(g));

        let mut via: BTreeMap<Guid128, Vec<TemplateId>> = BTreeMap::new();
        for g in &desired {
            let who: Vec<TemplateId> = assigned
                .iter()
                .copied()
                .filter(|t| effective[t].contains(g))
                .collect();
            via.insert(*g, who);
        }

        let managed = self.managed.clone();

        Ok(Resolution {
            desired,
            managed,
            conflicts,
            via,
        })
    }
}

// ---------------------------------------------------------------------------------------
// The preview
// ---------------------------------------------------------------------------------------

/// What HR (or whoever declares) says a user is: the assigned templates and who said so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assignment {
    /// The user.
    pub user: Guid128,
    /// Assigned template ids.
    pub templates: Vec<TemplateId>,
    /// Who declared it.
    pub declared_by: String,
}

/// How complete the observation is. Anything but `Full` makes no claim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Evidence {
    /// The whole population was read.
    Full,
    /// Part of it was read (reason class).
    Partial(String),
    /// Nothing usable was read (error class).
    Failed(String),
}

/// The state of one group for the selected user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupState {
    /// Desired and held.
    Keep,
    /// Desired and not held.
    Add,
    /// Managed, not desired, held.
    Remove,
    /// Wanted by one template and excluded by an unrelated one: no change either way.
    Conflict,
    /// Held, and no template names it: never touched.
    Unmanaged,
}

/// One row of the preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupRow {
    /// The group.
    pub group: Guid128,
    /// Its state.
    pub state: GroupState,
    /// The assigned template(s) behind it (the wanting ones for a conflict).
    pub via: Vec<TemplateId>,
}

/// Which observation a preview was computed against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceStamp {
    /// The source, e.g. `"fixture"`.
    pub source_id: String,
    /// Its revision.
    pub revision: u64,
}

/// One proposed membership change. Derived `Ord` sorts all removes, then all adds, each by
/// group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Proposed {
    /// The user leaves this group.
    Remove(Guid128),
    /// The user joins this group.
    Add(Guid128),
}

/// The preview of one user's desired memberships against the observed ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    /// The policy version it was computed at.
    pub policy: TemplateVersion,
    /// Which observation it was computed against.
    pub source: SourceStamp,
    /// The user.
    pub user: Guid128,
    /// The groups the declared assignment wants (conflicted groups excluded).
    pub desired: BTreeSet<Guid128>,
    /// Sorted by group: desired groups, managed groups held, conflicts, unmanaged groups
    /// held.
    pub rows: Vec<GroupRow>,
    /// desired − observed (Add); managed ∩ observed − desired − conflicts (Remove). Sorted.
    pub proposed: Vec<Proposed>,
    /// Conflicts, sorted by group.
    pub conflicts: Vec<Conflict>,
}

/// Why no preview was made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewRefusal {
    /// The evidence is not `Full`: no claim is made.
    InsufficientEvidence(String),
    /// No declared assignment for this user: NOT a leaver, NOT "remove all".
    NoDeclaredAssignment,
    /// The policy refused the version.
    Policy(TemplateError),
    /// The assigned templates did not resolve.
    Resolve(ResolveError),
}

/// Anything but `Full` evidence makes no claim.
fn require_full(evidence: &Evidence) -> Result<(), PreviewRefusal> {
    match evidence {
        Evidence::Full => Ok(()),
        Evidence::Partial(r) => Err(PreviewRefusal::InsufficientEvidence(format!(
            "partial: {r}"
        ))),
        Evidence::Failed(r) => Err(PreviewRefusal::InsufficientEvidence(format!("failed: {r}"))),
    }
}

/// Preview one user's desired memberships at policy version `at`. `observed` is the user's
/// current group memberships, supplied by the caller.
///
/// Checks, in order: evidence, assignment (one declared for another user is none), policy
/// version, resolution.
///
/// # Errors
///
/// See [`PreviewRefusal`].
fn preview(
    policy: &TemplatePolicy,
    at: TemplateVersion,
    assignment: Option<&Assignment>,
    user: Guid128,
    observed: &BTreeSet<Guid128>,
    source: SourceStamp,
    evidence: Evidence,
) -> Result<Preview, PreviewRefusal> {
    require_full(&evidence)?;
    let assignment = match assignment {
        Some(a) if a.user == user => a,
        _ => return Err(PreviewRefusal::NoDeclaredAssignment),
    };
    let set = policy.as_of(at).map_err(PreviewRefusal::Policy)?;
    let res = set
        .resolve(&assignment.templates)
        .map_err(PreviewRefusal::Resolve)?;
    let conflicted: BTreeSet<Guid128> = res.conflicts.iter().map(|c| c.group).collect();

    let mut proposed: Vec<Proposed> = Vec::new();
    for g in res.desired.iter().filter(|g| !observed.contains(g)) {
        proposed.push(Proposed::Add(*g));
    }
    for g in observed {
        if res.managed.contains(g) && !res.desired.contains(g) && !conflicted.contains(g) {
            proposed.push(Proposed::Remove(*g));
        }
    }
    proposed.sort();

    let mut rows: BTreeMap<Guid128, GroupRow> = BTreeMap::new();
    for g in &res.desired {
        rows.insert(
            *g,
            GroupRow {
                group: *g,
                state: if observed.contains(g) {
                    GroupState::Keep
                } else {
                    GroupState::Add
                },
                via: res.via.get(g).cloned().unwrap_or_default(),
            },
        );
    }
    for c in &res.conflicts {
        rows.insert(
            c.group,
            GroupRow {
                group: c.group,
                state: GroupState::Conflict,
                via: c.wants.clone(),
            },
        );
    }
    for g in observed {
        rows.entry(*g).or_insert_with(|| GroupRow {
            group: *g,
            state: if res.managed.contains(g) {
                GroupState::Remove
            } else {
                GroupState::Unmanaged
            },
            via: Vec::new(),
        });
    }

    Ok(Preview {
        policy: at,
        source,
        user,
        desired: res.desired.clone(),
        rows: rows.into_values().collect(),
        proposed,
        conflicts: res.conflicts,
    })
}

// ---------------------------------------------------------------------------------------
// Declared lifecycle events (joiner / mover / leaver / re-entry): pure previews
// ---------------------------------------------------------------------------------------

/// A declared lifecycle event. Declared by HR (or whoever `declared_by` names), never
/// inferred from `accountEnabled`, OU placement or missing data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LifecycleEvent {
    /// A new user is assigned these templates.
    Joiner {
        /// The templates assigned.
        templates: Vec<TemplateId>,
    },
    /// An assigned user moves to these templates (from = the current assignment).
    Mover {
        /// The templates moved to.
        to: Vec<TemplateId>,
    },
    /// The user leaves. Empty evidence is refused.
    Leaver {
        /// The HR record id.
        evidence: String,
    },
    /// Like a joiner, but after a recorded leaver.
    ReEntry {
        /// The templates assigned.
        templates: Vec<TemplateId>,
    },
}

/// A lifecycle event as declared, for one user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaredEvent {
    /// The user it concerns.
    pub user: Guid128,
    /// The event.
    pub event: LifecycleEvent,
    /// Who declared it.
    pub declared_by: String,
}

/// The effect of one declared event: the current assignment against the one the event produces,
/// both read against the SAME observed set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LifecyclePreview {
    /// The event.
    pub event: LifecycleEvent,
    /// The current assignment's preview; `None` for a joiner or re-entry without one.
    pub before: Option<Preview>,
    /// The assignment the event produces.
    pub after: Preview,
    /// `after.desired − before.desired`, sorted.
    pub desired_added: Vec<Guid128>,
    /// `before.desired − after.desired`, sorted.
    pub desired_removed: Vec<Guid128>,
    /// Why the current assignment had no preview, when it names a template the policy no
    /// longer holds (retired, or never defined at this version). The event is still
    /// previewed: a leaver or mover is never blocked by a retired template.
    pub before_refusal: Option<PreviewRefusal>,
}

/// Why no lifecycle preview was made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LifecycleRefusal {
    /// The underlying preview refused.
    Preview(PreviewRefusal),
    /// A leaver without HR evidence (empty or blank).
    LeaverWithoutEvidence,
    /// A mover with nothing to move from: it is a joiner.
    MoverWithoutAssignment,
    /// A joiner for a user who already has a declared assignment: it is a mover.
    JoinerAlreadyAssigned,
    /// The event is declared for a different user than the one asked about.
    EventForAnotherUser,
}

/// Preview one declared lifecycle event against the observed memberships.
///
/// Checks, in order: evidence, event user, the event's own preconditions, then the previews
/// (`before` from `current`, `after` from the assignment the event produces). A `current`
/// assignment declared for another user is none. A leaver's `after` is an EMPTY assignment
/// (declared: no templates), so every managed held group is proposed for removal and unmanaged
/// groups stay. A re-entry is accepted with no current assignment or an empty one (the
/// leaver's), and refused with a non-empty one.
///
/// # Errors
///
/// See [`LifecycleRefusal`].
#[allow(clippy::too_many_arguments)]
fn lifecycle(
    policy: &TemplatePolicy,
    at: TemplateVersion,
    current: Option<&Assignment>,
    declared: &DeclaredEvent,
    user: Guid128,
    observed: &BTreeSet<Guid128>,
    source: SourceStamp,
    evidence: Evidence,
) -> Result<LifecyclePreview, LifecycleRefusal> {
    require_full(&evidence).map_err(LifecycleRefusal::Preview)?;
    if declared.user != user {
        return Err(LifecycleRefusal::EventForAnotherUser);
    }
    let current = current.filter(|a| a.user == user);

    let target: Vec<TemplateId> = match &declared.event {
        LifecycleEvent::Joiner { templates } => {
            if current.is_some() {
                return Err(LifecycleRefusal::JoinerAlreadyAssigned);
            }
            templates.clone()
        }
        LifecycleEvent::ReEntry { templates } => {
            if current.is_some_and(|a| !a.templates.is_empty()) {
                return Err(LifecycleRefusal::JoinerAlreadyAssigned);
            }
            templates.clone()
        }
        LifecycleEvent::Mover { to } => {
            if current.is_none() {
                return Err(LifecycleRefusal::MoverWithoutAssignment);
            }
            to.clone()
        }
        LifecycleEvent::Leaver { evidence } => {
            if evidence.trim().is_empty() {
                return Err(LifecycleRefusal::LeaverWithoutEvidence);
            }
            Vec::new()
        }
    };

    let (before, before_refusal) = match current {
        Some(a) => match preview(
            policy,
            at,
            Some(a),
            user,
            observed,
            source.clone(),
            evidence.clone(),
        ) {
            Ok(p) => (Some(p), None),
            Err(r @ PreviewRefusal::Resolve(ResolveError::Unknown(_))) => (None, Some(r)),
            Err(r) => return Err(LifecycleRefusal::Preview(r)),
        },
        None => (None, None),
    };
    let produced = Assignment {
        user,
        templates: target,
        declared_by: declared.declared_by.clone(),
    };
    let after = preview(
        policy,
        at,
        Some(&produced),
        user,
        observed,
        source,
        evidence,
    )
    .map_err(LifecycleRefusal::Preview)?;

    let empty = BTreeSet::new();
    let before_desired = before.as_ref().map_or(&empty, |b| &b.desired);
    let desired_added: Vec<Guid128> = after.desired.difference(before_desired).copied().collect();
    let desired_removed: Vec<Guid128> =
        before_desired.difference(&after.desired).copied().collect();

    Ok(LifecyclePreview {
        event: declared.event.clone(),
        before,
        after,
        desired_added,
        desired_removed,
        before_refusal,
    })
}

// ---------------------------------------------------------------------------------------
// The plugged evaluator
// ---------------------------------------------------------------------------------------

/// The role-template evaluators, bound to a green activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleTemplates {
    _plugged: (),
}

impl RoleTemplates {
    /// The evaluators, for a consumer that plugged them.
    ///
    /// # Errors
    ///
    /// [`NotPlugged`] when `plug` lacks [`PREVIEW_ROLE_TEMPLATE`] or
    /// [`PREVIEW_LIFECYCLE`].
    pub fn new(plug: &PolicyPlug) -> Result<Self, NotPlugged> {
        plug.require(&[PREVIEW_ROLE_TEMPLATE, PREVIEW_LIFECYCLE])?;
        Ok(Self { _plugged: () })
    }

    /// Preview one user's desired memberships at policy version `at`.
    /// `observed` is the user's current group memberships, supplied by the
    /// caller.
    ///
    /// Checks, in order: evidence, assignment (one declared for another user
    /// is none), policy version, resolution.
    ///
    /// # Errors
    ///
    /// See [`PreviewRefusal`].
    #[allow(clippy::too_many_arguments)]
    pub fn preview(
        &self,
        policy: &TemplatePolicy,
        at: TemplateVersion,
        assignment: Option<&Assignment>,
        user: Guid128,
        observed: &BTreeSet<Guid128>,
        source: SourceStamp,
        evidence: Evidence,
    ) -> Result<Preview, PreviewRefusal> {
        preview(policy, at, assignment, user, observed, source, evidence)
    }

    /// Preview one declared lifecycle event against the observed
    /// memberships. See the module docs for the checks.
    ///
    /// # Errors
    ///
    /// See [`LifecycleRefusal`].
    #[allow(clippy::too_many_arguments)]
    pub fn lifecycle(
        &self,
        policy: &TemplatePolicy,
        at: TemplateVersion,
        current: Option<&Assignment>,
        declared: &DeclaredEvent,
        user: Guid128,
        observed: &BTreeSet<Guid128>,
        source: SourceStamp,
        evidence: Evidence,
    ) -> Result<LifecyclePreview, LifecycleRefusal> {
        lifecycle(
            policy, at, current, declared, user, observed, source, evidence,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plug::tests::{CEILING_PLUG, TEMPLATE_PLUG};

    const fn g(n: u8) -> Guid128 {
        Guid128([0x1a, 0, 0, 0, 0, 0, 0x40, 0, 0x80, 0, 0, 0, 0, 0, 0, n])
    }

    const ALL_STAFF: Guid128 = g(0x31);
    const DESK: Guid128 = g(0x32);
    const TICKETS: Guid128 = g(0x33);
    const CLOUD: Guid128 = g(0x34);
    const CLOUD_ADMIN: Guid128 = g(0x35);
    const UNMANAGED: Guid128 = g(0x36);
    const U1: Guid128 = g(0x41);
    const U2: Guid128 = g(0x42);

    const EMPLOYEE: TemplateId = TemplateId("employee");
    const HELPDESK: TemplateId = TemplateId("helpdesk");
    const ENGINEER: TemplateId = TemplateId("engineer");

    fn prov(n: i64) -> GrantProvenance {
        GrantProvenance {
            by: "test".into(),
            evidence: "test".into(),
            at_ms: n,
        }
    }

    fn policy() -> TemplatePolicy {
        let mut p = TemplatePolicy::new();
        for (n, t) in [
            RoleTemplate {
                id: EMPLOYEE,
                parents: vec![],
                grants: vec![ALL_STAFF],
                excludes: vec![],
            },
            RoleTemplate {
                id: HELPDESK,
                parents: vec![EMPLOYEE],
                grants: vec![DESK, TICKETS],
                excludes: vec![],
            },
            RoleTemplate {
                id: ENGINEER,
                parents: vec![EMPLOYEE],
                grants: vec![CLOUD, CLOUD_ADMIN],
                excludes: vec![TICKETS],
            },
        ]
        .into_iter()
        .enumerate()
        {
            p.apply(TemplateChange::Define(t), prov(n as i64)).unwrap();
        }
        p
    }

    fn templates() -> RoleTemplates {
        RoleTemplates::new(&PolicyPlug::activate(&TEMPLATE_PLUG).unwrap()).unwrap()
    }

    fn stamp() -> SourceStamp {
        SourceStamp {
            source_id: "test".into(),
            revision: 1,
        }
    }

    fn set(gs: &[Guid128]) -> BTreeSet<Guid128> {
        gs.iter().copied().collect()
    }

    fn assigned(user: Guid128, ts: &[TemplateId]) -> Assignment {
        Assignment {
            user,
            templates: ts.to_vec(),
            declared_by: "test".into(),
        }
    }

    #[test]
    fn the_evaluators_need_their_plug() {
        let ceiling_only = PolicyPlug::activate(&CEILING_PLUG).unwrap();
        assert_eq!(
            RoleTemplates::new(&ceiling_only),
            Err(NotPlugged {
                capability: PREVIEW_ROLE_TEMPLATE
            })
        );
    }

    #[test]
    fn inheritance_and_excludes_resolve() {
        let s = policy().as_of(TemplateVersion(3)).unwrap();
        let r = s.resolve(&[ENGINEER]).unwrap();
        assert_eq!(r.desired, set(&[ALL_STAFF, CLOUD, CLOUD_ADMIN]));
        assert!(r.managed.contains(&TICKETS));
        assert!(r.conflicts.is_empty());
    }

    #[test]
    fn an_unrelated_exclude_is_a_conflict_not_a_winner() {
        let s = policy().as_of(TemplateVersion(3)).unwrap();
        let r = s.resolve(&[HELPDESK, ENGINEER]).unwrap();
        assert_eq!(
            r.conflicts,
            vec![Conflict {
                group: TICKETS,
                wants: vec![HELPDESK],
                excludes: vec![ENGINEER],
            }]
        );
        assert!(!r.desired.contains(&TICKETS));
    }

    #[test]
    fn a_parent_cycle_is_refused() {
        let mut p = TemplatePolicy::new();
        let def = |id, parent| {
            TemplateChange::Define(RoleTemplate {
                id,
                parents: vec![parent],
                grants: vec![ALL_STAFF],
                excludes: vec![],
            })
        };
        let (a, b) = (TemplateId("a"), TemplateId("b"));
        // `a`'s parent `b` is not defined yet: resolving `a` reports it unknown.
        p.apply(def(a, b), prov(0)).unwrap();
        assert_eq!(
            p.as_of(p.head()).unwrap().resolve(&[a]),
            Err(ResolveError::Unknown(b))
        );
        // Defining `b` under `a` would close the cycle, so the write is refused.
        assert_eq!(p.apply(def(b, a), prov(1)), Err(TemplateError::Cycle(b)));
        // A self-parent is the shortest cycle.
        assert_eq!(p.apply(def(b, b), prov(2)), Err(TemplateError::Cycle(b)));
        assert_eq!(p.head(), TemplateVersion(1));
    }

    #[test]
    fn a_preview_adds_removes_and_leaves_unmanaged_groups_alone() {
        let observed = set(&[ALL_STAFF, DESK, TICKETS, UNMANAGED]);
        let p = templates()
            .preview(
                &policy(),
                TemplateVersion(3),
                Some(&assigned(U1, &[ENGINEER])),
                U1,
                &observed,
                stamp(),
                Evidence::Full,
            )
            .unwrap();
        assert_eq!(
            p.proposed,
            vec![
                Proposed::Remove(DESK),
                Proposed::Remove(TICKETS),
                Proposed::Add(CLOUD),
                Proposed::Add(CLOUD_ADMIN),
            ]
        );
        let unmanaged = p.rows.iter().find(|r| r.group == UNMANAGED).unwrap();
        assert_eq!(unmanaged.state, GroupState::Unmanaged);
    }

    #[test]
    fn partial_evidence_and_missing_assignments_make_no_claim() {
        let t = templates();
        let pol = policy();
        let observed = set(&[ALL_STAFF]);
        assert!(matches!(
            t.preview(
                &pol,
                TemplateVersion(3),
                Some(&assigned(U1, &[EMPLOYEE])),
                U1,
                &observed,
                stamp(),
                Evidence::Partial("paged".into())
            ),
            Err(PreviewRefusal::InsufficientEvidence(_))
        ));
        // An assignment for another user is no assignment, never "remove all".
        assert_eq!(
            t.preview(
                &pol,
                TemplateVersion(3),
                Some(&assigned(U2, &[EMPLOYEE])),
                U1,
                &observed,
                stamp(),
                Evidence::Full
            ),
            Err(PreviewRefusal::NoDeclaredAssignment)
        );
        assert_eq!(
            t.preview(
                &pol,
                TemplateVersion(9),
                Some(&assigned(U1, &[EMPLOYEE])),
                U1,
                &observed,
                stamp(),
                Evidence::Full
            ),
            Err(PreviewRefusal::Policy(TemplateError::UnknownVersion(
                TemplateVersion(9)
            )))
        );
    }

    #[test]
    fn a_leaver_needs_evidence_and_removes_only_managed_groups() {
        let t = templates();
        let pol = policy();
        let observed = set(&[ALL_STAFF, DESK, UNMANAGED]);
        let current = assigned(U1, &[HELPDESK]);
        let leaver = |evidence: &str| DeclaredEvent {
            user: U1,
            event: LifecycleEvent::Leaver {
                evidence: evidence.into(),
            },
            declared_by: "test".into(),
        };
        assert_eq!(
            t.lifecycle(
                &pol,
                TemplateVersion(3),
                Some(&current),
                &leaver("  "),
                U1,
                &observed,
                stamp(),
                Evidence::Full
            ),
            Err(LifecycleRefusal::LeaverWithoutEvidence)
        );
        let lp = t
            .lifecycle(
                &pol,
                TemplateVersion(3),
                Some(&current),
                &leaver("record-1"),
                U1,
                &observed,
                stamp(),
                Evidence::Full,
            )
            .unwrap();
        assert_eq!(
            lp.after.proposed,
            vec![Proposed::Remove(ALL_STAFF), Proposed::Remove(DESK)]
        );
        assert_eq!(lp.desired_removed, vec![ALL_STAFF, DESK, TICKETS]);
    }

    /// A group the policy once named stays managed after a redefinition or a retirement,
    /// so the preview revokes the access the earlier version granted.
    #[test]
    fn a_group_dropped_from_the_policy_is_still_revoked() {
        let t = templates();
        let tpl = |grants: Vec<Guid128>| RoleTemplate {
            id: HELPDESK,
            parents: vec![],
            grants,
            excludes: vec![],
        };
        let mut p = TemplatePolicy::new();
        p.apply(TemplateChange::Define(tpl(vec![DESK])), prov(1))
            .unwrap();
        p.apply(TemplateChange::Define(tpl(vec![TICKETS])), prov(2))
            .unwrap();
        let observed = set(&[DESK, UNMANAGED]);
        let preview = t
            .preview(
                &p,
                TemplateVersion(2),
                Some(&assigned(U1, &[HELPDESK])),
                U1,
                &observed,
                stamp(),
                Evidence::Full,
            )
            .unwrap();
        assert_eq!(
            preview.proposed,
            vec![Proposed::Remove(DESK), Proposed::Add(TICKETS)]
        );

        p.apply(TemplateChange::Retire(HELPDESK), prov(3)).unwrap();
        let leaver = DeclaredEvent {
            user: U1,
            event: LifecycleEvent::Leaver {
                evidence: "record-2".into(),
            },
            declared_by: "test".into(),
        };
        let lp = t
            .lifecycle(
                &p,
                TemplateVersion(3),
                None,
                &leaver,
                U1,
                &set(&[DESK, TICKETS, UNMANAGED]),
                stamp(),
                Evidence::Full,
            )
            .unwrap();
        assert_eq!(
            lp.after.proposed,
            vec![Proposed::Remove(DESK), Proposed::Remove(TICKETS)]
        );
    }

    /// A redefinition that closes a parent cycle is refused at write time and not recorded.
    #[test]
    fn a_write_that_closes_a_parent_cycle_is_refused() {
        let mut p = policy();
        let closes = RoleTemplate {
            id: EMPLOYEE,
            parents: vec![HELPDESK],
            grants: vec![ALL_STAFF],
            excludes: vec![],
        };
        assert_eq!(
            p.apply(TemplateChange::Define(closes), prov(9)),
            Err(TemplateError::Cycle(EMPLOYEE))
        );
        assert_eq!(p.head(), TemplateVersion(3));
        assert!(p.as_of(p.head()).unwrap().resolve(&[HELPDESK]).is_ok());
    }

    /// A leaver or mover still produces a preview after the user's template was retired;
    /// the unresolvable current assignment is reported, not fatal.
    #[test]
    fn a_retired_template_does_not_block_a_leaver_or_mover() {
        let t = templates();
        let mut p = policy();
        p.apply(TemplateChange::Retire(HELPDESK), prov(4)).unwrap();
        let current = assigned(U1, &[HELPDESK]);
        let observed = set(&[ALL_STAFF, DESK, TICKETS]);
        let ev = |event| DeclaredEvent {
            user: U1,
            event,
            declared_by: "test".into(),
        };
        let leaver = t
            .lifecycle(
                &p,
                TemplateVersion(4),
                Some(&current),
                &ev(LifecycleEvent::Leaver {
                    evidence: "record-3".into(),
                }),
                U1,
                &observed,
                stamp(),
                Evidence::Full,
            )
            .unwrap();
        assert!(leaver.before.is_none());
        assert_eq!(
            leaver.before_refusal,
            Some(PreviewRefusal::Resolve(ResolveError::Unknown(HELPDESK)))
        );
        assert_eq!(
            leaver.after.proposed,
            vec![
                Proposed::Remove(ALL_STAFF),
                Proposed::Remove(DESK),
                Proposed::Remove(TICKETS)
            ]
        );
        let mover = t
            .lifecycle(
                &p,
                TemplateVersion(4),
                Some(&current),
                &ev(LifecycleEvent::Mover { to: vec![ENGINEER] }),
                U1,
                &observed,
                stamp(),
                Evidence::Full,
            )
            .unwrap();
        assert!(mover.after.proposed.contains(&Proposed::Remove(DESK)));
        assert!(mover.after.proposed.contains(&Proposed::Add(CLOUD)));
    }

    /// Every assigned template wanting a conflicted group is named, related ones included.
    #[test]
    fn a_conflict_names_every_template_that_wants_the_group() {
        let mut p = TemplatePolicy::new();
        let tpl = |id, parents: Vec<TemplateId>, grants, excludes| RoleTemplate {
            id,
            parents,
            grants,
            excludes,
        };
        let (parent, other, child) = (TemplateId("p"), TemplateId("b"), TemplateId("c"));
        for t in [
            tpl(parent, vec![], vec![DESK], vec![]),
            tpl(other, vec![], vec![DESK], vec![]),
            tpl(child, vec![parent], vec![], vec![DESK]),
        ] {
            p.apply(TemplateChange::Define(t), prov(0)).unwrap();
        }
        let r = p
            .as_of(p.head())
            .unwrap()
            .resolve(&[parent, other, child])
            .unwrap();
        assert_eq!(
            r.conflicts,
            vec![Conflict {
                group: DESK,
                wants: vec![other, parent],
                excludes: vec![child],
            }]
        );
        // Related templates alone make no conflict.
        assert!(
            p.as_of(p.head())
                .unwrap()
                .resolve(&[parent, child])
                .unwrap()
                .conflicts
                .is_empty()
        );
    }

    #[test]
    fn retiring_an_unknown_template_is_refused_and_not_recorded() {
        let mut p = policy();
        assert_eq!(
            p.apply(TemplateChange::Retire(TemplateId("none")), prov(9)),
            Err(TemplateError::UnknownTemplate(TemplateId("none")))
        );
        assert_eq!(p.head(), TemplateVersion(3));
    }
}
