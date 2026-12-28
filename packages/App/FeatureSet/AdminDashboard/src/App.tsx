import AdminCommandPalette from "./Components/CommandPalette/AdminCommandPalette";
import MasterPage from "./Components/MasterPage/MasterPage";
import ReauthenticationPrompt from "Common/UI/Components/Reauthentication/ReauthenticationPrompt";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import { getAdminDashboardPlugins } from "./Enterprise/Plugins";
import {
  EnterprisePluginComponent,
  EnterpriseSettingsPage,
  getEnterpriseSettingsPageRoute,
} from "./Enterprise/EnterprisePlugins";
import PageMap from "./Utils/PageMap";
import RouteMap from "./Utils/RouteMap";
import Route from "Common/Types/API/Route";
import { MASTER_ADMIN_SIGN_IN_ROUTE } from "Common/Types/SSO/SignInMethods";
import URL from "Common/Types/API/URL";
import { ACCOUNTS_URL, DASHBOARD_URL } from "Common/UI/Config";
import Navigation from "Common/UI/Utils/Navigation";
import User from "Common/UI/Utils/User";
import React, { FunctionComponent, lazy, Suspense } from "react";
import {
  Navigate,
  Route as PageRoute,
  Routes,
  useLocation,
  useNavigate,
  useParams,
} from "react-router-dom";

/*
 * EVERY PAGE LOADS WHEN IT IS FIRST OPENED.
 *
 * Each page is a file of its own, fetched the first time the page is
 * opened, with what only it draws: a master admin opening Users waits for
 * Users and the frame every page is drawn in, not for OneUptime Health's
 * twenty pages and Settings' with them. Imported here statically, every
 * page was in every page's first load, which went over its budget as
 * OneUptime Health and Settings gained pages (18.5.0's release branch:
 * 1,317.5 KiB as a browser is sent it over https, against a ceiling of
 * 1,192 KiB). packages/Common/Scripts/first-load-budgets.js holds the
 * pages /admin lands on (Init) to ceilings of their own.
 *
 * esbuild puts what pages share in files of their own, each named for its
 * content, and a page whose file is gone after a deploy loads the new
 * version instead (the ErrorBoundary in Index.tsx, NewVersion). While a
 * page's file loads, the frame stays and the page's place holds a skeleton
 * (PageSkeleton), as in the Dashboard.
 */
type LazyPage = React.LazyExoticComponent<FunctionComponent>;

const Init: LazyPage = lazy(() => {
  return import("./Pages/Init/Init");
});

const ServerSetup: LazyPage = lazy(() => {
  return import("./Pages/Setup/Index");
});

const Feedback: LazyPage = lazy(() => {
  return import("./Pages/Feedback/Index");
});

const Health: LazyPage = lazy(() => {
  return import("./Pages/Health/Index");
});

const HealthHistory: LazyPage = lazy(() => {
  return import("./Pages/Health/History");
});

const HealthOutageNotifications: LazyPage = lazy(() => {
  return import("./Pages/Health/OutageNotifications");
});

const HealthCapacity: LazyPage = lazy(() => {
  return import("./Pages/Health/Capacity");
});

const HealthQueues: LazyPage = lazy(() => {
  return import("./Pages/Health/Queues");
});

const HealthProcesses: LazyPage = lazy(() => {
  return import("./Pages/Health/Processes");
});

const HealthVersions: LazyPage = lazy(() => {
  return import("./Pages/Health/Versions");
});

const HealthNetwork: LazyPage = lazy(() => {
  return import("./Pages/Health/Network");
});

const HealthScheduledJobs: LazyPage = lazy(() => {
  return import("./Pages/Health/ScheduledJobs");
});

const HealthDelivery: LazyPage = lazy(() => {
  return import("./Pages/Health/Delivery");
});

const HealthInstanceLogs: LazyPage = lazy(() => {
  return import("./Pages/Health/InstanceLogs");
});

const HealthPostgres: LazyPage = lazy(() => {
  return import("./Pages/Health/Postgres");
});

const HealthClickhouse: LazyPage = lazy(() => {
  return import("./Pages/Health/Clickhouse");
});

const HealthRedis: LazyPage = lazy(() => {
  return import("./Pages/Health/Redis");
});

const HealthQueryConsole: LazyPage = lazy(() => {
  return import("./Pages/Health/QueryConsole");
});

const HealthLogs: LazyPage = lazy(() => {
  return import("./Pages/Health/Logs");
});

const HealthTelemetry: LazyPage = lazy(() => {
  return import("./Pages/Health/Telemetry");
});

const HealthProbes: LazyPage = lazy(() => {
  return import("./Pages/Health/Probes");
});

const HealthMigrations: LazyPage = lazy(() => {
  return import("./Pages/Health/Migrations");
});

const HealthSupportBundle: LazyPage = lazy(() => {
  return import("./Pages/Health/Support");
});

const Logout: LazyPage = lazy(() => {
  return import("./Pages/Logout/Logout");
});

const Projects: LazyPage = lazy(() => {
  return import("./Pages/Projects/Index");
});

const SettingsAPIKey: LazyPage = lazy(() => {
  return import("./Pages/Settings/APIKey/Index");
});

const SettingsAuthentication: LazyPage = lazy(() => {
  return import("./Pages/Settings/Authentication/Index");
});

const SettingsSso: LazyPage = lazy(() => {
  return import("./Pages/Settings/SSO/Index");
});

