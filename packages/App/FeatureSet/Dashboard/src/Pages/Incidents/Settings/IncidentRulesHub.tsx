import DatabaseBaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentGroupingRule from "Common/Models/DatabaseModels/IncidentGroupingRule";
import IncidentLabelRule from "Common/Models/DatabaseModels/IncidentLabelRule";
import IncidentOnCallRule from "Common/Models/DatabaseModels/IncidentOnCallRule";
import IncidentOwnerRule from "Common/Models/DatabaseModels/IncidentOwnerRule";
import IncidentPrivacyRule from "Common/Models/DatabaseModels/IncidentPrivacyRule";
import IncidentReminderRule from "Common/Models/DatabaseModels/IncidentReminderRule";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentSlaRule from "Common/Models/DatabaseModels/IncidentSlaRule";
import Label from "Common/Models/DatabaseModels/Label";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import Runbook from "Common/Models/DatabaseModels/Runbook";
import RunbookRule from "Common/Models/DatabaseModels/RunbookRule";
import Team from "Common/Models/DatabaseModels/Team";
import User from "Common/Models/DatabaseModels/User";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import RunbookRuleTriggerEntity from "Common/Types/Runbook/RunbookRuleTriggerEntity";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useState,
} from "react";
import EventRulesHub, {
  RulesHubMonitorOption,
  RulesHubSimpleOption,
} from "../../../Components/Rules/EventRulesHub";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import {
  SimulatedLabelItem,
  SimulatedRuleItem,
  SimulatedRuleStageKey,
} from "../../../Utils/Rules/EventRuleSimulator";
import PageComponentProps from "../../PageComponentProps";

interface HasIdLike {
  _id?: string | ObjectID | undefined;
  id?: ObjectID | null;
}

function extractIds(items: Array<HasIdLike> | undefined): Array<string> {
  if (!items) {
    return [];
  }

  return items
    .map((item: HasIdLike): string => {
      return item._id?.toString() || item.id?.toString() || "";
    })
    .filter((id: string): boolean => {
      return id.length > 0;
    });
}

function settledData<T extends DatabaseBaseModel>(
  result: PromiseSettledResult<ListResult<T>>,
): Array<T> {
  return result.status === "fulfilled" ? result.value.data : [];
}

