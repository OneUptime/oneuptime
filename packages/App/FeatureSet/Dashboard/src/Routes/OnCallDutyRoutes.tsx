import OnCallDutyLayout from "../Pages/OnCallDuty/Layout";
import OnCallDutyPolicyViewLayout from "../Pages/OnCallDuty/OnCallDutyPolicy/Layout";
import OnCallDutyScheduleViewLayout from "../Pages/OnCallDuty/OnCallDutySchedule/Layout";
import ComponentProps from "../Pages/PageComponentProps";
import PageMap from "../Utils/PageMap";
import RouteMap, { OnCallDutyRoutePath, RouteUtil } from "../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent, ReactElement } from "react";
import { Route as PageRoute, Routes } from "react-router-dom";

// Polcies
import OnCallDutyPoliciesPage from "../Pages/OnCallDuty/OnCallDutyPolicies";
import OnCallDutyPoliciesArchivedPage from "../Pages/OnCallDuty/OnCallDutyPoliciesArchived";
import OnCallDutyExecutionLogs from "../Pages/OnCallDuty/OnCallDutyExecutionLogs";

import OnCallDutyUserOverrides from "../Pages/OnCallDuty/UserOverrides";
import OnCallDutyReadiness from "../Pages/OnCallDuty/Readiness";
import OnCallDutyGuidedSetup from "../Pages/OnCallDuty/GuidedSetup";
import OnCallDutyCalendarFeeds from "../Pages/OnCallDuty/CalendarFeeds";
import OnCallDutyHolidayCalendars from "../Pages/OnCallDuty/HolidayCalendars";
import OnCallDutyHolidayCalendarView from "../Pages/OnCallDuty/HolidayCalendarView";
import OnCallDutyScheduleTimeline from "../Pages/OnCallDuty/ScheduleTimeline";

import OnCallDutyPolicyViewUserOverrides from "../Pages/OnCallDuty/OnCallDutyPolicy/UserOverrides";
import OnCallDutyPolicyExecutionLogTimeline from "../Pages/OnCallDuty/OnCallDutyExecutionLogView";
import OnCallDutyPolicyView from "../Pages/OnCallDuty/OnCallDutyPolicy/Index";
import OnCallDutyPolicyViewSettings from "../Pages/OnCallDuty/OnCallDutyPolicy/Settings";
import OnCallDutyPolicyViewOwners from "../Pages/OnCallDuty/OnCallDutyPolicy/Owners";
import OnCallDutyPolicyViewAuditLogs from "../Pages/OnCallDuty/OnCallDutyPolicy/AuditLogs";

import OnCallDutyPolicyViewDelete from "../Pages/OnCallDuty/OnCallDutyPolicy/Delete";
import OnCallDutyPolicyViewLogs from "../Pages/OnCallDuty/OnCallDutyPolicy/ExecutionLogs";
import OnCallDutyPolicyViewLogsView from "../Pages/OnCallDuty/OnCallDutyPolicy/ExecutionLogView";

import OnCallDutyPolicyViewNotificationLogs from "../Pages/OnCallDuty/OnCallDutyPolicy/NotificationLogs";
import OnCallDutyPolicyViewEscalation from "../Pages/OnCallDuty/OnCallDutyPolicy/Escalation";
import OnCallDutyPolicyViewCustomFields from "../Pages/OnCallDuty/OnCallDutyPolicy/CustomFields";

// Schedules
import OnCallDutySchedules from "../Pages/OnCallDuty/OnCallDutySchedules";
import OnCallDutyScheduleView from "../Pages/OnCallDuty/OnCallDutySchedule/Index";
import OnCallDutyScheduleViewDelete from "../Pages/OnCallDuty/OnCallDutySchedule/Delete";
import OnCallDutyScheduleViewLayers from "../Pages/OnCallDuty/OnCallDutySchedule/Layers";
import OnCallDutyScheduleViewOverrides from "../Pages/OnCallDuty/OnCallDutySchedule/Overrides";

import OnCallDutyScheduleViewNotificationLogs from "../Pages/OnCallDuty/OnCallDutySchedule/NotificationLogs";
import OnCallDutyScheduleViewOwners from "../Pages/OnCallDuty/OnCallDutySchedule/Owners";
import OnCallDutyScheduleViewAuditLogs from "../Pages/OnCallDuty/OnCallDutySchedule/AuditLogs";
import OnCallDutyScheduleViewSettings from "../Pages/OnCallDuty/OnCallDutySchedule/Settings";

