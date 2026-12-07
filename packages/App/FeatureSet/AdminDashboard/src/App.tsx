import AdminCommandPalette from "./Components/CommandPalette/AdminCommandPalette";
import MasterPage from "./Components/MasterPage/MasterPage";
import ReauthenticationPrompt from "Common/UI/Components/Reauthentication/ReauthenticationPrompt";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import Init from "./Pages/Init/Init";
import ServerSetup from "./Pages/Setup/Index";
import Feedback from "./Pages/Feedback/Index";
import Health from "./Pages/Health/Index";
import HealthHistory from "./Pages/Health/History";
import HealthCapacity from "./Pages/Health/Capacity";
import HealthQueues from "./Pages/Health/Queues";
import HealthProcesses from "./Pages/Health/Processes";
import HealthVersions from "./Pages/Health/Versions";
import HealthFleet from "./Pages/Health/Fleet";
import HealthNetwork from "./Pages/Health/Network";
import HealthScheduledJobs from "./Pages/Health/ScheduledJobs";
import HealthDelivery from "./Pages/Health/Delivery";
import HealthInstanceLogs from "./Pages/Health/InstanceLogs";
import HealthPostgres from "./Pages/Health/Postgres";
import HealthClickhouse from "./Pages/Health/Clickhouse";
import HealthRedis from "./Pages/Health/Redis";
import HealthQueryConsole from "./Pages/Health/QueryConsole";
import HealthLogs from "./Pages/Health/Logs";
import HealthTelemetry from "./Pages/Health/Telemetry";
import HealthProbes from "./Pages/Health/Probes";
import HealthMigrations from "./Pages/Health/Migrations";
import HealthSupportBundle from "./Pages/Health/Support";
import Logout from "./Pages/Logout/Logout";
import Projects from "./Pages/Projects/Index";
import SettingsAPIKey from "./Pages/Settings/APIKey/Index";
import SettingsAuthentication from "./Pages/Settings/Authentication/Index";
import SettingsSso from "./Pages/Settings/SSO/Index";
import SettingsProducts from "./Pages/Settings/Products/Index";
import SettingsConfiguration from "./Pages/Settings/Configuration/Index";
import SettingsGlobalSSOView from "./Pages/Settings/GlobalSSO/View";
import SettingsGlobalOIDCView from "./Pages/Settings/GlobalOIDC/View";
import SettingsDataRetention from "./Pages/Settings/DataRetention/Index";
import SettingsIngestionBudgets from "./Pages/Settings/IngestionBudgets/Index";
import SettingsSelfMonitoring from "./Pages/Settings/SelfMonitoring/Index";
import SettingsCallSMS from "./Pages/Settings/CallSMS/Index";
import SettingsWhatsApp from "./Pages/Settings/WhatsApp/Index";
import SettingsTelegram from "./Pages/Settings/Telegram/Index";
import SettingsPushNotifications from "./Pages/Settings/PushNotifications/Index";
// Settings Pages.
import SettingsEmail from "./Pages/Settings/Email/Index";
import SettingsProbes from "./Pages/Settings/Probes/Index";
import SettingsGlobalRunners from "./Pages/Settings/GlobalRunners/Index";
import SettingsLlmProviders from "./Pages/Settings/LlmProviders/Index";
import MoreEmail from "./Pages/More/Email";
import Users from "./Pages/Users/Index";
import EnterpriseLicenses from "./Pages/EnterpriseLicenses/Index";
import { getAdminDashboardPlugins } from "./Enterprise/Plugins";
import {
  EnterprisePluginComponent,
  EnterpriseSettingsPage,
  getEnterpriseSettingsPageRoute,
} from "./Enterprise/EnterprisePlugins";
import EnterpriseLicenseView from "./Pages/EnterpriseLicenses/View/Index";
import PageMap from "./Utils/PageMap";
import RouteMap from "./Utils/RouteMap";
import Route from "Common/Types/API/Route";
import { MASTER_ADMIN_SIGN_IN_ROUTE } from "Common/Types/SSO/SignInMethods";
import URL from "Common/Types/API/URL";
import { ACCOUNTS_URL, DASHBOARD_URL } from "Common/UI/Config";
import Navigation from "Common/UI/Utils/Navigation";
import User from "Common/UI/Utils/User";
import React, { Suspense } from "react";
import {
  Navigate,
  Route as PageRoute,
  Routes,
  useLocation,
  useNavigate,
  useParams,
} from "react-router-dom";
import UserView from "./Pages/Users/View/Index";
import UserDelete from "./Pages/Users/View/Delete";
import UserProjects from "./Pages/Users/View/Projects";
import UserAuthentication from "./Pages/Users/View/Authentication";
import UserSettings from "./Pages/Users/View/Settings";
import ProjectView from "./Pages/Projects/View/Index";
import ProjectSubscription from "./Pages/Projects/View/Subscription";
import ProjectInvoices from "./Pages/Projects/View/Invoices";
import ProjectSupport from "./Pages/Projects/View/Support";
import ProjectTelemetryUsage from "./Pages/Projects/View/TelemetryUsage";
import ProjectIngestionBudgets from "./Pages/Projects/View/IngestionBudgets";
import TelemetryUsage from "./Pages/TelemetryUsage/Index";
import ProjectDelete from "./Pages/Projects/View/Delete";
import ProjectUsers from "./Pages/Projects/View/Users";
import ProjectUserView from "./Pages/Projects/View/UserView";
import ProjectTeams from "./Pages/Projects/View/Teams";
import ProjectTeamView from "./Pages/Projects/View/TeamView";

