import MonitorViewLayout from "../Pages/Monitor/View/Layout";
import ComponentProps from "../Pages/PageComponentProps";
import PageMap from "../Utils/PageMap";
import RouteMap, { MonitorsRoutePath, RouteUtil } from "../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent, lazy, ReactElement } from "react";
import { Route as PageRoute, Routes } from "react-router-dom";

/*
 * The list, which the section opens on, is not here: App.tsx loads it as an
 * area of its own, at the section's own URL (#12722). Brought by these
 * routes, it came with every other monitor page too - a new monitor's
 * page, a monitor's tabs - its table, bulk actions, template change and
 * filters before their own code.
 */
import WorkspaceConnectionsOverview from "../Components/Workspace/WorkspaceConnectionsOverview";
import MonitorLabelRule from "Common/Models/DatabaseModels/MonitorLabelRule";
import MonitorOwnerRule from "Common/Models/DatabaseModels/MonitorOwnerRule";
import MonitorModel from "Common/Models/DatabaseModels/Monitor";
import { getDeveloperDocsRoutes } from "../Components/DeveloperDocs/DeveloperDocsRoutes";
import { DeveloperDocsScope } from "../Components/DeveloperDocs/DeveloperDocsPages";
import MovedPageRedirect from "../Components/Routing/MovedPageRedirect";

/*
 * Every page downloads when it is first opened (#12616). Imported
 * here, they all came with the list: a monitor's tabs, its step forms for
 * every monitor type and their setup guides, the settings, the workspace
 * connections - 1.9 MB of brotli more than a project's home, before the
 * list could draw.
 *
 * Their words still come with the section's (Utils/LocaleAreas.ts):
 * the build counts what this module loads lazily as part of its area. A
 * page waits for its code under the section's side menu
 * (Pages/Monitor/Layout.tsx) or a monitor's header and side menu
 * (Pages/Monitor/View/Layout.tsx), and a page whose code is gone after a
 * deploy moves the tab onto the new version, as a section does
 * (Common/UI/Components/ErrorBoundary.tsx).
 */
const WorkspaceConnectionSlack: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/WorkspaceConnectionSlack").default
> = lazy(() => {
  return import("../Pages/Monitor/WorkspaceConnectionSlack");
});

const WorkspaceConnectionTeams: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/WorkspaceConnectionMicrosoftTeams").default
> = lazy(() => {
  return import("../Pages/Monitor/WorkspaceConnectionMicrosoftTeams");
});

const WorkspaceConnectionMattermost: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/WorkspaceConnectionMattermost").default
> = lazy(() => {
  return import("../Pages/Monitor/WorkspaceConnectionMattermost");
});

const WorkspaceConnectionMatrix: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/WorkspaceConnectionMatrix").default
> = lazy(() => {
  return import("../Pages/Monitor/WorkspaceConnectionMatrix");
});

const MonitorViewMetrics: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/Metrics").default
> = lazy(() => {
  return import("../Pages/Monitor/View/Metrics");
});

const MonitorprobeDisconnected: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/ProbeDisconnected").default
> = lazy(() => {
  return import("../Pages/Monitor/ProbeDisconnected");
});

const MonitorProbeDisabled: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/ProbeDisabled").default
> = lazy(() => {
  return import("../Pages/Monitor/ProbeDisabled");
});

const MonitorView: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/Index").default
> = lazy(() => {
  return import("../Pages/Monitor/View/Index");
});

const MonitorViewDelete: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/Delete").default
> = lazy(() => {
  return import("../Pages/Monitor/View/Delete");
});

const MonitorViewLogs: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/Logs").default
> = lazy(() => {
  return import("../Pages/Monitor/View/Logs");
});

const MonitorViewCriteria: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/Criteria").default
> = lazy(() => {
  return import("../Pages/Monitor/View/Criteria");
});

const MonitorViewDependencies: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/Dependencies").default
> = lazy(() => {
  return import("../Pages/Monitor/View/Dependencies");
});

const MonitorViewStatusTimeline: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/StatusTimeline").default
> = lazy(() => {
  return import("../Pages/Monitor/View/StatusTimeline");
});

const MonitorViewSlos: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/Slos").default
> = lazy(() => {
  return import("../Pages/Monitor/View/Slos");
});

