import ComponentProps from "../Pages/PageComponentProps";
import InventoryItemViewLayout from "../Pages/Inventory/View/Layout";
import PageMap from "../Utils/PageMap";
import RouteMap, { RouteUtil, InventoryRoutePath } from "../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent, ReactElement } from "react";
import { Navigate, Outlet, Route as PageRoute, Routes } from "react-router-dom";

// Pages
import InventoryOverview from "../Pages/Inventory/Overview";
import InventoryItems from "../Pages/Inventory/Items";
import InventoryDocumentation from "../Pages/Inventory/Documentation";
import InventoryItemOverview from "../Pages/Inventory/View/Index";
import InventoryItemRelationships from "../Pages/Inventory/View/Relationships";
import InventoryItemLogs from "../Pages/Inventory/View/Logs";
import InventoryItemTraces from "../Pages/Inventory/View/Traces";
import InventoryItemMetrics from "../Pages/Inventory/View/Metrics";
import InventoryItemProfiles from "../Pages/Inventory/View/Profiles";
import InventoryItemExceptions from "../Pages/Inventory/View/Exceptions";
import InventoryItemTelemetryRedirect from "../Pages/Inventory/View/Telemetry";
import InventoryItemSettings from "../Pages/Inventory/View/Settings";
import InventoryItemDelete from "../Pages/Inventory/View/Delete";
import InventoryItemIncidents from "../Pages/Inventory/View/Incidents";
import InventoryItemAlerts from "../Pages/Inventory/View/Alerts";
import InventoryItemScheduledMaintenance from "../Pages/Inventory/View/ScheduledMaintenance";
import InventoryItemCustomFields from "../Pages/Inventory/View/CustomFields";
import InventoryItemAuditLogs from "../Pages/Inventory/View/AuditLogs";
import InventoryArchived from "../Pages/Inventory/Archived";
import InventoryFleet from "../Pages/Inventory/Fleet";
import InventoryManagedDevices from "../Pages/Inventory/ManagedDevices";
import ManagedDeviceConnectionRecommendations from "../Pages/Inventory/ManagedDeviceConnectionRecommendations";
import InventoryCustomFields from "../Pages/Inventory/Settings/CustomFields";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import { getDeveloperDocsRoutes } from "../Components/DeveloperDocs/DeveloperDocsRoutes";
import { DeveloperDocsScope } from "../Components/DeveloperDocs/DeveloperDocsPages";

