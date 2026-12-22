import ComponentProps from "../Pages/PageComponentProps";
import SloLayout from "../Pages/Slo/Layout";
import SloViewLayout from "../Pages/Slo/View/Layout";
import PageMap from "../Utils/PageMap";
import RouteMap, { RouteUtil, SloRoutePath } from "../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import ServiceLevelObjectiveLabelRule from "Common/Models/DatabaseModels/ServiceLevelObjectiveLabelRule";
import ServiceLevelObjectiveMonitorRule from "Common/Models/DatabaseModels/ServiceLevelObjectiveMonitorRule";
import ServiceLevelObjectiveOwnerRule from "Common/Models/DatabaseModels/ServiceLevelObjectiveOwnerRule";
import React, { FunctionComponent, ReactElement } from "react";
import { Route as PageRoute, Routes } from "react-router-dom";

// Pages
import Slos from "../Pages/Slo/Slos";
import SlosArchived from "../Pages/Slo/Archived";
import SloSettingsOwnerRules from "../Pages/Slo/Settings/OwnerRules";
import SloSettingsLabelRules from "../Pages/Slo/Settings/LabelRules";
import SloView from "../Pages/Slo/View/Index";
import SloMonitors from "../Pages/Slo/View/Monitors";
import SloMonitorRules from "../Pages/Slo/View/MonitorRules";
import SloBurnRateRules from "../Pages/Slo/View/BurnRateRules";
import SloErrorBudgetPolicy from "../Pages/Slo/View/ErrorBudgetPolicy";
import SloMetrics from "../Pages/Slo/View/Metrics";
import SloMonthlyReport from "../Pages/Slo/View/MonthlyReport";
import SloCharts from "../Pages/Slo/View/Charts";
import SloAlerts from "../Pages/Slo/View/Alerts";
import SloIncidents from "../Pages/Slo/View/Incidents";
import SloFeedPage from "../Pages/Slo/View/Feed";
import SloAuditLogs from "../Pages/Slo/View/AuditLogs";
import SloOwners from "../Pages/Slo/View/Owners";
import SloSettings from "../Pages/Slo/View/Settings";
import SloDelete from "../Pages/Slo/View/Delete";
import SloWorkspaceConnectionSlack from "../Pages/Slo/WorkspaceConnectionSlack";
import SloWorkspaceConnectionMicrosoftTeams from "../Pages/Slo/WorkspaceConnectionMicrosoftTeams";
import SloWorkspaceConnectionMattermost from "../Pages/Slo/WorkspaceConnectionMattermost";
import SloWorkspaceConnectionMatrix from "../Pages/Slo/WorkspaceConnectionMatrix";
import WorkspaceConnectionsOverview from "../Components/Workspace/WorkspaceConnectionsOverview";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import { getDeveloperDocsRoutes } from "../Components/DeveloperDocs/DeveloperDocsRoutes";
import { DeveloperDocsScope } from "../Components/DeveloperDocs/DeveloperDocsPages";

