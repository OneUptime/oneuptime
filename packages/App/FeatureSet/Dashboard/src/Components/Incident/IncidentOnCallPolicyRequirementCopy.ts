import { REQUIRE_ON_CALL_POLICY_WHEN_DECLARING_INCIDENT_COLUMN } from "Common/Types/Incident/IncidentOnCallPolicyRequirement";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * Whether an open incident someone declares by hand must pick at least one
 * on-call policy (#11488, Common/Types/Incident/IncidentOnCallPolicyRequirement).
 *
 * Incidents -> Settings -> Fields & Workflow -> On-Call Policy holds one card
 * with one switch, "Require an on-call policy when declaring an incident",
 * that saves its Project column the moment it is flipped (ModelSwitchCard).
 * Off for every project until a project owner or admin turns it on; locked and
 * saying why for anyone else.
 *
 * Kept free of React so the page, the form and the tests read these exact
 * strings. Every sentence is wrapped in translationKey() so npm run
 * i18n:extract finds it.
 */

export const REQUIRE_ON_CALL_POLICY_SWITCH_TEST_ID: string =
  "incident-require-on-call-policy-switch";

export const NO_ACTIVE_ON_CALL_POLICY_NOTICE_TEST_ID: string =
  "incident-require-on-call-policy-no-active-policy-notice";

export const OVERRIDES_START_ACKNOWLEDGED_NOTICE_TEST_ID: string =
  "incident-require-on-call-policy-overrides-start-acknowledged-notice";

export interface IncidentOnCallPolicyRequirementSettingCopy {
  // The Project column the switch writes.
  column: typeof REQUIRE_ON_CALL_POLICY_WHEN_DECLARING_INCIDENT_COLUMN;
  cardTitle: string;
  cardDescription: string;
  switchTitle: string;
  switchOnDescription: string;
  switchOffDescription: string;
  switchNote: string;
  noActivePolicyNotice: string;
  openOnCallPoliciesLink: string;
  overridesStartAcknowledgedNotice: string;
  openIncidentStateLink: string;
  // The data-testid of the switch.
  dataTestId: string;
}

export const INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY: IncidentOnCallPolicyRequirementSettingCopy =
  {
    column: REQUIRE_ON_CALL_POLICY_WHEN_DECLARING_INCIDENT_COLUMN,
    cardTitle: translationKey("Require an On-Call Policy"),
    cardDescription: translationKey(
      "Choose whether anyone declaring an open incident in OneUptime, Slack or Microsoft Teams must pick at least one on-call policy.",
    ),
    switchTitle: translationKey(
      "Require an on-call policy when declaring an incident",
    ),
    switchOnDescription: translationKey(
      "Every open incident declared by hand must pick at least one on-call policy, or use a template that sets one. Recording an already acknowledged or resolved incident still leaves it optional, and monitors, rules, workflows and the API are not affected.",
    ),
    switchOffDescription: translationKey(
      "Selecting an on-call policy when declaring an incident is optional. On-call rules can still page automatically.",
    ),
    switchNote: translationKey(
      "Make sure everyone who declares incidents has permission to view on-call policies.",
    ),
    noActivePolicyNotice: translationKey(
      "Create at least one active on-call policy before turning this on, otherwise nobody can declare open incidents.",
    ),
    openOnCallPoliciesLink: translationKey("Open On-Call Policies"),
    overridesStartAcknowledgedNotice: translationKey(
      "Start incidents declared by hand acknowledged has no effect while this is on, because every open incident declared by hand pages an on-call policy.",
    ),
    openIncidentStateLink: translationKey("Incident State settings"),
    dataTestId: REQUIRE_ON_CALL_POLICY_SWITCH_TEST_ID,
  };

// Under On-Call Policy on Declare Incident when the requirement is on but the initial state is already acknowledged or resolved.
export const OPTIONAL_FOR_NON_OPEN_STATE_NOTE: string = translationKey(
  "Optional here: this incident starts acknowledged or resolved, so no one is paged.",
);

export const OPTIONAL_FOR_NON_OPEN_STATE_NOTE_TEST_ID: string =
  "incident-create-on-call-policy-optional-non-open-note";

// Under On-Call Policy on Declare Incident when required, none is prefilled, and the declarer cannot read on-call policies.
export const NO_ON_CALL_POLICY_READ_ACCESS_NOTE: string = translationKey(
  "This project requires an on-call policy when declaring an open incident, but your role cannot view on-call policies. Ask a project admin for On-Call Viewer access, or pick an already acknowledged or resolved initial state.",
);

export const NO_ON_CALL_POLICY_READ_ACCESS_NOTE_TEST_ID: string =
  "incident-create-on-call-policy-no-read-access-note";