const IncidentRulesHub: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [rulesByStage, setRulesByStage] = useState<
    Partial<Record<SimulatedRuleStageKey, Array<SimulatedRuleItem>>>
  >({});
  const [severities, setSeverities] = useState<Array<RulesHubSimpleOption>>([]);
  const [monitors, setMonitors] = useState<Array<RulesHubMonitorOption>>([]);
  const [labels, setLabels] = useState<Array<RulesHubSimpleOption>>([]);

  const loadData: () => Promise<void> = useCallback(async (): Promise<void> => {
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      setIsLoading(false);
      return;
    }

    setIsLoading(true);
    setError("");

    try {
      const results: [
        PromiseSettledResult<ListResult<IncidentPrivacyRule>>,
        PromiseSettledResult<ListResult<IncidentOwnerRule>>,
        PromiseSettledResult<ListResult<IncidentLabelRule>>,
        PromiseSettledResult<ListResult<IncidentOnCallRule>>,
        PromiseSettledResult<ListResult<RunbookRule>>,
        PromiseSettledResult<ListResult<IncidentSlaRule>>,
        PromiseSettledResult<ListResult<IncidentReminderRule>>,
        PromiseSettledResult<ListResult<IncidentGroupingRule>>,
        PromiseSettledResult<ListResult<IncidentSeverity>>,
        PromiseSettledResult<ListResult<Monitor>>,
        PromiseSettledResult<ListResult<Label>>,
      ] = await Promise.allSettled([
        ModelAPI.getList<IncidentPrivacyRule>({
          modelType: IncidentPrivacyRule,
          query: { projectId },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            description: true,
            isEnabled: true,
            criteria: true,
            monitors: { _id: true },
            incidentSeverities: { _id: true },
            incidentLabels: { _id: true },
            monitorLabels: { _id: true },
            incidentTitlePattern: true,
            incidentDescriptionPattern: true,
            monitorNamePattern: true,
            monitorDescriptionPattern: true,
          },
          sort: { name: SortOrder.Ascending },
        }),
        ModelAPI.getList<IncidentOwnerRule>({
          modelType: IncidentOwnerRule,
          query: { projectId },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            description: true,
            isEnabled: true,
            criteria: true,
            monitors: { _id: true },
            incidentSeverities: { _id: true },
            incidentLabels: { _id: true },
            monitorLabels: { _id: true },
            incidentTitlePattern: true,
            incidentDescriptionPattern: true,
            monitorNamePattern: true,
            monitorDescriptionPattern: true,
            ownerTeams: { _id: true, name: true },
            ownerUsers: { _id: true, name: true, email: true },
          },
          sort: { name: SortOrder.Ascending },
        }),
        ModelAPI.getList<IncidentLabelRule>({
          modelType: IncidentLabelRule,
          query: { projectId },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            description: true,
            isEnabled: true,
            criteria: true,
            monitors: { _id: true },
            incidentSeverities: { _id: true },
            incidentLabels: { _id: true },
            monitorLabels: { _id: true },
            incidentTitlePattern: true,
            incidentDescriptionPattern: true,
            monitorNamePattern: true,
            monitorDescriptionPattern: true,
            labelsToAdd: { _id: true, name: true },
          },
          sort: { name: SortOrder.Ascending },
        }),
        ModelAPI.getList<IncidentOnCallRule>({
          modelType: IncidentOnCallRule,
          query: { projectId },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            description: true,
            isEnabled: true,
            criteria: true,
            monitors: { _id: true },
            incidentSeverities: { _id: true },
            incidentLabels: { _id: true },
            monitorLabels: { _id: true },
            incidentTitlePattern: true,
            incidentDescriptionPattern: true,
            monitorNamePattern: true,
            monitorDescriptionPattern: true,
            onCallDutyPolicies: { _id: true, name: true },
          },
          sort: { name: SortOrder.Ascending },
        }),
        ModelAPI.getList<RunbookRule>({
          modelType: RunbookRule,
          query: {
            projectId,
            triggerEntityType: RunbookRuleTriggerEntity.Incident,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            description: true,
            isEnabled: true,
            criteria: true,
            monitors: { _id: true },
            incidentSeverities: { _id: true },
            labels: { _id: true },
            monitorLabels: { _id: true },
            titlePattern: true,
            descriptionPattern: true,
            monitorNamePattern: true,
            monitorDescriptionPattern: true,
            runbooks: { _id: true, name: true },
          },
          sort: { name: SortOrder.Ascending },
        }),
        ModelAPI.getList<IncidentSlaRule>({
          modelType: IncidentSlaRule,
          query: { projectId },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            description: true,
            order: true,
            isEnabled: true,
            criteria: true,
            monitors: { _id: true },
            incidentSeverities: { _id: true },
            incidentLabels: { _id: true },
            monitorLabels: { _id: true },
            incidentTitlePattern: true,
            incidentDescriptionPattern: true,
            responseTimeInMinutes: true,
            resolutionTimeInMinutes: true,
          },
          sort: { order: SortOrder.Ascending },
        }),
        ModelAPI.getList<IncidentReminderRule>({
          modelType: IncidentReminderRule,
          query: { projectId },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            description: true,
            order: true,
            isEnabled: true,
            criteria: true,
            incidentSeverities: { _id: true },
            labels: { _id: true },
            reminderIntervalInMinutes: true,
          },
          sort: { order: SortOrder.Ascending },
        }),
        ModelAPI.getList<IncidentGroupingRule>({
          modelType: IncidentGroupingRule,
          query: { projectId },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            description: true,
            priority: true,
            isEnabled: true,
            criteria: true,
            monitors: { _id: true },
            incidentSeverities: { _id: true },
            incidentLabels: { _id: true },
            monitorLabels: { _id: true },
            incidentTitlePattern: true,
            incidentDescriptionPattern: true,
            monitorNamePattern: true,
            monitorDescriptionPattern: true,
            episodeTitleTemplate: true,
            timeWindowMinutes: true,
          },
          sort: { priority: SortOrder.Ascending },
        }),
        ModelAPI.getList<IncidentSeverity>({
          modelType: IncidentSeverity,
          query: { projectId, isArchived: false },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: { _id: true, name: true },
          sort: { order: SortOrder.Ascending },
        }),
        ModelAPI.getList<Monitor>({
          modelType: Monitor,
          query: { projectId },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            description: true,
            labels: { _id: true },
          },
          sort: { name: SortOrder.Ascending },
        }),
        ModelAPI.getList<Label>({
          modelType: Label,
          query: { projectId, isArchived: false },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: { _id: true, name: true },
          sort: { name: SortOrder.Ascending },
        }),
      ]);

      const privacyRules: Array<SimulatedRuleItem> = settledData(
        results[0],
      ).map((rule: IncidentPrivacyRule): SimulatedRuleItem => {
        return {
          id: rule._id?.toString() || "",
          name: rule.name || "Untitled rule",
          description: rule.description,
          isEnabled: rule.isEnabled !== false,
          criteria: rule.criteria,
          monitorIds: extractIds(rule.monitors),
          severityIds: extractIds(rule.incidentSeverities),
          labelIds: extractIds(rule.incidentLabels),
          monitorLabelIds: extractIds(rule.monitorLabels),
          titlePattern: rule.incidentTitlePattern,
          descriptionPattern: rule.incidentDescriptionPattern,
          monitorNamePattern: rule.monitorNamePattern,
          monitorDescriptionPattern: rule.monitorDescriptionPattern,
        };
      });

      const ownerRules: Array<SimulatedRuleItem> = settledData(results[1]).map(
        (rule: IncidentOwnerRule): SimulatedRuleItem => {
          return {
            id: rule._id?.toString() || "",
            name: rule.name || "Untitled rule",
            description: rule.description,
            isEnabled: rule.isEnabled !== false,
            criteria: rule.criteria,
            monitorIds: extractIds(rule.monitors),
            severityIds: extractIds(rule.incidentSeverities),
            labelIds: extractIds(rule.incidentLabels),
            monitorLabelIds: extractIds(rule.monitorLabels),
            titlePattern: rule.incidentTitlePattern,
            descriptionPattern: rule.incidentDescriptionPattern,
            monitorNamePattern: rule.monitorNamePattern,
            monitorDescriptionPattern: rule.monitorDescriptionPattern,
            ownerTeamNames: (rule.ownerTeams || []).map(
              (team: Team): string => {
                return team.name || "";
              },
            ),
            ownerUserNames: (rule.ownerUsers || []).map(
              (user: User): string => {
                return user.name?.toString() || user.email?.toString() || "";
              },
            ),
          };
        },
      );

      const labelRules: Array<SimulatedRuleItem> = settledData(results[2]).map(
        (rule: IncidentLabelRule): SimulatedRuleItem => {
          return {
            id: rule._id?.toString() || "",
            name: rule.name || "Untitled rule",
            description: rule.description,
            isEnabled: rule.isEnabled !== false,
            criteria: rule.criteria,
            monitorIds: extractIds(rule.monitors),
            severityIds: extractIds(rule.incidentSeverities),
            labelIds: extractIds(rule.incidentLabels),
            monitorLabelIds: extractIds(rule.monitorLabels),
            titlePattern: rule.incidentTitlePattern,
            descriptionPattern: rule.incidentDescriptionPattern,
            monitorNamePattern: rule.monitorNamePattern,
            monitorDescriptionPattern: rule.monitorDescriptionPattern,
            labelsToAdd: (rule.labelsToAdd || []).map(
              (label: Label): SimulatedLabelItem => {
                return {
                  id: label._id?.toString() || "",
                  name: label.name || "",
                };
              },
            ),
          };
        },
      );

      const onCallRules: Array<SimulatedRuleItem> = settledData(results[3]).map(
        (rule: IncidentOnCallRule): SimulatedRuleItem => {
          return {
            id: rule._id?.toString() || "",
            name: rule.name || "Untitled rule",
            description: rule.description,
            isEnabled: rule.isEnabled !== false,
            criteria: rule.criteria,
            monitorIds: extractIds(rule.monitors),
            severityIds: extractIds(rule.incidentSeverities),
            labelIds: extractIds(rule.incidentLabels),
            monitorLabelIds: extractIds(rule.monitorLabels),
            titlePattern: rule.incidentTitlePattern,
            descriptionPattern: rule.incidentDescriptionPattern,
            monitorNamePattern: rule.monitorNamePattern,
            monitorDescriptionPattern: rule.monitorDescriptionPattern,
            onCallPolicyNames: (rule.onCallDutyPolicies || []).map(
              (policy: OnCallDutyPolicy): string => {
                return policy.name || "";
              },
            ),
          };
        },
      );

      const runbookRules: Array<SimulatedRuleItem> = settledData(
        results[4],
      ).map((rule: RunbookRule): SimulatedRuleItem => {
        return {
          id: rule._id?.toString() || "",
          name: rule.name || "Untitled rule",
          description: rule.description,
          isEnabled: rule.isEnabled !== false,
          criteria: rule.criteria,
          monitorIds: extractIds(rule.monitors),
          severityIds: extractIds(rule.incidentSeverities),
          labelIds: extractIds(rule.labels),
          monitorLabelIds: extractIds(rule.monitorLabels),
          titlePattern: rule.titlePattern,
          descriptionPattern: rule.descriptionPattern,
          monitorNamePattern: rule.monitorNamePattern,
          monitorDescriptionPattern: rule.monitorDescriptionPattern,
          runbookNames: (rule.runbooks || []).map(
            (runbook: Runbook): string => {
              return runbook.name || "";
            },
          ),
        };
      });

      const slaRules: Array<SimulatedRuleItem> = settledData(results[5]).map(
        (rule: IncidentSlaRule): SimulatedRuleItem => {
          return {
            id: rule._id?.toString() || "",
            name: rule.name || "Untitled rule",
            description: rule.description,
            isEnabled: rule.isEnabled !== false,
            order: rule.order,
            criteria: rule.criteria,
            monitorIds: extractIds(rule.monitors),
            severityIds: extractIds(rule.incidentSeverities),
            labelIds: extractIds(rule.incidentLabels),
            monitorLabelIds: extractIds(rule.monitorLabels),
            titlePattern: rule.incidentTitlePattern,
            descriptionPattern: rule.incidentDescriptionPattern,
            responseTimeInMinutes: rule.responseTimeInMinutes,
            resolutionTimeInMinutes: rule.resolutionTimeInMinutes,
          };
        },
      );

      const reminderRules: Array<SimulatedRuleItem> = settledData(
        results[6],
      ).map((rule: IncidentReminderRule): SimulatedRuleItem => {
        return {
          id: rule._id?.toString() || "",
          name: rule.name || "Untitled rule",
          description: rule.description,
          isEnabled: rule.isEnabled !== false,
          order: rule.order,
          criteria: rule.criteria,
          severityIds: extractIds(rule.incidentSeverities),
          labelIds: extractIds(rule.labels),
          reminderIntervalInMinutes: rule.reminderIntervalInMinutes,
        };
      });

      const groupingRules: Array<SimulatedRuleItem> = settledData(
        results[7],
      ).map((rule: IncidentGroupingRule): SimulatedRuleItem => {
        return {
          id: rule._id?.toString() || "",
          name: rule.name || "Untitled rule",
          description: rule.description,
          isEnabled: rule.isEnabled !== false,
          order: rule.priority,
          criteria: rule.criteria,
          monitorIds: extractIds(rule.monitors),
          severityIds: extractIds(rule.incidentSeverities),
          labelIds: extractIds(rule.incidentLabels),
          monitorLabelIds: extractIds(rule.monitorLabels),
          titlePattern: rule.incidentTitlePattern,
          descriptionPattern: rule.incidentDescriptionPattern,
          monitorNamePattern: rule.monitorNamePattern,
          monitorDescriptionPattern: rule.monitorDescriptionPattern,
          episodeTitleTemplate: rule.episodeTitleTemplate,
          timeWindowMinutes: rule.timeWindowMinutes,
        };
      });

      setRulesByStage({
        privacy: privacyRules,
        owner: ownerRules,
        label: labelRules,
        onCall: onCallRules,
        runbook: runbookRules,
        sla: slaRules,
        reminder: reminderRules,
        grouping: groupingRules,
      });

      setSeverities(
        settledData(results[8]).map(
          (severity: IncidentSeverity): RulesHubSimpleOption => {
            return {
              id: severity._id?.toString() || "",
              name: severity.name || "",
            };
          },
        ),
      );

      setMonitors(
        settledData(results[9]).map(
          (monitor: Monitor): RulesHubMonitorOption => {
            return {
              id: monitor._id?.toString() || "",
              name: monitor.name || "",
              description: monitor.description,
              labelIds: extractIds(monitor.labels),
            };
          },
        ),
      );

      setLabels(
        settledData(results[10]).map((label: Label): RulesHubSimpleOption => {
          return {
            id: label._id?.toString() || "",
            name: label.name || "",
          };
        }),
      );
    } catch (err: unknown) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setIsLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadData();
  }, [loadData]);

  const stageRoutes: Partial<Record<SimulatedRuleStageKey, Route>> =
    useMemo(() => {
      return {
        privacy: RouteUtil.populateRouteParams(
          RouteMap[PageMap.INCIDENTS_SETTINGS_PRIVACY_RULES] as Route,
        ),
        owner: RouteUtil.populateRouteParams(
          RouteMap[PageMap.INCIDENTS_SETTINGS_OWNER_RULES] as Route,
        ),
        label: RouteUtil.populateRouteParams(
          RouteMap[PageMap.INCIDENTS_SETTINGS_LABEL_RULES] as Route,
        ),
        onCall: RouteUtil.populateRouteParams(
          RouteMap[PageMap.INCIDENTS_SETTINGS_ON_CALL_RULES] as Route,
        ),
        runbook: RouteUtil.populateRouteParams(
          RouteMap[PageMap.INCIDENTS_SETTINGS_RUNBOOK_RULES] as Route,
        ),
        sla: RouteUtil.populateRouteParams(
          RouteMap[PageMap.INCIDENTS_SETTINGS_SLA_RULES] as Route,
        ),
        reminder: RouteUtil.populateRouteParams(
          RouteMap[PageMap.INCIDENTS_SETTINGS_REMINDER_RULES] as Route,
        ),
        grouping: RouteUtil.populateRouteParams(
          RouteMap[PageMap.INCIDENTS_SETTINGS_GROUPING_RULES] as Route,
        ),
      };
    }, []);

  return (
    <EventRulesHub
      eventKind="incident"
      isLoading={isLoading}
      error={error}
      onRefresh={() => {
        void loadData();
      }}
      rulesByStage={rulesByStage}
      stageRoutes={stageRoutes}
      auditLogsRoute={RouteUtil.populateRouteParams(
        RouteMap[PageMap.INCIDENTS_SETTINGS_RULES_AUDIT_LOGS] as Route,
      )}
      severities={severities}
      monitors={monitors}
      labels={labels}
    />
  );
};

export default IncidentRulesHub;
