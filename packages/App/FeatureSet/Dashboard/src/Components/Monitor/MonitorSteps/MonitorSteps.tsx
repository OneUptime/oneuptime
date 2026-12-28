import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import CardListSkeleton from "Common/UI/Components/Skeleton/CardListSkeleton";
import MonitorStepElement from "./MonitorStep";
import ProjectUser from "../../../Utils/ProjectUser";
import { Black } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorType from "Common/Types/Monitor/MonitorType";
import TelemetryAlertRuleUtil from "Common/Types/Monitor/TelemetryAlertRule";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { CustomElementProps } from "Common/UI/Components/Forms/Types/Field";
import Icon from "Common/UI/Components/Icon/Icon";
import Statusbubble from "Common/UI/Components/StatusBubble/StatusBubble";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import API from "Common/UI/Utils/API/API";
import { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ModelListCache from "Common/UI/Utils/ModelListCache";
import ProjectUtil from "Common/UI/Utils/Project";
import RecordsById from "Common/UI/Utils/RecordsById";
import ObjectID from "Common/Types/ObjectID";
import { CriteriaAlert } from "Common/Types/Monitor/CriteriaAlert";
import {
  CriteriaIncident,
  IncidentMemberRoleAssignment,
} from "Common/Types/Monitor/CriteriaIncident";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import React, { FunctionComponent, ReactElement, useState } from "react";
import useAsyncEffect from "use-async-effect";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import Label from "Common/Models/DatabaseModels/Label";
import Team from "Common/Models/DatabaseModels/Team";
import User from "Common/Models/DatabaseModels/User";
import IncidentRole from "Common/Models/DatabaseModels/IncidentRole";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";

export interface ComponentProps extends CustomElementProps {
  monitorSteps: MonitorSteps;
  monitorType: MonitorType;
}

// The records a monitor's criteria name by id: what each incident and alert sets.
interface CriteriaHeldIds {
  onCallPolicyIds: Array<string>;
  labelIds: Array<string>;
  teamIds: Array<string>;
  // Owners, and the people pre-assigned to an incident's roles.
  userIds: Array<string>;
}

export const getCriteriaHeldIds: (
  monitorSteps: MonitorSteps | undefined,
) => CriteriaHeldIds = (
  monitorSteps: MonitorSteps | undefined,
): CriteriaHeldIds => {
  const held: CriteriaHeldIds = {
    onCallPolicyIds: [],
    labelIds: [],
    teamIds: [],
    userIds: [],
  };

  const add: (
    list: Array<string>,
    ids: Array<ObjectID | string> | undefined,
  ) => void = (
    list: Array<string>,
    ids: Array<ObjectID | string> | undefined,
  ): void => {
    for (const id of ids || []) {
      if (id) {
        list.push(id.toString());
      }
    }
  };

  for (const step of monitorSteps?.data?.monitorStepsInstanceArray || []) {
    for (const instance of step.data?.monitorCriteria?.data
      ?.monitorCriteriaInstanceArray || []) {
      for (const record of [
        ...(instance.data?.incidents || []),
        ...(instance.data?.alerts || []),
      ] as Array<CriteriaIncident | CriteriaAlert>) {
        add(held.onCallPolicyIds, record.onCallPolicyIds);
        add(held.labelIds, record.labelIds);
        add(held.teamIds, record.ownerTeamIds);
        add(held.userIds, record.ownerUserIds);
        add(
          held.userIds,
          ((record as CriteriaIncident).incidentMemberRoles || []).map(
            (assignment: IncidentMemberRoleAssignment): ObjectID => {
              return assignment.userId;
            },
          ),
        );
      }
    }
  }

  return held;
};

const MonitorStepsElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [monitorStatusOptions, setMonitorStatusOptions] = React.useState<
    Array<MonitorStatus>
  >([]);

  const [incidentSeverityOptions, setIncidentSeverityOptions] = React.useState<
    Array<IncidentSeverity>
  >([]);

  const [alertSeverityOptions, setAlertSeverityOptions] = React.useState<
    Array<AlertSeverity>
  >([]);

  const [onCallPolicyOptions, setOnCallPolicyOptions] = React.useState<
    Array<OnCallDutyPolicy>
  >([]);

  const [labelOptions, setLabelOptions] = React.useState<Array<Label>>([]);

  const [teamOptions, setTeamOptions] = React.useState<Array<Team>>([]);

  const [userOptions, setUserOptions] = React.useState<Array<User>>([]);

  const [incidentRoleOptions, setIncidentRoleOptions] = React.useState<
    Array<IncidentRole>
  >([]);

  const [isLoading, setIsLoading] = React.useState<boolean>(false);
  const [error, setError] = React.useState<string>("");

  const [defaultMonitorStatus, setDefaultMonitorStatus] = useState<
    MonitorStatus | undefined
  >(undefined);

  const fetchDropdownOptions: () => Promise<void> = async (): Promise<void> => {
    setIsLoading(true);

    try {
      /*
       * The project's statuses, severities and incident roles, every one -
       * the criteria may name one archived since - through ModelListCache
       * (#12706): opening one monitor's criteria after another reads each
       * list once a minute, not once a monitor. Each one's settings page
       * drops it when it changes one.
       *
       * The on-call policies, labels, teams and people the criteria hold,
       * read by their ids (#10646): the page read the project's first
       * 10,000 of each, unsorted, and a criteria's policy, label or owner
       * past them was left off what the criteria do.
       *
       * The people through their memberships of the project
       * (ProjectUser.readProjectUsersByIds, #13790), never from the User
       * model: a User is readable only by that user, so a read that named
       * anyone else was refused for all but a master admin, and every
       * project member who opened criteria naming another person read
       * "You do not have permission to access another user's User" in
       * place of the criteria.
       *
       * All read together, not one after another.
       */
      const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
      const held: CriteriaHeldIds = getCriteriaHeldIds(props.monitorSteps);

      const [
        monitorStatusList,
        incidentSeverityList,
        alertSeverityList,
        incidentRoleList,
        policies,
        labels,
        teams,
        users,
      ]: [
        ListResult<MonitorStatus>,
        ListResult<IncidentSeverity>,
        ListResult<AlertSeverity>,
        ListResult<IncidentRole>,
        Array<OnCallDutyPolicy>,
        Array<Label>,
        Array<Team>,
        Array<User>,
      ] = await Promise.all([
        ModelListCache.getList<MonitorStatus>({
          modelType: MonitorStatus,
          query: {},
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            name: true,
            color: true,
            isOperationalState: true,
            priority: true,
          },
          sort: {
            priority: SortOrder.Ascending,
          },
          projectId: projectId,
        }),
        ModelListCache.getList<IncidentSeverity>({
          modelType: IncidentSeverity,
          query: {},
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            name: true,
            color: true,
            order: true,
          },
          sort: {
            order: SortOrder.Ascending,
          },
          projectId: projectId,
        }),
        ModelListCache.getList<AlertSeverity>({
          modelType: AlertSeverity,
          query: {},
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            name: true,
            color: true,
            order: true,
          },
          sort: {
            order: SortOrder.Ascending,
          },
          projectId: projectId,
        }),
        ModelListCache.getList<IncidentRole>({
          modelType: IncidentRole,
          query: {},
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            name: true,
            color: true,
            canAssignMultipleUsers: true,
          },
          sort: {},
          projectId: projectId,
        }),
        RecordsById.read<OnCallDutyPolicy>({
          modelType: OnCallDutyPolicy,
          ids: held.onCallPolicyIds,
          select: { name: true },
        }),
        RecordsById.read<Label>({
          modelType: Label,
          ids: held.labelIds,
          select: { name: true, color: true },
        }),
        RecordsById.read<Team>({
          modelType: Team,
          ids: held.teamIds,
          select: { name: true },
        }),
        projectId
          ? ProjectUser.readProjectUsersByIds({
              projectId: projectId,
              userIds: held.userIds,
            })
          : Promise.resolve([]),
      ]);

      if (monitorStatusList.data) {
        setMonitorStatusOptions(monitorStatusList.data);
        setDefaultMonitorStatus(
          monitorStatusList.data.find((status: MonitorStatus) => {
            return status?.isOperationalState;
          }),
        );
      }

      if (incidentSeverityList.data) {
        setIncidentSeverityOptions(
          incidentSeverityList.data as Array<IncidentSeverity>,
        );
      }

      if (alertSeverityList.data) {
        setAlertSeverityOptions(alertSeverityList.data as Array<AlertSeverity>);
      }

      setOnCallPolicyOptions(policies);
      setLabelOptions(labels);
      setTeamOptions(teams);
      setUserOptions(users);

      if (incidentRoleList.data) {
        setIncidentRoleOptions(incidentRoleList.data as Array<IncidentRole>);
      }
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };
  useAsyncEffect(async () => {
    await fetchDropdownOptions();
  }, []);

  if (isLoading) {
    return <CardListSkeleton count={2} lines={3} />;
  }

  if (!props.monitorSteps) {
    return <div>{translator.translateText("No criteria are set yet.")}</div>;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  // The status the monitor takes when no criteria is met, when one is picked.
  const pickedDefaultMonitorStatus: MonitorStatus | undefined =
    monitorStatusOptions.find((option: MonitorStatus) => {
      return (
        option.id?.toString() ===
        props.monitorSteps.data?.defaultMonitorStatusId?.toString()
      );
    });

  /*
   * A telemetry monitor whose criteria are one rule says its status
   * otherwise in the rule's own summary (TelemetryRuleSummary).
   */
  const steps: Array<MonitorStep> =
    props.monitorSteps.data?.monitorStepsInstanceArray || [];

  const isOneRule: boolean = Boolean(
    steps.length === 1 &&
      steps[0] &&
      TelemetryAlertRuleUtil.read({
        monitorType: props.monitorType,
        monitorStep: steps[0],
        defaultMonitorStatusId: props.monitorSteps.data?.defaultMonitorStatusId,
      }).rule,
  );

  return (
    <div>
      {props.monitorSteps.data?.monitorStepsInstanceArray.map(
        (i: MonitorStep, index: number) => {
          return (
            <MonitorStepElement
              monitorType={props.monitorType}
              key={index}
              monitorStatusOptions={monitorStatusOptions}
              incidentSeverityOptions={incidentSeverityOptions}
              alertSeverityOptions={alertSeverityOptions}
              monitorStep={i}
              onCallPolicyOptions={onCallPolicyOptions}
              labelOptions={labelOptions}
              teamOptions={teamOptions}
              userOptions={userOptions}
              incidentRoleOptions={incidentRoleOptions}
              defaultMonitorStatusId={
                props.monitorSteps.data?.defaultMonitorStatusId
              }
            />
          );
        },
      )}

      {isOneRule ? null : (
        <div
          className="mt-4 ml-0.5"
          data-testid="monitor-default-status-summary"
        >
          <div className="flex">
            <Icon icon={IconProp.AltGlobe} className="h-5 w-5 text-gray-900" />
            <div className="ml-1 -mt-0.5 flex-auto py-0.5 text-sm leading-5 text-gray-500">
              <TranslatedSentence
                template="{{status}} When no criteria is met, monitor status should be:"
                slots={{
                  status: (
                    <span className="font-medium text-gray-900">
                      {translator.translateText("Default Monitor Status")}
                    </span>
                  ),
                }}
              />
              <div className="mt-3">
                {props.monitorSteps.data?.defaultMonitorStatusId && (
                  <Statusbubble
                    color={
                      (pickedDefaultMonitorStatus?.color as Color) || Black
                    }
                    shouldAnimate={false}
                    text={(pickedDefaultMonitorStatus?.name as string) || ""}
                    isUserContent={isRecordNameAsWritten(
                      StateListType.MonitorStatus,
                      pickedDefaultMonitorStatus?.name,
                    )}
                  />
                )}

                {!props.monitorSteps.data?.defaultMonitorStatusId &&
                  defaultMonitorStatus && (
                    <Statusbubble
                      color={defaultMonitorStatus.color!}
                      text={defaultMonitorStatus.name!}
                      isUserContent={isRecordNameAsWritten(
                        StateListType.MonitorStatus,
                        defaultMonitorStatus.name,
                      )}
                      shouldAnimate={false}
                    />
                  )}
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};

export default MonitorStepsElement;
