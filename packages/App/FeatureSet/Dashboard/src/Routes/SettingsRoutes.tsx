import PageComponentProps from "../Pages/PageComponentProps";
import SettingsLayout from "../Pages/Settings/Layout";

import PageMap from "../Utils/PageMap";
import RouteMap, { RouteUtil, SettingsRoutePath } from "../Utils/RouteMap";
import {
  MOVED_FEATURE_FLAGS_SETTINGS_PATH,
  MOVED_OIDC_SETTINGS_PATH,
  MOVED_RUNNER_SETTINGS_PATHS,
  MOVED_USERS_SETTINGS_PATHS,
} from "./MovedPagePaths";
import MovedPageRedirect from "../Components/Routing/MovedPageRedirect";
import PageNotFound from "../Pages/PageNotFound/PageNotFound";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent, lazy, ReactElement } from "react";
import { Route as PageRoute, Routes } from "react-router-dom";

// Pages
import ProjectSettings from "../Pages/Settings/ProjectSettings";
import SettingsApiKeys from "../Pages/Settings/APIKeys";

import SettingsApiKeyView from "../Pages/Settings/APIKeyView";

import SettingsIngestionKeys from "../Pages/Settings/TelemetryIngestionKeys";

import SettingsIngestionKeyView from "../Pages/Settings/TelemetryIngestionKeyView";

import SettingsTelemetrySettings from "../Pages/Settings/TelemetrySettings";
import SettingsTelemetryPrivacyRules from "../Pages/Settings/TelemetryPrivacyRules";

import SettingLabels from "../Pages/Settings/Labels";

import SettingsProducts from "../Pages/Settings/Products";

import SettingsDomains from "../Pages/Settings/Domains";

import SettingsBilling from "../Pages/Settings/Billing";
import SettingsSSO from "../Pages/Settings/SSO";

import SettingsSCIM from "../Pages/Settings/SCIM";

import SettingsNotificationLogs from "../Pages/Settings/NotificationLogs";
import SettingsNotifications from "../Pages/Settings/NotificationSettings";
import SettingsInvoices from "../Pages/Settings/Invoices";

import SettingsMicrosoftTeamsIntegration from "../Pages/Settings/MicrosoftTeamsIntegration";
import SettingsMattermostIntegration from "../Pages/Settings/MattermostIntegration";
import SettingsMatrixIntegration from "../Pages/Settings/MatrixIntegration";

import SettingsUsageHistory from "../Pages/Settings/UsageHistory";

import SettingsSlackIntegration from "../Pages/Settings/SlackIntegration";
import SettingsWorkspaceNotificationRules from "../Pages/Settings/WorkspaceNotificationRules";
import SettingsVideoCalls from "../Pages/Settings/VideoCalls";

import SettingsMobileApps from "../Pages/Settings/MobileApps";

import SettingsAuditLogs from "../Pages/Settings/AuditLogs";

import SettingsLlmProviders from "../Pages/Settings/LlmProviders";

import SettingsLlmProviderView from "../Pages/Settings/LlmProviderView";

import SettingsExternalMcpServers from "../Pages/Settings/ExternalMcpServers";

import SettingsExternalMcpServerView from "../Pages/Settings/ExternalMcpServerView";

import MovedRunnerPageRedirect from "../Components/Runner/MovedRunnerPageRedirect";

import SettingsAIFeatures from "../Pages/Settings/AIFeatures";
import SettingsAICredits from "../Pages/Settings/AICredits";

import SettingsAIResults from "../Pages/Settings/AIResults";
import SettingsAILogs from "../Pages/Settings/AILogs";

import SettingsMcpServer from "../Pages/Settings/McpServer";

const SettingsDangerZone: React.LazyExoticComponent<
  typeof import("../Pages/Settings/DangerZone").default
> = lazy(() => {
  return import("../Pages/Settings/DangerZone");
});

const SettingsConnect: React.LazyExoticComponent<
  typeof import("../Pages/Settings/Connect").default
> = lazy(() => {
  return import("../Pages/Settings/Connect");
});

const SettingsMemberOnboarding: React.LazyExoticComponent<
  typeof import("../Pages/Settings/MemberOnboarding").default
> = lazy(() => {
  return import("../Pages/Settings/MemberOnboarding");
});

/*
 * Lazy: an import is run once or twice in a project's life, so its page
 * and its components load only when it is opened.
 */
const SettingsImportFromTool: React.LazyExoticComponent<
  typeof import("../Pages/Settings/ImportFromTool").default
> = lazy(() => {
  return import("../Pages/Settings/ImportFromTool");
});

export interface ComponentProps extends PageComponentProps {
  onProjectDeleted: () => void;
}

