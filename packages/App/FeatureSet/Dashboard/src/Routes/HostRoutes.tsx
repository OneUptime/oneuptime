import ComponentProps from "../Pages/PageComponentProps";
import HostLayout from "../Pages/Host/Layout";
import HostViewLayout from "../Pages/Host/View/Layout";
import HostTopology from "../Pages/Host/View/Topology";
import PageMap from "../Utils/PageMap";
import RouteMap, { RouteUtil, HostRoutePath } from "../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent, ReactElement } from "react";
import { Route as PageRoute, Routes } from "react-router-dom";

import Hosts from "../Pages/Host/Hosts";
import HostArchived from "../Pages/Host/Archived";
import HostDocumentation from "../Pages/Host/Documentation";
import HostCollectorConfigs from "../Pages/Host/CollectorConfigs";
import HostCollectorConfigView from "../Pages/Host/CollectorConfigView";
import HostCredentialProfiles from "../Pages/Host/CredentialProfiles";
import HostSettingsOwnerRules from "../Pages/Host/Settings/OwnerRules";
import HostSettingsLabelRules from "../Pages/Host/Settings/LabelRules";
import HostRulesAuditLogs from "../Pages/Host/Settings/RulesAuditLogs";
import HostOverview from "../Pages/Host/View/Overview";
import HostMetrics from "../Pages/Host/View/Metrics";
import HostRecommendations from "../Pages/Host/View/Recommendations";
import HostAiInsights from "../Pages/Host/View/AI/Insights";
import HostAiLogs from "../Pages/Host/View/AI/Logs";
import HostAiAgent from "../Pages/Host/View/AI/Agent";
import HostProcesses from "../Pages/Host/View/Processes";
import HostProcessView from "../Pages/Host/View/ProcessView";
import HostServices from "../Pages/Host/View/Services";
import HostServiceView from "../Pages/Host/View/ServiceView";
import HostSystemdUnits from "../Pages/Host/View/SystemdUnits";
import HostSystemdUnitView from "../Pages/Host/View/SystemdUnitView";
import HostLogs from "../Pages/Host/View/Logs";
import HostSecurityEvents from "../Pages/Host/View/SecurityEvents";
import HostTraces from "../Pages/Host/View/Traces";
import HostProfiles from "../Pages/Host/View/Profiles";
import HostIncidents from "../Pages/Host/View/Incidents";
import HostAlerts from "../Pages/Host/View/Alerts";
import HostScheduledMaintenance from "../Pages/Host/View/ScheduledMaintenance";
import HostOwners from "../Pages/Host/View/Owners";
import HostFeed from "../Pages/Host/View/Feed";
import HostAuditLogs from "../Pages/Host/View/AuditLogs";
import HostSettings from "../Pages/Host/View/Settings";
import HostDelete from "../Pages/Host/View/Delete";
import HostViewCollector from "../Pages/Host/View/Collector";
import HostLabelRule from "Common/Models/DatabaseModels/HostLabelRule";
import HostOwnerRule from "Common/Models/DatabaseModels/HostOwnerRule";
import HostModel from "Common/Models/DatabaseModels/Host";
import { getDeveloperDocsRoutes } from "../Components/DeveloperDocs/DeveloperDocsRoutes";
import { DeveloperDocsScope } from "../Components/DeveloperDocs/DeveloperDocsPages";

