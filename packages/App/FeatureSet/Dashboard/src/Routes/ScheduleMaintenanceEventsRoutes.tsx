import Navigation from "Common/UI/Utils/Navigation";
import ComponentProps from "../Pages/PageComponentProps";
import ScheduledMaintenancesLaoyut from "../Pages/ScheduledMaintenanceEvents/Layout";
import ScheduledMaintenanceViewLayout from "../Pages/ScheduledMaintenanceEvents/View/Layout";
import PageMap from "../Utils/PageMap";
import RouteMap, {
  RouteUtil,
  ScheduledMaintenanceEventsRoutePath,
} from "../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent, ReactElement } from "react";
import { Route as PageRoute, Routes } from "react-router-dom";

// Pages

import ScheduledMaintenanceEvents from "../Pages/ScheduledMaintenanceEvents/ScheduledMaintenanceEvents";
import ScheduledMaintenanceCalendarPage from "../Pages/ScheduledMaintenanceEvents/Calendar";
import ScheduledMaintenanceEventView from "../Pages/ScheduledMaintenanceEvents/View/Index";
import ScheduledMaintenanceEventViewDelete from "../Pages/ScheduledMaintenanceEvents/View/Delete";

import ScheduledMaintenanceEventsWorkspaceConnectionMicrosoftTeams from "../Pages/ScheduledMaintenanceEvents/WorkspaceConnectionMicrosoftTeams";
import ScheduledMaintenanceEventsWorkspaceConnectionMattermost from "../Pages/ScheduledMaintenanceEvents/WorkspaceConnectionMattermost";
import ScheduledMaintenanceEventsWorkspaceConnectionMatrix from "../Pages/ScheduledMaintenanceEvents/WorkspaceConnectionMatrix";
import WorkspaceConnectionsOverview from "../Components/Workspace/WorkspaceConnectionsOverview";

import ScheduledMaintenanceEventViewOwner from "../Pages/ScheduledMaintenanceEvents/View/Owners";
import ScheduledMaintenanceEventViewRunbooks from "../Pages/ScheduledMaintenanceEvents/View/Runbooks";
import ScheduledMaintenanceEventViewAuditLogs from "../Pages/ScheduledMaintenanceEvents/View/AuditLogs";

import ScheduledMaintenanceEventsWorkspaceConnectionSlack from "../Pages/ScheduledMaintenanceEvents/WorkspaceConnectionSlack";

import ScheduledMaintenanceEventsViewSettings from "../Pages/ScheduledMaintenanceEvents/View/Settings";

import ScheduledMaintenanceEventViewStateTimeline from "../Pages/ScheduledMaintenanceEvents/View/StateTimeline";
import ScheduledMaintenanceEventInternalNote from "../Pages/ScheduledMaintenanceEvents/View/InternalNote";
import ScheduledMaintenanceEventPublicNote from "../Pages/ScheduledMaintenanceEvents/View/PublicNote";
import OngoingScheduledMaintenanceEvents from "../Pages/ScheduledMaintenanceEvents/Ongoing";
import ScheduledMaintenanceEventsViewCustomFields from "../Pages/ScheduledMaintenanceEvents/View/CustomFields";

import ScheduledMaintenanceEventViewNotificationLogs from "../Pages/ScheduledMaintenanceEvents/View/NotificationLogs";

import MovedPageRedirect from "../Components/Routing/MovedPageRedirect";

import ScheduledMaintenanceEventViewDescription from "../Pages/ScheduledMaintenanceEvents/View/Description";

import ScheduledMaintenanceEventCreate from "../Pages/ScheduledMaintenanceEvents/Create";
import RemountOnAddressChange from "../Components/CreateFromRecord/RemountOnAddressChange";

// Settings Pages
import ScheduledMaintenanceSettingsState from "../Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceState";

import ScheduledMaintenanceSettingsTemplates from "../Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceTemplates";

