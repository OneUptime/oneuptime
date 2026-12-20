use super::resolve_template_fallback_ids;
use uuid::Uuid;

#[test]
fn template_fallback_ids_only_apply_when_explicit_ids_are_empty() {
    let settings_label = Uuid::new_v4();
    let template_label = Uuid::new_v4();

    // Regression test for E2E `Forms.spec.ts:1377`: when `targetSettings` (or form
    // answers) already supply usable label/monitor/policy IDs, the IncidentTemplate's
    // IDs must NOT be merged in on top of them.
    assert_eq!(
        resolve_template_fallback_ids(vec![settings_label], vec![template_label]),
        vec![settings_label]
    );

    // When neither answers nor targetSettings supply any usable ID, template IDs apply.
    assert_eq!(
        resolve_template_fallback_ids(Vec::new(), vec![template_label]),
        vec![template_label]
    );
}
