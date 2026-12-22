import Project from "Common/Models/DatabaseModels/Project";
import Route from "Common/Types/API/Route";
import IncidentOnCallPolicyRequirement from "Common/Types/Incident/IncidentOnCallPolicyRequirement";
import ObjectID from "Common/Types/ObjectID";
import Link from "Common/UI/Components/Link/Link";
import ModelSwitchCard from "Common/UI/Components/ModelSwitch/ModelSwitchCard";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, ReactNode } from "react";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  INCIDENT_DECLARED_BY_HAND_START_SETTING_COPY,
  OPEN_ON_CALL_POLICY_SETTINGS_LINK,
  OVERRIDDEN_BY_REQUIRE_ON_CALL_POLICY_NOTE,
  OVERRIDDEN_BY_REQUIRE_ON_CALL_POLICY_NOTE_TEST_ID,
} from "./IncidentDeclaredByHandStartCopy";

/*
 * "Incidents Declared by Hand" on Incidents -> Settings -> Incident State,
 * under the list of states (#11137, IncidentDeclaredByHandStartCopy): one
 * switch, off for every project, that saves its Project column the moment
 * it is flipped. A project owner or admin may flip it; for anyone else it is
 * locked and says why. Each state says what it means for paging.
 *
 * When the project also requires an on-call policy when declaring an incident
 * (#11488), a calm line under the switch says this setting has no effect
 * while that requirement is on, with a link to On-Call Policy settings.
 */
const IncidentDeclaredByHandStartCard: FunctionComponent = (): ReactElement => {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
  const translator: Translator = useTranslator();

  if (!projectId) {
    return <></>;
  }

  const onCallPolicySettingsRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.INCIDENTS_SETTINGS_ON_CALL_POLICY] as Route,
  );

  return (
    <ModelSwitchCard<Project>
      modelType={Project}
      modelId={projectId}
      column={INCIDENT_DECLARED_BY_HAND_START_SETTING_COPY.column}
      select={{
        requireOnCallPolicyWhenDeclaringIncident: true,
      }}
      cardTitle={INCIDENT_DECLARED_BY_HAND_START_SETTING_COPY.cardTitle}
      cardDescription={
        INCIDENT_DECLARED_BY_HAND_START_SETTING_COPY.cardDescription
      }
      title={INCIDENT_DECLARED_BY_HAND_START_SETTING_COPY.switchTitle}
      getDescription={(isOn: boolean): string => {
        return isOn
          ? INCIDENT_DECLARED_BY_HAND_START_SETTING_COPY.switchOnDescription
          : INCIDENT_DECLARED_BY_HAND_START_SETTING_COPY.switchOffDescription;
      }}
      getDetails={(item: Project, isOn: boolean): ReactNode => {
        if (!isOn || !IncidentOnCallPolicyRequirement.isOn(item)) {
          return null;
        }

        return (
          <p
            role="note"
            className="text-sm text-gray-600"
            data-testid={OVERRIDDEN_BY_REQUIRE_ON_CALL_POLICY_NOTE_TEST_ID}
          >
            {translator.translateText(
              OVERRIDDEN_BY_REQUIRE_ON_CALL_POLICY_NOTE,
            )}{" "}
            <Link
              className="font-medium text-indigo-600 underline hover:text-indigo-500"
              to={onCallPolicySettingsRoute}
            >
              {translator.translateText(OPEN_ON_CALL_POLICY_SETTINGS_LINK)}
            </Link>
          </p>
        );
      }}
      dataTestId={INCIDENT_DECLARED_BY_HAND_START_SETTING_COPY.dataTestId}
    />
  );
};

export default IncidentDeclaredByHandStartCard;
