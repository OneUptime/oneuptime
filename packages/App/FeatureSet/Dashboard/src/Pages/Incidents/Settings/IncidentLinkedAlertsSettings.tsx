import PageComponentProps from "../../PageComponentProps";
import Project from "Common/Models/DatabaseModels/Project";
import ObjectID from "Common/Types/ObjectID";
import ModelSwitchesCard from "Common/UI/Components/ModelSwitch/ModelSwitchesCard";
import ProjectUtil from "Common/UI/Utils/Project";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import React, { FunctionComponent, ReactElement } from "react";

export type ComponentProps = PageComponentProps;

// The three Project switches this page edits, and the only page that edits them.
export const LINKED_ALERTS_FIELDS: Array<
  | "acknowledgeLinkedAlertsWhenIncidentAcknowledged"
  | "resolveLinkedAlertsWhenIncidentResolved"
  | "resolveIncidentWhenAllLinkedAlertsResolved"
> = [
  "acknowledgeLinkedAlertsWhenIncidentAcknowledged",
  "resolveLinkedAlertsWhenIncidentResolved",
  "resolveIncidentWhenAllLinkedAlertsResolved",
];

// The data-testid of the card's body, and of each switch.
export const LINKED_ALERTS_SWITCHES_TEST_ID: string =
  "incident-linked-alerts-switches";

export const LINKED_ALERTS_ACKNOWLEDGE_SWITCH_TEST_ID: string =
  "linked-alerts-acknowledge-switch";

export const LINKED_ALERTS_RESOLVE_SWITCH_TEST_ID: string =
  "linked-alerts-resolve-switch";

export const LINKED_ALERTS_AUTO_RESOLVE_INCIDENT_SWITCH_TEST_ID: string =
  "linked-alerts-auto-resolve-incident-switch";

/*
 * Incidents → Settings → Linked Alerts: whether the alerts linked to an
 * incident follow it when it is acknowledged or resolved, and whether the
 * incident follows them once they are all resolved. The first two switches
 * are on for new projects and the third is off; a project that existed
 * before keeps what it had.
 *
 * Each is a switch that saves the moment it is flipped (the shared
 * ModelSwitchesCard), as the AI behaviours beside it in Incidents →
 * Settings are. They used to sit behind an Update button and a dialog. Each
 * takes Project Owner or Project Admin, narrower than the Project table's
 * update list (which also lets Edit Project and Manage Billing in), so for
 * anyone else each switch is locked and says which permission it needs.
 */
const IncidentLinkedAlertsSettings: FunctionComponent<ComponentProps> = (
  _props: ComponentProps,
): ReactElement => {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  if (!projectId) {
    return <></>;
  }

  return (
    <ModelSwitchesCard<Project>
      modelType={Project}
      modelId={projectId}
      cardTitle={translationKey("Linked Alerts")}
      cardDescription={translationKey(
        "Whether linked alerts follow their incident when it is acknowledged or resolved, and whether the incident follows them. The first two are on for new projects. Alerts never move back to an earlier state.",
      )}
      switches={[
        {
          column: "acknowledgeLinkedAlertsWhenIncidentAcknowledged",
          title: "Acknowledge Linked Alerts When Incident Is Acknowledged",
          getDescription: (): string => {
            return translationKey(
              "Acknowledging the incident acknowledges its linked alerts and stops their on-call escalations.",
            );
          },
          dataTestId: LINKED_ALERTS_ACKNOWLEDGE_SWITCH_TEST_ID,
        },
        {
          column: "resolveLinkedAlertsWhenIncidentResolved",
          title: "Resolve Linked Alerts When Incident Is Resolved",
          getDescription: (): string => {
            return translationKey(
              "Resolving the incident resolves its linked alerts, unless an alert is linked to another open incident.",
            );
          },
          dataTestId: LINKED_ALERTS_RESOLVE_SWITCH_TEST_ID,
        },
        {
          column: "resolveIncidentWhenAllLinkedAlertsResolved",
          title: "Resolve Incident When All Linked Alerts Are Resolved",
          getDescription: (): string => {
            return translationKey(
              "Resolves the incident once all its linked alerts are resolved. Off by default, as that can update status pages and notify subscribers.",
            );
          },
          dataTestId: LINKED_ALERTS_AUTO_RESOLVE_INCIDENT_SWITCH_TEST_ID,
        },
      ]}
      dataTestId={LINKED_ALERTS_SWITCHES_TEST_ID}
    />
  );
};

export default IncidentLinkedAlertsSettings;
