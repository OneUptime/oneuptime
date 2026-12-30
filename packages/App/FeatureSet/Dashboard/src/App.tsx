import LazyAskAiPanel from "./Components/AIChat/LazyAskAiPanel";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ServerProductGate from "./Components/ServerProducts/ServerProductGate";
import {
  useIsProductOffOnServer,
  useProjectProductsKeptUpToDate,
} from "./Utils/ProjectProducts/UseProjectProducts";
import ProductKey from "Common/Types/Product/ProductKey";
import { parseProjectProductSettings } from "Common/Types/Product/ProjectProducts";
import LazyDashboardCommandPalette from "./Components/CommandPalette/LazyDashboardCommandPalette";
import { whenShellSettled } from "./Components/Shell/ShellSurface";
import DashboardKeyboardShortcuts from "./Components/KeyboardShortcuts/DashboardKeyboardShortcuts";
import HowOneUptimeWorksDialog from "./Components/Home/HowOneUptimeWorksDialog";
import GiveFeedbackDialog from "./Components/Feedback/GiveFeedbackDialog";
import ReauthenticationPrompt from "Common/UI/Components/Reauthentication/ReauthenticationPrompt";
import ProductFeedbackInit from "./Components/Feedback/ProductFeedbackInit";
import HelpAndSupportInit from "./Components/HelpAndSupport/HelpAndSupportInit";
import DashboardRecording from "./Components/DashboardRecording/DashboardRecording";
import MasterPage from "./Components/MasterPage/MasterPage";
import UseTimezoneInitElement from "./Components/UserTimezone/UserTimezoneInit";
import UserLanguageInit from "./Components/UserLanguage/UserLanguageInit";
import { withLocaleArea } from "./Utils/LocaleAreas";
import UserClockInit from "./Components/UserClock/UserClockInit";
import EventName from "./Utils/EventName";
import { resumePendingMcpAuthorization } from "./Utils/McpAuthorizationResume";
import { resumePendingMarketplacePurchase } from "./Utils/MarketplacePurchaseResume";
import {
  resumePageAfterSessionEnd,
  takePageAfterSessionEnd,
} from "./Utils/SessionEndResume";
import {
  rememberWorkspaceConnectLink,
  resumeWorkspaceConnect,
} from "./Utils/WorkspaceConnectResume";
import { listenForRealtimeSsoSignIn } from "./Utils/RealtimeSsoSignIn";
import PageMap from "./Utils/PageMap";
import {
  ProjectSelectionNavigationDecision,
  getProjectSelectionNavigationDecision,
  getProjectToSyncFromUrl,
} from "./Utils/ProjectNavigation";
import RouteMap from "./Utils/RouteMap";
import { mergeSavedProjectDetails } from "./Utils/SelectedProjectSwitches";
import useSelectedProjectSwitches from "./Utils/UseSelectedProjectSwitches";
import ProjectPaymentMethods, {
  useProjectPaymentMethodCount,
} from "./Utils/ProjectPaymentMethods";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import ProjectBlockedException from "Common/Types/Exception/ProjectBlockedException";
import SSOAuthorizationException from "Common/Types/Exception/SsoAuthorizationException";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import { APP_API_URL, BILLING_ENABLED } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { setDocumentTitleProject } from "Common/UI/Utils/DocumentTitle";
import GlobalEvents from "Common/UI/Utils/GlobalEvents";
import {
  LazyLibrary,
  LazyLibraryLoad,
  useLazyLibraryLoad,
} from "Common/UI/Utils/LazyLibrary";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import usePermissionSnapshot from "Common/UI/Utils/UsePermissionSnapshot";
import BlockedProject from "Common/UI/Utils/BlockedProject";
import BillingPaymentMethod from "Common/Models/DatabaseModels/BillingPaymentMethod";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Project from "Common/Models/DatabaseModels/Project";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import React, { useEffect, useState, Suspense, lazy } from "react";
import {
  matchPath,
  PathMatch,
  Route as PageRoute,
  Routes,
  useLocation,
  useNavigate,
  useParams,
} from "react-router-dom";
import useAsyncEffect from "use-async-effect";
import PageComponentProps from "./Pages/PageComponentProps";
import ErrorBoundary from "Common/UI/Components/ErrorBoundary";
import { CrossProjectPageProps } from "./Types/CrossProjectPageProps";
import { RoutesProps } from "./Types/RoutesProps";

/*
 * In what every page loads first: where somebody without a project starts,
 * and where a page that cannot be drawn leads. Each is small. Home is not,
 * and is a file of its own (homePage, below).
 */
import Welcome from "./Pages/Onboarding/Welcome";
import HomeLayout from "./Pages/Home/Layout";
/*
 * Where Home's old lists were: a few lines, and everything they import is in
 * this bundle already, so an old bookmark forwards without a download.
 */
import MovedHomeRoutes from "./Routes/MovedHomeRoutes";

/*
 * Keep menu-owning shells outside the lazy leaf boundaries so a page download
 * can replace the right pane without unmounting its side menu.
 */
import InventoryLayout from "./Pages/Inventory/Layout";
import MonitorLayout from "./Pages/Monitor/Layout";
import NetworkLayout from "./Pages/Network/Layout";
import UserProfileLayout from "./Pages/Global/UserProfile/Layout";
import Logout from "./Pages/Logout/Logout";
import PageNotFound from "./Pages/PageNotFound/PageNotFound";

/*
 * Lazy-loaded route bundles. Each section lazy()-imports its OWN module so a
 * navigation only downloads that section's pages. These previously all pointed
 * at the Routes/AllRoutes barrel ("all routes in one bundle to minimize chunk
 * count"), which made the first navigation into ANY section download every
 * page of the app in one multi-megabyte chunk. esbuild's code splitting hoists
 * shared code into common chunks, chunk names are content-hashed (so the
 * service worker's cache-first policy for /dist/ stays correct), and the
 * ErrorBoundary below already catches a lazy chunk that 404s after a deploy,
 * so per-section chunks are safe.
 *
 * Each section's words come with it: withLocaleArea loads the translations
 * only that section uses, named as it is imported here, beside its code
 * (Utils/LocaleAreas.ts, #12408). One imported without it, or named
 * otherwise, gets its words with what every page loads first.
 */
type LazyRoutes = React.LazyExoticComponent<
  React.FunctionComponent<PageComponentProps>
>;

// A page across every project the person belongs to: handed their projects.
type CrossProjectLazyRoutes = React.LazyExoticComponent<
  React.FunctionComponent<CrossProjectPageProps>
>;

