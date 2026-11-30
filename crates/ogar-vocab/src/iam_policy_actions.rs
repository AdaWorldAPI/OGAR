//! IAM policy capability surface: the two `ogar-rbac` policy primitives a
//! consumer hot-plugs.
//!
//! | capability | subject | primitive in `ogar-rbac` |
//! |---|---|---|
//! | `assign_within_ceiling` | `auth_store` (`0x0B01`) | `delegation::DelegationCeiling` |
//! | `preview_role_template` | `group_membership` (`0x0B08`) | `role_template::RoleTemplates::preview` |
//! | `preview_lifecycle` | `group_membership` (`0x0B08`) | `role_template::RoleTemplates::lifecycle` |
//!
//! The two subjects are separate so a consumer can plug either primitive
//! alone: [`crate::capability_registry::resolve_hotplug`] requires the
//! covered set to equal the capabilities of exactly the plugged classids.
//!
//! # Facts only
//!
//! These rows declare what exists and who is expected to execute it. The
//! evaluation lives in `ogar-rbac`, which refuses to build either primitive
//! without a green activation against this table.

use crate::{ActionDef, ActionSubject, CallParam, KausalSpec};

/// Every IAM policy capability name, in table order.
pub const IAM_POLICY_ACTION_NAMES: &[&str] = &[
    "assign_within_ceiling",
    "preview_role_template",
    "preview_lifecycle",
];

const _: () = assert!(IAM_POLICY_ACTION_NAMES.len() == 3);

const ASSIGN_WITHIN_CEILING_PARAMS: &[CallParam] = &[
    CallParam::required("assigner_reach"),
    CallParam::required("target_reach"),
];
const PREVIEW_ROLE_TEMPLATE_PARAMS: &[CallParam] = &[
    CallParam::required("policy_version"),
    CallParam::required("assignment"),
    CallParam::required("observed_groups"),
    CallParam::required("evidence"),
];
const PREVIEW_LIFECYCLE_PARAMS: &[CallParam] = &[
    CallParam::required("policy_version"),
    CallParam::optional("current_assignment"),
    CallParam::required("declared_event"),
    CallParam::required("observed_groups"),
    CallParam::required("evidence"),
];

fn iam_policy_action_def(
    capability: &'static str,
    concept: &'static str,
    params: &[CallParam],
    results: &[&str],
) -> ActionDef {
    let object_class = format!("ogit-auth/{concept}");
    let identity = format!("{object_class}::action_def::{capability}");
    ActionDef {
        identity,
        predicate: capability.to_owned(),
        object_class,
        default_subject: ActionSubject::System,
        // Called directly by the consumer that holds the policy; no OGAR-side
        // precondition, the same convention as the other hand-authored tables.
        kausal: Some(KausalSpec::External),
        params: params.to_vec(),
        results: results.iter().map(|s| (*s).to_owned()).collect(),
        ..ActionDef::default()
    }
}

/// The IAM policy capability surface, in [`IAM_POLICY_ACTION_NAMES`] order.
#[must_use]
pub fn iam_policy_actions() -> Vec<ActionDef> {
    vec![
        iam_policy_action_def(
            "assign_within_ceiling",
            "auth_store",
            ASSIGN_WITHIN_CEILING_PARAMS,
            &["admitted"],
        ),
        iam_policy_action_def(
            "preview_role_template",
            "group_membership",
            PREVIEW_ROLE_TEMPLATE_PARAMS,
            &["preview"],
        ),
        iam_policy_action_def(
            "preview_lifecycle",
            "group_membership",
            PREVIEW_LIFECYCLE_PARAMS,
            &["lifecycle_preview"],
        ),
    ]
}

/// The executors the authority expects to register against this table.
pub const IAM_POLICY_EXPECTED_EXECUTORS: &[&str] = &["report-rs"];

/// The distinct subject classids this table binds.
pub const IAM_POLICY_SUBJECT_CLASSIDS: &[u16] = &[
    crate::class_ids::AUTH_STORE,
    crate::class_ids::GROUP_MEMBERSHIP,
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability_registry::{HotplugDrift, entries_from_actions, resolve_hotplug};
    use crate::class_ids::{AUTH_STORE, GROUP_MEMBERSHIP};

    #[test]
    fn table_matches_its_name_fingerprint() {
        let names: Vec<String> = iam_policy_actions()
            .into_iter()
            .map(|d| d.predicate)
            .collect();
        assert_eq!(names, IAM_POLICY_ACTION_NAMES);
    }

    #[test]
    fn every_row_resolves_to_a_minted_auth_concept() {
        let rows = entries_from_actions(&iam_policy_actions());
        assert_eq!(
            rows,
            vec![
                ("assign_within_ceiling".to_owned(), AUTH_STORE),
                ("preview_role_template".to_owned(), GROUP_MEMBERSHIP),
                ("preview_lifecycle".to_owned(), GROUP_MEMBERSHIP),
            ]
        );
        let mut subjects: Vec<u16> = rows.iter().map(|(_, id)| *id).collect();
        subjects.sort_unstable();
        subjects.dedup();
        assert_eq!(subjects, IAM_POLICY_SUBJECT_CLASSIDS);
    }

    /// Each primitive plugs alone: the delegation ceiling on `auth_store`,
    /// the role templates on `group_membership`.
    #[test]
    fn each_primitive_plugs_on_its_own() {
        let (_, caps) =
            resolve_hotplug("report-rs", &[AUTH_STORE], &["assign_within_ceiling"]).unwrap();
        assert_eq!(caps, ["assign_within_ceiling"]);
        let (_, caps) = resolve_hotplug(
            "report-rs",
            &[GROUP_MEMBERSHIP],
            &["preview_lifecycle", "preview_role_template"],
        )
        .unwrap();
        assert_eq!(caps, ["preview_lifecycle", "preview_role_template"]);
    }

    #[test]
    fn a_consumer_not_listed_is_refused() {
        assert_eq!(
            resolve_hotplug("other-app", &[AUTH_STORE], &["assign_within_ceiling"]),
            Err(HotplugDrift::UnexpectedConsumer("other-app".into()))
        );
    }

    #[test]
    fn plugging_templates_without_the_lifecycle_arm_is_refused() {
        assert_eq!(
            resolve_hotplug("report-rs", &[GROUP_MEMBERSHIP], &["preview_role_template"]),
            Err(HotplugDrift::Uncovered("preview_lifecycle".into()))
        );
    }
}
