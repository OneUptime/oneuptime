import ComponentProps from "../Pages/PageComponentProps";
import UserSettingsLayout from "../Pages/UserSettings/Layout";
import PageMap from "../Utils/PageMap";
import RouteMap, { UserSettingsRoutePath } from "../Utils/RouteMap";
import MovedPageRedirect from "../Components/Routing/MovedPageRedirect";
import Route from "Common/Types/API/Route";
import OnCallRuleKind, {
  MOVED_ON_CALL_RULES_PATHS,
  getOnCallRuleKindQuery,
} from "Common/Types/NotificationRule/OnCallRuleKind";
import React, { FunctionComponent, ReactElement } from "react";
import { Route as PageRoute, Routes } from "react-router-dom";

// Pages
import UserSettingsNotificationMethods from "../Pages/UserSettings/NotificationMethods";
import UserSettingsCustomFields from "../Pages/UserSettings/CustomFields";
import UserSettingsOnCallRules from "../Pages/UserSettings/OnCallRules";

import UserSettingsMicrosoftTeamsIntegration from "../Pages/UserSettings/MicrosoftTeamsIntegration";
import UserSettingsMattermostIntegration from "../Pages/UserSettings/MattermostIntegration";
import UserSettingsMatrixIntegration from "../Pages/UserSettings/MatrixIntegration";

import UserSettingsNotificationLogs from "../Pages/UserSettings/OnCallLogs";
import UserSettingsNotificationLogsTimeline from "../Pages/UserSettings/OnCallLogsTimeline";
import UserSettingsNotiifcationSetting from "../Pages/UserSettings/NotificationSettings";

import UserSettingsSlackIntegration from "../Pages/UserSettings/SlackIntegration";

import UserSettingsIncomingCallPhoneNumbers from "../Pages/UserSettings/IncomingCallPhoneNumbers";

import UserSettingsSetup from "../Pages/UserSettings/Setup";
import UserSettingsGuidedOnboarding from "../Pages/UserSettings/GuidedOnboarding";
import UserSettingsLanding from "../Pages/UserSettings/Landing";

import UserSettingsOnCallCalendarFeed from "../Pages/UserSettings/OnCallCalendarFeed";

import UserSettingsEmailPreferences from "../Pages/UserSettings/EmailPreferences";