import ScheduledMaintenanceSettingsTemplatesView from "../Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceTemplateView";

import ScheduledMaintenanceSettingsNoteTemplates from "../Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceNoteTemplates";

import ScheduledMaintenanceSettingsNoteTemplatesView from "../Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceNoteTemplateView";

import ScheduledMaintenanceSettingsCustomFields from "../Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceCusomFields";

import ScheduledMaintenanceSettingsOwnerRules from "../Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceOwnerRules";
import ScheduledMaintenanceSettingsRunbookRules from "../Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceRunbookRules";

import ScheduledMaintenanceSettingsLabelRules from "../Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceLabelRules";

import ScheduledMaintenanceSettingsReminderRules from "../Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceReminderRules";

import ScheduledMaintenanceSettingsMeasurements from "../Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceMeasurements";

import ScheduledMaintenanceSettingsNumbering from "../Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceNumbering";

import ScheduledMaintenanceSettingsCalendar from "../Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceCalendarSettings";
import ScheduledMaintenanceSettingsPublicNoteApproval from "../Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenancePublicNoteApproval";
import ScheduledMaintenanceRulesAuditLogs from "../Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceRulesAuditLogs";
import MovedNumberPrefixPageRedirect from "../Components/NumberPrefix/MovedNumberPrefixPageRedirect";
import {
  MORE_SETTINGS_PATH,
  NUMBER_PREFIX_PATH,
} from "../Components/NumberPrefix/NumberPrefixSettings";
import ScheduledMaintenanceLabelRule from "Common/Models/DatabaseModels/ScheduledMaintenanceLabelRule";
import ScheduledMaintenanceOwnerRule from "Common/Models/DatabaseModels/ScheduledMaintenanceOwnerRule";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import { getDeveloperDocsRoutes } from "../Components/DeveloperDocs/DeveloperDocsRoutes";
import { DeveloperDocsScope } from "../Components/DeveloperDocs/DeveloperDocsPages";