const SloRoutes: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <Routes>
      <PageRoute path="/" element={<SloLayout {...props} />}>
        <PageRoute
          path=""
          element={
            <Slos {...props} pageRoute={RouteMap[PageMap.SLOS] as Route} />
          }
        />

        {/*
         * Inside the list layout, not the view layout: the list side menu is
         * the one that links here, and `archived` must never be taken for an
         * SLO id by the `:id` branch below.
         */}
        <PageRoute
          path={SloRoutePath[PageMap.SLOS_ARCHIVED] || ""}
          element={
            <SlosArchived
              {...props}
              pageRoute={RouteMap[PageMap.SLOS_ARCHIVED] as Route}
            />
          }
        />

        {/*
         * Project-wide rules, so list-layout pages like Archived: their
         * static `settings` segment outranks the view's `:id` below.
         */}
        <PageRoute
          path={SloRoutePath[PageMap.SLOS_SETTINGS_OWNER_RULES] || ""}
          element={
            <SloSettingsOwnerRules
              {...props}
              pageRoute={RouteMap[PageMap.SLOS_SETTINGS_OWNER_RULES] as Route}
            />
          }
        />
        <PageRoute
          path={SloRoutePath[PageMap.SLOS_SETTINGS_OWNER_RULE_VIEW] || ""}
          element={
            <SloSettingsOwnerRules
              {...props}
              pageRoute={
                RouteMap[PageMap.SLOS_SETTINGS_OWNER_RULE_VIEW] as Route
              }
              ruleViewModelType={ServiceLevelObjectiveOwnerRule}
            />
          }
        />

        <PageRoute
          path={SloRoutePath[PageMap.SLOS_SETTINGS_LABEL_RULES] || ""}
          element={
            <SloSettingsLabelRules
              {...props}
              pageRoute={RouteMap[PageMap.SLOS_SETTINGS_LABEL_RULES] as Route}
            />
          }
        />
        <PageRoute
          path={SloRoutePath[PageMap.SLOS_SETTINGS_LABEL_RULE_VIEW] || ""}
          element={
            <SloSettingsLabelRules
              {...props}
              pageRoute={
                RouteMap[PageMap.SLOS_SETTINGS_LABEL_RULE_VIEW] as Route
              }
              ruleViewModelType={ServiceLevelObjectiveLabelRule}
            />
          }
        />

        {/*
         * The rules that post SLOs' error budget policy changes to Slack,
         * Microsoft Teams and Mattermost, and the page that connects one:
         * list-layout pages, whose static segments outrank the view's `:id`.
         */}
        <PageRoute
          path={SloRoutePath[PageMap.SLOS_WORKSPACE_CONNECTION_SLACK] || ""}
          element={
            <SloWorkspaceConnectionSlack
              {...props}
              pageRoute={
                RouteMap[PageMap.SLOS_WORKSPACE_CONNECTION_SLACK] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            SloRoutePath[PageMap.SLOS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS] ||
            ""
          }
          element={
            <SloWorkspaceConnectionMicrosoftTeams
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SLOS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            SloRoutePath[PageMap.SLOS_WORKSPACE_CONNECTION_MATTERMOST] || ""
          }
          element={
            <SloWorkspaceConnectionMattermost
              {...props}
              pageRoute={
                RouteMap[PageMap.SLOS_WORKSPACE_CONNECTION_MATTERMOST] as Route
              }
            />
          }
        />

        <PageRoute
          path={SloRoutePath[PageMap.SLOS_WORKSPACE_CONNECTION_MATRIX] || ""}
          element={
            <SloWorkspaceConnectionMatrix
              {...props}
              pageRoute={
                RouteMap[PageMap.SLOS_WORKSPACE_CONNECTION_MATRIX] as Route
              }
            />
          }
        />

        <PageRoute
          path={SloRoutePath[PageMap.SLOS_WORKSPACE_CONNECTIONS] || ""}
          element={
            <WorkspaceConnectionsOverview
              slackPage={PageMap.SLOS_WORKSPACE_CONNECTION_SLACK}
              microsoftTeamsPage={
                PageMap.SLOS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
              }
              mattermostPage={PageMap.SLOS_WORKSPACE_CONNECTION_MATTERMOST}
              matrixPage={PageMap.SLOS_WORKSPACE_CONNECTION_MATRIX}
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: ServiceLevelObjective,
          scope: DeveloperDocsScope.List,
          props,
          mountPageKey: PageMap.SLOS_ROOT,
        })}
      </PageRoute>

      <PageRoute
        path={SloRoutePath[PageMap.SLO_VIEW] || ""}
        element={<SloViewLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <SloView
              {...props}
              pageRoute={RouteMap[PageMap.SLO_VIEW] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SLO_VIEW_MONITORS)}
          element={
            <SloMonitors
              {...props}
              pageRoute={RouteMap[PageMap.SLO_VIEW_MONITORS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SLO_VIEW_MONITOR_RULES)}
          element={
            <SloMonitorRules
              {...props}
              pageRoute={RouteMap[PageMap.SLO_VIEW_MONITOR_RULES] as Route}
            />
          }
        />

        {/*
         * A rule's own page is the Monitor Rules page rendered for one rule.
         * Two segments below the `:id` layout (monitor-rules/:subModelId), so
         * getLastPathForKey must keep both.
         */}
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SLO_VIEW_MONITOR_RULE_VIEW,
            2,
          )}
          element={
            <SloMonitorRules
              {...props}
              pageRoute={RouteMap[PageMap.SLO_VIEW_MONITOR_RULE_VIEW] as Route}
              ruleViewModelType={ServiceLevelObjectiveMonitorRule}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SLO_VIEW_BURN_RATE_RULES)}
          element={
            <SloBurnRateRules
              {...props}
              pageRoute={RouteMap[PageMap.SLO_VIEW_BURN_RATE_RULES] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SLO_VIEW_ERROR_BUDGET_POLICY,
          )}
          element={
            <SloErrorBudgetPolicy
              {...props}
              pageRoute={
                RouteMap[PageMap.SLO_VIEW_ERROR_BUDGET_POLICY] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SLO_VIEW_METRICS)}
          element={
            <SloMetrics
              {...props}
              pageRoute={RouteMap[PageMap.SLO_VIEW_METRICS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SLO_VIEW_MONTHLY_REPORT)}
          element={
            <SloMonthlyReport
              {...props}
              pageRoute={RouteMap[PageMap.SLO_VIEW_MONTHLY_REPORT] as Route}
            />
          }
        />

        {/*
         * No side menu entry links here any more - the history charts moved
         * into Metrics. The route stays so bookmarked and shared Charts links
         * keep opening instead of landing on a blank layout.
         */}
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SLO_VIEW_CHARTS)}
          element={
            <SloCharts
              {...props}
              pageRoute={RouteMap[PageMap.SLO_VIEW_CHARTS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SLO_VIEW_ALERTS)}
          element={
            <SloAlerts
              {...props}
              pageRoute={RouteMap[PageMap.SLO_VIEW_ALERTS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SLO_VIEW_INCIDENTS)}
          element={
            <SloIncidents
              {...props}
              pageRoute={RouteMap[PageMap.SLO_VIEW_INCIDENTS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SLO_VIEW_FEED)}
          element={
            <SloFeedPage
              {...props}
              pageRoute={RouteMap[PageMap.SLO_VIEW_FEED] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SLO_VIEW_OWNERS)}
          element={
            <SloOwners
              {...props}
              pageRoute={RouteMap[PageMap.SLO_VIEW_OWNERS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SLO_VIEW_SETTINGS)}
          element={
            <SloSettings
              {...props}
              pageRoute={RouteMap[PageMap.SLO_VIEW_SETTINGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SLO_VIEW_AUDIT_LOGS)}
          element={
            <SloAuditLogs
              {...props}
              pageRoute={RouteMap[PageMap.SLO_VIEW_AUDIT_LOGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SLO_VIEW_DELETE)}
          element={
            <SloDelete
              {...props}
              pageRoute={RouteMap[PageMap.SLO_VIEW_DELETE] as Route}
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: ServiceLevelObjective,
          scope: DeveloperDocsScope.View,
          props,
        })}
      </PageRoute>
    </Routes>
  );
};

export default SloRoutes;