// Secondary pages download only when their route is opened.
const AICopilot: LazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/AICopilot/AICopilot", () => {
    return import("./Pages/AICopilot/AICopilot");
  });
});
const SetupHealth: LazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Home/SetupHealth", () => {
    return import("./Pages/Home/SetupHealth");
  });
});
const ConnectHub: LazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Home/Connect", () => {
    return import("./Pages/Home/Connect");
  });
});
const InfrastructureGuidedSetup: LazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Infrastructure/GuidedSetup", () => {
    return import("./Pages/Infrastructure/GuidedSetup");
  });
});
const Sso: LazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Onboarding/SSO", () => {
    return import("./Pages/Onboarding/SSO");
  });
});
const UserProfilePicture: LazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Global/UserProfile/Picture", () => {
    return import("./Pages/Global/UserProfile/Picture");
  });
});
const UserProfileOverview: LazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Global/UserProfile/Index", () => {
    return import("./Pages/Global/UserProfile/Index");
  });
});
const UserProfilePassword: LazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Global/UserProfile/Password", () => {
    return import("./Pages/Global/UserProfile/Password");
  });
});
const UserPasskeys: LazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Global/UserProfile/Passkeys", () => {
    return import("./Pages/Global/UserProfile/Passkeys");
  });
});
const UserTwoFactorAuth: LazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Global/UserProfile/TwoFactorAuth", () => {
    return import("./Pages/Global/UserProfile/TwoFactorAuth");
  });
});
const UserActiveSessions: LazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Global/UserProfile/ActiveSessions", () => {
    return import("./Pages/Global/UserProfile/ActiveSessions");
  });
});
const UserProfileDelete: LazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Global/UserProfile/DeleteAccount", () => {
    return import("./Pages/Global/UserProfile/DeleteAccount");
  });
});
const ProjectInvitations: LazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Global/ProjectInvitations", () => {
    return import("./Pages/Global/ProjectInvitations");
  });
});
const ActiveIncidents: CrossProjectLazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Global/ActiveIncidents", () => {
    return import("./Pages/Global/ActiveIncidents");
  });
});
const ActiveAlerts: CrossProjectLazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Global/ActiveAlerts", () => {
    return import("./Pages/Global/ActiveAlerts");
  });
});
const ActiveAlertEpisodes: CrossProjectLazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Global/ActiveAlertEpisodes", () => {
    return import("./Pages/Global/ActiveAlertEpisodes");
  });
});
const ActiveIncidentEpisodes: CrossProjectLazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Global/ActiveIncidentEpisodes", () => {
    return import("./Pages/Global/ActiveIncidentEpisodes");
  });
});
const MyOnCallPolicies: LazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Global/MyOnCallPolicies", () => {
    return import("./Pages/Global/MyOnCallPolicies");
  });
});

const InitRoutes: React.LazyExoticComponent<
  React.FunctionComponent<RoutesProps>
> = lazy(() => {
  return withLocaleArea("./Routes/InitRoutes", () => {
    return import("./Routes/InitRoutes");
  });
});

const ConnectReturn: React.LazyExoticComponent<
  React.FunctionComponent<RoutesProps>
> = lazy(() => {
  return withLocaleArea("./Pages/ConnectReturn/ConnectReturn", () => {
    return import("./Pages/ConnectReturn/ConnectReturn");
  });
});

const OpenStatusPageResources: React.LazyExoticComponent<
  React.FunctionComponent<PageComponentProps>
> = lazy(() => {
  return withLocaleArea("./Pages/StatusPages/OpenStatusPageResources", () => {
    return import("./Pages/StatusPages/OpenStatusPageResources");
  });
});

const LogsRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/LogsRoutes", () => {
    return import("./Routes/LogsRoutes");
  });
});
const SecurityEventsRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/SecurityEventsRoutes", () => {
    return import("./Routes/SecurityEventsRoutes");
  });
});
const DataSecurityRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/DataSecurityRoutes", () => {
    return import("./Routes/DataSecurityRoutes");
  });
});
const DataObservabilityRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/DataObservabilityRoutes", () => {
    return import("./Routes/DataObservabilityRoutes");
  });
});
const MetricsRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/MetricsRoutes", () => {
    return import("./Routes/MetricsRoutes");
  });
});
const TracesRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/TracesRoutes", () => {
    return import("./Routes/TracesRoutes");
  });
});
const ExceptionsRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/ExceptionsRoutes", () => {
    return import("./Routes/ExceptionsRoutes");
  });
});
const LlmRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/LlmRoutes", () => {
    return import("./Routes/LlmRoutes");
  });
});
const InventoryRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/InventoryRoutes", () => {
    return import("./Routes/InventoryRoutes");
  });
});
const TopologyRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/TopologyRoutes", () => {
    return import("./Routes/TopologyRoutes");
  });
});
const ProfilesRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/ProfilesRoutes", () => {
    return import("./Routes/ProfilesRoutes");
  });
});
const IncidentsRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/IncidentsRoutes", () => {
    return import("./Routes/IncidentsRoutes");
  });
});
// The next two module file names differ from their component names.
const AlertsRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/AlertRoutes", () => {
    return import("./Routes/AlertRoutes");
  });
});
const ScheduledMaintenanceEventsRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/ScheduleMaintenanceEventsRoutes", () => {
    return import("./Routes/ScheduleMaintenanceEventsRoutes");
  });
});
const OnCallDutyRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/OnCallDutyRoutes", () => {
    return import("./Routes/OnCallDutyRoutes");
  });
});
/*
 * The monitors' routes: a monitor's frame, and every monitor page but the
 * list, each loaded when it is first opened (#12616). The list, which a
 * project's monitors open on, is an area of its own (MonitorsList): while
 * the routes brought it, a new monitor's page and a monitor's tabs, opened
 * from a link, loaded the list's table, bulk actions, template change and
 * filters - 91 to 96 KB of brotli - before their own code (#12722). The
 * list fetches the routes once it has settled, as a page fetches the
 * command palette (whenShellSettled), so a monitor opened from the list
 * waits for its tab's code alone.
 */
const loadMonitorsRoutes: () => Promise<{
  default: React.FunctionComponent<PageComponentProps>;
}> = () => {
  return withLocaleArea("./Routes/MonitorsRoutes", () => {
    return import("./Routes/MonitorsRoutes");
  });
};
const MonitorsRoutes: LazyRoutes = lazy(loadMonitorsRoutes);
const MonitorsList: LazyRoutes = lazy(() => {
  return withLocaleArea("./Pages/Monitor/Monitors", () => {
    return import("./Pages/Monitor/Monitors");
  });
});