const ScheduledMaintenanceEventsRoutes: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  let hideSideMenu: boolean = false;

  if (
    Navigation.isOnThisPage(
      RouteMap[PageMap.SCHEDULED_MAINTENANCE_EVENT_CREATE] as Route,
    )
  ) {
    hideSideMenu = true;
  }

  return (
    <Routes>
      {/*
       * Numbering was More Settings, then Number Prefix. Their old URLs
       * forward to it - outside the layout, so the side menu never flashes
       * on the way.
       */}
      <PageRoute
        path={MORE_SETTINGS_PATH}
        element={
          <MovedNumberPrefixPageRedirect
            pageMap={PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NUMBERING}
          />
        }
      />
      <PageRoute
        path={NUMBER_PREFIX_PATH}
        element={
          <MovedNumberPrefixPageRedirect
            pageMap={PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NUMBERING}
          />
        }
      />

      <PageRoute
        path="/"
        element={
          <ScheduledMaintenancesLaoyut {...props} hideSideMenu={hideSideMenu} />
        }
      >
        <PageRoute
          index
          element={
            <ScheduledMaintenanceEvents
              {...props}
              pageRoute={
                RouteMap[PageMap.SCHEDULED_MAINTENANCE_EVENTS] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.ONGOING_SCHEDULED_MAINTENANCE_EVENTS
            ] || ""
          }
          element={
            <OngoingScheduledMaintenanceEvents
              {...props}
              pageRoute={
                RouteMap[PageMap.ONGOING_SCHEDULED_MAINTENANCE_EVENTS] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_CALENDAR
            ] || ""
          }
          element={
            <ScheduledMaintenanceCalendarPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SCHEDULED_MAINTENANCE_EVENTS_CALENDAR] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_SLACK
            ] || ""
          }
          element={
            <ScheduledMaintenanceEventsWorkspaceConnectionSlack
              {...props}
              pageRoute={
                RouteMap[
                  PageMap
                    .SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_SLACK
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap
                .SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
            ] || ""
          }
          element={
            <ScheduledMaintenanceEventsWorkspaceConnectionMicrosoftTeams
              {...props}
              pageRoute={
                RouteMap[
                  PageMap
                    .SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap
                .SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATTERMOST
            ] || ""
          }
          element={
            <ScheduledMaintenanceEventsWorkspaceConnectionMattermost
              {...props}
              pageRoute={
                RouteMap[
                  PageMap
                    .SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATTERMOST
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATRIX
            ] || ""
          }
          element={
            <ScheduledMaintenanceEventsWorkspaceConnectionMatrix
              {...props}
              pageRoute={
                RouteMap[
                  PageMap
                    .SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATRIX
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTIONS
            ] || ""
          }
          element={
            <WorkspaceConnectionsOverview
              slackPage={
                PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_SLACK
              }
              microsoftTeamsPage={
                PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
              }
              mattermostPage={
                PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATTERMOST
              }
              matrixPage={
                PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATRIX
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENT_CREATE
            ] || ""
          }
          element={
            <RemountOnAddressChange>
              <ScheduledMaintenanceEventCreate
                {...props}
                pageRoute={
                  RouteMap[PageMap.SCHEDULED_MAINTENANCE_EVENT_CREATE] as Route
                }
              />
            </RemountOnAddressChange>
          }
        />

        {/* Settings Routes */}
        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_STATE
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsState
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_STATE
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_TEMPLATES
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsTemplates
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_TEMPLATES
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_TEMPLATES_VIEW
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsTemplatesView
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_TEMPLATES_VIEW
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NOTE_TEMPLATES
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsNoteTemplates
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NOTE_TEMPLATES
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NOTE_TEMPLATES_VIEW
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsNoteTemplatesView
              {...props}
              pageRoute={
                RouteMap[
                  PageMap
                    .SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NOTE_TEMPLATES_VIEW
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_CUSTOM_FIELDS
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsCustomFields
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_CUSTOM_FIELDS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_OWNER_RULES
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsOwnerRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_OWNER_RULES
                ] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_OWNER_RULE_VIEW
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsOwnerRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_OWNER_RULE_VIEW
                ] as Route
              }
              ruleViewModelType={ScheduledMaintenanceOwnerRule}
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_RUNBOOK_RULES
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsRunbookRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_RUNBOOK_RULES
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_LABEL_RULES
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsLabelRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_LABEL_RULES
                ] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_LABEL_RULE_VIEW
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsLabelRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_LABEL_RULE_VIEW
                ] as Route
              }
              ruleViewModelType={ScheduledMaintenanceLabelRule}
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_REMINDER_RULES
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsReminderRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_REMINDER_RULES
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_RULES_AUDIT_LOGS
            ] || ""
          }
          element={
            <ScheduledMaintenanceRulesAuditLogs
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_RULES_AUDIT_LOGS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_MEASUREMENTS
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsMeasurements
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_MEASUREMENTS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NUMBERING
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsNumbering
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NUMBERING
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_CALENDAR
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsCalendar
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_CALENDAR
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            ScheduledMaintenanceEventsRoutePath[
              PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_PUBLIC_NOTE_APPROVAL
            ] || ""
          }
          element={
            <ScheduledMaintenanceSettingsPublicNoteApproval
              {...props}
              pageRoute={
                RouteMap[
                  PageMap
                    .SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_PUBLIC_NOTE_APPROVAL
                ] as Route
              }
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: ScheduledMaintenance,
          scope: DeveloperDocsScope.List,
          props,
          mountPageKey: PageMap.SCHEDULED_MAINTENANCE_EVENTS_ROOT,
        })}
      </PageRoute>

      <PageRoute
        path={
          ScheduledMaintenanceEventsRoutePath[
            PageMap.SCHEDULED_MAINTENANCE_VIEW
          ] || ""
        }
        element={<ScheduledMaintenanceViewLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <ScheduledMaintenanceEventView
              {...props}
              pageRoute={RouteMap[PageMap.SCHEDULED_MAINTENANCE_VIEW] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SCHEDULED_MAINTENANCE_VIEW_CUSTOM_FIELDS,
          )}
          element={
            <ScheduledMaintenanceEventsViewCustomFields
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_VIEW_CUSTOM_FIELDS
                ] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SCHEDULED_MAINTENANCE_VIEW_NOTIFICATION_LOGS,
          )}
          element={
            <ScheduledMaintenanceEventViewNotificationLogs
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_VIEW_NOTIFICATION_LOGS
                ] as Route
              }
            />
          }
        />
        {/*
         * Scheduled maintenance events have no AI rules or remediation, so the
         * orphaned AI Logs tab was removed (#11676). Old bookmarks forward to
         * Notification Logs instead of showing a permanently empty page.
         */}
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SCHEDULED_MAINTENANCE_VIEW_AI_LOGS,
          )}
          element={
            <MovedPageRedirect
              pageMap={PageMap.SCHEDULED_MAINTENANCE_VIEW_NOTIFICATION_LOGS}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SCHEDULED_MAINTENANCE_VIEW_SETTINGS,
          )}
          element={
            <ScheduledMaintenanceEventsViewSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.SCHEDULED_MAINTENANCE_VIEW_SETTINGS] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SCHEDULED_MAINTENANCE_VIEW_DELETE,
          )}
          element={
            <ScheduledMaintenanceEventViewDelete
              {...props}
              pageRoute={
                RouteMap[PageMap.SCHEDULED_MAINTENANCE_VIEW_DELETE] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SCHEDULED_MAINTENANCE_VIEW_DESCRIPTION,
          )}
          element={
            <ScheduledMaintenanceEventViewDescription
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_VIEW_DESCRIPTION
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SCHEDULED_MAINTENANCE_VIEW_OWNERS,
          )}
          element={
            <ScheduledMaintenanceEventViewOwner
              {...props}
              pageRoute={
                RouteMap[PageMap.SCHEDULED_MAINTENANCE_VIEW_OWNERS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SCHEDULED_MAINTENANCE_VIEW_STATE_TIMELINE,
          )}
          element={
            <ScheduledMaintenanceEventViewStateTimeline
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SCHEDULED_MAINTENANCE_VIEW_STATE_TIMELINE
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SCHEDULED_MAINTENANCE_INTERNAL_NOTE,
          )}
          element={
            <ScheduledMaintenanceEventInternalNote
              {...props}
              pageRoute={
                RouteMap[PageMap.SCHEDULED_MAINTENANCE_INTERNAL_NOTE] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SCHEDULED_MAINTENANCE_PUBLIC_NOTE,
          )}
          element={
            <ScheduledMaintenanceEventPublicNote
              {...props}
              pageRoute={
                RouteMap[PageMap.SCHEDULED_MAINTENANCE_PUBLIC_NOTE] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SCHEDULED_MAINTENANCE_VIEW_RUNBOOKS,
          )}
          element={
            <ScheduledMaintenanceEventViewRunbooks
              {...props}
              pageRoute={
                RouteMap[PageMap.SCHEDULED_MAINTENANCE_VIEW_RUNBOOKS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SCHEDULED_MAINTENANCE_VIEW_AUDIT_LOGS,
          )}
          element={
            <ScheduledMaintenanceEventViewAuditLogs
              {...props}
              pageRoute={
                RouteMap[PageMap.SCHEDULED_MAINTENANCE_VIEW_AUDIT_LOGS] as Route
              }
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: ScheduledMaintenance,
          scope: DeveloperDocsScope.View,
          props,
        })}
      </PageRoute>
    </Routes>
  );
};

export default ScheduledMaintenanceEventsRoutes;