const UserSettingsRoutes: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <Routes>
      {/*
       * Guided member onboarding (#11797): full-width page outside User
       * Settings' side menu so a newly joined member sees one clear path.
       */}
      <PageRoute
        path={UserSettingsRoutePath[PageMap.USER_SETTINGS_ONBOARDING] || ""}
        element={
          <UserSettingsGuidedOnboarding
            {...props}
            pageRoute={RouteMap[PageMap.USER_SETTINGS_ONBOARDING] as Route}
          />
        }
      />
      <PageRoute element={<UserSettingsLayout {...props} />}>
        {/*
         * User Settings' own address (PageMap.USER_SETTINGS), where the nav
         * bar's User Settings, Search and the "User Settings" crumb go: on
         * to the setup checklist while essential steps are left, and to
         * Notification Methods - its own address, as always - after
         * (#7039). It drew an empty page.
         */}
        <PageRoute
          index
          element={
            <UserSettingsLanding
              {...props}
              pageRoute={RouteMap[PageMap.USER_SETTINGS] as Route}
            />
          }
        />
        <PageRoute
          path={UserSettingsRoutePath[PageMap.USER_SETTINGS_SETUP] || ""}
          element={
            <UserSettingsSetup
              {...props}
              pageRoute={RouteMap[PageMap.USER_SETTINGS_SETUP] as Route}
            />
          }
        />
        <PageRoute
          path={
            UserSettingsRoutePath[PageMap.USER_SETTINGS_CUSTOM_FIELDS] || ""
          }
          element={
            <UserSettingsCustomFields
              {...props}
              pageRoute={RouteMap[PageMap.USER_SETTINGS_CUSTOM_FIELDS] as Route}
            />
          }
        />
        <PageRoute
          path={UserSettingsRoutePath[PageMap.USER_SETTINGS_ON_CALL_LOGS] || ""}
          element={
            <UserSettingsNotificationLogs
              {...props}
              pageRoute={RouteMap[PageMap.USER_SETTINGS_ON_CALL_LOGS] as Route}
            />
          }
        />

        <PageRoute
          path={
            UserSettingsRoutePath[
              PageMap.USER_SETTINGS_ON_CALL_LOGS_TIMELINE
            ] || ""
          }
          element={
            <UserSettingsNotificationLogsTimeline
              {...props}
              pageRoute={
                RouteMap[PageMap.USER_SETTINGS_ON_CALL_LOGS_TIMELINE] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            UserSettingsRoutePath[
              PageMap.USER_SETTINGS_NOTIFICATION_SETTINGS
            ] || ""
          }
          element={
            <UserSettingsNotiifcationSetting
              {...props}
              pageRoute={
                RouteMap[PageMap.USER_SETTINGS_NOTIFICATION_SETTINGS] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            UserSettingsRoutePath[PageMap.USER_SETTINGS_NOTIFICATION_METHODS] ||
            ""
          }
          element={
            <UserSettingsNotificationMethods
              {...props}
              pageRoute={
                RouteMap[PageMap.USER_SETTINGS_NOTIFICATION_METHODS] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            UserSettingsRoutePath[PageMap.USER_SETTINGS_ON_CALL_RULES] || ""
          }
          element={
            <UserSettingsOnCallRules
              {...props}
              pageRoute={RouteMap[PageMap.USER_SETTINGS_ON_CALL_RULES] as Route}
            />
          }
        />

        {/*
         * The four pages On-Call Rules replaced, one per kind of rule. Their
         * addresses are in bookmarks and in older reminder emails, so each
         * forwards to the tab it used to be.
         */}
        {Object.keys(MOVED_ON_CALL_RULES_PATHS).map(
          (movedPath: string): ReactElement => {
            const kind: OnCallRuleKind = MOVED_ON_CALL_RULES_PATHS[
              movedPath
            ] as OnCallRuleKind;

            return (
              <PageRoute
                key={movedPath}
                path={movedPath}
                element={
                  <MovedPageRedirect
                    pageMap={PageMap.USER_SETTINGS_ON_CALL_RULES}
                    searchParams={getOnCallRuleKindQuery(kind)}
                  />
                }
              />
            );
          },
        )}

        <PageRoute
          path={
            UserSettingsRoutePath[PageMap.USER_SETTINGS_SLACK_INTEGRATION] || ""
          }
          element={
            <UserSettingsSlackIntegration
              {...props}
              pageRoute={
                RouteMap[PageMap.USER_SETTINGS_SLACK_INTEGRATION] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            UserSettingsRoutePath[
              PageMap.USER_SETTINGS_MICROSOFT_TEAMS_INTEGRATION
            ] || ""
          }
          element={
            <UserSettingsMicrosoftTeamsIntegration
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.USER_SETTINGS_MICROSOFT_TEAMS_INTEGRATION
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            UserSettingsRoutePath[
              PageMap.USER_SETTINGS_MATTERMOST_INTEGRATION
            ] || ""
          }
          element={
            <UserSettingsMattermostIntegration
              {...props}
              pageRoute={
                RouteMap[PageMap.USER_SETTINGS_MATTERMOST_INTEGRATION] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            UserSettingsRoutePath[PageMap.USER_SETTINGS_MATRIX_INTEGRATION] ||
            ""
          }
          element={
            <UserSettingsMatrixIntegration
              {...props}
              pageRoute={
                RouteMap[PageMap.USER_SETTINGS_MATRIX_INTEGRATION] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            UserSettingsRoutePath[
              PageMap.USER_SETTINGS_INCOMING_CALL_PHONE_NUMBERS
            ] || ""
          }
          element={
            <UserSettingsIncomingCallPhoneNumbers
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.USER_SETTINGS_INCOMING_CALL_PHONE_NUMBERS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            UserSettingsRoutePath[
              PageMap.USER_SETTINGS_ON_CALL_CALENDAR_FEED
            ] || ""
          }
          element={
            <UserSettingsOnCallCalendarFeed
              {...props}
              pageRoute={
                RouteMap[PageMap.USER_SETTINGS_ON_CALL_CALENDAR_FEED] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            UserSettingsRoutePath[PageMap.USER_SETTINGS_EMAIL_PREFERENCES] || ""
          }
          element={
            <UserSettingsEmailPreferences
              {...props}
              pageRoute={
                RouteMap[PageMap.USER_SETTINGS_EMAIL_PREFERENCES] as Route
              }
            />
          }
        />
      </PageRoute>
    </Routes>
  );
};

export default UserSettingsRoutes;
