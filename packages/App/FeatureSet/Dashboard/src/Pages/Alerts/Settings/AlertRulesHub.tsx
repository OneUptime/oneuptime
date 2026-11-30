import DatabaseBaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AlertGroupingRule from "Common/Models/DatabaseModels/AlertGroupingRule";
import AlertIncidentRule from "Common/Models/DatabaseModels/AlertIncidentRule";
import AlertLabelRule from "Common/Models/DatabaseModels/AlertLabelRule";
import AlertOnCallRule from "Common/Models/DatabaseModels/AlertOnCallRule";
import AlertOwnerRule from "Common/Models/DatabaseModels/AlertOwnerRule";
import AlertPrivacyRule from "Common/Models/DatabaseModels/AlertPrivacyRule";
import AlertReminderRule from "Common/Models/DatabaseModels/AlertReminderRule";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import Label from "Common/Models/DatabaseModels/Label";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import Runbook from "Common/Models/DatabaseModels/Runbook";
import RunbookRule from "Common/Models/DatabaseModels/RunbookRule";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import Team from "Common/Models/DatabaseModels/Team";
import User from "Common/Models/DatabaseModels/User";
import Route from "Common/Types/API/Route";
import Includes from "Common/Types/BaseDatabase/Includes";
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
import ScheduledMaintenanceStateUtil from "../../../Utils/ScheduledMaintenanceState";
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