// The list, and the monitors' routes fetched once it has settled.
const MonitorsListPage: React.FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): React.ReactElement => {
  useEffect(() => {
    return whenShellSettled(() => {
      loadMonitorsRoutes().catch(() => {
        // Fetched again when a monitor's page is opened.
      });
    });
  }, []);

  return <MonitorsList {...props} />;
};
const MonitorGroupRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/MonitorGroupRoutes", () => {
    return import("./Routes/MonitorGroupRoutes");
  });
});
const WorkflowRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/WorkflowRoutes", () => {
    return import("./Routes/WorkflowRoutes");
  });
});
const RunbookRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/RunbookRoutes", () => {
    return import("./Routes/RunbookRoutes");
  });
});
const FormsRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/FormsRoutes", () => {
    return import("./Routes/FormsRoutes");
  });
});
const StatusPagesRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/StatusPagesRoutes", () => {
    return import("./Routes/StatusPagesRoutes");
  });
});
const DashboardRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/DashboardRoutes", () => {
    return import("./Routes/DashboardRoutes");
  });
});
const ServiceRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/ServiceRoutes", () => {
    return import("./Routes/ServiceRoutes");
  });
});
const KubernetesRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/KubernetesRoutes", () => {
    return import("./Routes/KubernetesRoutes");
  });
});
const DockerRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/DockerRoutes", () => {
    return import("./Routes/DockerRoutes");
  });
});
const NetworkDeviceRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/NetworkDeviceRoutes", () => {
    return import("./Routes/NetworkDeviceRoutes");
  });
});
const NetworkSiteRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/NetworkSiteRoutes", () => {
    return import("./Routes/NetworkSiteRoutes");
  });
});
const SloRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/SloRoutes", () => {
    return import("./Routes/SloRoutes");
  });
});
const PodmanRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/PodmanRoutes", () => {
    return import("./Routes/PodmanRoutes");
  });
});
const ProxmoxRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/ProxmoxRoutes", () => {
    return import("./Routes/ProxmoxRoutes");
  });
});
const OpenStackRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/OpenStackRoutes", () => {
    return import("./Routes/OpenStackRoutes");
  });
});
const VMwareRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/VMwareRoutes", () => {
    return import("./Routes/VMwareRoutes");
  });
});
const XcpNgRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/XcpNgRoutes", () => {
    return import("./Routes/XcpNgRoutes");
  });
});
const IoTRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/IoTRoutes", () => {
    return import("./Routes/IoTRoutes");
  });
});
const DockerSwarmRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/DockerSwarmRoutes", () => {
    return import("./Routes/DockerSwarmRoutes");
  });
});
const CephRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/CephRoutes", () => {
    return import("./Routes/CephRoutes");
  });
});
const StorageArrayRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/StorageArrayRoutes", () => {
    return import("./Routes/StorageArrayRoutes");
  });
});
const HostRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/HostRoutes", () => {
    return import("./Routes/HostRoutes");
  });
});
const ServerlessRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/ServerlessRoutes", () => {
    return import("./Routes/ServerlessRoutes");
  });
});
const AppPlatformsRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/AppPlatformsRoutes", () => {
    return import("./Routes/AppPlatformsRoutes");
  });
});
const CloudResourceRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/CloudResourceRoutes", () => {
    return import("./Routes/CloudResourceRoutes");
  });
});
const DatabaseRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/DatabaseRoutes", () => {
    return import("./Routes/DatabaseRoutes");
  });
});
const MessageQueueRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/MessageQueueRoutes", () => {
    return import("./Routes/MessageQueueRoutes");
  });
});
const RumApplicationRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/RumApplicationRoutes", () => {
    return import("./Routes/RumApplicationRoutes");
  });
});
const CodeRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/CodeRoutes", () => {
    return import("./Routes/CodeRoutes");
  });
});
// Tasks and Code Repositories became Code: their addresses forward there.
const MovedTaskRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/MovedTaskRoutes", () => {
    return import("./Routes/MovedTaskRoutes");
  });
});
const MovedRepositoryRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/MovedRepositoryRoutes", () => {
    return import("./Routes/MovedRepositoryRoutes");
  });
});
const AIInsightsRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/AIInsightsRoutes", () => {
    return import("./Routes/AIInsightsRoutes");
  });
});
const SettingsRoutes: React.LazyExoticComponent<
  typeof import("./Routes/SettingsRoutes").default
> = lazy(() => {
  return withLocaleArea("./Routes/SettingsRoutes", () => {
    return import("./Routes/SettingsRoutes");
  });
});
const UserSettingsRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/UserSettingsRoutes", () => {
    return import("./Routes/UserSettingsRoutes");
  });
});
const UsersRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/UsersRoutes", () => {
    return import("./Routes/UsersRoutes");
  });
});
const TeamsRoutes: LazyRoutes = lazy(() => {
  return withLocaleArea("./Routes/TeamsRoutes", () => {
    return import("./Routes/TeamsRoutes");
  });
});

/*
 * The command palette and Ask AI, which every page mounts and which draw
 * nothing until they are opened: each is a file of its own, which a page
 * fetches once it has settled, or at once when one is opened before then
 * (#12412). Each is an area, as a section is, so its words come with its
 * code, not with every language's core before every page's first render
 * (#12651). What stands in for each (LazyDashboardCommandPalette,
 * LazyAskAiPanel) is handed it, and imports neither: an import() of one
 * anywhere else in the first load would make it no area, and its words
 * would go back to the core (Common/UI/esbuild-locale-areas.js).
 */
type AskAiPanel = typeof import("./Components/AIChat/AskAiPanel").default;
type DashboardCommandPalette =
  typeof import("./Components/CommandPalette/DashboardCommandPalette").default;

const askAiPanel: LazyLibrary<AskAiPanel> = new LazyLibrary<AskAiPanel>(
  async (): Promise<AskAiPanel> => {
    const loaded: { default: AskAiPanel } = await withLocaleArea(
      "./Components/AIChat/AskAiPanel",
      () => {
        return import("./Components/AIChat/AskAiPanel");
      },
    );

    return loaded.default;
  },
);

const commandPalette: LazyLibrary<DashboardCommandPalette> =
  new LazyLibrary<DashboardCommandPalette>(
    async (): Promise<DashboardCommandPalette> => {
      const loaded: { default: DashboardCommandPalette } = await withLocaleArea(
        "./Components/CommandPalette/DashboardCommandPalette",
        () => {
          return import("./Components/CommandPalette/DashboardCommandPalette");
        },
      );

      return loaded.default;
    },
  );

/*
 * Home, a file of its own like every other page (#22229). It was in what
 * every page loads first, so somebody who opened a monitor from a link
 * waited for Home's cards and the counting behind them too, 140 to 180 KB
 * as a browser is sent them.
 *
 * Whoever starts at Home does not wait for the difference: it is fetched as
 * the app starts (fetchHomeIfFirst), beside the list of projects that every
 * page waits for. On any other page it is fetched once the page has
 * settled, as the command palette is, so Home is drawn the moment it is
 * opened. For that it is a LazyLibrary and not lazy(), which shows the
 * skeleton for a moment the first time it draws a page, even one that is
 * there already.
 */
type HomePage = typeof import("./Pages/Home/Home").default;

const homePage: LazyLibrary<HomePage> = new LazyLibrary<HomePage>(
  async (): Promise<HomePage> => {
    const loaded: { default: HomePage } = await withLocaleArea(
      "./Pages/Home/Home",
      () => {
        return import("./Pages/Home/Home");
      },
    );

    return loaded.default;
  },
);

const fetchHomeAhead: () => void = (): void => {
  homePage.load().catch((): void => {
    // Asked for again when Home is opened, which says when it cannot load.
  });
};

/*
 * Whether an address leads to Home: a project's own, with or without
 * "home", or /dashboard, which goes on to the project last opened.
 */
const isAddressOfHome: (pathname: string) => boolean = (
  pathname: string,
): boolean => {
  return [PageMap.INIT, PageMap.INIT_PROJECT, PageMap.HOME].some(
    (page: PageMap): boolean => {
      const match: PathMatch | null = matchPath(
        RouteMap[page]?.toString() || "",
        pathname,
      );
      const projectId: string | undefined = match?.params["projectId"];

      // /dashboard/welcome reads as a project's too: "welcome" is no id.
      return (
        match !== null &&
        (projectId === undefined || ObjectID.isValidUUID(projectId))
      );
    },
  );
};

// Fetches Home when it is the first page: Index.tsx asks before App draws.
export const fetchHomeIfFirst: (pathname: string) => void = (
  pathname: string,
): void => {
  if (isAddressOfHome(pathname)) {
    fetchHomeAhead();
  }
};

const Home: HomePage = (
  props: React.ComponentProps<HomePage>,
): React.ReactElement => {
  const home: LazyLibraryLoad<HomePage> = useLazyLibraryLoad(homePage, true);

  if (home.error) {
    // The page's error boundary says so, as for any page's code.
    throw home.error;
  }

  if (!home.library) {
    return <PageSkeleton />;
  }

  const Page: HomePage = home.library;

  return <Page {...props} />;
};