const App: () => JSX.Element = () => {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());

  if (!User.isLoggedIn()) {
    if (Navigation.getQueryStringByName("sso_token")) {
      Navigation.navigate(
        URL.fromString(ACCOUNTS_URL.toString()).addQueryParam("sso", "true"),
      );
    } else {
      /*
       * Whoever opens the Admin Dashboard signed out is meant to be a master
       * admin: the master admins' sign-in, which is the password form even
       * while the server requires single sign-on (the sign-in page then
       * offers only SSO). While SSO is not required it is the sign-in page
       * as everyone sees it.
       */
      Navigation.navigate(
        URL.fromString(ACCOUNTS_URL.toString()).addRoute(
          new Route(MASTER_ADMIN_SIGN_IN_ROUTE),
        ),
      );
    }
  }

  if (!User.isMasterAdmin()) {
    Navigation.navigate(URL.fromString(DASHBOARD_URL.toString()));
  }

  return (
    <MasterPage>
      {/*
       * Confirm It's You (#10216): a master admin's change to how someone
       * signs in, or to the server's, that the server refused until their
       * session confirms it's theirs is asked here, from any page, and sent
       * again once they have - as the Dashboard asks.
       */}
      <ReauthenticationPrompt />
      <AdminCommandPalette />
      <Routes>
        <PageRoute
          path={RouteMap[PageMap.INIT]?.toString() || ""}
          element={<Init />}
        />

        <PageRoute
          path={RouteMap[PageMap.SERVER_SETUP]?.toString() || ""}
          element={<ServerSetup />}
        />

        <PageRoute
          path={RouteMap[PageMap.FEEDBACK]?.toString() || ""}
          element={<Feedback />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH]?.toString() || ""}
          element={<Health />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_HISTORY]?.toString() || ""}
          element={<HealthHistory />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_CAPACITY]?.toString() || ""}
          element={<HealthCapacity />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_QUEUES]?.toString() || ""}
          element={<HealthQueues />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_PROCESSES]?.toString() || ""}
          element={<HealthProcesses />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_VERSIONS]?.toString() || ""}
          element={<HealthVersions />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_FLEET]?.toString() || ""}
          element={<HealthFleet />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_NETWORK]?.toString() || ""}
          element={<HealthNetwork />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_SCHEDULED_JOBS]?.toString() || ""}
          element={<HealthScheduledJobs />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_DELIVERY]?.toString() || ""}
          element={<HealthDelivery />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_INSTANCE_LOGS]?.toString() || ""}
          element={<HealthInstanceLogs />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_POSTGRES]?.toString() || ""}
          element={<HealthPostgres />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_CLICKHOUSE]?.toString() || ""}
          element={<HealthClickhouse />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_REDIS]?.toString() || ""}
          element={<HealthRedis />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_QUERY]?.toString() || ""}
          element={<HealthQueryConsole />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_LOGS]?.toString() || ""}
          element={<HealthLogs />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_TELEMETRY]?.toString() || ""}
          element={<HealthTelemetry />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_PROBES]?.toString() || ""}
          element={<HealthProbes />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_MIGRATIONS]?.toString() || ""}
          element={<HealthMigrations />}
        />

        <PageRoute
          path={RouteMap[PageMap.HEALTH_SUPPORT_BUNDLE]?.toString() || ""}
          element={<HealthSupportBundle />}
        />

        <PageRoute
          path={RouteMap[PageMap.PROJECTS]?.toString() || ""}
          element={<Projects />}
        />

        <PageRoute
          path={RouteMap[PageMap.TELEMETRY_USAGE]?.toString() || ""}
          element={<TelemetryUsage />}
        />

        <PageRoute
          path={RouteMap[PageMap.USERS]?.toString() || ""}
          element={<Users />}
        />

        <PageRoute
          path={RouteMap[PageMap.ENTERPRISE_LICENSES]?.toString() || ""}
          element={<EnterpriseLicenses />}
        />

        <PageRoute
          path={RouteMap[PageMap.ENTERPRISE_LICENSE_VIEW]?.toString() || ""}
          element={<EnterpriseLicenseView />}
        />

        <PageRoute
          path={RouteMap[PageMap.USER_VIEW]?.toString() || ""}
          element={<UserView />}
        />

        <PageRoute
          path={RouteMap[PageMap.USER_PROJECTS]?.toString() || ""}
          element={<UserProjects />}
        />

        <PageRoute
          path={RouteMap[PageMap.USER_AUTHENTICATION]?.toString() || ""}
          element={<UserAuthentication />}
        />

        <PageRoute
          path={RouteMap[PageMap.USER_SETTINGS]?.toString() || ""}
          element={<UserSettings />}
        />

        <PageRoute
          path={RouteMap[PageMap.USER_DELETE]?.toString() || ""}
          element={<UserDelete />}
        />

        <PageRoute
          path={RouteMap[PageMap.PROJECT_VIEW]?.toString() || ""}
          element={<ProjectView />}
        />

        <PageRoute
          path={RouteMap[PageMap.PROJECT_SUBSCRIPTION]?.toString() || ""}
          element={<ProjectSubscription />}
        />

        <PageRoute
          path={RouteMap[PageMap.PROJECT_INVOICES]?.toString() || ""}
          element={<ProjectInvoices />}
        />

        <PageRoute
          path={RouteMap[PageMap.PROJECT_SUPPORT]?.toString() || ""}
          element={<ProjectSupport />}
        />

        <PageRoute
          path={RouteMap[PageMap.PROJECT_TELEMETRY_USAGE]?.toString() || ""}
          element={<ProjectTelemetryUsage />}
        />

        <PageRoute
          path={RouteMap[PageMap.PROJECT_INGESTION_BUDGETS]?.toString() || ""}
          element={<ProjectIngestionBudgets />}
        />

        <PageRoute
          path={RouteMap[PageMap.PROJECT_DELETE]?.toString() || ""}
          element={<ProjectDelete />}
        />

        <PageRoute
          path={RouteMap[PageMap.PROJECT_USERS]?.toString() || ""}
          element={<ProjectUsers />}
        />

        <PageRoute
          path={RouteMap[PageMap.PROJECT_USER_VIEW]?.toString() || ""}
          element={<ProjectUserView />}
        />

        <PageRoute
          path={RouteMap[PageMap.PROJECT_TEAMS]?.toString() || ""}
          element={<ProjectTeams />}
        />

        <PageRoute
          path={RouteMap[PageMap.PROJECT_TEAM_VIEW]?.toString() || ""}
          element={<ProjectTeamView />}
        />

        <PageRoute
          path={RouteMap[PageMap.LOGOUT]?.toString() || ""}
          element={<Logout />}
        />

        {/*
         * Settings opens on Authentication (/admin/settings/authentication).
         * Keep the bare /admin/settings path and legacy /admin/settings/host
         * redirecting there (replaced, so Back skips the redirect) so bookmarks
         * and links keep working while the Authentication side-menu entry is
         * highlighted (#13011).
         */}
        <PageRoute
          path="/admin/settings"
          element={
            <Navigate
              replace={true}
              to={RouteMap[PageMap.SETTINGS_AUTHENTICATION]?.toString() || ""}
            />
          }
        />

        <PageRoute
          path="/admin/settings/host"
          element={
            <Navigate
              replace={true}
              to={RouteMap[PageMap.SETTINGS_AUTHENTICATION]?.toString() || ""}
            />
          }
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_SMTP]?.toString() || ""}
          element={<SettingsEmail />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_CALL_AND_SMS]?.toString() || ""}
          element={<SettingsCallSMS />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_WHATSAPP]?.toString() || ""}
          element={<SettingsWhatsApp />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_TELEGRAM]?.toString() || ""}
          element={<SettingsTelegram />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_PUSH_NOTIFICATIONS]?.toString() || ""}
          element={<SettingsPushNotifications />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_PRODUCTS]?.toString() || ""}
          element={<SettingsProducts />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_CONFIGURATION]?.toString() || ""}
          element={<SettingsConfiguration />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_PROBES]?.toString() || ""}
          element={<SettingsProbes />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_GLOBAL_RUNNERS]?.toString() || ""}
          element={<SettingsGlobalRunners />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_LLM_PROVIDERS]?.toString() || ""}
          element={<SettingsLlmProviders />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_AUTHENTICATION]?.toString() || ""}
          element={<SettingsAuthentication />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_SSO]?.toString() || ""}
          element={<SettingsSso />}
        />

        {/*
         * The instance-wide SAML and OIDC providers were listed on pages of
         * their own; both lists are on Single Sign-On now. A bookmark of
         * either address opens it - replaced, so Back skips the old address.
         */}
        <PageRoute
          path={RouteMap[PageMap.SETTINGS_GLOBAL_SSO]?.toString() || ""}
          element={
            <Navigate
              replace={true}
              to={RouteMap[PageMap.SETTINGS_SSO]?.toString() || ""}
            />
          }
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_GLOBAL_SSO_VIEW]?.toString() || ""}
          element={<SettingsGlobalSSOView />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_GLOBAL_OIDC]?.toString() || ""}
          element={
            <Navigate
              replace={true}
              to={RouteMap[PageMap.SETTINGS_SSO]?.toString() || ""}
            />
          }
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_GLOBAL_OIDC_VIEW]?.toString() || ""}
          element={<SettingsGlobalOIDCView />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_API_KEY]?.toString() || ""}
          element={<SettingsAPIKey />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_DATA_RETENTION]?.toString() || ""}
          element={<SettingsDataRetention />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_INGESTION_BUDGETS]?.toString() || ""}
          element={<SettingsIngestionBudgets />}
        />

        <PageRoute
          path={RouteMap[PageMap.SETTINGS_SELF_MONITORING]?.toString() || ""}
          element={<SettingsSelfMonitoring />}
        />

        {/*
         * Settings pages an Enterprise area adds (EnterpriseSettingsPage),
         * read here in render (never at module load); the Community stub
         * has none.
         */}
        {(getAdminDashboardPlugins().SettingsPages || []).map(
          (page: EnterpriseSettingsPage) => {
            const SettingsPage: EnterprisePluginComponent = page.component;

            return (
              <PageRoute
                key={page.path}
                path={getEnterpriseSettingsPageRoute(page.path).toString()}
                element={
                  <Suspense fallback={<PageSkeleton />}>
                    <SettingsPage />
                  </Suspense>
                }
              />
            );
          },
        )}

        {/*
         * Broadcast Email used to have a duplicate route at /admin/send-email.
         * Keep the old path redirecting to /admin/more/email (replaced, so Back
         * skips it) so existing bookmarks continue working while NavBar and
         * Cmd+K open the same Broadcast Email page.
         */}
        <PageRoute
          path={RouteMap[PageMap.SEND_EMAIL]?.toString() || ""}
          element={
            <Navigate
              replace={true}
              to={RouteMap[PageMap.MORE_EMAIL]?.toString() || ""}
            />
          }
        />

        <PageRoute
          path={RouteMap[PageMap.MORE_EMAIL]?.toString() || ""}
          element={<MoreEmail />}
        />
      </Routes>
    </MasterPage>
  );
};

export default App;