// slack
import WorkspaceConnectionSlack from "../Pages/OnCallDuty/WorkspaceConnectionSlack";

// Microsoft Teams
import WorkspaceConnectionTeams from "../Pages/OnCallDuty/WorkspaceConnectionMicrosoftTeams";
import WorkspaceConnectionMattermost from "../Pages/OnCallDuty/WorkspaceConnectionMattermost";
import WorkspaceConnectionMatrix from "../Pages/OnCallDuty/WorkspaceConnectionMatrix";
import WorkspaceConnectionsOverview from "../Components/Workspace/WorkspaceConnectionsOverview";

// User Time Logs
import OnCallDutyUserTimeLogs from "../Pages/OnCallDuty/OnCallDutyUserTimeLogs";

// Settings Pages
import OnCallDutySettingsCustomFields from "../Pages/OnCallDuty/Settings/OnCallDutyPolicyCustomFields";
import OnCallDutySettingsLabelRules from "../Pages/OnCallDuty/Settings/LabelRules";
import OnCallDutySettingsOwnerRules from "../Pages/OnCallDuty/Settings/OwnerRules";
import OnCallDutySettingsMessageLimits from "../Pages/OnCallDuty/Settings/MessageLimits";

// Incoming Call Policies
import IncomingCallPoliciesPage from "../Pages/OnCallDuty/IncomingCallPolicies";

import IncomingCallPolicyViewLayout from "../Pages/OnCallDuty/IncomingCallPolicy/Layout";

import IncomingCallPolicyView from "../Pages/OnCallDuty/IncomingCallPolicy/Index";

import IncomingCallPolicyViewEscalation from "../Pages/OnCallDuty/IncomingCallPolicy/Escalation";

import IncomingCallPolicyViewLogs from "../Pages/OnCallDuty/IncomingCallPolicy/Logs";

import IncomingCallPolicyViewLogView from "../Pages/OnCallDuty/IncomingCallPolicy/LogView";

import IncomingCallPolicyViewDelete from "../Pages/OnCallDuty/IncomingCallPolicy/Delete";

import IncomingCallPolicyViewOwners from "../Pages/OnCallDuty/IncomingCallPolicy/Owners";

import IncomingCallPolicyViewAuditLogs from "../Pages/OnCallDuty/IncomingCallPolicy/AuditLogs";

import IncomingCallPolicyViewSettings from "../Pages/OnCallDuty/IncomingCallPolicy/Settings";

import OnCallDutyPolicyLabelRule from "Common/Models/DatabaseModels/OnCallDutyPolicyLabelRule";
import OnCallDutyPolicyScheduleLabelRule from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLabelRule";
import IncomingCallPolicyLabelRule from "Common/Models/DatabaseModels/IncomingCallPolicyLabelRule";
import OnCallDutyPolicyOwnerRule from "Common/Models/DatabaseModels/OnCallDutyPolicyOwnerRule";
import OnCallDutyPolicyScheduleOwnerRule from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleOwnerRule";
import IncomingCallPolicyOwnerRule from "Common/Models/DatabaseModels/IncomingCallPolicyOwnerRule";
import OnCallDutyPolicyModel from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import IncomingCallPolicyModel from "Common/Models/DatabaseModels/IncomingCallPolicy";
import { getDeveloperDocsRoutes } from "../Components/DeveloperDocs/DeveloperDocsRoutes";
import MovedPageRedirect from "../Components/Routing/MovedPageRedirect";
import { MOVED_INCOMING_CALL_POLICY_DOCS_PATH } from "./MovedPagePaths";
import { DeveloperDocsScope } from "../Components/DeveloperDocs/DeveloperDocsPages";

