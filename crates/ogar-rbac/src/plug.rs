//! The hot-plug gate for this crate's policy primitives.
//!
//! [`crate::delegation::DelegationCeiling`] and
//! [`crate::role_template::RoleTemplates`] are built only from a
//! [`PolicyPlug`], and a `PolicyPlug` exists only after the consumer's
//! [`HotPlug`] resolved green against `ogar-vocab`'s `iam_policy` table
//! ([`ogar_vocab::iam_policy_actions`]). A consumer that does not plug a
//! primitive cannot use it, and a consumer the table does not expect is
//! refused by name, the same way every other OGAR table refuses it.
//!
//! The capability names are the table's, not copies: they are read back
//! from [`ogar_vocab::iam_policy_actions::IAM_POLICY_ACTION_NAMES`].

use lance_graph_contract::hotplug::HotPlug;
use ogar_vocab::capability_registry::{HotplugDrift, resolve_hotplug};

/// The delegation-ceiling capability (`auth_store`).
pub const ASSIGN_WITHIN_CEILING: &str = ogar_vocab::iam_policy_actions::IAM_POLICY_ACTION_NAMES[0];
/// The role-template preview capability (`group_membership`).
pub const PREVIEW_ROLE_TEMPLATE: &str = ogar_vocab::iam_policy_actions::IAM_POLICY_ACTION_NAMES[1];
/// The lifecycle preview capability (`group_membership`).
pub const PREVIEW_LIFECYCLE: &str = ogar_vocab::iam_policy_actions::IAM_POLICY_ACTION_NAMES[2];

/// A consumer's green activation of the IAM policy table: the proof the
/// primitives ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyPlug {
    consumer: &'static str,
    capabilities: Vec<String>,
}

/// A primitive was asked for without plugging the capability it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotPlugged {
    /// The capability the primitive needs.
    pub capability: &'static str,
}

impl PolicyPlug {
    /// Resolve `plug` against the authority.
    ///
    /// # Errors
    ///
    /// The [`HotplugDrift`] the authority reports: an unminted classid, a
    /// classid with no capability, an unexpected consumer, or a covered set
    /// that differs from the plugged classids' capabilities.
    pub fn activate(plug: &HotPlug) -> Result<Self, HotplugDrift> {
        let (_, capabilities) = resolve_hotplug(plug.consumer, plug.classids, plug.covered)?;
        Ok(Self {
            consumer: plug.consumer,
            capabilities,
        })
    }

    /// The consumer that activated.
    #[must_use]
    pub fn consumer(&self) -> &'static str {
        self.consumer
    }

    /// Whether the activation carries `capability`.
    #[must_use]
    pub fn carries(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }

    /// `Ok` when every capability in `needed` is carried.
    pub(crate) fn require(&self, needed: &[&'static str]) -> Result<(), NotPlugged> {
        match needed.iter().find(|c| !self.carries(c)) {
            Some(&capability) => Err(NotPlugged { capability }),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ogar_vocab::class_ids::{AUTH_STORE, GROUP_MEMBERSHIP};

    pub(crate) const CEILING_PLUG: HotPlug = HotPlug {
        consumer: "report-rs",
        classids: &[AUTH_STORE],
        covered: &[ASSIGN_WITHIN_CEILING],
    };

    pub(crate) const TEMPLATE_PLUG: HotPlug = HotPlug {
        consumer: "report-rs",
        classids: &[GROUP_MEMBERSHIP],
        covered: &[PREVIEW_LIFECYCLE, PREVIEW_ROLE_TEMPLATE],
    };

    #[test]
    fn the_names_are_the_tables() {
        assert_eq!(ASSIGN_WITHIN_CEILING, "assign_within_ceiling");
        assert_eq!(PREVIEW_ROLE_TEMPLATE, "preview_role_template");
        assert_eq!(PREVIEW_LIFECYCLE, "preview_lifecycle");
    }

    #[test]
    fn an_activation_carries_exactly_what_was_plugged() {
        let p = PolicyPlug::activate(&CEILING_PLUG).unwrap();
        assert!(p.carries(ASSIGN_WITHIN_CEILING));
        assert!(!p.carries(PREVIEW_ROLE_TEMPLATE));
        assert_eq!(
            p.require(&[PREVIEW_ROLE_TEMPLATE]),
            Err(NotPlugged {
                capability: PREVIEW_ROLE_TEMPLATE
            })
        );
    }

    #[test]
    fn an_unexpected_consumer_gets_no_plug() {
        let plug = HotPlug {
            consumer: "some-app",
            ..CEILING_PLUG
        };
        assert_eq!(
            PolicyPlug::activate(&plug),
            Err(HotplugDrift::UnexpectedConsumer("some-app".into()))
        );
    }
}