const HostRoutes: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <Routes>
      <PageRoute path="/" element={<HostLayout {...props} />}>
        <PageRoute
          path=""
          element={
            <Hosts {...props} pageRoute={RouteMap[PageMap.HOSTS] as Route} />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_DOCUMENTATION)}
          element={
            <HostDocumentation
              {...props}
              pageRoute={RouteMap[PageMap.HOST_DOCUMENTATION] as Route}
            />
          }
        />
        <PageRoute
          path={HostRoutePath[PageMap.HOST_SETTINGS_OWNER_RULES] || ""}
          element={
            <HostSettingsOwnerRules
              {...props}
              pageRoute={RouteMap[PageMap.HOST_SETTINGS_OWNER_RULES] as Route}
            />
          }
        />
        <PageRoute
          path={HostRoutePath[PageMap.HOST_SETTINGS_OWNER_RULE_VIEW] || ""}
          element={
            <HostSettingsOwnerRules
              {...props}
              pageRoute={
                RouteMap[PageMap.HOST_SETTINGS_OWNER_RULE_VIEW] as Route
              }
              ruleViewModelType={HostOwnerRule}
            />
          }
        />
        <PageRoute
          path={HostRoutePath[PageMap.HOST_SETTINGS_LABEL_RULES] || ""}
          element={
            <HostSettingsLabelRules
              {...props}
              pageRoute={RouteMap[PageMap.HOST_SETTINGS_LABEL_RULES] as Route}
            />
          }
        />

        <PageRoute
          path={HostRoutePath[PageMap.HOST_SETTINGS_RULES_AUDIT_LOGS] || ""}
          element={
            <HostRulesAuditLogs
              {...props}
              pageRoute={
                RouteMap[PageMap.HOST_SETTINGS_RULES_AUDIT_LOGS] as Route
              }
            />
          }
        />
        <PageRoute
          path={HostRoutePath[PageMap.HOST_SETTINGS_LABEL_RULE_VIEW] || ""}
          element={
            <HostSettingsLabelRules
              {...props}
              pageRoute={
                RouteMap[PageMap.HOST_SETTINGS_LABEL_RULE_VIEW] as Route
              }
              ruleViewModelType={HostLabelRule}
            />
          }
        />
        <PageRoute
          path={HostRoutePath[PageMap.HOST_COLLECTOR_CONFIGS] || ""}
          element={
            <HostCollectorConfigs
              {...props}
              pageRoute={RouteMap[PageMap.HOST_COLLECTOR_CONFIGS] as Route}
            />
          }
        />
        <PageRoute
          path={HostRoutePath[PageMap.HOST_COLLECTOR_CONFIG_VIEW] || ""}
          element={
            <HostCollectorConfigView
              {...props}
              pageRoute={RouteMap[PageMap.HOST_COLLECTOR_CONFIG_VIEW] as Route}
            />
          }
        />
        <PageRoute
          path={HostRoutePath[PageMap.HOST_CREDENTIAL_PROFILES] || ""}
          element={
            <HostCredentialProfiles
              {...props}
              pageRoute={RouteMap[PageMap.HOST_CREDENTIAL_PROFILES] as Route}
            />
          }
        />
        <PageRoute
          path={HostRoutePath[PageMap.HOST_ARCHIVED] || ""}
          element={
            <HostArchived
              {...props}
              pageRoute={RouteMap[PageMap.HOST_ARCHIVED] as Route}
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: HostModel,
          scope: DeveloperDocsScope.List,
          props,
          mountPageKey: PageMap.HOST_ROOT,
        })}
      </PageRoute>

      <PageRoute
        path={HostRoutePath[PageMap.HOST_VIEW] || ""}
        element={<HostViewLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <HostOverview
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_TOPOLOGY)}
          element={
            <HostTopology
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_TOPOLOGY] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_RECOMMENDATIONS)}
          element={
            <HostRecommendations
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_RECOMMENDATIONS] as Route}
            />
          }
        />

        {/* AI: Insights, Logs, and the resource AI agent */}
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_AI_INSIGHTS, 2)}
          element={
            <HostAiInsights
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_AI_INSIGHTS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_AI_LOGS, 2)}
          element={
            <HostAiLogs
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_AI_LOGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_AI_AGENT, 2)}
          element={
            <HostAiAgent
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_AI_AGENT] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_METRICS)}
          element={
            <HostMetrics
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_METRICS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_PROCESSES)}
          element={
            <HostProcesses
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_PROCESSES] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_PROCESS_VIEW, 2)}
          element={
            <HostProcessView
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_PROCESS_VIEW] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_SERVICES)}
          element={
            <HostServices
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_SERVICES] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_SERVICE_VIEW, 2)}
          element={
            <HostServiceView
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_SERVICE_VIEW] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_SYSTEMD_UNITS)}
          element={
            <HostSystemdUnits
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_SYSTEMD_UNITS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.HOST_VIEW_SYSTEMD_UNIT_VIEW,
            2,
          )}
          element={
            <HostSystemdUnitView
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_SYSTEMD_UNIT_VIEW] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_LOGS)}
          element={
            <HostLogs
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_LOGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_SECURITY_EVENTS)}
          element={
            <HostSecurityEvents
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_SECURITY_EVENTS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_TRACES)}
          element={
            <HostTraces
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_TRACES] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_PROFILES)}
          element={
            <HostProfiles
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_PROFILES] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_INCIDENTS)}
          element={
            <HostIncidents
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_INCIDENTS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_ALERTS)}
          element={
            <HostAlerts
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_ALERTS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.HOST_VIEW_SCHEDULED_MAINTENANCE,
          )}
          element={
            <HostScheduledMaintenance
              {...props}
              pageRoute={
                RouteMap[PageMap.HOST_VIEW_SCHEDULED_MAINTENANCE] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_OWNERS)}
          element={
            <HostOwners
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_OWNERS] as Route}
            />
          }
        />

        {/* Feed */}
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_FEED)}
          element={
            <HostFeed
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_FEED] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_AUDIT_LOGS)}
          element={
            <HostAuditLogs
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_AUDIT_LOGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_SETTINGS)}
          element={
            <HostSettings
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_SETTINGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_DELETE)}
          element={
            <HostDelete
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_DELETE] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.HOST_VIEW_DOCUMENTATION)}
          element={
            <HostViewCollector
              {...props}
              pageRoute={RouteMap[PageMap.HOST_VIEW_DOCUMENTATION] as Route}
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: HostModel,
          scope: DeveloperDocsScope.View,
          props,
        })}
      </PageRoute>
    </Routes>
  );
};

export default HostRoutes;