const MonitorIncidents: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/Incidents").default
> = lazy(() => {
  return import("../Pages/Monitor/View/Incidents");
});

const MonitorAlerts: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/Alerts").default
> = lazy(() => {
  return import("../Pages/Monitor/View/Alerts");
});

const MonitorNotOperational: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/NotOperationalMonitors").default
> = lazy(() => {
  return import("../Pages/Monitor/NotOperationalMonitors");
});

const MonitorDisabled: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/DisabledMonitors").default
> = lazy(() => {
  return import("../Pages/Monitor/DisabledMonitors");
});

const MonitorArchived: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/ArchivedMonitors").default
> = lazy(() => {
  return import("../Pages/Monitor/ArchivedMonitors");
});

const MonitorViewCustomFields: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/CustomFields").default
> = lazy(() => {
  return import("../Pages/Monitor/View/CustomFields");
});

const MonitorViewDocumentation: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/Documentation").default
> = lazy(() => {
  return import("../Pages/Monitor/View/Documentation");
});

const MonitorViewProbes: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/Probes").default
> = lazy(() => {
  return import("../Pages/Monitor/View/Probes");
});

const MonitorViewOwner: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/Owners").default
> = lazy(() => {
  return import("../Pages/Monitor/View/Owners");
});

const MonitorViewSettings: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/Settings").default
> = lazy(() => {
  return import("../Pages/Monitor/View/Settings");
});

const MonitorViewNotificationLogs: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/NotificationLogs").default
> = lazy(() => {
  return import("../Pages/Monitor/View/NotificationLogs");
});

const MonitorViewAuditLogs: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/View/AuditLogs").default
> = lazy(() => {
  return import("../Pages/Monitor/View/AuditLogs");
});

const MonitorCreate: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/Create").default
> = lazy(() => {
  return import("../Pages/Monitor/Create");
});

const MonitorGuidedSetup: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/GuidedSetup").default
> = lazy(() => {
  return import("../Pages/Monitor/GuidedSetup");
});

const MonitorSettingsStatus: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/Settings/MonitorStatus").default
> = lazy(() => {
  return import("../Pages/Monitor/Settings/MonitorStatus");
});

const MonitorSettingsCustomFields: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/Settings/MonitorCustomFields").default
> = lazy(() => {
  return import("../Pages/Monitor/Settings/MonitorCustomFields");
});

const MonitorSettingsSecrets: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/Settings/MonitorSecrets").default
> = lazy(() => {
  return import("../Pages/Monitor/Settings/MonitorSecrets");
});

const MonitorSettingsIncomingRequestSecrets: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/Settings/IncomingRequestSecrets").default
> = lazy(() => {
  return import("../Pages/Monitor/Settings/IncomingRequestSecrets");
});

const MonitorSettingsTemplates: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/Settings/MonitorTemplates").default
> = lazy(() => {
  return import("../Pages/Monitor/Settings/MonitorTemplates");
});

const MonitorSettingsTemplatesView: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/Settings/MonitorTemplatesView").default
> = lazy(() => {
  return import("../Pages/Monitor/Settings/MonitorTemplatesView");
});

const MonitorSettingsOwnerRules: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/Settings/MonitorOwnerRules").default
> = lazy(() => {
  return import("../Pages/Monitor/Settings/MonitorOwnerRules");
});

const MonitorSettingsLabelRules: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/Settings/MonitorLabelRules").default
> = lazy(() => {
  return import("../Pages/Monitor/Settings/MonitorLabelRules");
});

const MonitorSettingsProbes: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/Settings/MonitorProbes").default
> = lazy(() => {
  return import("../Pages/Monitor/Settings/MonitorProbes");
});

const MonitorSettingsProbeView: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/Settings/MonitorProbeView").default
> = lazy(() => {
  return import("../Pages/Monitor/Settings/MonitorProbeView");
});

const MonitorRulesAuditLogs: React.LazyExoticComponent<
  typeof import("../Pages/Monitor/Settings/MonitorRulesAuditLogs").default
> = lazy(() => {
  return import("../Pages/Monitor/Settings/MonitorRulesAuditLogs");
});

