import AppLink from "../AppLink/AppLink";
import {
  ActiveAutomationEntityType,
  RUNBOOK_TRIGGER_ENTITY_FOR_ENTITY,
  WORKSPACE_EVENT_TYPE_FOR_ENTITY,
  doesWorkflowTriggerForEntity,
} from "./ActiveAutomationsUtil";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Runbook from "Common/Models/DatabaseModels/Runbook";
import RunbookRule from "Common/Models/DatabaseModels/RunbookRule";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import WorkspaceNotificationRule from "Common/Models/DatabaseModels/WorkspaceNotificationRule";
import Route from "Common/Types/API/Route";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import RunbookRuleTriggerEntity from "Common/Types/Runbook/RunbookRuleTriggerEntity";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import Card from "Common/UI/Components/Card/Card";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useState } from "react";
import useAsyncEffect from "use-async-effect";

export interface ComponentProps {
  entityType: ActiveAutomationEntityType;
}

interface AutomationSummaryItem {
  id: string;
  name: string;
  subtitle?: string | undefined;
  to: Route;
}

const ENTITY_COPY: Record<
  ActiveAutomationEntityType,
  {
    description: string;
    slackPage: PageMap;
    teamsPage: PageMap;
    mattermostPage: PageMap;
    matrixPage: PageMap;
  }
> = {
  [ActiveAutomationEntityType.Incident]: {
    description: translationKey(
      "Active workflows, runbook rules, and workspace notification rules that run automatically for incidents.",
    ),
    slackPage: PageMap.INCIDENTS_WORKSPACE_CONNECTION_SLACK,
    teamsPage: PageMap.INCIDENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
    mattermostPage: PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATTERMOST,
    matrixPage: PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATRIX,
  },
  [ActiveAutomationEntityType.Alert]: {
    description: translationKey(
      "Active workflows, runbook rules, and workspace notification rules that run automatically for alerts.",
    ),
    slackPage: PageMap.ALERTS_WORKSPACE_CONNECTION_SLACK,
    teamsPage: PageMap.ALERTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
    mattermostPage: PageMap.ALERTS_WORKSPACE_CONNECTION_MATTERMOST,
    matrixPage: PageMap.ALERTS_WORKSPACE_CONNECTION_MATRIX,
  },
  [ActiveAutomationEntityType.Monitor]: {
    description: translationKey(
      "Active workflows and workspace notification rules that run automatically for monitors.",
    ),
    slackPage: PageMap.MONITORS_WORKSPACE_CONNECTION_SLACK,
    teamsPage: PageMap.MONITORS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
    mattermostPage: PageMap.MONITORS_WORKSPACE_CONNECTION_MATTERMOST,
    matrixPage: PageMap.MONITORS_WORKSPACE_CONNECTION_MATRIX,
  },
  [ActiveAutomationEntityType.ScheduledMaintenance]: {
    description: translationKey(
      "Active workflows, runbook rules, and workspace notification rules that run automatically for scheduled maintenance events.",
    ),
    slackPage: PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_SLACK,
    teamsPage:
      PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
    mattermostPage:
      PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATTERMOST,
    matrixPage:
      PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATRIX,
  },
};

const CARD_TITLE: string = translationKey("Active Automations");
const WORKFLOWS_HEADING: string = translationKey("Workflows");
const RUNBOOK_RULES_HEADING: string = translationKey("Runbook Rules");
const WORKSPACE_RULES_HEADING: string = translationKey(
  "Workspace Notification Rules",
);
const NONE_CONFIGURED_TEXT: string = translationKey("None enabled");
const OPEN_WORKFLOWS_LINK: string = translationKey("Manage Workflows");

const ActiveAutomationsCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [workflows, setWorkflows] = useState<Array<AutomationSummaryItem>>([]);
  const [runbookRules, setRunbookRules] = useState<
    Array<AutomationSummaryItem>
  >([]);
  const [notificationRules, setNotificationRules] = useState<
    Array<AutomationSummaryItem>
  >([]);

  const entityConfig: (typeof ENTITY_COPY)[ActiveAutomationEntityType] =
    ENTITY_COPY[props.entityType];
  const runbookEntityType: RunbookRuleTriggerEntity | undefined =
    RUNBOOK_TRIGGER_ENTITY_FOR_ENTITY[props.entityType];

  useAsyncEffect(async () => {
    setIsLoading(true);
    const projectId: ReturnType<typeof ProjectUtil.getCurrentProjectId> =
      ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      setIsLoading(false);
      return;
    }

    const loadWorkflows: Promise<Array<AutomationSummaryItem>> = (async () => {
      try {
        const result: ListResult<Workflow> = await ModelAPI.getList<Workflow>({
          modelType: Workflow,
          query: {
            projectId,
            isEnabled: true,
            isArchived: false,
          },
          select: {
            _id: true,
            name: true,
            graph: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          sort: {},
        });

        return (result.data || [])
          .filter((wf: Workflow): boolean => {
            return doesWorkflowTriggerForEntity(wf.graph, props.entityType);
          })
          .map((wf: Workflow): AutomationSummaryItem => {
            return {
              id: wf._id?.toString() || "",
              name: wf.name || "Workflow",
              to: RouteUtil.populateRouteParams(
                RouteMap[PageMap.WORKFLOW_VIEW] as Route,
                { modelId: wf.id! },
              ),
            };
          });
      } catch {
        return [];
      }
    })();

    const loadRunbookRules: Promise<Array<AutomationSummaryItem>> =
      (async () => {
        if (!runbookEntityType) {
          return [];
        }

        try {
          const result: ListResult<RunbookRule> =
            await ModelAPI.getList<RunbookRule>({
              modelType: RunbookRule,
              query: {
                projectId,
                triggerEntityType: runbookEntityType,
                isEnabled: true,
              },
              select: {
                _id: true,
                name: true,
                runbooks: {
                  _id: true,
                  name: true,
                },
              },
              limit: LIMIT_PER_PROJECT,
              skip: 0,
              sort: {},
            });

          return (result.data || []).map(
            (rule: RunbookRule): AutomationSummaryItem => {
              const linkedRunbooks: Array<Runbook> = rule.runbooks || [];
              const firstRunbook: Runbook | undefined = linkedRunbooks[0];
              const runbookNames: string = linkedRunbooks
                .map((item: Runbook): string => {
                  return item.name || "";
                })
                .filter(Boolean)
                .join(", ");

              return {
                id: rule._id?.toString() || "",
                name: rule.name || "Runbook Rule",
                subtitle: runbookNames || undefined,
                to: firstRunbook?.id
                  ? RouteUtil.populateRouteParams(
                      RouteMap[PageMap.RUNBOOK_VIEW] as Route,
                      { modelId: firstRunbook.id },
                    )
                  : RouteUtil.populateRouteParams(
                      RouteMap[PageMap.RUNBOOKS] as Route,
                    ),
              };
            },
          );
        } catch {
          return [];
        }
      })();

    const loadNotificationRules: Promise<Array<AutomationSummaryItem>> =
      (async () => {
        try {
          const result: ListResult<WorkspaceNotificationRule> =
            await ModelAPI.getList<WorkspaceNotificationRule>({
              modelType: WorkspaceNotificationRule,
              query: {
                projectId,
                eventType: WORKSPACE_EVENT_TYPE_FOR_ENTITY[props.entityType],
              },
              select: {
                _id: true,
                name: true,
                workspaceType: true,
              },
              limit: LIMIT_PER_PROJECT,
              skip: 0,
              sort: {},
            });

          return (result.data || []).map(
            (rule: WorkspaceNotificationRule): AutomationSummaryItem => {
              const targetPage: PageMap =
                rule.workspaceType === WorkspaceType.MicrosoftTeams
                  ? entityConfig.teamsPage
                  : rule.workspaceType === WorkspaceType.Mattermost
                    ? entityConfig.mattermostPage
                    : rule.workspaceType === WorkspaceType.Matrix
                      ? entityConfig.matrixPage
                      : entityConfig.slackPage;

              return {
                id: rule._id?.toString() || "",
                name: rule.name || "Notification Rule",
                subtitle: rule.workspaceType || undefined,
                to: RouteUtil.populateRouteParams(
                  RouteMap[targetPage] as Route,
                ),
              };
            },
          );
        } catch {
          return [];
        }
      })();

    const [loadedWorkflows, loadedRunbookRules, loadedNotificationRules] =
      await Promise.all([
        loadWorkflows,
        loadRunbookRules,
        loadNotificationRules,
      ]);

    setWorkflows(loadedWorkflows);
    setRunbookRules(loadedRunbookRules);
    setNotificationRules(loadedNotificationRules);
    setIsLoading(false);
  }, [props.entityType]);

  const renderGroup: (data: {
    heading: string;
    icon: IconProp;
    items: Array<AutomationSummaryItem>;
    testId: string;
  }) => ReactElement = (data: {
    heading: string;
    icon: IconProp;
    items: Array<AutomationSummaryItem>;
    testId: string;
  }): ReactElement => {
    return (
      <div
        className="rounded-md border border-gray-200 bg-gray-50/50 p-3"
        data-testid={data.testId}
      >
        <div className="mb-2 flex items-center justify-between gap-2">
          <div className="flex items-center gap-1.5 text-sm font-medium text-gray-800">
            <Icon icon={data.icon} className="h-4 w-4 text-gray-500" />
            <span>{translator.translateText(data.heading)}</span>
          </div>
          <Pill
            text={String(data.items.length)}
            tone={data.items.length > 0 ? PillTone.Success : PillTone.Neutral}
            size={PillSize.Small}
            isDotHidden={true}
            isUserContent={true}
          />
        </div>

        {data.items.length === 0 ? (
          <p className="text-xs text-gray-500">
            {translator.translateText(NONE_CONFIGURED_TEXT)}
          </p>
        ) : (
          <ul className="space-y-1">
            {data.items.slice(0, 6).map((item: AutomationSummaryItem) => {
              return (
                <li
                  key={item.id || item.name}
                  className="flex items-center justify-between gap-2 text-xs"
                >
                  <AppLink
                    to={item.to}
                    className="truncate font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
                  >
                    {item.name}
                  </AppLink>
                  {item.subtitle && (
                    <span className="shrink-0 text-gray-500">
                      {item.subtitle}
                    </span>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </div>
    );
  };

  return (
    <Card
      title={translator.translateText(CARD_TITLE)}
      description={translator.translateText(entityConfig.description)}
    >
      {isLoading ? (
        <DetailListSkeleton fields={3} columns={3} />
      ) : (
        <div className="space-y-3" data-testid="active-automations-summary">
          <div
            className={`grid grid-cols-1 gap-3 ${runbookEntityType ? "md:grid-cols-3" : "md:grid-cols-2"}`}
          >
            {renderGroup({
              heading: WORKFLOWS_HEADING,
              icon: IconProp.Workflow,
              items: workflows,
              testId: "active-automations-workflows",
            })}
            {runbookEntityType &&
              renderGroup({
                heading: RUNBOOK_RULES_HEADING,
                icon: IconProp.BookOpen,
                items: runbookRules,
                testId: "active-automations-runbook-rules",
              })}
            {renderGroup({
              heading: WORKSPACE_RULES_HEADING,
              icon: IconProp.SendMessage,
              items: notificationRules,
              testId: "active-automations-workspace-rules",
            })}
          </div>
          <div className="flex justify-end">
            <AppLink
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.WORKFLOWS] as Route,
              )}
              className="text-xs font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
            >
              {translator.translateText(OPEN_WORKFLOWS_LINK) ||
                OPEN_WORKFLOWS_LINK}
            </AppLink>
          </div>
        </div>
      )}
    </Card>
  );
};

export default ActiveAutomationsCard;