const SettingsProducts: LazyPage = lazy(() => {
  return import("./Pages/Settings/Products/Index");
});

const SettingsConfiguration: LazyPage = lazy(() => {
  return import("./Pages/Settings/Configuration/Index");
});

const SettingsGlobalSSOView: LazyPage = lazy(() => {
  return import("./Pages/Settings/GlobalSSO/View");
});

const SettingsGlobalOIDCView: LazyPage = lazy(() => {
  return import("./Pages/Settings/GlobalOIDC/View");
});

const SettingsDataRetention: LazyPage = lazy(() => {
  return import("./Pages/Settings/DataRetention/Index");
});

const SettingsIngestionBudgets: LazyPage = lazy(() => {
  return import("./Pages/Settings/IngestionBudgets/Index");
});

const SettingsSelfMonitoring: LazyPage = lazy(() => {
  return import("./Pages/Settings/SelfMonitoring/Index");
});

const SettingsCallSMS: LazyPage = lazy(() => {
  return import("./Pages/Settings/CallSMS/Index");
});

const SettingsWhatsApp: LazyPage = lazy(() => {
  return import("./Pages/Settings/WhatsApp/Index");
});

const SettingsTelegram: LazyPage = lazy(() => {
  return import("./Pages/Settings/Telegram/Index");
});

const SettingsPushNotifications: LazyPage = lazy(() => {
  return import("./Pages/Settings/PushNotifications/Index");
});

const SettingsEmail: LazyPage = lazy(() => {
  return import("./Pages/Settings/Email/Index");
});

const SettingsProbes: LazyPage = lazy(() => {
  return import("./Pages/Settings/Probes/Index");
});

const SettingsGlobalRunners: LazyPage = lazy(() => {
  return import("./Pages/Settings/GlobalRunners/Index");
});

const SettingsLlmProviders: LazyPage = lazy(() => {
  return import("./Pages/Settings/LlmProviders/Index");
});

const MoreEmail: LazyPage = lazy(() => {
  return import("./Pages/More/Email");
});

const Users: LazyPage = lazy(() => {
  return import("./Pages/Users/Index");
});

const EnterpriseLicenses: LazyPage = lazy(() => {
  return import("./Pages/EnterpriseLicenses/Index");
});

const EnterpriseLicenseView: LazyPage = lazy(() => {
  return import("./Pages/EnterpriseLicenses/View/Index");
});

const UserView: LazyPage = lazy(() => {
  return import("./Pages/Users/View/Index");
});

const UserDelete: LazyPage = lazy(() => {
  return import("./Pages/Users/View/Delete");
});

const UserProjects: LazyPage = lazy(() => {
  return import("./Pages/Users/View/Projects");
});

const UserAuthentication: LazyPage = lazy(() => {
  return import("./Pages/Users/View/Authentication");
});

const UserSettings: LazyPage = lazy(() => {
  return import("./Pages/Users/View/Settings");
});

const ProjectView: LazyPage = lazy(() => {
  return import("./Pages/Projects/View/Index");
});

const ProjectSubscription: LazyPage = lazy(() => {
  return import("./Pages/Projects/View/Subscription");
});

const ProjectInvoices: LazyPage = lazy(() => {
  return import("./Pages/Projects/View/Invoices");
});

const ProjectSupport: LazyPage = lazy(() => {
  return import("./Pages/Projects/View/Support");
});

const ProjectTelemetryUsage: LazyPage = lazy(() => {
  return import("./Pages/Projects/View/TelemetryUsage");
});

const ProjectIngestionBudgets: LazyPage = lazy(() => {
  return import("./Pages/Projects/View/IngestionBudgets");
});

const TelemetryUsage: LazyPage = lazy(() => {
  return import("./Pages/TelemetryUsage/Index");
});

const ProjectDelete: LazyPage = lazy(() => {
  return import("./Pages/Projects/View/Delete");
});

const ProjectUsers: LazyPage = lazy(() => {
  return import("./Pages/Projects/View/Users");
});

const ProjectUserView: LazyPage = lazy(() => {
  return import("./Pages/Projects/View/UserView");
});

const ProjectTeams: LazyPage = lazy(() => {
  return import("./Pages/Projects/View/Teams");
});

const ProjectTeamView: LazyPage = lazy(() => {
  return import("./Pages/Projects/View/TeamView");
});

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
      <Suspense fallback={<PageSkeleton />}>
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
            path={
              RouteMap[PageMap.HEALTH_OUTAGE_NOTIFICATIONS]?.toString() || ""
            }
            element={<HealthOutageNotifications />}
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

          {/*
           * The fleet of global probes and Runners had a page of its own
           * (/admin/health/fleet, #12966). It is on Global Probes now
           * (#13563): its address opens Global Probes, replaced, so Back
           * skips the redirect and a bookmark still arrives.
           */}
          <PageRoute
            path="/admin/health/fleet"
            element={
              <Navigate
                replace={true}
                to={RouteMap[PageMap.HEALTH_PROBES]?.toString() || ""}
              />
            }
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
            path={
              RouteMap[PageMap.SETTINGS_PUSH_NOTIFICATIONS]?.toString() || ""
            }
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
            path={
              RouteMap[PageMap.SETTINGS_INGESTION_BUDGETS]?.toString() || ""
            }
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
      </Suspense>
    </MasterPage>
  );
};

export default App;