/*
 * Where a monitor's Interval page used to be, relative to the monitor's own
 * URL. The interval is on the Probes & Interval page now, with the probes
 * that check the monitor and how many of them must agree, so nothing in the
 * RouteMap points here any more; the URL is kept only so a bookmark or a
 * link in a wiki still arrives somewhere.
 */
export const MOVED_MONITOR_INTERVAL_PATH: string = "interval";

const MonitorRoutes: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <Routes>
      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITORS_DISABLED] || ""}
        element={
          <MonitorDisabled
            {...props}
            pageRoute={RouteMap[PageMap.MONITORS_DISABLED] as Route}
          />
        }
      />

      {/* Static `archived` outranks the monitor view's `:id`. */}
      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITORS_ARCHIVED] || ""}
        element={
          <MonitorArchived
            {...props}
            pageRoute={RouteMap[PageMap.MONITORS_ARCHIVED] as Route}
          />
        }
      />

      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITORS_PROBE_DISCONNECTED] || ""}
        element={
          <MonitorprobeDisconnected
            {...props}
            pageRoute={RouteMap[PageMap.MONITORS_PROBE_DISCONNECTED] as Route}
          />
        }
      />

      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITORS_PROBE_DISABLED] || ""}
        element={
          <MonitorProbeDisabled
            {...props}
            pageRoute={RouteMap[PageMap.MONITORS_PROBE_DISABLED] as Route}
          />
        }
      />

      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITORS_INOPERATIONAL] || ""}
        element={
          <MonitorNotOperational
            {...props}
            pageRoute={RouteMap[PageMap.MONITORS_INOPERATIONAL] as Route}
          />
        }
      />

      <PageRoute
        path={
          MonitorsRoutePath[PageMap.MONITORS_WORKSPACE_CONNECTION_SLACK] || ""
        }
        element={
          <WorkspaceConnectionSlack
            {...props}
            pageRoute={
              RouteMap[PageMap.MONITORS_WORKSPACE_CONNECTION_SLACK] as Route
            }
          />
        }
      />

      <PageRoute
        path={
          MonitorsRoutePath[
            PageMap.MONITORS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
          ] || ""
        }
        element={
          <WorkspaceConnectionTeams
            {...props}
            pageRoute={
              RouteMap[
                PageMap.MONITORS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
              ] as Route
            }
          />
        }
      />

      <PageRoute
        path={
          MonitorsRoutePath[PageMap.MONITORS_WORKSPACE_CONNECTION_MATTERMOST] ||
          ""
        }
        element={
          <WorkspaceConnectionMattermost
            {...props}
            pageRoute={
              RouteMap[
                PageMap.MONITORS_WORKSPACE_CONNECTION_MATTERMOST
              ] as Route
            }
          />
        }
      />

      <PageRoute
        path={
          MonitorsRoutePath[PageMap.MONITORS_WORKSPACE_CONNECTION_MATRIX] || ""
        }
        element={
          <WorkspaceConnectionMatrix
            {...props}
            pageRoute={
              RouteMap[PageMap.MONITORS_WORKSPACE_CONNECTION_MATRIX] as Route
            }
          />
        }
      />

      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITORS_WORKSPACE_CONNECTIONS] || ""}
        element={
          <WorkspaceConnectionsOverview
            slackPage={PageMap.MONITORS_WORKSPACE_CONNECTION_SLACK}
            microsoftTeamsPage={
              PageMap.MONITORS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
            }
            mattermostPage={PageMap.MONITORS_WORKSPACE_CONNECTION_MATTERMOST}
            matrixPage={PageMap.MONITORS_WORKSPACE_CONNECTION_MATRIX}
          />
        }
      />

      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITOR_CREATE] || ""}
        element={
          <MonitorCreate
            {...props}
            pageRoute={RouteMap[PageMap.MONITOR_CREATE] as Route}
          />
        }
      />

      {/* Guided setup: know when my website or API is down (#6804). */}
      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITOR_GUIDED_SETUP] || ""}
        element={
          <MonitorGuidedSetup
            {...props}
            pageRoute={RouteMap[PageMap.MONITOR_GUIDED_SETUP] as Route}
          />
        }
      />

      {/* Settings Routes */}
      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITORS_SETTINGS] || ""}
        element={
          <MonitorSettingsStatus
            {...props}
            pageRoute={RouteMap[PageMap.MONITORS_SETTINGS] as Route}
          />
        }
      />

      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITORS_SETTINGS_CUSTOM_FIELDS] || ""}
        element={
          <MonitorSettingsCustomFields
            {...props}
            pageRoute={
              RouteMap[PageMap.MONITORS_SETTINGS_CUSTOM_FIELDS] as Route
            }
          />
        }
      />

      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITORS_SETTINGS_SECRETS] || ""}
        element={
          <MonitorSettingsSecrets
            {...props}
            pageRoute={RouteMap[PageMap.MONITORS_SETTINGS_SECRETS] as Route}
          />
        }
      />

      <PageRoute
        path={
          MonitorsRoutePath[
            PageMap.MONITORS_SETTINGS_INCOMING_REQUEST_SECRETS
          ] || ""
        }
        element={
          <MonitorSettingsIncomingRequestSecrets
            {...props}
            pageRoute={
              RouteMap[
                PageMap.MONITORS_SETTINGS_INCOMING_REQUEST_SECRETS
              ] as Route
            }
          />
        }
      />

      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITORS_SETTINGS_TEMPLATES] || ""}
        element={
          <MonitorSettingsTemplates
            {...props}
            pageRoute={RouteMap[PageMap.MONITORS_SETTINGS_TEMPLATES] as Route}
          />
        }
      />

      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITORS_SETTINGS_TEMPLATES_VIEW] || ""}
        element={
          <MonitorSettingsTemplatesView
            {...props}
            pageRoute={
              RouteMap[PageMap.MONITORS_SETTINGS_TEMPLATES_VIEW] as Route
            }
          />
        }
      />

      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITORS_SETTINGS_OWNER_RULES] || ""}
        element={
          <MonitorSettingsOwnerRules
            {...props}
            pageRoute={RouteMap[PageMap.MONITORS_SETTINGS_OWNER_RULES] as Route}
          />
        }
      />
      <PageRoute
        path={
          MonitorsRoutePath[PageMap.MONITORS_SETTINGS_OWNER_RULE_VIEW] || ""
        }
        element={
          <MonitorSettingsOwnerRules
            {...props}
            pageRoute={
              RouteMap[PageMap.MONITORS_SETTINGS_OWNER_RULE_VIEW] as Route
            }
            ruleViewModelType={MonitorOwnerRule}
          />
        }
      />

      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITORS_SETTINGS_LABEL_RULES] || ""}
        element={
          <MonitorSettingsLabelRules
            {...props}
            pageRoute={RouteMap[PageMap.MONITORS_SETTINGS_LABEL_RULES] as Route}
          />
        }
      />

      <PageRoute
        path={
          MonitorsRoutePath[PageMap.MONITORS_SETTINGS_RULES_AUDIT_LOGS] || ""
        }
        element={
          <MonitorRulesAuditLogs
            {...props}
            pageRoute={
              RouteMap[PageMap.MONITORS_SETTINGS_RULES_AUDIT_LOGS] as Route
            }
          />
        }
      />
      <PageRoute
        path={
          MonitorsRoutePath[PageMap.MONITORS_SETTINGS_LABEL_RULE_VIEW] || ""
        }
        element={
          <MonitorSettingsLabelRules
            {...props}
            pageRoute={
              RouteMap[PageMap.MONITORS_SETTINGS_LABEL_RULE_VIEW] as Route
            }
            ruleViewModelType={MonitorLabelRule}
          />
        }
      />

      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITORS_SETTINGS_PROBES] || ""}
        element={
          <MonitorSettingsProbes
            {...props}
            pageRoute={RouteMap[PageMap.MONITORS_SETTINGS_PROBES] as Route}
          />
        }
      />

      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITORS_SETTINGS_PROBE_VIEW] || ""}
        element={
          <MonitorSettingsProbeView
            {...props}
            pageRoute={RouteMap[PageMap.MONITORS_SETTINGS_PROBE_VIEW] as Route}
          />
        }
      />

      {getDeveloperDocsRoutes({
        modelType: MonitorModel,
        scope: DeveloperDocsScope.List,
        props,
        mountPageKey: PageMap.MONITORS_ROOT,
      })}

      <PageRoute
        path={MonitorsRoutePath[PageMap.MONITOR_VIEW] || ""}
        element={<MonitorViewLayout />}
      >
        <PageRoute
          index
          element={
            <MonitorView
              {...props}
              pageRoute={RouteMap[PageMap.MONITOR_VIEW] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.MONITOR_VIEW_SETTINGS)}
          element={
            <MonitorViewSettings
              {...props}
              pageRoute={RouteMap[PageMap.MONITOR_VIEW_SETTINGS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.MONITOR_VIEW_OWNERS)}
          element={
            <MonitorViewOwner
              {...props}
              pageRoute={RouteMap[PageMap.MONITOR_VIEW_OWNERS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.MONITOR_VIEW_CRITERIA)}
          element={
            <MonitorViewCriteria
              {...props}
              pageRoute={RouteMap[PageMap.MONITOR_VIEW_CRITERIA] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.MONITOR_VIEW_DEPENDENCIES)}
          element={
            <MonitorViewDependencies
              {...props}
              pageRoute={RouteMap[PageMap.MONITOR_VIEW_DEPENDENCIES] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.MONITOR_VIEW_METRICS)}
          element={
            <MonitorViewMetrics
              {...props}
              pageRoute={RouteMap[PageMap.MONITOR_VIEW_METRICS] as Route}
            />
          }
        />

        <PageRoute
          path={MOVED_MONITOR_INTERVAL_PATH}
          element={<MovedPageRedirect pageMap={PageMap.MONITOR_VIEW_PROBES} />}
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.MONITOR_VIEW_DOCUMENTATION)}
          element={
            <MonitorViewDocumentation
              {...props}
              pageRoute={RouteMap[PageMap.MONITOR_VIEW_DOCUMENTATION] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.MONITOR_VIEW_STATUS_TIMELINE,
          )}
          element={
            <MonitorViewStatusTimeline
              {...props}
              pageRoute={
                RouteMap[PageMap.MONITOR_VIEW_STATUS_TIMELINE] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.MONITOR_VIEW_SLOS)}
          element={
            <MonitorViewSlos
              {...props}
              pageRoute={RouteMap[PageMap.MONITOR_VIEW_SLOS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.MONITOR_VIEW_INCIDENTS)}
          element={
            <MonitorIncidents
              {...props}
              pageRoute={RouteMap[PageMap.MONITOR_VIEW_INCIDENTS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.MONITOR_VIEW_ALERTS)}
          element={
            <MonitorAlerts
              {...props}
              pageRoute={RouteMap[PageMap.MONITOR_VIEW_ALERTS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.MONITOR_VIEW_DELETE)}
          element={
            <MonitorViewDelete
              {...props}
              pageRoute={RouteMap[PageMap.MONITOR_VIEW_DELETE] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.MONITOR_VIEW_CUSTOM_FIELDS)}
          element={
            <MonitorViewCustomFields
              {...props}
              pageRoute={RouteMap[PageMap.MONITOR_VIEW_CUSTOM_FIELDS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.MONITOR_VIEW_PROBES)}
          element={
            <MonitorViewProbes
              {...props}
              pageRoute={RouteMap[PageMap.MONITOR_VIEW_PROBES] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.MONITOR_VIEW_LOGS)}
          element={
            <MonitorViewLogs
              {...props}
              pageRoute={RouteMap[PageMap.MONITOR_VIEW_LOGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.MONITOR_VIEW_NOTIFICATION_LOGS,
          )}
          element={
            <MonitorViewNotificationLogs
              {...props}
              pageRoute={
                RouteMap[PageMap.MONITOR_VIEW_NOTIFICATION_LOGS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.MONITOR_VIEW_AUDIT_LOGS)}
          element={
            <MonitorViewAuditLogs
              {...props}
              pageRoute={RouteMap[PageMap.MONITOR_VIEW_AUDIT_LOGS] as Route}
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: MonitorModel,
          scope: DeveloperDocsScope.View,
          props,
        })}
      </PageRoute>
    </Routes>
  );
};

export default MonitorRoutes;
