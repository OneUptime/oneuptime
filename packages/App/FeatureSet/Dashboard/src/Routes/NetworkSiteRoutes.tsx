import ComponentProps from "../Pages/PageComponentProps";
import NetworkSiteViewLayout from "../Pages/NetworkSite/View/Layout";
import PageMap from "../Utils/PageMap";
import RouteMap, { RouteUtil, NetworkSiteRoutePath } from "../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent, ReactElement } from "react";
import { Route as PageRoute, Routes } from "react-router-dom";

// Pages
import NetworkSites from "../Pages/NetworkSite/Sites";
import NetworkSiteMap from "../Pages/NetworkSite/NetworkMap";
import NetworkSiteAssignmentRules from "../Pages/NetworkSite/AssignmentRules";
import NetworkSiteLinks from "../Pages/NetworkSite/Links";
import NetworkSiteSettingsSiteTypes from "../Pages/NetworkSite/Settings/SiteTypes";
import NetworkSiteView from "../Pages/NetworkSite/View/Index";
import NetworkSiteViewDevices from "../Pages/NetworkSite/View/Devices";
import NetworkSiteViewMonitors from "../Pages/NetworkSite/View/Monitors";
import NetworkSiteViewChildSites from "../Pages/NetworkSite/View/ChildSites";
import NetworkSiteViewEndpoints from "../Pages/NetworkSite/View/Endpoints";
import NetworkSiteViewTraffic from "../Pages/NetworkSite/View/Traffic";
import NetworkSiteViewStatusTimeline from "../Pages/NetworkSite/View/StatusTimeline";
import NetworkSiteViewScheduledMaintenance from "../Pages/NetworkSite/View/ScheduledMaintenance";
import NetworkSiteViewOwners from "../Pages/NetworkSite/View/Owners";
import NetworkSiteViewSettings from "../Pages/NetworkSite/View/Settings";
import NetworkSiteViewDelete from "../Pages/NetworkSite/View/Delete";
import NetworkSiteViewAuditLogs from "../Pages/NetworkSite/View/AuditLogs";
import NetworkSiteModel from "Common/Models/DatabaseModels/NetworkSite";
import { getDeveloperDocsRoutes } from "../Components/DeveloperDocs/DeveloperDocsRoutes";
import { DeveloperDocsScope } from "../Components/DeveloperDocs/DeveloperDocsPages";

const NetworkSiteRoutes: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <Routes>
      <PageRoute path="/">
        <PageRoute
          path=""
          element={
            <NetworkSites
              {...props}
              pageRoute={RouteMap[PageMap.NETWORK_SITES] as Route}
            />
          }
        />
        <PageRoute
          path={NetworkSiteRoutePath[PageMap.NETWORK_SITE_MAP] || ""}
          element={
            <NetworkSiteMap
              {...props}
              pageRoute={RouteMap[PageMap.NETWORK_SITE_MAP] as Route}
            />
          }
        />
        <PageRoute
          path={
            NetworkSiteRoutePath[PageMap.NETWORK_SITE_ASSIGNMENT_RULES] || ""
          }
          element={
            <NetworkSiteAssignmentRules
              {...props}
              pageRoute={
                RouteMap[PageMap.NETWORK_SITE_ASSIGNMENT_RULES] as Route
              }
            />
          }
        />
        <PageRoute
          path={NetworkSiteRoutePath[PageMap.NETWORK_SITE_LINKS] || ""}
          element={
            <NetworkSiteLinks
              {...props}
              pageRoute={RouteMap[PageMap.NETWORK_SITE_LINKS] as Route}
            />
          }
        />
        <PageRoute
          path={
            NetworkSiteRoutePath[PageMap.NETWORK_SITE_SETTINGS_SITE_TYPES] || ""
          }
          element={
            <NetworkSiteSettingsSiteTypes
              {...props}
              pageRoute={
                RouteMap[PageMap.NETWORK_SITE_SETTINGS_SITE_TYPES] as Route
              }
            />
          }
        />
      </PageRoute>

      <PageRoute
        path={NetworkSiteRoutePath[PageMap.NETWORK_SITE_VIEW] || ""}
        element={<NetworkSiteViewLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <NetworkSiteView
              {...props}
              pageRoute={RouteMap[PageMap.NETWORK_SITE_VIEW] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.NETWORK_SITE_VIEW_DEVICES)}
          element={
            <NetworkSiteViewDevices
              {...props}
              pageRoute={RouteMap[PageMap.NETWORK_SITE_VIEW_DEVICES] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.NETWORK_SITE_VIEW_MONITORS)}
          element={
            <NetworkSiteViewMonitors
              {...props}
              pageRoute={RouteMap[PageMap.NETWORK_SITE_VIEW_MONITORS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.NETWORK_SITE_VIEW_CHILD_SITES,
          )}
          element={
            <NetworkSiteViewChildSites
              {...props}
              pageRoute={
                RouteMap[PageMap.NETWORK_SITE_VIEW_CHILD_SITES] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.NETWORK_SITE_VIEW_ENDPOINTS,
          )}
          element={
            <NetworkSiteViewEndpoints
              {...props}
              pageRoute={RouteMap[PageMap.NETWORK_SITE_VIEW_ENDPOINTS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.NETWORK_SITE_VIEW_TRAFFIC)}
          element={
            <NetworkSiteViewTraffic
              {...props}
              pageRoute={RouteMap[PageMap.NETWORK_SITE_VIEW_TRAFFIC] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.NETWORK_SITE_VIEW_STATUS_TIMELINE,
          )}
          element={
            <NetworkSiteViewStatusTimeline
              {...props}
              pageRoute={
                RouteMap[PageMap.NETWORK_SITE_VIEW_STATUS_TIMELINE] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.NETWORK_SITE_VIEW_SCHEDULED_MAINTENANCE,
          )}
          element={
            <NetworkSiteViewScheduledMaintenance
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.NETWORK_SITE_VIEW_SCHEDULED_MAINTENANCE
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.NETWORK_SITE_VIEW_OWNERS)}
          element={
            <NetworkSiteViewOwners
              {...props}
              pageRoute={RouteMap[PageMap.NETWORK_SITE_VIEW_OWNERS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.NETWORK_SITE_VIEW_SETTINGS)}
          element={
            <NetworkSiteViewSettings
              {...props}
              pageRoute={RouteMap[PageMap.NETWORK_SITE_VIEW_SETTINGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.NETWORK_SITE_VIEW_AUDIT_LOGS,
          )}
          element={
            <NetworkSiteViewAuditLogs
              {...props}
              pageRoute={
                RouteMap[PageMap.NETWORK_SITE_VIEW_AUDIT_LOGS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.NETWORK_SITE_VIEW_DELETE)}
          element={
            <NetworkSiteViewDelete
              {...props}
              pageRoute={RouteMap[PageMap.NETWORK_SITE_VIEW_DELETE] as Route}
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: NetworkSiteModel,
          scope: DeveloperDocsScope.View,
          props,
        })}
      </PageRoute>
    </Routes>
  );
};

export default NetworkSiteRoutes;