const InventoryRoutes: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <Routes>
      <PageRoute path="/" element={<Outlet />}>
        {/*
         * The bare product route lands on the Overview, so a link to
         * /inventory is never a blank page.
         */}
        <PageRoute
          index
          element={
            <InventoryOverview
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY] as Route}
            />
          }
        />
        <PageRoute
          path={InventoryRoutePath[PageMap.INVENTORY] || ""}
          element={
            <InventoryOverview
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY] as Route}
            />
          }
        />
        <PageRoute
          path={InventoryRoutePath[PageMap.INVENTORY_ITEMS] || ""}
          element={
            <InventoryItems
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_ITEMS] as Route}
            />
          }
        />
        <PageRoute
          path={InventoryRoutePath[PageMap.INVENTORY_FLEET] || ""}
          element={
            <InventoryFleet
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_FLEET] as Route}
            />
          }
        />
        <PageRoute
          path={InventoryRoutePath[PageMap.INVENTORY_DOCUMENTATION] || ""}
          element={
            <InventoryDocumentation
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_DOCUMENTATION] as Route}
            />
          }
        />
        <PageRoute
          path={InventoryRoutePath[PageMap.INVENTORY_MANAGED_DEVICES] || ""}
          element={
            <InventoryManagedDevices
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_MANAGED_DEVICES] as Route}
            />
          }
        />
        <PageRoute
          path={
            InventoryRoutePath[
              PageMap.INVENTORY_MANAGED_DEVICE_CONNECTION_RECOMMENDATIONS
            ] || ""
          }
          element={
            <ManagedDeviceConnectionRecommendations
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.INVENTORY_MANAGED_DEVICE_CONNECTION_RECOMMENDATIONS
                ] as Route
              }
            />
          }
        />
        <PageRoute
          path={InventoryRoutePath[PageMap.INVENTORY_ARCHIVED] || ""}
          element={
            <InventoryArchived
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_ARCHIVED] as Route}
            />
          }
        />
        <PageRoute
          path={
            InventoryRoutePath[PageMap.INVENTORY_SETTINGS_CUSTOM_FIELDS] || ""
          }
          element={
            <InventoryCustomFields
              {...props}
              pageRoute={
                RouteMap[PageMap.INVENTORY_SETTINGS_CUSTOM_FIELDS] as Route
              }
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: InventoryItem,
          scope: DeveloperDocsScope.List,
          props,
          mountPageKey: PageMap.INVENTORY_ROOT,
        })}
      </PageRoute>

      {/*
       * INVENTORY_VIEW_ROOT is a ModelTable URL prefix, not a page. Keep a
       * defensive route here so an old breadcrumb or hand-written URL can
       * never leave the dashboard on a blank layout.
       */}
      <PageRoute
        path="item"
        element={
          <Navigate
            replace={true}
            to={RouteUtil.populateRouteParams(
              RouteMap[PageMap.INVENTORY_ITEMS] as Route,
            ).toString()}
          />
        }
      />

      <PageRoute
        path={InventoryRoutePath[PageMap.INVENTORY_VIEW] || ""}
        element={<InventoryItemViewLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <InventoryItemOverview
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_VIEW] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INVENTORY_VIEW_RELATIONSHIPS,
          )}
          element={
            <InventoryItemRelationships
              {...props}
              pageRoute={
                RouteMap[PageMap.INVENTORY_VIEW_RELATIONSHIPS] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INVENTORY_VIEW_LOGS)}
          element={
            <InventoryItemLogs
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_VIEW_LOGS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INVENTORY_VIEW_TRACES)}
          element={
            <InventoryItemTraces
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_VIEW_TRACES] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INVENTORY_VIEW_METRICS)}
          element={
            <InventoryItemMetrics
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_VIEW_METRICS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INVENTORY_VIEW_PROFILES)}
          element={
            <InventoryItemProfiles
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_VIEW_PROFILES] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INVENTORY_VIEW_EXCEPTIONS)}
          element={
            <InventoryItemExceptions
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_VIEW_EXCEPTIONS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INVENTORY_VIEW_TELEMETRY)}
          element={
            <InventoryItemTelemetryRedirect
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_VIEW_TELEMETRY] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INVENTORY_VIEW_SETTINGS)}
          element={
            <InventoryItemSettings
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_VIEW_SETTINGS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INVENTORY_VIEW_DELETE)}
          element={
            <InventoryItemDelete
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_VIEW_DELETE] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INVENTORY_VIEW_INCIDENTS)}
          element={
            <InventoryItemIncidents
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_VIEW_INCIDENTS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INVENTORY_VIEW_ALERTS)}
          element={
            <InventoryItemAlerts
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_VIEW_ALERTS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INVENTORY_VIEW_SCHEDULED_MAINTENANCE,
          )}
          element={
            <InventoryItemScheduledMaintenance
              {...props}
              pageRoute={
                RouteMap[PageMap.INVENTORY_VIEW_SCHEDULED_MAINTENANCE] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INVENTORY_VIEW_CUSTOM_FIELDS,
          )}
          element={
            <InventoryItemCustomFields
              {...props}
              pageRoute={
                RouteMap[PageMap.INVENTORY_VIEW_CUSTOM_FIELDS] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INVENTORY_VIEW_AUDIT_LOGS)}
          element={
            <InventoryItemAuditLogs
              {...props}
              pageRoute={RouteMap[PageMap.INVENTORY_VIEW_AUDIT_LOGS] as Route}
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: InventoryItem,
          scope: DeveloperDocsScope.View,
          props,
        })}
      </PageRoute>
    </Routes>
  );
};

export default InventoryRoutes;