const App: () => JSX.Element = () => {
  const location: ReturnType<typeof useLocation> = useLocation();

  // Ask AI (the products menu's Chat) switched off on the server (#6815).
  const isAskAiOffOnServer: boolean = useIsProductOffOnServer(
    ProductKey.AIChat,
  );

  /*
   * The products menu's "Not set up" marks follow what the project uses as
   * the person moves between pages and comes back to the tab (#7465).
   */
  useProjectProductsKeptUpToDate(location.pathname);

  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(location);
  Navigation.setParams(useParams());

  // Every page's gates read the snapshot that lands after they drew.
  usePermissionSnapshot();

  const [isLoading, setLoading] = useState<boolean>(true);
  const [showProjectModal, setShowProjectModal] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  const [projects, setProjects] = useState<Array<Project>>([]);

  const [selectedProject, setSelectedProject] = useState<Project | null>(null);

  // Home, ahead of its being opened, once the first page has settled.
  useEffect(() => {
    return isLoading ? undefined : whenShellSettled(fetchHomeAhead);
  }, [isLoading]);

  /*
   * Navigating client-side from a global inbox (Active Incidents, Active
   * Alerts, Active Episodes, My On-Call Policies) or a cross-project link
   * updates the URL's :projectId without going through ProjectPicker. Keep
   * selectedProject synchronized with the URL's project on the same render so
   * the header, billing banners, localStorage keys, and page props never stay
   * stuck on the previous project.
   */
  const urlProjectId: string | null =
    ProjectUtil.getProjectIdFromUrl()?.toString() || null;

  const urlMatchedProject: Project | null = getProjectToSyncFromUrl({
    urlProjectId: urlProjectId,
    selectedProjectId: selectedProject?._id?.toString() || null,
    projects: projects,
  });

  const effectiveSelectedProject: Project | null =
    urlMatchedProject || selectedProject;

  const urlMatchedProjectId: string | null =
    urlMatchedProject?._id?.toString() || null;

  useEffect(() => {
    if (urlMatchedProject && urlMatchedProject._id) {
      ProjectUtil.setCurrentProject(urlMatchedProject);
      setSelectedProject(urlMatchedProject);
    }
  }, [urlMatchedProjectId]);

  // Every page's tab says which project it is in, and follows its name.
  useEffect(() => {
    setDocumentTitleProject(effectiveSelectedProject?.name);
  }, [effectiveSelectedProject?.name]);

  /*
   * Projects a request was refused for this visit because a master admin
   * blocked them (BlockedProject.REFUSED_EVENT, raised by API.handleError), on top
   * of those the project list says are blocked. The request was for the
   * project open at the time.
   */
  const [blockedProjectIds, setBlockedProjectIds] = useState<Array<string>>([]);

  /*
   * Counts the times the person's own 12- or 24-hour clock changed under
   * the open page (UserClockInit): drawing again writes every time on it.
   */
  const [, setClockChanges] = useState<number>(0);

  useEffect(() => {
    const onProjectBlocked: () => void = (): void => {
      const projectId: string | undefined =
        ProjectUtil.getCurrentProjectId()?.toString();

      if (!projectId) {
        return;
      }

      setBlockedProjectIds((current: Array<string>): Array<string> => {
        return current.includes(projectId) ? current : [...current, projectId];
      });
    };

    GlobalEvents.addEventListener(
      BlockedProject.REFUSED_EVENT,
      onProjectBlocked,
    );

    return () => {
      GlobalEvents.removeEventListener(
        BlockedProject.REFUSED_EVENT,
        onProjectBlocked,
      );
    };
  }, []);

  /*
   * How many payment methods the open project has, once counted, kept where
   * every page reads it (Utils/ProjectPaymentMethods): Add to Balance says a
   * payment method is needed before it asks for an amount (#11053), and the
   * Billing page counts again when one is added or removed, which the
   * header's Add Card Details follows.
   */
  const paymentMethodsCount: number | undefined = useProjectPaymentMethodCount(
    effectiveSelectedProject?._id || null,
  );

  const hasPaymentMethod: boolean =
    !BILLING_ENABLED ||
    (paymentMethodsCount !== undefined && paymentMethodsCount > 0);

  /*
   * Deliberately a BACKGROUND fetch: this count must never feed MasterPage's
   * isLoading. Gating on it unmounted the entire app (header, navbar, page)
   * behind a full-screen loader for one count query on every project
   * selection, and the remount re-fired every mount-time request. Consumers
   * already tolerate the count arriving late — Header renders its add-card
   * nag only once paymentMethodsCount !== undefined.
   *
   * A count of rows in OneUptime's database, not a request to the payment
   * provider (ProjectPaymentMethods says why that is enough).
   */
  useAsyncEffect(async () => {
    try {
      if (effectiveSelectedProject && effectiveSelectedProject._id) {
        ProjectUtil.setCurrentProject(effectiveSelectedProject);
      }

      if (
        effectiveSelectedProject &&
        effectiveSelectedProject._id &&
        BILLING_ENABLED
      ) {
        const count: number = await ModelAPI.count({
          modelType: BillingPaymentMethod,
          query: { projectId: effectiveSelectedProject._id },
        });

        ProjectPaymentMethods.setCount({
          projectId: effectiveSelectedProject._id,
          count: count,
        });
      }
    } catch (e) {
      const message: string = API.getFriendlyMessage(e);

      /*
       * A project a master admin blocked shows its own page, with the
       * project picker (BlockedProject.REFUSED_EVENT) - not an error in place of
       * the whole dashboard.
       */
      if (ProjectBlockedException.isException(message)) {
        return;
      }

      setError(message);
    }
  }, [effectiveSelectedProject?._id]);

  const onProjectSelected: (project: Project) => void = (
    project: Project,
  ): void => {
    /*
     * Captured BEFORE setSelectedProject: the in-memory id is what separates
     * a fresh boot (null — login, reload, auto-select) from an actual switch
     * between two projects inside this document.
     */
    const previousProjectId: string | null =
      effectiveSelectedProject?._id?.toString() || null;

    setSelectedProject(project);

    if (
      projects.filter((i: Project) => {
        return i && i._id === project._id;
      }).length === 0
    ) {
      setProjects([...projects, project]);
    }

    const currentRoute: Route = Navigation.getCurrentRoute();

    const hiddenProducts: Array<ProductKey> =
      parseProjectProductSettings(project.productSettings)?.hidden || [];

    const decision: ProjectSelectionNavigationDecision =
      getProjectSelectionNavigationDecision({
        currentRoute: currentRoute.toString(),
        selectedProjectId: project._id?.toString(),
        previousProjectId: previousProjectId,
        disabledProducts: hiddenProducts,
      });

    if (decision.shouldNavigate) {
      ProjectUtil.setCurrentProject(project);

      /*
       * forceNavigate (a full document reload) ONLY when switching between
       * two different projects, where the reload resets mounted components
       * still holding the old project's state. The first selection after
       * login/reload stays an in-app (SPA) navigation — a full reload there
       * re-ran the whole boot and threw away every in-flight request.
       */
      Navigation.navigate(new Route(decision.routePath), {
        forceNavigate: decision.forceNavigate,
      });
    }
  };

  /*
   * Monitor Groups (Settings -> Products, under Monitors) saves the moment
   * its switch is flipped, and the menus read it off the selected project: take the
   * new value into the selected project, the project list and ProjectUtil's
   * copy (which a status page's menu reads), so the menus follow at once
   * instead of after a reload. See Utils/SelectedProjectSwitches.
   */
  useSelectedProjectSwitches({
    selectedProject: effectiveSelectedProject,
    onProjectUpdated: (updated: Project): void => {
      setSelectedProject(updated);
      setProjects((current: Array<Project>): Array<Project> => {
        return current.map((project: Project): Project => {
          return project._id?.toString() === updated._id?.toString()
            ? updated
            : project;
        });
      });
      ProjectUtil.setCurrentProject(updated);
    },
  });

  /*
   * Live updates of a project that requires an SSO sign-in are refused to a
   * session without one, as its API requests are: the open project then
   * sends the person to sign in with SSO, the same way (MasterPage).
   */
  useEffect(() => {
    return listenForRealtimeSsoSignIn({
      getCurrentProjectId: () => {
        return ProjectUtil.getCurrentProjectId();
      },
      onSsoSignInRequired: () => {
        setError(new SSOAuthorizationException().message);
      },
    });
  }, []);

  useEffect(() => {
    GlobalEvents.addEventListener(
      EventName.PROJECT_INVITATIONS_REFRESH,
      fetchProjects,
    );

    const onProjectUpdated: (event: CustomEvent) => void = (
      event: CustomEvent,
    ): void => {
      const payload: JSONObject | undefined = event?.detail?.project as
        | JSONObject
        | undefined;
      if (!payload) {
        return;
      }

      const updated: Project = BaseModel.fromJSON(payload, Project) as Project;
      if (!updated?._id) {
        return;
      }

      const updatedId: string = updated._id.toString();

      setSelectedProject((current: Project | null): Project | null => {
        if (current && current._id?.toString() !== updatedId) {
          return current;
        }
        return mergeSavedProjectDetails(current, updated);
      });
      setProjects((current: Array<Project>): Array<Project> => {
        return current.map((project: Project): Project => {
          return project._id?.toString() === updatedId
            ? mergeSavedProjectDetails(project, updated)
            : project;
        });
      });

      const currentProject: Project | null = ProjectUtil.getCurrentProject();
      if (!currentProject || currentProject._id?.toString() === updatedId) {
        ProjectUtil.setCurrentProject(
          mergeSavedProjectDetails(currentProject, updated),
        );
      }
    };

    GlobalEvents.addEventListener(EventName.PROJECT_UPDATED, onProjectUpdated);

    return () => {
      // on unmount.
      GlobalEvents.removeEventListener(
        EventName.PROJECT_INVITATIONS_REFRESH,
        fetchProjects,
      );
      GlobalEvents.removeEventListener(
        EventName.PROJECT_UPDATED,
        onProjectUpdated,
      );
    };
  }, []);

  const fetchProjects: PromiseVoidFunction = async (): Promise<void> => {
    setLoading(true);

    /*
     * A Connect link from Slack or Microsoft Teams is remembered before the
     * first request, which sends a signed-out browser to the sign-in page
     * (see Utils/WorkspaceConnectResume).
     */
    rememberWorkspaceConnectLink();

    // get list of projects.
    try {
      const result: ListResult<Project> = await ModelAPI.getList<Project>({
        modelType: Project,
        query: {},
        limit: 50,
        skip: 0,
        select: {},
        sort: {},

        requestOptions: {
          isMultiTenantRequest: true,
          overrideRequestUrl: URL.fromString(APP_API_URL.toString()).addRoute(
            "/project/list-user-projects",
          ),
        },
      });
      setProjects(result.data);

      /*
       * The page somebody was on when their session ended, if they had to
       * sign in again because of it (see Utils/SessionEndResume). Taken
       * first, so it is forgotten whichever page below is opened instead.
       */
      const pageAfterSessionEnd: Route | null = takePageAfterSessionEnd();

      /*
       * Somebody who was on their way to connecting an MCP client and had to
       * sign in first. Every kind of sign-in ends here, so this is where the
       * browser is sent back to the consent screen (see
       * Utils/McpAuthorizationResume). Checked only once the project list has
       * loaded, because that is what proves there is a session to return
       * with.
       */
      if (resumePendingMcpAuthorization()) {
        return;
      }

      /*
       * Somebody who bought OneUptime on a cloud marketplace and had to sign
       * in first: back to the page where they set up the purchase (see
       * Utils/MarketplacePurchaseResume).
       */
      if (resumePendingMarketplacePurchase()) {
        return;
      }

      /*
       * Somebody who pressed Connect in Slack or Microsoft Teams and had to
       * sign in first: back to the page that connects their account.
       */
      if (resumeWorkspaceConnect()) {
        return;
      }

      // Back to the page they were on when their session ended.
      if (resumePageAfterSessionEnd(pageAfterSessionEnd)) {
        return;
      }
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setLoading(false);
  };

  useAsyncEffect(async () => {
    await fetchProjects();
  }, []);

  const commonPageProps: PageComponentProps = {
    currentProject: effectiveSelectedProject,
    hasPaymentMethod: hasPaymentMethod,
    pageRoute: Navigation.getCurrentRoute(), // this will be overwritten by different pages
  };

  return (
    <MasterPage
      isLoading={isLoading}
      projects={projects}
      error={error}
      paymentMethodsCount={paymentMethodsCount}
      onProjectSelected={onProjectSelected}
      showProjectModal={showProjectModal}
      onProjectModalClose={() => {
        setShowProjectModal(false);
      }}
      selectedProject={effectiveSelectedProject}
      isSelectedProjectBlocked={BlockedProject.isSelectedProjectBlocked({
        selectedProject: effectiveSelectedProject,
        projects: projects,
        blockedProjectIds: blockedProjectIds,
      })}
      hideNavBarOn={[RouteMap[PageMap.PROJECT_SSO]!]}
      onSsoAuthorizationRequired={() => {
        setError(new SSOAuthorizationException().message);
      }}
      /*
       * The master page has redirected to the SSO page. Clear the error so a
       * later render cannot act on it again and a recurring SSO failure is a
       * real state change. The functional form keeps any other error that
       * landed in the same batch.
       */
      onSsoErrorHandled={() => {
        setError((currentError: string): string => {
          return SSOAuthorizationException.isException(currentError)
            ? ""
            : currentError;
        });
      }}
    >
      <UseTimezoneInitElement />
      <UserLanguageInit />
      <UserClockInit
        onClockChanged={() => {
          setClockChanges((changes: number): number => {
            return changes + 1;
          });
        }}
      />
      <ProductFeedbackInit />
      {/* Where the server sends its people for help (#10864-#10866). */}
      <HelpAndSupportInit />
      {/*
       * On OneUptime Cloud only, and only with the person's consent: a
       * recording of the first-run pages, to see where people get stuck
       * (#6834). A self-hosted server loads and sends nothing.
       */}
      <DashboardRecording
        projectId={effectiveSelectedProject?._id?.toString() || null}
      />
      {/*
       * Ask AI and the command palette draw nothing until they are
       * opened: each is fetched once the page has settled, or at once by a
       * way in used before then (#12412).
       */}
      {isAskAiOffOnServer ? <></> : <LazyAskAiPanel panel={askAiPanel} />}
      <LazyDashboardCommandPalette
        palette={commandPalette}
        projects={projects}
        onProjectSelected={onProjectSelected}
        onCreateProject={() => {
          setShowProjectModal(true);
        }}
      />
      <DashboardKeyboardShortcuts />
      <HowOneUptimeWorksDialog />
      <GiveFeedbackDialog />
      {/*
       * Confirm It's You (#10155): a change to how the person signs in that
       * the server refused until they confirm is asked here, from any page,
       * and sent again once they have.
       */}
      <ReauthenticationPrompt />
      {/*
       * Contain page-level render errors here. Without a boundary a single
       * throwing component (or a lazy chunk that 404s after a deploy) unmounts
       * the whole tree and the user is left on a blank white page. Keying the
       * reset on the pathname means navigating elsewhere clears the error, so
       * one broken page never traps the session.
       */}
      <ErrorBoundary resetKey={location.pathname}>
        <Suspense fallback={<PageSkeleton />}>
          {/*
           * A page of a product switched off on the server says so, and who
           * can switch it on, instead of drawing (#6815).
           */}
          <ServerProductGate>
            <Routes>
              <PageRoute
                path="/*"
                element={
                  <InitRoutes
                    {...commonPageProps}
                    projects={projects}
                    isLoading={isLoading}
                  />
                }
              />

              <PageRoute
                path={RouteMap[PageMap.WELCOME]?.toString() || ""}
                element={
                  <Welcome
                    {...commonPageProps}
                    pageRoute={RouteMap[PageMap.WELCOME] as Route}
                    onClickShowProjectModal={() => {
                      setShowProjectModal(true);
                    }}
                    onProjectCreated={(project: Project) => {
                      onProjectSelected(project);
                    }}
                  />
                }
              />

              {/* Home */}

              <PageRoute
                element={
                  <HomeLayout
                    {...commonPageProps}
                    pageRoute={RouteMap[PageMap.HOME] as Route}
                  />
                }
              >
                <PageRoute
                  path={RouteMap[PageMap.HOME]?.toString() || ""}
                  element={
                    <Home
                      {...commonPageProps}
                      pageRoute={RouteMap[PageMap.HOME] as Route}
                      projects={projects}
                      isLoadingProjects={isLoading}
                    />
                  }
                />
              </PageRoute>

              {/*
               * Setup health (#6812), under Home: its address outranks the
               * forwarding of Home's old lists below.
               */}
              <PageRoute
                path={RouteMap[PageMap.HOME_SETUP_HEALTH]?.toString() || ""}
                element={
                  <SetupHealth
                    {...commonPageProps}
                    pageRoute={RouteMap[PageMap.HOME_SETUP_HEALTH] as Route}
                  />
                }
              />

              {/* Unified Connect / Data Sources hub & Infrastructure guided setup (#11670) */}
              <PageRoute
                path={RouteMap[PageMap.HOME_CONNECT]?.toString() || ""}
                element={
                  <ConnectHub
                    {...commonPageProps}
                    pageRoute={RouteMap[PageMap.HOME_CONNECT] as Route}
                  />
                }
              />

              <PageRoute
                path={
                  RouteMap[PageMap.INFRASTRUCTURE_GUIDED_SETUP]?.toString() ||
                  ""
                }
                element={
                  <InfrastructureGuidedSetup
                    {...commonPageProps}
                    pageRoute={
                      RouteMap[PageMap.INFRASTRUCTURE_GUIDED_SETUP] as Route
                    }
                  />
                }
              />

              {/* Home's old lists, forwarded to the products' own lists */}
              <PageRoute
                path={RouteMap[PageMap.MOVED_HOME_LISTS_ROOT]?.toString() || ""}
                element={<MovedHomeRoutes />}
              />

              <PageRoute
                path={RouteMap[PageMap.PROJECT_SSO]?.toString() || ""}
                element={
                  <Sso
                    {...commonPageProps}
                    pageRoute={RouteMap[PageMap.PROJECT_SSO] as Route}
                  />
                }
              />

              {/* AI Copilot */}

              <PageRoute
                path={RouteMap[PageMap.AI_COPILOT]?.toString() || ""}
                element={
                  <AICopilot
                    {...commonPageProps}
                    pageRoute={RouteMap[PageMap.AI_COPILOT] as Route}
                  />
                }
              />

              <PageRoute
                path={
                  RouteMap[PageMap.AI_COPILOT_CONVERSATION]?.toString() || ""
                }
                element={
                  <AICopilot
                    {...commonPageProps}
                    pageRoute={
                      RouteMap[PageMap.AI_COPILOT_CONVERSATION] as Route
                    }
                  />
                }
              />

              {/* Logs */}
              <PageRoute
                path={RouteMap[PageMap.LOGS_ROOT]?.toString() || ""}
                element={<LogsRoutes {...commonPageProps} />}
              />

              {/* Security Events */}
              <PageRoute
                path={RouteMap[PageMap.SECURITY_EVENTS_ROOT]?.toString() || ""}
                element={<SecurityEventsRoutes {...commonPageProps} />}
              />

              {/* Data Security */}
              <PageRoute
                path={RouteMap[PageMap.DATA_SECURITY_ROOT]?.toString() || ""}
                element={<DataSecurityRoutes {...commonPageProps} />}
              />

              {/* Data Observability */}
              <PageRoute
                path={
                  RouteMap[PageMap.DATA_OBSERVABILITY_ROOT]?.toString() || ""
                }
                element={<DataObservabilityRoutes {...commonPageProps} />}
              />

              {/* Metrics */}
              <PageRoute
                path={RouteMap[PageMap.METRICS_ROOT]?.toString() || ""}
                element={<MetricsRoutes {...commonPageProps} />}
              />

              {/* Traces */}
              <PageRoute
                path={RouteMap[PageMap.TRACES_ROOT]?.toString() || ""}
                element={<TracesRoutes {...commonPageProps} />}
              />

              {/* Profiles */}
              <PageRoute
                path={RouteMap[PageMap.PROFILES_ROOT]?.toString() || ""}
                element={<ProfilesRoutes {...commonPageProps} />}
              />

              {/* Monitors and Monitor Groups share one persistent side menu. */}
              <PageRoute element={<MonitorLayout {...commonPageProps} />}>
                {/* The list, an area of its own: the routes do not bring it (#12722). */}
                <PageRoute
                  path={RouteMap[PageMap.MONITORS]?.toString() || ""}
                  element={
                    <MonitorsListPage
                      {...commonPageProps}
                      pageRoute={RouteMap[PageMap.MONITORS] as Route}
                    />
                  }
                />
                <PageRoute
                  path={RouteMap[PageMap.MONITORS_ROOT]?.toString() || ""}
                  element={<MonitorsRoutes {...commonPageProps} />}
                />
                <PageRoute
                  path={RouteMap[PageMap.MONITOR_GROUPS_ROOT]?.toString() || ""}
                  element={<MonitorGroupRoutes {...commonPageProps} />}
                />
              </PageRoute>

              {/* Workflows  */}
              <PageRoute
                path={RouteMap[PageMap.WORKFLOWS_ROOT]?.toString() || ""}
                element={<WorkflowRoutes {...commonPageProps} />}
              />

              {/* Runbooks */}
              <PageRoute
                path={RouteMap[PageMap.RUNBOOKS_ROOT]?.toString() || ""}
                element={<RunbookRoutes {...commonPageProps} />}
              />

              {/* Forms */}
              <PageRoute
                path={RouteMap[PageMap.FORMS_ROOT]?.toString() || ""}
                element={<FormsRoutes {...commonPageProps} />}
              />

              {/* Status Pages */}
              <PageRoute
                path={RouteMap[PageMap.STATUS_PAGES_ROOT]?.toString() || ""}
                element={<StatusPagesRoutes {...commonPageProps} />}
              />

              {/* Dashboards */}
              <PageRoute
                path={RouteMap[PageMap.DASHBOARDS_ROOT]?.toString() || ""}
                element={<DashboardRoutes {...commonPageProps} />}
              />

              {/* Service */}
              <PageRoute
                path={RouteMap[PageMap.SERVICE_ROOT]?.toString() || ""}
                element={<ServiceRoutes {...commonPageProps} />}
              />

              {/* Kubernetes */}
              <PageRoute
                path={RouteMap[PageMap.KUBERNETES_ROOT]?.toString() || ""}
                element={<KubernetesRoutes {...commonPageProps} />}
              />

              {/* Docker */}
              <PageRoute
                path={RouteMap[PageMap.DOCKER_ROOT]?.toString() || ""}
                element={<DockerRoutes {...commonPageProps} />}
              />

              {/* Network Devices and Sites share one persistent side menu. */}
              <PageRoute element={<NetworkLayout />}>
                <PageRoute
                  path={RouteMap[PageMap.NETWORK_DEVICE_ROOT]?.toString() || ""}
                  element={<NetworkDeviceRoutes {...commonPageProps} />}
                />
                <PageRoute
                  path={RouteMap[PageMap.NETWORK_SITE_ROOT]?.toString() || ""}
                  element={<NetworkSiteRoutes {...commonPageProps} />}
                />
              </PageRoute>

              {/* SLOs */}
              <PageRoute
                path={RouteMap[PageMap.SLOS_ROOT]?.toString() || ""}
                element={<SloRoutes {...commonPageProps} />}
              />

              {/* Podman */}
              <PageRoute
                path={RouteMap[PageMap.PODMAN_ROOT]?.toString() || ""}
                element={<PodmanRoutes {...commonPageProps} />}
              />

              {/* Proxmox */}
              <PageRoute
                path={RouteMap[PageMap.PROXMOX_ROOT]?.toString() || ""}
                element={<ProxmoxRoutes {...commonPageProps} />}
              />

              {/* OpenStack */}
              <PageRoute
                path={RouteMap[PageMap.OPENSTACK_ROOT]?.toString() || ""}
                element={<OpenStackRoutes {...commonPageProps} />}
              />

              {/* VMware */}
              <PageRoute
                path={RouteMap[PageMap.VMWARE_ROOT]?.toString() || ""}
                element={<VMwareRoutes {...commonPageProps} />}
              />

              {/* XCP-ng */}
              <PageRoute
                path={RouteMap[PageMap.XCP_NG_ROOT]?.toString() || ""}
                element={<XcpNgRoutes {...commonPageProps} />}
              />

              {/* IoT */}
              <PageRoute
                path={RouteMap[PageMap.IOT_ROOT]?.toString() || ""}
                element={<IoTRoutes {...commonPageProps} />}
              />

              {/* Docker Swarm */}
              <PageRoute
                path={RouteMap[PageMap.DOCKER_SWARM_ROOT]?.toString() || ""}
                element={<DockerSwarmRoutes {...commonPageProps} />}
              />

              {/* Ceph */}
              <PageRoute
                path={RouteMap[PageMap.CEPH_ROOT]?.toString() || ""}
                element={<CephRoutes {...commonPageProps} />}
              />

              {/* Storage Arrays */}
              <PageRoute
                path={RouteMap[PageMap.STORAGE_ARRAYS_ROOT]?.toString() || ""}
                element={<StorageArrayRoutes {...commonPageProps} />}
              />

              {/* Hosts */}
              <PageRoute
                path={RouteMap[PageMap.HOST_ROOT]?.toString() || ""}
                element={<HostRoutes {...commonPageProps} />}
              />

              {/* Serverless Functions */}
              <PageRoute
                path={RouteMap[PageMap.SERVERLESS_ROOT]?.toString() || ""}
                element={<ServerlessRoutes {...commonPageProps} />}
              />

              {/* App Platforms: the apps on ECS, Cloud Run, App Service and the like */}
              <PageRoute
                path={RouteMap[PageMap.APP_PLATFORMS_ROOT]?.toString() || ""}
                element={<AppPlatformsRoutes {...commonPageProps} />}
              />

              {/* Cloud: accounts and every resource in them */}
              <PageRoute
                path={RouteMap[PageMap.CLOUD_ROOT]?.toString() || ""}
                element={<CloudResourceRoutes {...commonPageProps} />}
              />

              {/* Databases */}
              <PageRoute
                path={RouteMap[PageMap.DATABASE_ROOT]?.toString() || ""}
                element={<DatabaseRoutes {...commonPageProps} />}
              />

              {/* Queues */}
              <PageRoute
                path={RouteMap[PageMap.MESSAGE_QUEUE_ROOT]?.toString() || ""}
                element={<MessageQueueRoutes {...commonPageProps} />}
              />

              {/* Real User Monitoring */}
              <PageRoute
                path={RouteMap[PageMap.RUM_ROOT]?.toString() || ""}
                element={<RumApplicationRoutes {...commonPageProps} />}
              />

              {/* Code: repositories, their tasks, and asking AI */}
              <PageRoute
                path={RouteMap[PageMap.CODE_ROOT]?.toString() || ""}
                element={<CodeRoutes {...commonPageProps} />}
              />

              {/* Code Repositories' old addresses, forwarded to Code */}
              <PageRoute
                path={
                  RouteMap[PageMap.MOVED_CODE_REPOSITORY_ROOT]?.toString() || ""
                }
                element={<MovedRepositoryRoutes {...commonPageProps} />}
              />

              {/* Incidents */}
              <PageRoute
                path={RouteMap[PageMap.INCIDENTS_ROOT]?.toString() || ""}
                element={<IncidentsRoutes {...commonPageProps} />}
              />

              {/* Incidents */}
              <PageRoute
                path={RouteMap[PageMap.ALERTS_ROOT]?.toString() || ""}
                element={<AlertsRoutes {...commonPageProps} />}
              />

              {/* Scheduled Events */}

              <PageRoute
                path={
                  RouteMap[
                    PageMap.SCHEDULED_MAINTENANCE_EVENTS_ROOT
                  ]?.toString() || ""
                }
                element={
                  <ScheduledMaintenanceEventsRoutes {...commonPageProps} />
                }
              />

              {/* Users Routes (top-level) */}
              <PageRoute
                path={RouteMap[PageMap.USERS_ROOT]?.toString() || ""}
                element={<UsersRoutes {...commonPageProps} />}
              />

              {/* Teams Routes (top-level) */}
              <PageRoute
                path={RouteMap[PageMap.TEAMS_ROOT]?.toString() || ""}
                element={<TeamsRoutes {...commonPageProps} />}
              />

              {/* Settings Routes */}

              <PageRoute
                path={RouteMap[PageMap.SETTINGS_ROOT]?.toString() || ""}
                element={
                  <SettingsRoutes
                    onProjectDeleted={async () => {
                      setSelectedProject(null);
                      setProjects([]);
                      await fetchProjects();
                      Navigation.navigate(RouteMap[PageMap.INIT]!);
                    }}
                    {...commonPageProps}
                  />
                }
              />

              {/* On-Call Duty */}

              <PageRoute
                path={RouteMap[PageMap.ON_CALL_DUTY_ROOT]?.toString() || ""}
                element={<OnCallDutyRoutes {...commonPageProps} />}
              />

              {/* Misc Routes */}
              <PageRoute
                path={RouteMap[PageMap.LOGOUT]?.toString() || ""}
                element={
                  <Logout
                    {...commonPageProps}
                    pageRoute={RouteMap[PageMap.LOGOUT] as Route}
                  />
                }
              />

              {/* Global Routes */}
              <PageRoute element={<UserProfileLayout />}>
                <PageRoute
                  path={
                    RouteMap[PageMap.USER_PROFILE_PICTURE]?.toString() || ""
                  }
                  element={
                    <UserProfilePicture
                      {...commonPageProps}
                      pageRoute={
                        RouteMap[PageMap.USER_PROFILE_PICTURE] as Route
                      }
                    />
                  }
                />

                <PageRoute
                  path={
                    RouteMap[PageMap.USER_PROFILE_OVERVIEW]?.toString() || ""
                  }
                  element={
                    <UserProfileOverview
                      {...commonPageProps}
                      pageRoute={
                        RouteMap[PageMap.USER_PROFILE_OVERVIEW] as Route
                      }
                    />
                  }
                />

                <PageRoute
                  path={
                    RouteMap[PageMap.USER_PROFILE_PASSWORD]?.toString() || ""
                  }
                  element={
                    <UserProfilePassword
                      {...commonPageProps}
                      pageRoute={
                        RouteMap[PageMap.USER_PROFILE_PASSWORD] as Route
                      }
                    />
                  }
                />

                <PageRoute
                  path={RouteMap[PageMap.USER_PASSKEYS]?.toString() || ""}
                  element={
                    <UserPasskeys
                      {...commonPageProps}
                      pageRoute={RouteMap[PageMap.USER_PASSKEYS] as Route}
                    />
                  }
                />

                <PageRoute
                  path={
                    RouteMap[PageMap.USER_TWO_FACTOR_AUTH]?.toString() || ""
                  }
                  element={
                    <UserTwoFactorAuth
                      {...commonPageProps}
                      pageRoute={
                        RouteMap[PageMap.USER_TWO_FACTOR_AUTH] as Route
                      }
                    />
                  }
                />

                <PageRoute
                  path={
                    RouteMap[PageMap.USER_ACTIVE_SESSIONS]?.toString() || ""
                  }
                  element={
                    <UserActiveSessions
                      {...commonPageProps}
                      pageRoute={
                        RouteMap[PageMap.USER_ACTIVE_SESSIONS] as Route
                      }
                    />
                  }
                />

                <PageRoute
                  path={RouteMap[PageMap.USER_PROFILE_DELETE]?.toString() || ""}
                  element={
                    <UserProfileDelete
                      {...commonPageProps}
                      pageRoute={RouteMap[PageMap.USER_PROFILE_DELETE] as Route}
                    />
                  }
                />
              </PageRoute>

              <PageRoute
                path={RouteMap[PageMap.PROJECT_INVITATIONS]?.toString() || ""}
                element={
                  <ProjectInvitations
                    {...commonPageProps}
                    pageRoute={RouteMap[PageMap.PROJECT_INVITATIONS] as Route}
                  />
                }
              />

              <PageRoute
                path={RouteMap[PageMap.ACTIVE_INCIDENTS]?.toString() || ""}
                element={
                  <ActiveIncidents
                    {...commonPageProps}
                    pageRoute={RouteMap[PageMap.ACTIVE_INCIDENTS] as Route}
                    projects={projects}
                  />
                }
              />

              <PageRoute
                path={RouteMap[PageMap.ACTIVE_ALERTS]?.toString() || ""}
                element={
                  <ActiveAlerts
                    {...commonPageProps}
                    pageRoute={RouteMap[PageMap.ACTIVE_ALERTS] as Route}
                    projects={projects}
                  />
                }
              />

              <PageRoute
                path={RouteMap[PageMap.ACTIVE_ALERT_EPISODES]?.toString() || ""}
                element={
                  <ActiveAlertEpisodes
                    {...commonPageProps}
                    pageRoute={RouteMap[PageMap.ACTIVE_ALERT_EPISODES] as Route}
                    projects={projects}
                  />
                }
              />

              <PageRoute
                path={
                  RouteMap[PageMap.ACTIVE_INCIDENT_EPISODES]?.toString() || ""
                }
                element={
                  <ActiveIncidentEpisodes
                    {...commonPageProps}
                    pageRoute={
                      RouteMap[PageMap.ACTIVE_INCIDENT_EPISODES] as Route
                    }
                    projects={projects}
                  />
                }
              />

              <PageRoute
                path={RouteMap[PageMap.MY_ON_CALL_POLICIES]?.toString() || ""}
                element={
                  <MyOnCallPolicies
                    {...commonPageProps}
                    pageRoute={RouteMap[PageMap.MY_ON_CALL_POLICIES] as Route}
                  />
                }
              />

              {/*
               * A Slack, Microsoft Teams or GitHub connection that came back
               * without a project the server could trust: passed on to the
               * provider's page in the project that is open.
               */}
              <PageRoute
                path={RouteMap[PageMap.CONNECT_RETURN]?.toString() || ""}
                element={
                  <ConnectReturn
                    {...commonPageProps}
                    pageRoute={RouteMap[PageMap.CONNECT_RETURN] as Route}
                    projects={projects}
                    isLoading={isLoading}
                  />
                }
              />

              {/*
               * A status page's Resources by the page's id alone, from its
               * preview's note for a page with nothing on it: opened in the
               * project the page is in (#9180).
               */}
              <PageRoute
                path={
                  RouteMap[PageMap.STATUS_PAGE_RESOURCES_BY_ID]?.toString() ||
                  ""
                }
                element={
                  <OpenStatusPageResources
                    {...commonPageProps}
                    pageRoute={
                      RouteMap[PageMap.STATUS_PAGE_RESOURCES_BY_ID] as Route
                    }
                  />
                }
              />

              {/* User Settings */}

              <PageRoute
                path={RouteMap[PageMap.USER_SETTINGS_ROOT]?.toString() || ""}
                element={<UserSettingsRoutes {...commonPageProps} />}
              />

              {/** Tasks' old addresses, forwarded to Code */}

              <PageRoute
                path={
                  RouteMap[PageMap.MOVED_AI_AGENT_TASKS_ROOT]?.toString() || ""
                }
                element={<MovedTaskRoutes {...commonPageProps} />}
              />

              {/** AI Insights */}

              <PageRoute
                path={RouteMap[PageMap.AI_INSIGHTS_ROOT]?.toString() || ""}
                element={<AIInsightsRoutes {...commonPageProps} />}
              />

              {/** Exceptions */}

              <PageRoute
                path={RouteMap[PageMap.EXCEPTIONS_ROOT]?.toString() || ""}
                element={<ExceptionsRoutes {...commonPageProps} />}
              />

              {/** AI / LLM Observability */}

              <PageRoute
                path={RouteMap[PageMap.LLM_ROOT]?.toString() || ""}
                element={<LlmRoutes {...commonPageProps} />}
              />

              {/** Inventory and Topology share one persistent side menu. */}

              <PageRoute element={<InventoryLayout {...commonPageProps} />}>
                <PageRoute
                  path={RouteMap[PageMap.INVENTORY_ROOT]?.toString() || ""}
                  element={<InventoryRoutes {...commonPageProps} />}
                />
                <PageRoute
                  path={RouteMap[PageMap.TOPOLOGY_ROOT]?.toString() || ""}
                  element={<TopologyRoutes {...commonPageProps} />}
                />
              </PageRoute>

              {/* 👇️ only match this when no other routes match */}
              <PageRoute
                path="*"
                element={
                  <PageNotFound
                    {...commonPageProps}
                    pageRoute={RouteMap[PageMap.LOGOUT] as Route}
                  />
                }
              />
            </Routes>
          </ServerProductGate>
        </Suspense>
      </ErrorBoundary>
    </MasterPage>
  );
};

export default App;