const AlertRulesHub: FunctionComponent<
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
  const [activeMaintenanceCount, setActiveMaintenanceCount] =
    useState<number>(0);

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
        PromiseSettledResult<ListResult<AlertPrivacyRule>>,
        PromiseSettledResult<ListResult<AlertOwnerRule>>,
        PromiseSettledResult<ListResult<AlertLabelRule>>,
        PromiseSettledResult<ListResult<AlertOnCallRule>>,
        PromiseSettledResult<ListResult<RunbookRule>>,
        PromiseSettledResult<ListResult<AlertIncidentRule>>,
        PromiseSettledResult<ListResult<AlertReminderRule>>,
        PromiseSettledResult<ListResult<AlertGroupingRule>>,
        PromiseSettledResult<ListResult<AlertSeverity>>,
        PromiseSettledResult<ListResult<Monitor>>,
        PromiseSettledResult<ListResult<Label>>,
        PromiseSettledResult<number>,
      ] = await Promise.allSettled([
        ModelAPI.getList<AlertPrivacyRule>({
          modelType: AlertPrivacyRule,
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
            alertSeverities: { _id: true },
            alertLabels: { _id: true },
            monitorLabels: { _id: true },
            alertTitlePattern: true,
            alertDescriptionPattern: true,
            monitorNamePattern: true,
            monitorDescriptionPattern: true,
          },
          sort: { name: SortOrder.Ascending },
        }),
        ModelAPI.getList<AlertOwnerRule>({
          modelType: AlertOwnerRule,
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
            alertSeverities: { _id: true },
            alertLabels: { _id: true },
            monitorLabels: { _id: true },
            alertTitlePattern: true,
            alertDescriptionPattern: true,
            monitorNamePattern: true,
            monitorDescriptionPattern: true,
            ownerTeams: { _id: true, name: true },
            ownerUsers: { _id: true, name: true, email: true },
          },
          sort: { name: SortOrder.Ascending },
        }),
        ModelAPI.getList<AlertLabelRule>({
          modelType: AlertLabelRule,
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
            alertSeverities: { _id: true },
            alertLabels: { _id: true },
            monitorLabels: { _id: true },
            alertTitlePattern: true,
            alertDescriptionPattern: true,
            monitorNamePattern: true,
            monitorDescriptionPattern: true,
            labelsToAdd: { _id: true, name: true },
          },
          sort: { name: SortOrder.Ascending },
        }),
        ModelAPI.getList<AlertOnCallRule>({
          modelType: AlertOnCallRule,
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
            alertSeverities: { _id: true },
            alertLabels: { _id: true },
            monitorLabels: { _id: true },
            alertTitlePattern: true,
            alertDescriptionPattern: true,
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
            triggerEntityType: RunbookRuleTriggerEntity.Alert,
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
            alertSeverities: { _id: true },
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
        ModelAPI.getList<AlertIncidentRule>({
          modelType: AlertIncidentRule,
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
            alertSeverities: { _id: true },
            alertLabels: { _id: true },
            monitorLabels: { _id: true },
            alertTitlePattern: true,
            alertDescriptionPattern: true,
            monitorNamePattern: true,
            monitorDescriptionPattern: true,
            incidentSeverity: { _id: true, name: true },
            declareAfterInMinutes: true,
          },
          sort: { order: SortOrder.Ascending },
        }),
        ModelAPI.getList<AlertReminderRule>({
          modelType: AlertReminderRule,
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
            alertSeverities: { _id: true },
            labels: { _id: true },
            reminderIntervalInMinutes: true,
          },
          sort: { order: SortOrder.Ascending },
        }),
        ModelAPI.getList<AlertGroupingRule>({
          modelType: AlertGroupingRule,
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
            alertSeverities: { _id: true },
            alertLabels: { _id: true },
            monitorLabels: { _id: true },
            alertTitlePattern: true,
            alertDescriptionPattern: true,
            monitorNamePattern: true,
            monitorDescriptionPattern: true,
            episodeTitleTemplate: true,
            timeWindowMinutes: true,
          },
          sort: { priority: SortOrder.Ascending },
        }),
        ModelAPI.getList<AlertSeverity>({
          modelType: AlertSeverity,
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
        (async (): Promise<number> => {
          const activeStates: Array<ScheduledMaintenanceState> =
            await ScheduledMaintenanceStateUtil.getActiveScheduledMaintenanceStates(
              projectId,
            );

          const activeStateIds: Array<ObjectID> = activeStates
            .map((state: ScheduledMaintenanceState): ObjectID | null => {
              return state.id;
            })
            .filter((id: ObjectID | null): id is ObjectID => {
              return id !== null;
            });

          if (activeStateIds.length === 0) {
            return 0;
          }

          return await ModelAPI.count<ScheduledMaintenance>({
            modelType: ScheduledMaintenance,
            query: {
              projectId,
              currentScheduledMaintenanceStateId: new Includes(activeStateIds),
            },
          });
        })(),
      ]);

      const privacyRules: Array<SimulatedRuleItem> = settledData(
        results[0],
      ).map((rule: AlertPrivacyRule): SimulatedRuleItem => {
        return {
          id: rule._id?.toString() || "",
          name: rule.name || "Untitled rule",
          description: rule.description,
          isEnabled: rule.isEnabled !== false,
          criteria: rule.criteria,
          monitorIds: extractIds(rule.monitors),
          severityIds: extractIds(rule.alertSeverities),
          labelIds: extractIds(rule.alertLabels),
          monitorLabelIds: extractIds(rule.monitorLabels),
          titlePattern: rule.alertTitlePattern,
          descriptionPattern: rule.alertDescriptionPattern,
          monitorNamePattern: rule.monitorNamePattern,
          monitorDescriptionPattern: rule.monitorDescriptionPattern,
        };
      });

      const ownerRules: Array<SimulatedRuleItem> = settledData(results[1]).map(
        (rule: AlertOwnerRule): SimulatedRuleItem => {
          return {
            id: rule._id?.toString() || "",
            name: rule.name || "Untitled rule",
            description: rule.description,
            isEnabled: rule.isEnabled !== false,
            criteria: rule.criteria,
            monitorIds: extractIds(rule.monitors),
            severityIds: extractIds(rule.alertSeverities),
            labelIds: extractIds(rule.alertLabels),
            monitorLabelIds: extractIds(rule.monitorLabels),
            titlePattern: rule.alertTitlePattern,
            descriptionPattern: rule.alertDescriptionPattern,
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
        (rule: AlertLabelRule): SimulatedRuleItem => {
          return {
            id: rule._id?.toString() || "",
            name: rule.name || "Untitled rule",
            description: rule.description,
            isEnabled: rule.isEnabled !== false,
            criteria: rule.criteria,
            monitorIds: extractIds(rule.monitors),
            severityIds: extractIds(rule.alertSeverities),
            labelIds: extractIds(rule.alertLabels),
            monitorLabelIds: extractIds(rule.monitorLabels),
            titlePattern: rule.alertTitlePattern,
            descriptionPattern: rule.alertDescriptionPattern,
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
        (rule: AlertOnCallRule): SimulatedRuleItem => {
          return {
            id: rule._id?.toString() || "",
            name: rule.name || "Untitled rule",
            description: rule.description,
            isEnabled: rule.isEnabled !== false,
            criteria: rule.criteria,
            monitorIds: extractIds(rule.monitors),
            severityIds: extractIds(rule.alertSeverities),
            labelIds: extractIds(rule.alertLabels),
            monitorLabelIds: extractIds(rule.monitorLabels),
            titlePattern: rule.alertTitlePattern,
            descriptionPattern: rule.alertDescriptionPattern,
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
          severityIds: extractIds(rule.alertSeverities),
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

      const alertToIncidentRules: Array<SimulatedRuleItem> = settledData(
        results[5],
      ).map((rule: AlertIncidentRule): SimulatedRuleItem => {
        return {
          id: rule._id?.toString() || "",
          name: rule.name || "Untitled rule",
          description: rule.description,
          isEnabled: rule.isEnabled !== false,
          order: rule.order,
          criteria: rule.criteria,
          monitorIds: extractIds(rule.monitors),
          severityIds: extractIds(rule.alertSeverities),
          labelIds: extractIds(rule.alertLabels),
          monitorLabelIds: extractIds(rule.monitorLabels),
          titlePattern: rule.alertTitlePattern,
          descriptionPattern: rule.alertDescriptionPattern,
          monitorNamePattern: rule.monitorNamePattern,
          monitorDescriptionPattern: rule.monitorDescriptionPattern,
          incidentSeverityName: rule.incidentSeverity?.name,
          declareAfterInMinutes: rule.declareAfterInMinutes,
        };
      });

      const reminderRules: Array<SimulatedRuleItem> = settledData(
        results[6],
      ).map((rule: AlertReminderRule): SimulatedRuleItem => {
        return {
          id: rule._id?.toString() || "",
          name: rule.name || "Untitled rule",
          description: rule.description,
          isEnabled: rule.isEnabled !== false,
          order: rule.order,
          criteria: rule.criteria,
          severityIds: extractIds(rule.alertSeverities),
          labelIds: extractIds(rule.labels),
          reminderIntervalInMinutes: rule.reminderIntervalInMinutes,
        };
      });

      const groupingRules: Array<SimulatedRuleItem> = settledData(
        results[7],
      ).map((rule: AlertGroupingRule): SimulatedRuleItem => {
        return {
          id: rule._id?.toString() || "",
          name: rule.name || "Untitled rule",
          description: rule.description,
          isEnabled: rule.isEnabled !== false,
          order: rule.priority,
          criteria: rule.criteria,
          monitorIds: extractIds(rule.monitors),
          severityIds: extractIds(rule.alertSeverities),
          labelIds: extractIds(rule.alertLabels),
          monitorLabelIds: extractIds(rule.monitorLabels),
          titlePattern: rule.alertTitlePattern,
          descriptionPattern: rule.alertDescriptionPattern,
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
        alertToIncident: alertToIncidentRules,
        reminder: reminderRules,
        grouping: groupingRules,
      });

      setSeverities(
        settledData(results[8]).map(
          (severity: AlertSeverity): RulesHubSimpleOption => {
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

      setActiveMaintenanceCount(
        results[11].status === "fulfilled" ? results[11].value : 0,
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
          RouteMap[PageMap.ALERTS_SETTINGS_PRIVACY_RULES] as Route,
        ),
        owner: RouteUtil.populateRouteParams(
          RouteMap[PageMap.ALERTS_SETTINGS_OWNER_RULES] as Route,
        ),
        label: RouteUtil.populateRouteParams(
          RouteMap[PageMap.ALERTS_SETTINGS_LABEL_RULES] as Route,
        ),
        onCall: RouteUtil.populateRouteParams(
          RouteMap[PageMap.ALERTS_SETTINGS_ON_CALL_RULES] as Route,
        ),
        runbook: RouteUtil.populateRouteParams(
          RouteMap[PageMap.ALERTS_SETTINGS_RUNBOOK_RULES] as Route,
        ),
        alertToIncident: RouteUtil.populateRouteParams(
          RouteMap[PageMap.ALERTS_SETTINGS_INCIDENT_RULES] as Route,
        ),
        reminder: RouteUtil.populateRouteParams(
          RouteMap[PageMap.ALERTS_SETTINGS_REMINDER_RULES] as Route,
        ),
        grouping: RouteUtil.populateRouteParams(
          RouteMap[PageMap.ALERTS_SETTINGS_GROUPING_RULES] as Route,
        ),
      };
    }, []);

  const activeGroupingRulesCount: number = useMemo(() => {
    return (rulesByStage.grouping || []).filter(
      (rule: SimulatedRuleItem): boolean => {
        return rule.isEnabled;
      },
    ).length;
  }, [rulesByStage.grouping]);

  return (
    <EventRulesHub
      eventKind="alert"
      isLoading={isLoading}
      error={error}
      onRefresh={() => {
        void loadData();
      }}
      rulesByStage={rulesByStage}
      stageRoutes={stageRoutes}
      auditLogsRoute={RouteUtil.populateRouteParams(
        RouteMap[PageMap.ALERTS_SETTINGS_RULES_AUDIT_LOGS] as Route,
      )}
      severities={severities}
      monitors={monitors}
      labels={labels}
      suppression={{
        activeMaintenanceCount,
        activeGroupingRulesCount,
        monitorsRoute: RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITORS] as Route,
        ),
        maintenanceRoute: RouteUtil.populateRouteParams(
          RouteMap[PageMap.SCHEDULED_MAINTENANCE_EVENTS] as Route,
        ),
        groupingRulesRoute: RouteUtil.populateRouteParams(
          RouteMap[PageMap.ALERTS_SETTINGS_GROUPING_RULES] as Route,
        ),
      }}
    />
  );
};

export default AlertRulesHub;
