//! The delegation ceiling: an assigner may hand out at most their own reach.
//!
//! A role assignment is admitted only when the assigned role is no higher
//! than the assigner's own and lands only on scopes the assigner holds. Both
//! halves are one containment check over [`ScopePath`]s:
//!
//! - every scope a holder holds becomes the path `[group, scope, ladder(role)]`;
//! - the ladder nests the roles, highest first, so a higher role's path is a
//!   prefix of every lower role's path on the same scope;
//! - a target role on scopes `S` is admitted when every
//!   `[group, s, ladder(target)]`, `s ∈ S`, lies inside one of the
//!   assigner's paths.
//!
//! For a ladder of `n` roles the role at depth `k` (0 = highest) carries the
//! segments `[n-1, n-2, …, n-k]`. With `admin ⊃ operator ⊃ reader` that is
//! `[]`, `[2]`, `[2, 1]`. `group` is the first segment of every path, so two
//! role groups never meet.
//!
//! Whether the assigner may assign at all (the verb) is not decided here:
//! the caller asks the classid kernel first. This module answers only "within
//! whose reach".
//!
//! Scope segments are opaque `u64` keys the caller interns (a customer, an
//! organization, a project); this module compares them and never decodes them.

use crate::plug::{ASSIGN_WITHIN_CEILING, NotPlugged, PolicyPlug};
use lance_graph_contract::rbac::{RoleId, SCOPE_PATH_DEPTH, ScopePath, ScopeSet, ScopeSpec};
use std::collections::BTreeSet;

/// The most roles a ladder holds: the lowest role needs `n - 1` segments after
/// `group` and the scope, within [`SCOPE_PATH_DEPTH`].
pub const MAX_LADDER: usize = SCOPE_PATH_DEPTH - 1;

/// What a holding gives: a role and the scopes it is held on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reach {
    /// The role.
    pub role: RoleId,
    /// The scopes, as the caller's interned keys.
    pub scopes: BTreeSet<u64>,
}

/// Why a ceiling could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CeilingError {
    /// The consumer did not plug [`ASSIGN_WITHIN_CEILING`].
    NotPlugged(NotPlugged),
    /// The ladder names no role.
    EmptyLadder,
    /// The ladder is longer than [`MAX_LADDER`].
    LadderTooDeep(usize),
    /// A role appears twice in the ladder.
    RepeatedRole(RoleId),
}

/// Why an assignment was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CeilingRefusal {
    /// The assigner holds no scope: a holding on nothing reaches nothing.
    NoReach,
    /// The target names no scope: an assignment to nothing is not admitted.
    EmptyTarget,
    /// A role the ladder does not name.
    UnknownRole(RoleId),
    /// The target role is above the assigner's, or lands on a scope they do
    /// not hold.
    AboveOwnReach,
}

/// One role group's ladder, bound to a green activation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegationCeiling {
    group: u64,
    ladder: Vec<RoleId>,
}

impl DelegationCeiling {
    /// The ceiling of the role group `group`, with `ladder` highest first.
    ///
    /// # Errors
    ///
    /// [`CeilingError::NotPlugged`] when `plug` does not carry
    /// [`ASSIGN_WITHIN_CEILING`]; the ladder errors otherwise.
    pub fn new(plug: &PolicyPlug, group: u64, ladder: &[RoleId]) -> Result<Self, CeilingError> {
        plug.require(&[ASSIGN_WITHIN_CEILING])
            .map_err(CeilingError::NotPlugged)?;
        if ladder.is_empty() {
            return Err(CeilingError::EmptyLadder);
        }
        if ladder.len() > MAX_LADDER {
            return Err(CeilingError::LadderTooDeep(ladder.len()));
        }
        for (i, r) in ladder.iter().enumerate() {
            if ladder[..i].contains(r) {
                return Err(CeilingError::RepeatedRole(r));
            }
        }
        Ok(Self {
            group,
            ladder: ladder.to_vec(),
        })
    }

    /// The ladder, highest first.
    #[must_use]
    pub fn ladder(&self) -> &[RoleId] {
        &self.ladder
    }

    /// `[group, scope, ladder(role)]`, or `None` for a role the ladder does
    /// not name.
    #[must_use]
    pub fn path(&self, scope: u64, role: RoleId) -> Option<ScopePath> {
        let depth = self.ladder.iter().position(|r| *r == role)?;
        let n = self.ladder.len() as u64;
        let mut seg = vec![self.group, scope];
        seg.extend((0..depth as u64).map(|k| n - 1 - k));
        ScopePath::new(&seg)
    }

    /// The scopes `holder` reaches, as one union.
    ///
    /// # Errors
    ///
    /// [`CeilingRefusal::NoReach`] for a holder on no scope,
    /// [`CeilingRefusal::UnknownRole`] for a role the ladder does not name.
    pub fn reach(&self, holder: &Reach) -> Result<ScopeSet, CeilingRefusal> {
        if holder.scopes.is_empty() {
            return Err(CeilingRefusal::NoReach);
        }
        let mut set = ScopeSet::new();
        for &s in &holder.scopes {
            let path = self
                .path(s, holder.role)
                .ok_or(CeilingRefusal::UnknownRole(holder.role))?;
            set.insert(ScopeSpec {
                path,
                ..ScopeSpec::default()
            });
        }
        Ok(set)
    }

