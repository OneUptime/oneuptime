import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import Project from "Common/Models/DatabaseModels/Project";
import Route from "Common/Types/API/Route";
import IncidentDeclaredByHandStart from "Common/Types/Incident/IncidentDeclaredByHandStart";
import ObjectID from "Common/Types/ObjectID";
import Link from "Common/UI/Components/Link/Link";
import ModelSwitchCard from "Common/UI/Components/ModelSwitch/ModelSwitchCard";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useEffect,
  useState,
} from "react";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY,
  NO_ACTIVE_ON_CALL_POLICY_NOTICE_TEST_ID,
  OVERRIDES_START_ACKNOWLEDGED_NOTICE_TEST_ID,
} from "./IncidentOnCallPolicyRequirementCopy";

/*
 * "On-Call Policy" on Incidents -> Settings -> Fields & Workflow -> On-Call
 * Policy (#11488, IncidentOnCallPolicyRequirementCopy): one switch, off for
 * every project, that saves its Project column the moment it is flipped. A
 * project owner or admin may flip it; for anyone else it is locked and says
 * why.
 *
 * When the project has no active on-call policies yet, a calm line under the
 * switch points to On-Call Policies (the server refuses turning it on until
 * one exists). When both this switch and "Start incidents declared by hand
 * acknowledged" are on, a line under the switch says that the acknowledged
 * start setting has no effect while this is on, with a link to Incident State.
 */
const IncidentOnCallPolicyRequirementCard: FunctionComponent =
  (): ReactElement => {
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
    const translator: Translator = useTranslator();
    const [activePolicyCount, setActivePolicyCount] = useState<number | null>(
      null,
    );

    const projectIdString: string = projectId?.toString() || "";

    useEffect(() => {
      if (!projectId) {
        return;
      }

      let isCurrent: boolean = true;

      const countActivePolicies: () => Promise<void> =
        async (): Promise<void> => {
          try {
            const count: number = await ModelAPI.count<OnCallDutyPolicy>({
              modelType: OnCallDutyPolicy,
              query: {
                projectId: projectId,
                isArchived: false,
              },
            });

            if (isCurrent) {
              setActivePolicyCount(count);
            }
          } catch {
            // Unreadable policies leave the card clean; the server still guards saves.
            if (isCurrent) {
              setActivePolicyCount(null);
            }
          }
        };

      void countActivePolicies();

      return () => {
        isCurrent = false;
      };
    }, [projectIdString]);

    if (!projectId) {
      return <></>;
    }

    const onCallPoliciesRoute: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.ON_CALL_DUTY_POLICIES] as Route,
    );

    const incidentStateRoute: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.INCIDENTS_SETTINGS_STATE] as Route,
    );

    return (
      <ModelSwitchCard<Project>
        modelType={Project}
        modelId={projectId}
        column={INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.column}
        select={{
          startIncidentsDeclaredByHandAcknowledged: true,
        }}
        cardTitle={INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.cardTitle}
        cardDescription={
          INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.cardDescription
        }
        title={INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.switchTitle}
        getDescription={(isOn: boolean): string => {
          return isOn
            ? INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.switchOnDescription
            : INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.switchOffDescription;
        }}
        note={INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.switchNote}
        getDetails={(item: Project, isOn: boolean): ReactNode => {
          const showNoActivePolicyNotice: boolean = activePolicyCount === 0;
          const showOverridesStartAcknowledgedNotice: boolean =
            isOn && IncidentDeclaredByHandStart.isOn(item);

          if (
            !showNoActivePolicyNotice &&
            !showOverridesStartAcknowledgedNotice
          ) {
            return null;
          }

          return (
            <div className="space-y-2 text-sm text-gray-600">
              {showNoActivePolicyNotice && (
                <p
                  role="note"
                  data-testid={NO_ACTIVE_ON_CALL_POLICY_NOTICE_TEST_ID}
                >
                  {translator.translateText(
                    INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.noActivePolicyNotice,
                  )}{" "}
                  <Link
                    className="font-medium text-indigo-600 underline hover:text-indigo-500"
                    to={onCallPoliciesRoute}
                  >
                    {translator.translateText(
                      INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.openOnCallPoliciesLink,
                    )}
                  </Link>
                </p>
              )}
              {showOverridesStartAcknowledgedNotice && (
                <p
                  role="note"
                  data-testid={OVERRIDES_START_ACKNOWLEDGED_NOTICE_TEST_ID}
                >
                  {translator.translateText(
                    INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.overridesStartAcknowledgedNotice,
                  )}{" "}
                  <Link
                    className="font-medium text-indigo-600 underline hover:text-indigo-500"
                    to={incidentStateRoute}
                  >
                    {translator.translateText(
                      INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.openIncidentStateLink,
                    )}
                  </Link>
                </p>
              )}
            </div>
          );
        }}
        dataTestId={INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.dataTestId}
      />
    );
  };

export default IncidentOnCallPolicyRequirementCard;
