import ComponentProps from "../Pages/PageComponentProps";
import StatusPageViewLayout from "../Pages/Service/View/Layout";
import ServiceLayout from "../Pages/Service/Layout";
import PageMap from "../Utils/PageMap";
import RouteMap, { RouteUtil, ServiceRoutePath } from "../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent, ReactElement } from "react";
import { Route as PageRoute, Routes } from "react-router-dom";

// Pages
import Services from "../Pages/Service/Services";
import ServicesGuidedSetup from "../Pages/Service/GuidedSetup";
import ServiceView from "../Pages/Service/View/Index";

import ServiceViewRecommendations from "../Pages/Service/View/Recommendations";
import ServiceViewMonitors from "../Pages/Service/View/Monitors";
import ServiceViewDependencies from "../Pages/Service/View/Dependencies";
import ServiceViewCustomFields from "../Pages/Service/View/CustomFields";

import ServiceViewLogs from "../Pages/Service/View/Logs";
import ServiceViewSecurityEvents from "../Pages/Service/View/SecurityEvents";

import ServiceViewTraces from "../Pages/Service/View/Traces";

import ServiceViewMetrics from "../Pages/Service/View/Metrics";

import ServiceViewProfiles from "../Pages/Service/View/Profiles";

import ServiceViewExceptions from "../Pages/Service/View/Exceptions";

import ServiceViewSourceMaps from "../Pages/Service/View/SourceMaps";

import ServiceViewDelete from "../Pages/Service/View/Delete";

import ServiceViewSettings from "../Pages/Service/View/Settings";

import ServiceViewOwners from "../Pages/Service/View/Owners";
import ServiceViewFeed from "../Pages/Service/View/Feed";

import ServiceViewAuditLogs from "../Pages/Service/View/AuditLogs";

import ServiceViewIncidents from "../Pages/Service/View/Incidents";

import ServiceViewAlerts from "../Pages/Service/View/Alerts";

import ServiceViewSlos from "../Pages/Service/View/Slos";

import ServiceViewScheduledMaintenance from "../Pages/Service/View/ScheduledMaintenance";
import ServiceViewDataSecurity from "../Pages/Service/View/DataSecurity";
import ServiceViewCompliance from "../Pages/Service/View/Compliance";

import ServiceSettingsOwnerRules from "../Pages/Service/Settings/OwnerRules";

import ServiceSettingsLabelRules from "../Pages/Service/Settings/LabelRules";
import ServiceRulesAuditLogs from "../Pages/Service/Settings/RulesAuditLogs";
import ServiceSettingsCustomFields from "../Pages/Service/Settings/CustomFields";

import ServiceArchived from "../Pages/Service/Archived";
import ServiceLabelRule from "Common/Models/DatabaseModels/ServiceLabelRule";
import ServiceOwnerRule from "Common/Models/DatabaseModels/ServiceOwnerRule";
import ServiceModel from "Common/Models/DatabaseModels/Service";
import { getDeveloperDocsRoutes } from "../Components/DeveloperDocs/DeveloperDocsRoutes";
import { DeveloperDocsScope } from "../Components/DeveloperDocs/DeveloperDocsPages";