    /// Whether `assigner` may assign `target`.
    ///
    /// # Errors
    ///
    /// See [`CeilingRefusal`]. Every refusal fails closed.
    pub fn admits(&self, assigner: &Reach, target: &Reach) -> Result<(), CeilingRefusal> {
        let set = self.reach(assigner)?;
        if target.scopes.is_empty() {
            return Err(CeilingRefusal::EmptyTarget);
        }
        for &s in &target.scopes {
            let path = self
                .path(s, target.role)
                .ok_or(CeilingRefusal::UnknownRole(target.role))?;
            if !set.admits(&path) {
                return Err(CeilingRefusal::AboveOwnReach);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plug::tests::{CEILING_PLUG, TEMPLATE_PLUG};

    const GROUP: u64 = 0x7265_706f_7274_726c;
    const LADDER: &[RoleId] = &["admin", "operator", "reader"];

    fn ceiling() -> DelegationCeiling {
        let plug = PolicyPlug::activate(&CEILING_PLUG).unwrap();
        DelegationCeiling::new(&plug, GROUP, LADDER).unwrap()
    }

    fn reach(role: RoleId, scopes: &[u64]) -> Reach {
        Reach {
            role,
            scopes: scopes.iter().copied().collect(),
        }
    }

    #[test]
    fn the_ladder_encodes_as_nested_segments() {
        let c = ceiling();
        assert_eq!(c.path(7, "admin").unwrap().segments(), [GROUP, 7]);
        assert_eq!(c.path(7, "operator").unwrap().segments(), [GROUP, 7, 2]);
        assert_eq!(c.path(7, "reader").unwrap().segments(), [GROUP, 7, 2, 1]);
        assert_eq!(c.path(7, "owner"), None);
    }

    #[test]
    fn at_most_your_own_role() {
        let c = ceiling();
        let op = reach("operator", &[1, 2]);
        assert_eq!(c.admits(&op, &reach("reader", &[1])), Ok(()));
        assert_eq!(c.admits(&op, &reach("operator", &[1, 2])), Ok(()));
        assert_eq!(
            c.admits(&op, &reach("admin", &[1])),
            Err(CeilingRefusal::AboveOwnReach)
        );
    }

    #[test]
    fn only_on_scopes_you_hold() {
        let c = ceiling();
        let admin = reach("admin", &[1]);
        assert_eq!(c.admits(&admin, &reach("reader", &[1])), Ok(()));
        assert_eq!(
            c.admits(&admin, &reach("reader", &[1, 2])),
            Err(CeilingRefusal::AboveOwnReach)
        );
    }

    #[test]
    fn empty_holdings_fail_closed() {
        let c = ceiling();
        assert_eq!(
            c.admits(&reach("admin", &[]), &reach("reader", &[1])),
            Err(CeilingRefusal::NoReach)
        );
        assert_eq!(
            c.admits(&reach("admin", &[1]), &reach("reader", &[])),
            Err(CeilingRefusal::EmptyTarget)
        );
        assert_eq!(
            c.admits(&reach("owner", &[1]), &reach("reader", &[1])),
            Err(CeilingRefusal::UnknownRole("owner"))
        );
    }

    #[test]
    fn two_role_groups_never_meet() {
        let plug = PolicyPlug::activate(&CEILING_PLUG).unwrap();
        let other = DelegationCeiling::new(&plug, GROUP + 1, LADDER).unwrap();
        let mine = ceiling().reach(&reach("admin", &[1])).unwrap();
        assert!(!mine.admits(&other.path(1, "reader").unwrap()));
    }

    #[test]
    fn a_ladder_must_fit_the_scope_depth() {
        let plug = PolicyPlug::activate(&CEILING_PLUG).unwrap();
        assert_eq!(
            DelegationCeiling::new(&plug, GROUP, &["a", "b", "c", "d"]),
            Err(CeilingError::LadderTooDeep(4))
        );
        assert_eq!(
            DelegationCeiling::new(&plug, GROUP, &[]),
            Err(CeilingError::EmptyLadder)
        );
        assert_eq!(
            DelegationCeiling::new(&plug, GROUP, &["a", "b", "a"]),
            Err(CeilingError::RepeatedRole("a"))
        );
    }

    #[test]
    fn the_ceiling_needs_its_plug() {
        let templates_only = PolicyPlug::activate(&TEMPLATE_PLUG).unwrap();
        assert_eq!(
            DelegationCeiling::new(&templates_only, GROUP, LADDER),
            Err(CeilingError::NotPlugged(NotPlugged {
                capability: ASSIGN_WITHIN_CEILING
            }))
        );
    }
}