const OnCallDutyRoutes: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <Routes>
      <PageRoute element={<OnCallDutyLayout {...props} />}>
        <PageRoute
          path={OnCallDutyRoutePath[PageMap.ON_CALL_DUTY] || ""}
          element={
            <OnCallDutyPoliciesPage
              {...props}
              pageRoute={RouteMap[PageMap.ON_CALL_DUTY] as Route}
            />
          }
        />

        <PageRoute
          path={
            OnCallDutyRoutePath[
              PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_SLACK
            ] || ""
          }
          element={
            <WorkspaceConnectionSlack
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_SLACK
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            OnCallDutyRoutePath[
              PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
            ] || ""
          }
          element={
            <WorkspaceConnectionTeams
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            OnCallDutyRoutePath[
              PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATTERMOST
            ] || ""
          }
          element={
            <WorkspaceConnectionMattermost
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATTERMOST
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            OnCallDutyRoutePath[
              PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATRIX
            ] || ""
          }
          element={
            <WorkspaceConnectionMatrix
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATRIX
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTIONS] ||
            ""
          }
          element={
            <WorkspaceConnectionsOverview
              slackPage={PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_SLACK}
              microsoftTeamsPage={
                PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
              }
              mattermostPage={
                PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATTERMOST
              }
              matrixPage={PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATRIX}
            />
          }
        />

        <PageRoute
          path={OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICIES] || ""}
          element={
            <OnCallDutyPoliciesPage
              {...props}
              pageRoute={RouteMap[PageMap.ON_CALL_DUTY_POLICIES] as Route}
            />
          }
        />

        {/* Static `policies/archived` outranks `policies/:id`. */}
        <PageRoute
          path={
            OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICIES_ARCHIVED] || ""
          }
          element={
            <OnCallDutyPoliciesArchivedPage
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_POLICIES_ARCHIVED] as Route
              }
            />
          }
        />
        <PageRoute
          path={OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_READINESS] || ""}
          element={
            <OnCallDutyReadiness
              {...props}
              pageRoute={RouteMap[PageMap.ON_CALL_DUTY_READINESS] as Route}
            />
          }
        />
        <PageRoute
          path={
            OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SCHEDULE_TIMELINE] || ""
          }
          element={
            <OnCallDutyScheduleTimeline
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_SCHEDULE_TIMELINE] as Route
              }
            />
          }
        />
        <PageRoute
          path={OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_CALENDAR_FEEDS] || ""}
          element={
            <OnCallDutyCalendarFeeds
              {...props}
              pageRoute={RouteMap[PageMap.ON_CALL_DUTY_CALENDAR_FEEDS] as Route}
            />
          }
        />
        <PageRoute
          path={
            OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_HOLIDAY_CALENDARS] || ""
          }
          element={
            <OnCallDutyHolidayCalendars
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_HOLIDAY_CALENDARS] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_HOLIDAY_CALENDAR_VIEW] ||
            ""
          }
          element={
            <OnCallDutyHolidayCalendarView
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_HOLIDAY_CALENDAR_VIEW] as Route
              }
            />
          }
        />
        <PageRoute
          path={OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_EXECUTION_LOGS] || ""}
          element={
            <OnCallDutyExecutionLogs
              {...props}
              pageRoute={RouteMap[PageMap.ON_CALL_DUTY_EXECUTION_LOGS] as Route}
            />
          }
        />

        <PageRoute
          path={
            OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICY_USER_OVERRIDES] ||
            ""
          }
          element={
            <OnCallDutyUserOverrides
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_POLICY_USER_OVERRIDES] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_EXECUTION_LOGS_TIMELINE] ||
            ""
          }
          element={
            <OnCallDutyPolicyExecutionLogTimeline
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_EXECUTION_LOGS_TIMELINE] as Route
              }
            />
          }
        />

        <PageRoute
          path={OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SCHEDULES] || ""}
          element={
            <OnCallDutySchedules
              {...props}
              pageRoute={RouteMap[PageMap.ON_CALL_DUTY_SCHEDULES] as Route}
            />
          }
        />

        <PageRoute
          path={OnCallDutyRoutePath[PageMap.ON_CALLDUTY_USER_TIME_LOGS] || ""}
          element={
            <OnCallDutyUserTimeLogs
              {...props}
              pageRoute={RouteMap[PageMap.ON_CALLDUTY_USER_TIME_LOGS] as Route}
            />
          }
        />

        {/* Settings Routes */}
        <PageRoute
          path={
            OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SETTINGS_CUSTOM_FIELDS] ||
            ""
          }
          element={
            <OnCallDutySettingsCustomFields
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_SETTINGS_CUSTOM_FIELDS] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SETTINGS_LABEL_RULES] || ""
          }
          element={
            <OnCallDutySettingsLabelRules
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_SETTINGS_LABEL_RULES] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            OnCallDutyRoutePath[
              PageMap.ON_CALL_DUTY_SETTINGS_LABEL_RULE_VIEW
            ] || ""
          }
          element={
            <OnCallDutySettingsLabelRules
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_SETTINGS_LABEL_RULE_VIEW] as Route
              }
              ruleViewModelType={OnCallDutyPolicyLabelRule}
            />
          }
        />
        <PageRoute
          path={
            OnCallDutyRoutePath[
              PageMap.ON_CALL_DUTY_SETTINGS_SCHEDULE_LABEL_RULE_VIEW
            ] || ""
          }
          element={
            <OnCallDutySettingsLabelRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_SETTINGS_SCHEDULE_LABEL_RULE_VIEW
                ] as Route
              }
              ruleViewModelType={OnCallDutyPolicyScheduleLabelRule}
            />
          }
        />
        <PageRoute
          path={
            OnCallDutyRoutePath[
              PageMap.ON_CALL_DUTY_SETTINGS_INCOMING_CALL_POLICY_LABEL_RULE_VIEW
            ] || ""
          }
          element={
            <OnCallDutySettingsLabelRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap
                    .ON_CALL_DUTY_SETTINGS_INCOMING_CALL_POLICY_LABEL_RULE_VIEW
                ] as Route
              }
              ruleViewModelType={IncomingCallPolicyLabelRule}
            />
          }
        />

        <PageRoute
          path={
            OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SETTINGS_OWNER_RULES] || ""
          }
          element={
            <OnCallDutySettingsOwnerRules
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_SETTINGS_OWNER_RULES] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            OnCallDutyRoutePath[
              PageMap.ON_CALL_DUTY_SETTINGS_OWNER_RULE_VIEW
            ] || ""
          }
          element={
            <OnCallDutySettingsOwnerRules
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_SETTINGS_OWNER_RULE_VIEW] as Route
              }
              ruleViewModelType={OnCallDutyPolicyOwnerRule}
            />
          }
        />
        <PageRoute
          path={
            OnCallDutyRoutePath[
              PageMap.ON_CALL_DUTY_SETTINGS_SCHEDULE_OWNER_RULE_VIEW
            ] || ""
          }
          element={
            <OnCallDutySettingsOwnerRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_SETTINGS_SCHEDULE_OWNER_RULE_VIEW
                ] as Route
              }
              ruleViewModelType={OnCallDutyPolicyScheduleOwnerRule}
            />
          }
        />
        <PageRoute
          path={
            OnCallDutyRoutePath[
              PageMap.ON_CALL_DUTY_SETTINGS_INCOMING_CALL_POLICY_OWNER_RULE_VIEW
            ] || ""
          }
          element={
            <OnCallDutySettingsOwnerRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap
                    .ON_CALL_DUTY_SETTINGS_INCOMING_CALL_POLICY_OWNER_RULE_VIEW
                ] as Route
              }
              ruleViewModelType={IncomingCallPolicyOwnerRule}
            />
          }
        />

        <PageRoute
          path={
            OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SETTINGS_MESSAGE_LIMITS] ||
            ""
          }
          element={
            <OnCallDutySettingsMessageLimits
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_SETTINGS_MESSAGE_LIMITS] as Route
              }
            />
          }
        />

        {/* Incoming Call Policies */}
        <PageRoute
          path={
            OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICIES] ||
            ""
          }
          element={
            <IncomingCallPoliciesPage
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICIES] as Route
              }
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: OnCallDutyPolicyModel,
          scope: DeveloperDocsScope.List,
          props,
          mountPageKey: PageMap.ON_CALL_DUTY_ROOT,
        })}
      </PageRoute>

      {/*
       * Guided setup: page the right person, and escalate (#6805). Its own
       * page, outside the side menu's layout, as Monitors' guided setup is.
       */}
      <PageRoute
        path={OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_GUIDED_SETUP] || ""}
        element={
          <OnCallDutyGuidedSetup
            {...props}
            pageRoute={RouteMap[PageMap.ON_CALL_DUTY_GUIDED_SETUP] as Route}
          />
        }
      />

      <PageRoute
        path={OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICY_VIEW] || ""}
        element={<OnCallDutyPolicyViewLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <OnCallDutyPolicyView
              {...props}
              pageRoute={RouteMap[PageMap.ON_CALL_DUTY_POLICY_VIEW] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_POLICY_VIEW_DELETE,
          )}
          element={
            <OnCallDutyPolicyViewDelete
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_POLICY_VIEW_DELETE] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_POLICY_VIEW_SETTINGS,
          )}
          element={
            <OnCallDutyPolicyViewSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_POLICY_VIEW_SETTINGS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_POLICY_VIEW_OWNERS,
          )}
          element={
            <OnCallDutyPolicyViewOwners
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_POLICY_VIEW_OWNERS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_POLICY_VIEW_AUDIT_LOGS,
          )}
          element={
            <OnCallDutyPolicyViewAuditLogs
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_POLICY_VIEW_AUDIT_LOGS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_POLICY_VIEW_ESCALATION,
          )}
          element={
            <OnCallDutyPolicyViewEscalation
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_POLICY_VIEW_ESCALATION] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_POLICY_VIEW_USER_OVERRIDES,
          )}
          element={
            <OnCallDutyPolicyViewUserOverrides
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_POLICY_VIEW_USER_OVERRIDES
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_POLICY_VIEW_CUSTOM_FIELDS,
          )}
          element={
            <OnCallDutyPolicyViewCustomFields
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_POLICY_VIEW_CUSTOM_FIELDS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_POLICY_VIEW_EXECUTION_LOGS,
          )}
          element={
            <OnCallDutyPolicyViewLogs
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_POLICY_VIEW_EXECUTION_LOGS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_POLICY_VIEW_EXECUTION_LOG_VIEW,
            2,
          )}
          element={
            <OnCallDutyPolicyViewLogsView
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_POLICY_VIEW_EXECUTION_LOG_VIEW
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_POLICY_VIEW_NOTIFICATION_LOGS,
          )}
          element={
            <OnCallDutyPolicyViewNotificationLogs
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_POLICY_VIEW_NOTIFICATION_LOGS
                ] as Route
              }
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: OnCallDutyPolicyModel,
          scope: DeveloperDocsScope.View,
          props,
        })}
      </PageRoute>
      <PageRoute
        path={OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW] || ""}
        element={<OnCallDutyScheduleViewLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <OnCallDutyScheduleView
              {...props}
              pageRoute={RouteMap[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_DELETE,
          )}
          element={
            <OnCallDutyScheduleViewDelete
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_DELETE] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_LAYERS,
          )}
          element={
            <OnCallDutyScheduleViewLayers
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_LAYERS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_OVERRIDES,
          )}
          element={
            <OnCallDutyScheduleViewOverrides
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_OVERRIDES] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_NOTIFICATION_LOGS,
          )}
          element={
            <OnCallDutyScheduleViewNotificationLogs
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_NOTIFICATION_LOGS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_OWNERS,
          )}
          element={
            <OnCallDutyScheduleViewOwners
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_OWNERS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_AUDIT_LOGS,
          )}
          element={
            <OnCallDutyScheduleViewAuditLogs
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_AUDIT_LOGS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_SETTINGS,
          )}
          element={
            <OnCallDutyScheduleViewSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_SETTINGS] as Route
              }
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: OnCallDutyPolicySchedule,
          scope: DeveloperDocsScope.View,
          props,
        })}
      </PageRoute>

      {/*
       * An incoming call policy's Documentation page drew a manual of its own
       * in the product; the docs page is the one place for it now, linked
       * from the policy list (View Documentation). Its old address forwards
       * to the policy's Overview - outside the layout, so the side menu never
       * flashes on the way.
       */}
      <PageRoute
        path={MOVED_INCOMING_CALL_POLICY_DOCS_PATH}
        element={
          <MovedPageRedirect
            pageMap={PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW}
          />
        }
      />

      {/* Incoming Call Policy View Routes */}
      <PageRoute
        path={
          OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW] ||
          ""
        }
        element={<IncomingCallPolicyViewLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <IncomingCallPolicyView
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_ESCALATION,
          )}
          element={
            <IncomingCallPolicyViewEscalation
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_ESCALATION
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_OWNERS,
          )}
          element={
            <IncomingCallPolicyViewOwners
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_OWNERS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_AUDIT_LOGS,
          )}
          element={
            <IncomingCallPolicyViewAuditLogs
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_AUDIT_LOGS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_LOGS,
          )}
          element={
            <IncomingCallPolicyViewLogs
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_LOGS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_LOG_VIEW,
            2,
          )}
          element={
            <IncomingCallPolicyViewLogView
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_LOG_VIEW
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_SETTINGS,
          )}
          element={
            <IncomingCallPolicyViewSettings
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_SETTINGS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_DELETE,
          )}
          element={
            <IncomingCallPolicyViewDelete
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_DELETE
                ] as Route
              }
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: IncomingCallPolicyModel,
          scope: DeveloperDocsScope.View,
          props,
        })}
      </PageRoute>
    </Routes>
  );
};

export default OnCallDutyRoutes;