const SettingsRoutes: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <Routes>
      {/*
       * The Runner pages moved to Runbooks. Their old Settings URLs forward
       * there (see MovedRunnerPageRedirect) — outside the Settings layout, so
       * the Settings menu never flashes on the way.
       */}
      <PageRoute
        path={MOVED_RUNNER_SETTINGS_PATHS.runners}
        element={<MovedRunnerPageRedirect pageMap={PageMap.RUNBOOKS_RUNNERS} />}
      />
      <PageRoute
        path={MOVED_RUNNER_SETTINGS_PATHS.runnerView}
        element={
          <MovedRunnerPageRedirect pageMap={PageMap.RUNBOOKS_RUNNER_VIEW} />
        }
      />
      {/*
       * The OIDC providers moved onto the SSO page, beside the SAML ones
       * (Components/Sso/ProjectOidcProviders). The old address forwards
       * there - outside the layout, so the menu never flashes on the way.
       */}
      <PageRoute
        path={MOVED_OIDC_SETTINGS_PATH}
        element={<MovedPageRedirect pageMap={PageMap.SETTINGS_SSO} />}
      />
      {/*
       * Feature Flags' one switch, Monitor Groups, moved to Products, under
       * Monitors (#7324). Bookmarks and links to the old page open Products.
       */}
      <PageRoute
        path={MOVED_FEATURE_FLAGS_SETTINGS_PATH}
        element={<MovedPageRedirect pageMap={PageMap.SETTINGS_PRODUCTS} />}
      />
      {/*
       * Runner Credentials, later AI Access, is gone: its oldest address
       * forwards to the Runners as well.
       */}
      <PageRoute
        path={MOVED_RUNNER_SETTINGS_PATHS.runnerCredentials}
        element={<MovedRunnerPageRedirect pageMap={PageMap.RUNBOOKS_RUNNERS} />}
      />
      {/*
       * Users moved out of Settings to a page of their own. Every person a
       * feed entry, a Slack or Teams message or an email names linked to
       * their old page here, and those links forward to the person.
       */}
      <PageRoute
        path={MOVED_USERS_SETTINGS_PATHS.users}
        element={<MovedPageRedirect pageMap={PageMap.USERS} />}
      />
      <PageRoute
        path={MOVED_USERS_SETTINGS_PATHS.userView}
        element={<MovedPageRedirect pageMap={PageMap.USER_VIEW} />}
      />
      <PageRoute
        path={MOVED_USERS_SETTINGS_PATHS.userViewPage}
        element={<MovedPageRedirect pageMap={PageMap.USER_VIEW} />}
      />

      <PageRoute
        path={SettingsRoutePath[PageMap.SETTINGS] || ""}
        element={<SettingsLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <ProjectSettings
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_DANGERZONE)}
          element={
            <SettingsDangerZone
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_DANGERZONE] as Route}
              onProjectDeleted={props.onProjectDeleted}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_NOTIFICATION_LOGS)}
          element={
            <SettingsNotificationLogs
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_NOTIFICATION_LOGS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_AUDIT_LOGS)}
          element={
            <SettingsAuditLogs
              {...props}
              initialTab="logs"
              pageRoute={RouteMap[PageMap.SETTINGS_AUDIT_LOGS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SETTINGS_AUDIT_LOGS_SETTINGS,
            2,
          )}
          element={
            <SettingsAuditLogs
              {...props}
              initialTab="settings"
              pageRoute={
                RouteMap[PageMap.SETTINGS_AUDIT_LOGS_SETTINGS] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SETTINGS_AUDIT_LOGS_EXPORT,
            2,
          )}
          element={
            <SettingsAuditLogs
              {...props}
              initialTab="export"
              pageRoute={RouteMap[PageMap.SETTINGS_AUDIT_LOGS_EXPORT] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_MOBILE_APPS)}
          element={
            <SettingsMobileApps
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_MOBILE_APPS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_AI_FEATURES)}
          element={
            <SettingsAIFeatures
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_AI_FEATURES] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_AI_LLM_PROVIDERS)}
          element={
            <SettingsLlmProviders
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_AI_LLM_PROVIDERS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SETTINGS_AI_LLM_PROVIDER_VIEW,
            2,
          )}
          element={
            <SettingsLlmProviderView
              {...props}
              pageRoute={
                RouteMap[PageMap.SETTINGS_AI_LLM_PROVIDER_VIEW] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SETTINGS_AI_EXTERNAL_MCP_SERVERS,
          )}
          element={
            <SettingsExternalMcpServers
              {...props}
              pageRoute={
                RouteMap[PageMap.SETTINGS_AI_EXTERNAL_MCP_SERVERS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SETTINGS_AI_EXTERNAL_MCP_SERVER_VIEW,
            2,
          )}
          element={
            <SettingsExternalMcpServerView
              {...props}
              pageRoute={
                RouteMap[PageMap.SETTINGS_AI_EXTERNAL_MCP_SERVER_VIEW] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_AI_CREDITS)}
          element={
            <SettingsAICredits
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_AI_CREDITS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_AI_RESULTS)}
          element={
            <SettingsAIResults
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_AI_RESULTS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_AI_LOGS)}
          element={
            <SettingsAILogs
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_AI_LOGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_MCP_SERVER)}
          element={
            <SettingsMcpServer
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_MCP_SERVER] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_USAGE_HISTORY)}
          element={
            <SettingsUsageHistory
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_USAGE_HISTORY] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SETTINGS_NOTIFICATION_SETTINGS,
          )}
          element={
            <SettingsNotifications
              {...props}
              pageRoute={
                RouteMap[PageMap.SETTINGS_NOTIFICATION_SETTINGS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_SLACK_INTEGRATION)}
          element={
            <SettingsSlackIntegration
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_SLACK_INTEGRATION] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SETTINGS_MICROSOFT_TEAMS_INTEGRATION,
          )}
          element={
            <SettingsMicrosoftTeamsIntegration
              {...props}
              pageRoute={
                RouteMap[PageMap.SETTINGS_MICROSOFT_TEAMS_INTEGRATION] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SETTINGS_MATTERMOST_INTEGRATION,
          )}
          element={
            <SettingsMattermostIntegration
              {...props}
              pageRoute={
                RouteMap[PageMap.SETTINGS_MATTERMOST_INTEGRATION] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SETTINGS_MATRIX_INTEGRATION,
          )}
          element={
            <SettingsMatrixIntegration
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_MATRIX_INTEGRATION] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SETTINGS_WORKSPACE_NOTIFICATION_RULES,
          )}
          element={
            <SettingsWorkspaceNotificationRules
              {...props}
              pageRoute={
                RouteMap[PageMap.SETTINGS_WORKSPACE_NOTIFICATION_RULES] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_VIDEO_CALLS)}
          element={
            <SettingsVideoCalls
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_VIDEO_CALLS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_SSO)}
          element={
            <SettingsSSO
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_SSO] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_SCIM)}
          element={
            <SettingsSCIM
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_SCIM] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_DOMAINS)}
          element={
            <SettingsDomains
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_DOMAINS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_APIKEYS)}
          element={
            <SettingsApiKeys
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_APIKEYS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_APIKEY_VIEW, 2)}
          element={
            <SettingsApiKeyView
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_APIKEY_VIEW] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SETTINGS_TELEMETRY_INGESTION_KEYS,
          )}
          element={
            <SettingsIngestionKeys
              {...props}
              pageRoute={
                RouteMap[PageMap.SETTINGS_TELEMETRY_INGESTION_KEYS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SETTINGS_TELEMETRY_INGESTION_KEY_VIEW,
            2,
          )}
          element={
            <SettingsIngestionKeyView
              {...props}
              pageRoute={
                RouteMap[PageMap.SETTINGS_TELEMETRY_INGESTION_KEY_VIEW] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SETTINGS_TELEMETRY_SETTINGS,
          )}
          element={
            <SettingsTelemetrySettings
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_TELEMETRY_SETTINGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SETTINGS_TELEMETRY_PRIVACY_RULES,
          )}
          element={
            <SettingsTelemetryPrivacyRules
              {...props}
              pageRoute={
                RouteMap[PageMap.SETTINGS_TELEMETRY_PRIVACY_RULES] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_BILLING)}
          element={
            <SettingsBilling
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_BILLING] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_BILLING_INVOICES)}
          element={
            <SettingsInvoices
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_BILLING_INVOICES] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_LABELS)}
          element={
            <SettingLabels
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_LABELS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_PRODUCTS)}
          element={
            <SettingsProducts
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_PRODUCTS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_CONNECT)}
          element={
            <SettingsConnect
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_CONNECT] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_MEMBER_ONBOARDING)}
          element={
            <SettingsMemberOnboarding
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_MEMBER_ONBOARDING] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SETTINGS_IMPORT_FROM_TOOL)}
          element={
            <SettingsImportFromTool
              {...props}
              pageRoute={RouteMap[PageMap.SETTINGS_IMPORT_FROM_TOOL] as Route}
            />
          }
        />
      </PageRoute>

      {/*
       * An address no Settings page has - a mistyped link, a page that is
       * gone - says so, as any other unknown address does, instead of
       * leaving the page blank under the header.
       */}
      <PageRoute
        path="*"
        element={
          <PageNotFound
            {...props}
            pageRoute={RouteMap[PageMap.SETTINGS] as Route}
          />
        }
      />
    </Routes>
  );
};

export default SettingsRoutes;