const ServiceRoutes: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <Routes>
      <PageRoute path="/" element={<ServiceLayout {...props} />}>
        <PageRoute
          path={ServiceRoutePath[PageMap.SERVICES] || ""}
          element={
            <Services
              {...props}
              pageRoute={RouteMap[PageMap.SERVICES] as Route}
            />
          }
        />
        <PageRoute
          path={ServiceRoutePath[PageMap.SERVICE_SETTINGS_OWNER_RULES] || ""}
          element={
            <ServiceSettingsOwnerRules
              {...props}
              pageRoute={
                RouteMap[PageMap.SERVICE_SETTINGS_OWNER_RULES] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            ServiceRoutePath[PageMap.SERVICE_SETTINGS_OWNER_RULE_VIEW] || ""
          }
          element={
            <ServiceSettingsOwnerRules
              {...props}
              pageRoute={
                RouteMap[PageMap.SERVICE_SETTINGS_OWNER_RULE_VIEW] as Route
              }
              ruleViewModelType={ServiceOwnerRule}
            />
          }
        />
        <PageRoute
          path={ServiceRoutePath[PageMap.SERVICE_SETTINGS_LABEL_RULES] || ""}
          element={
            <ServiceSettingsLabelRules
              {...props}
              pageRoute={
                RouteMap[PageMap.SERVICE_SETTINGS_LABEL_RULES] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ServiceRoutePath[PageMap.SERVICE_SETTINGS_RULES_AUDIT_LOGS] || ""
          }
          element={
            <ServiceRulesAuditLogs
              {...props}
              pageRoute={
                RouteMap[PageMap.SERVICE_SETTINGS_RULES_AUDIT_LOGS] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            ServiceRoutePath[PageMap.SERVICE_SETTINGS_LABEL_RULE_VIEW] || ""
          }
          element={
            <ServiceSettingsLabelRules
              {...props}
              pageRoute={
                RouteMap[PageMap.SERVICE_SETTINGS_LABEL_RULE_VIEW] as Route
              }
              ruleViewModelType={ServiceLabelRule}
            />
          }
        />
        <PageRoute
          path={ServiceRoutePath[PageMap.SERVICE_SETTINGS_CUSTOM_FIELDS] || ""}
          element={
            <ServiceSettingsCustomFields
              {...props}
              pageRoute={
                RouteMap[PageMap.SERVICE_SETTINGS_CUSTOM_FIELDS] as Route
              }
            />
          }
        />
        <PageRoute
          path={ServiceRoutePath[PageMap.SERVICE_ARCHIVED] || ""}
          element={
            <ServiceArchived
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_ARCHIVED] as Route}
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: ServiceModel,
          scope: DeveloperDocsScope.List,
          props,
          mountPageKey: PageMap.SERVICE_ROOT,
        })}
      </PageRoute>

      {/*
       * Guided setup: send logs, metrics and traces, then get alerted
       * (#6806), with no side menu.
       */}
      <PageRoute
        path={ServiceRoutePath[PageMap.SERVICES_GUIDED_SETUP] || ""}
        element={
          <ServicesGuidedSetup
            {...props}
            pageRoute={RouteMap[PageMap.SERVICES_GUIDED_SETUP] as Route}
          />
        }
      />

      <PageRoute
        path={ServiceRoutePath[PageMap.SERVICE_VIEW] || ""}
        element={<StatusPageViewLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <ServiceView
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SERVICE_VIEW_RECOMMENDATIONS,
          )}
          element={
            <ServiceViewRecommendations
              {...props}
              pageRoute={
                RouteMap[PageMap.SERVICE_VIEW_RECOMMENDATIONS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_MONITORS)}
          element={
            <ServiceViewMonitors
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_MONITORS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_DEPENDENCIES)}
          element={
            <ServiceViewDependencies
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_DEPENDENCIES] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_CUSTOM_FIELDS)}
          element={
            <ServiceViewCustomFields
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_CUSTOM_FIELDS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_DELETE)}
          element={
            <ServiceViewDelete
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_DELETE] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_SETTINGS)}
          element={
            <ServiceViewSettings
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_SETTINGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_LOGS)}
          element={
            <ServiceViewLogs
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_LOGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SERVICE_VIEW_SECURITY_EVENTS,
          )}
          element={
            <ServiceViewSecurityEvents
              {...props}
              pageRoute={
                RouteMap[PageMap.SERVICE_VIEW_SECURITY_EVENTS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_TRACES)}
          element={
            <ServiceViewTraces
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_TRACES] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_METRICS)}
          element={
            <ServiceViewMetrics
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_METRICS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_PROFILES)}
          element={
            <ServiceViewProfiles
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_PROFILES] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_EXCEPTIONS)}
          element={
            <ServiceViewExceptions
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_EXCEPTIONS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_SOURCE_MAPS)}
          element={
            <ServiceViewSourceMaps
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_SOURCE_MAPS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_OWNERS)}
          element={
            <ServiceViewOwners
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_OWNERS] as Route}
            />
          }
        />

        {/* Feed */}
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_FEED)}
          element={
            <ServiceViewFeed
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_FEED] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_INCIDENTS)}
          element={
            <ServiceViewIncidents
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_INCIDENTS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_ALERTS)}
          element={
            <ServiceViewAlerts
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_ALERTS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_SLOS)}
          element={
            <ServiceViewSlos
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_SLOS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SERVICE_VIEW_SCHEDULED_MAINTENANCE,
          )}
          element={
            <ServiceViewScheduledMaintenance
              {...props}
              pageRoute={
                RouteMap[PageMap.SERVICE_VIEW_SCHEDULED_MAINTENANCE] as Route
              }
            />
          }
        />

        {/* Data Security: the sensitive data in this service's telemetry, and what to fix */}
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_DATA_SECURITY)}
          element={
            <ServiceViewDataSecurity
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_DATA_SECURITY] as Route}
            />
          }
        />

        {/* Compliance: how this service's telemetry stands against each framework */}
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_COMPLIANCE)}
          element={
            <ServiceViewCompliance
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_COMPLIANCE] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SERVICE_VIEW_AUDIT_LOGS)}
          element={
            <ServiceViewAuditLogs
              {...props}
              pageRoute={RouteMap[PageMap.SERVICE_VIEW_AUDIT_LOGS] as Route}
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: ServiceModel,
          scope: DeveloperDocsScope.View,
          props,
        })}
      </PageRoute>
    </Routes>
  );
};

export default ServiceRoutes;
