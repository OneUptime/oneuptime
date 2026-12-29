import ProductEvents from "Common/UI/Utils/ProductEvents";
import { ProductEventName } from "Common/Types/Analytics/ProductEvent";
import useDashboardNavigationItems, {
  DashboardNavigationItems,
} from "../../Utils/NavigationItems";
import {
  getItemPlacement,
  getItemProduct,
} from "../../Utils/ProjectProducts/ProductsMenu";
import { ProjectProductsState } from "../../Utils/ProjectProducts/ProjectProductsStore";
import useProjectProducts from "../../Utils/ProjectProducts/UseProjectProducts";
import { withResourcePagesShown } from "../../Utils/ProjectProducts/ProductsInResources";
import { ProductPlacement } from "Common/Types/Product/ProjectProducts";
import EventName from "../../Utils/EventName";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  buildEntitySearchQuery,
  buildEntitySearchSelect,
  buildEntitySearchSort,
  buildGlossaryTermDescriptors,
  buildNavigationCommandDescriptors,
  buildPageSearchCommandDescriptors,
  buildProjectSwitchDescriptors,
  canDeleteProject,
  canSearchMembers,
  canSearchRecordsOf,
  computeCreateActionGates,
  getEntitySearchResultDescription,
  getEntitySearchResultTitle,
  getEntitySearchSpecs,
  getPageSearchCommandRanking,
  getVisibleActionIds,
  isEntitySearchKindScopedIn,
  isProductShownInPaletteBrowse,
  withoutActionsOfProductsOff,
  isQuestion,
  isRoutePathNavigable,
  PageSearchAvailability,
  PageSearchCommandDescriptor,
  PALETTE_ENTITY_SEARCH_LIMIT,
  PALETTE_RECENTS_STORAGE_KEY,
  PALETTE_SEARCH_PRIORITY,
  PaletteActionId,
  PaletteEntitySearchSpec,
  PaletteGlossaryEntry,
  PaletteListCreateAction,
  PALETTE_LIST_CREATE_ACTIONS,
  PaletteGlossaryTermDescriptor,
  PaletteNavigationCatalogEntry,
  PaletteNavigationCommandDescriptor,
  PaletteProjectSwitchDescriptor,
  PROJECT_SWITCH_KEYWORDS,
} from "./DashboardCommandPaletteHelpers";
import { openAskAi } from "../AIChat/AskAiEvents";
import {
  getProductOfPage,
  getProductOfPath,
} from "../../Utils/ProjectProducts/ProductOfRoute";
import { getOffProducts } from "Common/Types/Product/ServerProducts";
import ProductKey from "Common/Types/Product/ProductKey";
import {
  HowOneUptimeWorksOpenedFrom,
  openHowOneUptimeWorks,
} from "../Home/HowOneUptimeWorksDialog";
import {
  GiveFeedbackOpenedFrom,
  openGiveFeedback,
} from "../Feedback/GiveFeedbackDialog";
import { getPageSearchAreas } from "./PageSearchIndex";
import { getOpenRecord, OpenRecord } from "./RecordPageSearch";
import {
  getRecordPageSearchKinds,
  RecordPageSearchKind,
} from "./RecordPageSearchIndex";
import {
  getRecordPageSearchModels,
  RecordPageSearchModel,
} from "./RecordPageSearchModels";
import {
  buildOpenRecordPageCommands,
  createRecordPageSearchProvider,
  loadOpenRecordTitle,
} from "./RecordPageSearchProvider";
import {
  getRecentRecordCommandId,
  readRecentRecords,
  RecentPaletteRecord,
  writeRecentRecord,
} from "./RecentRecords";
import {
  DashboardLanguage,
  SUPPORTED_DASHBOARD_LANGUAGES,
} from "Common/Types/Dashboard/DashboardLanguage";
import { switchDashboardLanguage } from "../../Utils/DashboardLanguageSwitch";
import GlobalConfigUtil from "Common/UI/Utils/GlobalConfig";
import UserLanguageUtil from "Common/UI/Utils/UserLanguage";
import { useProductFeedbackSettings } from "Common/UI/Utils/ProductFeedback";
import { ProductFeedbackSettings } from "Common/Types/ProductFeedback/ProductFeedback";
import { getMobileAppOffer } from "Common/Types/HelpAndSupport/HelpAndSupport";
import { useHelpAndSupport } from "Common/UI/Utils/HelpAndSupport";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import GlossaryTerm from "Common/Types/Docs/GlossaryTerm";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import Query from "Common/Types/BaseDatabase/Query";
import Select from "Common/Types/BaseDatabase/Select";
import Sort from "Common/Types/BaseDatabase/Sort";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import { HeldPermissions } from "Common/Types/HeldPermissions";
import {
  GLOSSARY_INDEX_DOCS_PAGE,
  getDocsPageUrl,
  getGlossaryTermUrl,
  LoadedGlossary,
  loadGlossary,
} from "Common/UI/Utils/Glossary";
import CommandPalette from "Common/UI/Components/CommandPalette/CommandPalette";
import { MoreMenuItem, NavItem } from "Common/UI/Components/Navbar/NavBar";
import {
  PaletteCommand,
  PaletteSearchProvider,
  PaletteSearchResult,
} from "Common/UI/Components/CommandPalette/Types";
import KeyboardKey from "Common/UI/Components/KeyboardShortcut/KeyboardKey";
import { ADMIN_DASHBOARD_URL, BILLING_ENABLED } from "Common/UI/Config";
import GlobalEvents from "Common/UI/Utils/GlobalEvents";
import { isCommandPaletteShortcut } from "./CommandPaletteShortcut";
import { DocsSearchHit, searchDocs } from "Common/UI/Utils/DocsSearch";
import ProjectMemberSearch from "Common/UI/Utils/ProjectMemberSearch";
import { ProjectMemberSearchMatch } from "Common/Types/Team/ProjectMemberSearch";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import LeaveGuard from "Common/UI/Utils/LeaveGuard";
import { CREATE_FORM_QUERY_STRING } from "Common/Types/CreateFormAddress";
import Navigation from "Common/UI/Utils/Navigation";
import {
  DocsLinkSource,
  recordDocsLinkOpened,
} from "Common/UI/Utils/DocsLinkEvents";
import ProjectUtil from "Common/UI/Utils/Project";
import ThemeUtil, {
  Theme,
  ThemePreference,
  useTheme,
  useThemePreference,
} from "Common/UI/Utils/Theme";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import User from "Common/UI/Utils/User";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertEpisode from "Common/Models/DatabaseModels/AlertEpisode";
import CephCluster from "Common/Models/DatabaseModels/CephCluster";
import CloudAccount from "Common/Models/DatabaseModels/CloudAccount";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import CodeRepository from "Common/Models/DatabaseModels/CodeRepository";
import CustomRole from "Common/Models/DatabaseModels/CustomRole";
import Dashboard from "Common/Models/DatabaseModels/Dashboard";
import DatabaseBaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import DataProduct from "Common/Models/DatabaseModels/DataProduct";
import DataSecurityIssue from "Common/Models/DatabaseModels/DataSecurityIssue";
import DataStore from "Common/Models/DatabaseModels/DataStore";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import DockerSwarmCluster from "Common/Models/DatabaseModels/DockerSwarmCluster";
import Form from "Common/Models/DatabaseModels/Form";
import Host from "Common/Models/DatabaseModels/Host";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import IncomingCallPolicy from "Common/Models/DatabaseModels/IncomingCallPolicy";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import IoTFleet from "Common/Models/DatabaseModels/IoTFleet";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import MessageQueue from "Common/Models/DatabaseModels/MessageQueue";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorGroup from "Common/Models/DatabaseModels/MonitorGroup";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import OpenStackCloud from "Common/Models/DatabaseModels/OpenStackCloud";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import Project from "Common/Models/DatabaseModels/Project";
import ProxmoxCluster from "Common/Models/DatabaseModels/ProxmoxCluster";
import RumApplication from "Common/Models/DatabaseModels/RumApplication";
import Runbook from "Common/Models/DatabaseModels/Runbook";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import SecurityCase from "Common/Models/DatabaseModels/SecurityCase";
import SecurityPlaybook from "Common/Models/DatabaseModels/SecurityPlaybook";
import ServerlessFunction from "Common/Models/DatabaseModels/ServerlessFunction";
import Service from "Common/Models/DatabaseModels/Service";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageAnnouncement from "Common/Models/DatabaseModels/StatusPageAnnouncement";
import StorageArray from "Common/Models/DatabaseModels/StorageArray";
import Team from "Common/Models/DatabaseModels/Team";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import PermissionGate from "Common/UI/Utils/PermissionGate";
import { isDashboardRecordingConfigured } from "../../Utils/DashboardRecording/DashboardRecordingConfig";

/*
 * The dashboard's command palette host: always mounted (App.tsx, next to
 * AskAiPanel), owns the Cmd/Ctrl+K shortcut (the legacy NavBar binding is
 * disabled via disableCommandKShortcut) and the COMMAND_PALETTE_TOGGLE global
 * event, and feeds the generic Common CommandPalette with:
 *  - every product from the shared NavBar catalog (useDashboardNavigationItems),
 *  - quick actions (create flows, theme, Ask AI, global pages, logout),
 *    and, while searching, the lists' create forms (#7035: Create Status
 *    Page, Create On-Call Policy, Create On-Call Schedule, Create
 *    Dashboard, Create Workflow, Invite User),
 *  - every page the menus link to and the actions done on them (API Keys,
 *    On-Call Schedules, Delete Project...), from PageSearchIndex.ts. These
 *    are offered while searching only, each with the breadcrumb of where it
 *    lives,
 *  - live entity search across monitors, incidents, alerts, status pages,
 *    on-call policies, and (#6816) services, hosts, on-call schedules,
 *    scheduled maintenance, dashboards, workflows, runbooks and teams - each
 *    kind only where the person may read it,
 *  - the project's people, by name or email (#7036), each opening their page
 *    under Users - only for someone who may see them there,
 *  - the person's other projects ("Switch to Acme Staging"),
 *  - How OneUptime works, the Glossary and its terms (#6936),
 *  - "Ask AI: ..." for a question nothing else answers.
 */

/*
 * The kinds of record Search looks for, in the order their sections are
 * listed, each with its model (for the request and the read permission)
 * and its section's name, in English: the reader's words come from the
 * locale (translateText).
 */
interface EntitySearchKind {
  specId: string;
  modelType: { new (): DatabaseBaseModel };
  sectionTitle: string;
  // The five kinds Search always found keep their own locale keys.
  sectionKey?: string | undefined;
}

export const ENTITY_SEARCH_KINDS: ReadonlyArray<EntitySearchKind> = [
  {
    specId: "monitors",
    modelType: Monitor,
    sectionTitle: "Monitors",
    sectionKey: "commandPalette.sections.monitors",
  },
  {
    specId: "incidents",
    modelType: Incident,
    sectionTitle: "Incidents",
    sectionKey: "commandPalette.sections.incidents",
  },
  {
    specId: "alerts",
    modelType: Alert,
    sectionTitle: "Alerts",
    sectionKey: "commandPalette.sections.alerts",
  },
  {
    specId: "status-pages",
    modelType: StatusPage,
    sectionTitle: "Status Pages",
    sectionKey: "commandPalette.sections.statusPages",
  },
  {
    specId: "on-call-policies",
    modelType: OnCallDutyPolicy,
    sectionTitle: "On-Call Policies",
    sectionKey: "commandPalette.sections.onCallPolicies",
  },
  { specId: "services", modelType: Service, sectionTitle: "Services" },
  { specId: "hosts", modelType: Host, sectionTitle: "Hosts" },
  {
    specId: "on-call-schedules",
    modelType: OnCallDutyPolicySchedule,
    sectionTitle: "On-Call Schedules",
  },
  {
    specId: "scheduled-maintenance",
    modelType: ScheduledMaintenance,
    sectionTitle: "Scheduled Maintenance",
  },
  { specId: "dashboards", modelType: Dashboard, sectionTitle: "Dashboards" },
  { specId: "workflows", modelType: Workflow, sectionTitle: "Workflows" },
  { specId: "runbooks", modelType: Runbook, sectionTitle: "Runbooks" },
  { specId: "teams", modelType: Team, sectionTitle: "Teams" },
  // Expanded live entity search models (#11668)
  { specId: "slos", modelType: ServiceLevelObjective, sectionTitle: "SLOs" },
  {
    specId: "security-cases",
    modelType: SecurityCase,
    sectionTitle: "Security Cases",
  },
  {
    specId: "security-playbooks",
    modelType: SecurityPlaybook,
    sectionTitle: "Security Playbooks",
  },
  {
    specId: "kubernetes-clusters",
    modelType: KubernetesCluster,
    sectionTitle: "Kubernetes Clusters",
  },
  {
    specId: "database-servers",
    modelType: DatabaseServer,
    sectionTitle: "Databases",
  },
  { specId: "message-queues", modelType: MessageQueue, sectionTitle: "Queues" },
  {
    specId: "cloud-accounts",
    modelType: CloudAccount,
    sectionTitle: "Cloud Accounts",
  },
  {
    specId: "cloud-resources",
    modelType: CloudResource,
    sectionTitle: "Cloud Resources",
  },
  {
    specId: "app-platform-environments",
    modelType: CloudResource,
    sectionTitle: "App Platform Environments",
  },
  {
    specId: "rum-applications",
    modelType: RumApplication,
    sectionTitle: "RUM Applications",
  },
  {
    specId: "code-repositories",
    modelType: CodeRepository,
    sectionTitle: "Code Repositories",
  },
  {
    specId: "data-security-stores",
    modelType: DataStore,
    sectionTitle: "Data Stores",
  },
  {
    specId: "data-security-issues",
    modelType: DataSecurityIssue,
    sectionTitle: "Data Security Issues",
  },
  {
    specId: "data-products",
    modelType: DataProduct,
    sectionTitle: "Data Products",
  },
  {
    specId: "ai-insights",
    modelType: AIInsight,
    sectionTitle: "AI Insights",
  },
  {
    specId: "network-devices",
    modelType: NetworkDevice,
    sectionTitle: "Network Devices",
  },
  {
    specId: "network-sites",
    modelType: NetworkSite,
    sectionTitle: "Network Sites",
  },
  {
    specId: "inventory-items",
    modelType: InventoryItem,
    sectionTitle: "Inventory",
  },
  { specId: "forms", modelType: Form, sectionTitle: "Forms" },
  {
    specId: "monitor-groups",
    modelType: MonitorGroup,
    sectionTitle: "Monitor Groups",
  },
  {
    specId: "incident-episodes",
    modelType: IncidentEpisode,
    sectionTitle: "Incident Episodes",
  },
  {
    specId: "alert-episodes",
    modelType: AlertEpisode,
    sectionTitle: "Alert Episodes",
  },
  {
    specId: "announcements",
    modelType: StatusPageAnnouncement,
    sectionTitle: "Announcements",
  },
  {
    specId: "incoming-call-policies",
    modelType: IncomingCallPolicy,
    sectionTitle: "Incoming Call Policies",
  },
  {
    specId: "custom-roles",
    modelType: CustomRole,
    sectionTitle: "Custom Roles",
  },
  {
    specId: "docker-hosts",
    modelType: DockerHost,
    sectionTitle: "Docker Hosts",
  },
  {
    specId: "docker-swarm-clusters",
    modelType: DockerSwarmCluster,
    sectionTitle: "Docker Swarm Clusters",
  },
  {
    specId: "podman-hosts",
    modelType: PodmanHost,
    sectionTitle: "Podman Hosts",
  },
  {
    specId: "serverless-functions",
    modelType: ServerlessFunction,
    sectionTitle: "Serverless Functions",
  },
  {
    specId: "proxmox-clusters",
    modelType: ProxmoxCluster,
    sectionTitle: "Proxmox Clusters",
  },
  {
    specId: "openstack-clouds",
    modelType: OpenStackCloud,
    sectionTitle: "OpenStack Clouds",
  },
  {
    specId: "vmware-vcenters",
    modelType: VMwareVCenter,
    sectionTitle: "vCenters",
  },
  {
    specId: "xcp-ng-pools",
    modelType: XcpNgPool,
    sectionTitle: "XCP-ng Pools",
  },
  {
    specId: "ceph-clusters",
    modelType: CephCluster,
    sectionTitle: "Ceph Clusters",
  },
  {
    specId: "storage-arrays",
    modelType: StorageArray,
    sectionTitle: "Storage Arrays",
  },
  { specId: "iot-fleets", modelType: IoTFleet, sectionTitle: "IoT Fleets" },
];

export interface ComponentProps {
  /*
   * The person's projects and how to switch to one, as the project picker
   * has them: each other project is a result ("Switch to Acme Staging").
   */
  projects?: Array<Project> | undefined;
  onProjectSelected?: ((project: Project) => void) | undefined;
  /** Opens the Create New Project modal when triggered from the palette. */
  onCreateProject?: (() => void) | undefined;
}

/*
 * One async search provider per entity type. Generic so ModelAPI keeps its
 * model typing; every call is try/caught so one failing entity type shows an
 * empty section instead of taking the palette down.
 */
function createEntitySearchProvider<
  TBaseModel extends DatabaseBaseModel,
>(data: {
  spec: PaletteEntitySearchSpec;
  modelType: { new (): TBaseModel };
  sectionTitle: string;
  onNavigate: () => void;
  onRecordOpened?: ((record: RecentPaletteRecord) => void) | undefined;
}): PaletteSearchProvider {
  return {
    id: data.spec.id,
    title: data.sectionTitle,
    search: async (searchText: string): Promise<Array<PaletteSearchResult>> => {
      try {
        const result: ListResult<TBaseModel> =
          await ModelAPI.getList<TBaseModel>({
            modelType: data.modelType,
            query: buildEntitySearchQuery(
              data.spec,
              searchText,
            ) as Query<TBaseModel>,
            select: buildEntitySearchSelect(data.spec) as Select<TBaseModel>,
            sort: buildEntitySearchSort(data.spec) as Sort<TBaseModel>,
            limit: PALETTE_ENTITY_SEARCH_LIMIT,
            skip: 0,
          });

        const results: Array<PaletteSearchResult> = [];

        for (const item of result.data) {
          const modelId: string | undefined =
            item._id?.toString() || item.id?.toString();
          // "INC-18 Manually declared" for a numbered entity.
          const title: string = getEntitySearchResultTitle(data.spec, item);

          if (!modelId || !title) {
            continue;
          }

          const recordId: string = `${data.spec.id}-${modelId}`;
          const route: Route = RouteUtil.populateRouteParams(
            RouteMap[data.spec.viewPageMap] as Route,
            { modelId: new ObjectID(modelId) },
          );
          const recordSnapshot: RecentPaletteRecord = {
            id: recordId,
            title,
            routePath: route.toString(),
            icon: data.spec.icon,
            iconColor: data.spec.iconColor,
            kindTitle: data.sectionTitle,
          };

          results.push({
            id: recordId,
            title,
            description: getEntitySearchResultDescription(
              data.spec,
              item,
              searchText,
            ),
            icon: data.spec.icon,
            iconColor: data.spec.iconColor,
            recentCommandId: getRecentRecordCommandId(recordId),
            onSelect: () => {
              data.onRecordOpened?.(recordSnapshot);
              data.onNavigate();
              Navigation.navigate(route);
            },
            onOpenInNewTab: () => {
              data.onRecordOpened?.(recordSnapshot);
              data.onNavigate();
              Navigation.navigate(route, { openInNewTab: true });
            },
          });
        }

        return results;
      } catch {
        // Per-provider isolation: a failed search shows nothing, never an error.
        return [];
      }
    },
  };
}

/*
 * Search's Users group (#7036): the project's people whose name or email
 * holds what was typed, as the server finds them for this reader
 * (ProjectMemberSearch), each opening their page under Users. A person reads
 * as the Users page shows them: their name, and their email under it - or
 * their email alone while they have no name. A search that fails or is
 * refused shows nothing, never an error.
 */
export function createMemberSearchProvider(data: {
  sectionTitle: string;
  onNavigate: () => void;
  onRecordOpened?: ((record: RecentPaletteRecord) => void) | undefined;
}): PaletteSearchProvider {
  return {
    id: "members",
    title: data.sectionTitle,
    search: async (searchText: string): Promise<Array<PaletteSearchResult>> => {
      let members: Array<ProjectMemberSearchMatch> = [];

      try {
        members = await ProjectMemberSearch.search(searchText);
      } catch {
        return [];
      }

      return members.map(
        (member: ProjectMemberSearchMatch): PaletteSearchResult => {
          const recordId: string = `members-${member.userId}`;
          const title: string = member.name || member.email || "";
          const route: Route = RouteUtil.populateRouteParams(
            RouteMap[PageMap.USER_VIEW] as Route,
            { modelId: new ObjectID(member.userId) },
          );
          const recordSnapshot: RecentPaletteRecord = {
            id: recordId,
            title,
            routePath: route.toString(),
            icon: IconProp.User,
            iconColor: "blue",
            kindTitle: data.sectionTitle,
          };

          return {
            id: recordId,
            title,
            description: member.name && member.email ? member.email : undefined,
            icon: IconProp.User,
            iconColor: "blue",
            recentCommandId: getRecentRecordCommandId(recordId),
            onSelect: () => {
              data.onRecordOpened?.(recordSnapshot);
              data.onNavigate();
              Navigation.navigate(route);
            },
            onOpenInNewTab: () => {
              data.onRecordOpened?.(recordSnapshot);
              data.onNavigate();
              Navigation.navigate(route, { openInNewTab: true });
            },
          };
        },
      );
    },
  };
}

/*
 * Search's Documentation group (#6822): the docs pages and sections that
 * answer what was typed, from the installation's own docs search (the one
 * the docs' search box asks), opened in a new tab. A read that fails shows
 * nothing, never an error.
 */
export function createDocsSearchProvider(data: {
  sectionTitle: string;
  language?: string | undefined;
  onNavigate: () => void;
}): PaletteSearchProvider {
  return {
    id: "docs",
    title: data.sectionTitle,
    search: async (searchText: string): Promise<Array<PaletteSearchResult>> => {
      const hits: Array<DocsSearchHit> = await searchDocs({
        query: searchText,
        language: data.language,
      });

      return hits.map(
        (hit: DocsSearchHit, index: number): PaletteSearchResult => {
          const openDoc: () => void = (): void => {
            data.onNavigate();
            // Which docs page Search sent the person to (#7207).
            recordDocsLinkOpened({
              href: hit.url,
              source: DocsLinkSource.Search,
            });
            Navigation.navigate(URL.fromString(hit.url), {
              openInNewTab: true,
            });
          };

          return {
            id: `docs-${index}-${hit.url}`,
            title: hit.title,
            description: hit.where,
            icon: IconProp.Book,
            iconColor: "indigo",
            onSelect: openDoc,
            onOpenInNewTab: openDoc,
          };
        },
      );
    },
  };
}

/*
 * Whether the current project has monitor groups turned on, as its menu
 * reads it. The palette is mounted outside the pages' error boundary, so a
 * stored project it cannot read leaves Monitor Groups out rather than take
 * the dashboard down.
 */
const isMonitorGroupsEnabled: () => boolean = (): boolean => {
  try {
    const project: Project | null = ProjectUtil.getCurrentProject();
    return Boolean(project?.isFeatureFlagMonitorGroupsEnabled);
  } catch {
    return false;
  }
};

const DashboardCommandPalette: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t, i18n } = useTranslation();
  const language: string | undefined =
    i18n?.resolvedLanguage || i18n?.language || undefined;
  const translator: Translator = useTranslator();
  const [isOpen, setIsOpen] = useState<boolean>(false);
  const [initialQuery, setInitialQuery] = useState<string>("");
  const theme: Theme = useTheme();
  const themePreference: ThemePreference = useThemePreference();
  // Give feedback is offered once the server says it takes feedback (#6832).
  const feedbackSettings: ProductFeedbackSettings | null =
    useProductFeedbackSettings();
  /*
   * Whether the server offers the mobile app (Admin Dashboard > Settings >
   * Help and Support, #10866): Search finds no Mobile Apps page where its
   * admins took the app away, as the settings menu lists none.
   */
  const isMobileAppOffered: boolean =
    getMobileAppOffer(useHelpAndSupport()) !== null;

  const [canCreateProject, setCanCreateProject] = useState<boolean>(true);
  const hasCheckedCreateProjectRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  useEffect(() => {
    if (
      !isOpen ||
      !props.onCreateProject ||
      hasCheckedCreateProjectRef.current
    ) {
      return;
    }

    hasCheckedCreateProjectRef.current = true;

    if (User.isMasterAdmin()) {
      setCanCreateProject(true);
      return;
    }

    if (typeof GlobalConfigUtil.fetchVars !== "function") {
      return;
    }

    GlobalConfigUtil.fetchVars()
      .then((vars: { disableUserProjectCreation: boolean }) => {
        setCanCreateProject(!vars.disableUserProjectCreation);
      })
      .catch(() => {
        setCanCreateProject(true);
      });
  }, [isOpen, props.onCreateProject]);

  const closePalette: () => void = useCallback((): void => {
    setIsOpen(false);
    setInitialQuery("");
  }, []);

  /*
   * The Glossary's terms, read once per language the first time Search
   * opens (loadGlossary keeps the read). Search works the same without
   * them: a read that fails leaves the terms out.
   */
  const [glossaryEntries, setGlossaryEntries] = useState<
    Array<PaletteGlossaryEntry>
  >([]);

  useEffect(() => {
    if (!isOpen) {
      return undefined;
    }

    let isCurrent: boolean = true;

    loadGlossary(language)
      .then((glossary: LoadedGlossary): void => {
        if (!isCurrent) {
          return;
        }

        setGlossaryEntries(
          Array.from(glossary.definitions.values()).map(
            (definition: {
              id: string;
              term: string;
            }): PaletteGlossaryEntry => {
              return {
                id: definition.id,
                term: definition.term,
                alsoCalled: glossary.alsoCalled?.get(definition.id) || [],
              };
            },
          ),
        );
      })
      .catch((): void => {
        // No terms: everything else is still found.
      });

    return () => {
      isCurrent = false;
    };
  }, [isOpen, language]);

  /*
   * The record whose page is open (#9204): its own pages are found by their
   * names alone, under its name, which is read once per record.
   */
  const currentPath: string = isOpen ? window.location.pathname : "";
  const openRecord: OpenRecord | null = useMemo((): OpenRecord | null => {
    if (!currentPath) {
      return null;
    }

    return getOpenRecord({
      path: currentPath,
      kinds: getRecordPageSearchKinds(),
      getRouteTemplate: (pageKey: string): string | undefined => {
        return RouteMap[pageKey]?.toString();
      },
    });
  }, [currentPath]);
  const openRecordKey: string = openRecord
    ? `${openRecord.kind.id}:${openRecord.modelId}`
    : "";
  const [openRecordTitles, setOpenRecordTitles] = useState<
    Record<string, string>
  >({});

  useEffect(() => {
    if (!openRecord || openRecordTitles[openRecordKey] !== undefined) {
      return undefined;
    }

    let isCurrent: boolean = true;

    loadOpenRecordTitle({
      openRecord,
      model: getRecordPageSearchModels().get(openRecord.kind.id),
    })
      .then((title: string): void => {
        if (!isCurrent) {
          return;
        }

        setOpenRecordTitles(
          (previous: Record<string, string>): Record<string, string> => {
            return { ...previous, [openRecordKey]: title };
          },
        );
      })
      .catch((): void => {
        // Its pages are still found, under what one is called.
      });

    return () => {
      isCurrent = false;
    };
  }, [openRecordKey]);

  // Toggle from anywhere via the global event bus (optionally prefilled with a query, #11668).
  useEffect(() => {
    const toggle: (event?: CustomEvent) => void = (
      event?: CustomEvent,
    ): void => {
      const detail: { open?: boolean; initialQuery?: string } | undefined =
        event?.detail as { open?: boolean; initialQuery?: string } | undefined;
      const nextQuery: string =
        typeof detail?.initialQuery === "string" ? detail.initialQuery : "";

      setInitialQuery(nextQuery);

      if (detail?.open === true) {
        setIsOpen(true);
        return;
      }

      setIsOpen((open: boolean) => {
        return !open;
      });
    };

    GlobalEvents.addEventListener(EventName.COMMAND_PALETTE_TOGGLE, toggle);

    return () => {
      GlobalEvents.removeEventListener(
        EventName.COMMAND_PALETTE_TOGGLE,
        toggle,
      );
    };
  }, []);

  /*
   * Cmd/Ctrl+K opens the palette from anywhere. Same guard style as
   * AskAiPanel's Cmd/Ctrl+I: bail on extra modifiers and on events another
   * handler already claimed (defaultPrevented). No input-focus guard — the
   * chorded shortcut never collides with plain typing.
   */
  useEffect(() => {
    const onKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (!isCommandPaletteShortcut(event)) {
        return;
      }

      event.preventDefault();
      setInitialQuery("");
      setIsOpen((open: boolean) => {
        return !open;
      });
    };

    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
    };
  }, []);

  // Shared page catalog — same hook the NavBar renders from, so no drift.
  const { navItems, moreMenuItems, rightElement }: DashboardNavigationItems =
    useDashboardNavigationItems();

  /*
   * The project's products (#6814): one it hides is found by searching, and
   * left out of what browsing lists; one switched off on the server is not
   * offered at all.
   */
  const products: ProjectProductsState = useProjectProducts();
  /*
   * Switched off on the server (#6815): its actions, its records, its pages
   * and Ask AI's row are left out too.
   */
  const offProducts: Array<ProductKey> = getOffProducts(
    products.answer.offOnServer || {},
  );

  /*
   * Navigate to a PageMap entry, refusing routes whose populated path still
   * carries a ":param" placeholder (no project selected) — same guard the
   * breadcrumbs use. Closes the palette first so navigation feels instant.
   */
  const navigateToPageMap: (
    pageMap: PageMap,
    options?: { openInNewTab?: boolean | undefined },
  ) => void = useCallback(
    (
      pageMap: PageMap,
      options?: { openInNewTab?: boolean | undefined },
    ): void => {
      const populated: Route = RouteUtil.populateRouteParams(
        RouteMap[pageMap] as Route,
      );
      if (!isRoutePathNavigable(populated.toString())) {
        return;
      }
      closePalette();
      if (options?.openInNewTab) {
        Navigation.navigate(populated, { openInNewTab: true });
      } else {
        Navigation.navigate(populated);
      }
    },
    [closePalette],
  );

  /*
   * Open a list's create form (#7035): the list's page with ?create=1
   * (CreateFormAddress), which opens the form as its Create button does.
   * Chosen on that list already, the address is replaced rather than added
   * to, so Back still leaves the list once the form is closed.
   */
  const navigateToListCreateForm: (
    pageMap: PageMap,
    options?: { openInNewTab?: boolean | undefined },
  ) => void = useCallback(
    (
      pageMap: PageMap,
      options?: { openInNewTab?: boolean | undefined },
    ): void => {
      const populated: Route = RouteUtil.populateRouteParams(
        RouteMap[pageMap] as Route,
      );
      if (!isRoutePathNavigable(populated.toString())) {
        return;
      }
      closePalette();
      const targetRoute: Route = new Route(
        `${populated.toString()}${CREATE_FORM_QUERY_STRING}`,
      );
      if (options?.openInNewTab) {
        Navigation.navigate(targetRoute, { openInNewTab: true });
      } else {
        Navigation.navigate(targetRoute, {
          replace: Navigation.isOnThisPage(populated),
        });
      }
    },
    [closePalette],
  );

  /*
   * Everything below is only needed while the palette is open; keeping the
   * closed-state render this cheap matters because the host is mounted on
   * every page.
   */
  let commands: Array<PaletteCommand> = [];

  const currentProjectId: string =
    ProjectUtil.getCurrentProjectId()?.toString() || "";
  const hasProjectSelected: boolean = currentProjectId.length > 0;

  const heldPermissions: HeldPermissions = isOpen
    ? PermissionGate.getHeldPermissions()
    : {
        allowed: [],
        allowedProjectWide: [],
        blocked: [],
        blockedForSomeLabels: [],
      };
  const isMasterAdmin: boolean = isOpen ? User.isMasterAdmin() : false;

  const currentProjectIdRef: React.MutableRefObject<string> =
    useRef<string>(currentProjectId);
  currentProjectIdRef.current = currentProjectId;

  const recordOpenedRecord: (record: RecentPaletteRecord) => void = useCallback(
    (record: RecentPaletteRecord): void => {
      if (currentProjectIdRef.current) {
        writeRecentRecord(currentProjectIdRef.current, record);
      }
    },
    [],
  );

  // What the page rows are built from, while the palette is open.
  let pageCatalogEntries: Array<PaletteNavigationCatalogEntry> = [];
  let pageAvailability: PageSearchAvailability | null = null;
  let browseHint: string | undefined = undefined;

  if (isOpen) {
    const essentialsCategory: string = t("navbar.categories.essentials");

    const availableProducts: Array<MoreMenuItem> = moreMenuItems.filter(
      (item: MoreMenuItem): boolean => {
        return (
          getItemPlacement({ item: item, answer: products.answer }) !==
          ProductPlacement.Off
        );
      },
    );

    browseHint = translator.translateTemplate(
      "Type to search all {{count}} products, settings, and records",
      {
        count: translator.formatNumber(availableProducts.length),
      },
    );

    // --- pages from the shared catalog -----------------------------------
    const catalogEntries: Array<PaletteNavigationCatalogEntry> = [
      ...navItems.map((item: NavItem): PaletteNavigationCatalogEntry => {
        return {
          title: item.title,
          description: item.description,
          icon: item.icon,
          category: essentialsCategory,
          routePath: item.route.toString(),
          templatePath: (item.activeRoute || item.route).toString(),
        };
      }),
      ...availableProducts.map(
        (item: MoreMenuItem): PaletteNavigationCatalogEntry => {
          const placement: ProductPlacement = getItemPlacement({
            item: item,
            answer: products.answer,
          });
          const product: ProductKey | null = getItemProduct(item);
          /*
           * Keep empty-query browse mode focused on Recent + Quick Actions +
           * Pinned/Essentials (#11668). Every other product stays 100%
           * searchable when typing (isSearchOnly: true).
           */
          const isShownInBrowse: boolean = isProductShownInPaletteBrowse({
            product,
            placement,
            pinned: products.answer.pinned,
          });

          return {
            title: item.title,
            description: item.description,
            keywords: item.keywords,
            icon: item.icon,
            iconColor: item.iconColor,
            category: item.category || essentialsCategory,
            routePath: item.route.toString(),
            templatePath: (item.activeRoute || item.route).toString(),
            isSearchOnly: !isShownInBrowse,
          };
        },
      ),
      {
        title: rightElement.title,
        description: rightElement.description,
        icon: rightElement.icon,
        category: t("commandPalette.categories.account", "Account"),
        routePath: rightElement.route.toString(),
        templatePath: (
          rightElement.activeRoute || rightElement.route
        ).toString(),
      },
    ];

    const navigationCommands: Array<PaletteCommand> =
      buildNavigationCommandDescriptors(catalogEntries).map(
        (descriptor: PaletteNavigationCommandDescriptor): PaletteCommand => {
          return {
            id: descriptor.id,
            title: descriptor.title,
            description: descriptor.description,
            keywords: descriptor.keywords,
            icon: descriptor.icon,
            iconColor: descriptor.iconColor,
            category: descriptor.category,
            isSearchOnly: descriptor.isSearchOnly,
            searchPriority: PALETTE_SEARCH_PRIORITY.product,
            onSelect: () => {
              closePalette();
              Navigation.navigate(new Route(descriptor.routePath));
            },
            onOpenInNewTab: () => {
              closePalette();
              Navigation.navigate(new Route(descriptor.routePath), {
                openInNewTab: true,
              });
            },
          };
        },
      );

    /*
     * --- actions ----------------------------------------------------------
     * What the user holds, and what a team of theirs blocks.
     */
    const visibleActionIds: Array<PaletteActionId> =
      withoutActionsOfProductsOff(
        getVisibleActionIds({
          ...computeCreateActionGates({
            held: heldPermissions,
            isMasterAdmin,
          }),
          hasProjectSelected,
          isMasterAdmin,
          isThemeFollowingDevice: themePreference === ThemePreference.System,
          /*
           * Where the server offers Give feedback: not where its admins hid
           * it, or sent it to an address it cannot email yet (#10865).
           */
          canGiveFeedback:
            feedbackSettings?.isOn === true &&
            feedbackSettings.isGiveFeedbackOffered !== false,
        }),
        offProducts,
      );

    const actionsCategory: string = t(
      "commandPalette.categories.actions",
      "Actions",
    );
    const quickLinksCategory: string = t(
      "commandPalette.categories.quickLinks",
      "Quick links",
    );
    const accountCategory: string = t(
      "commandPalette.categories.account",
      "Account",
    );

    /*
     * The lists' create forms (#7035), titled as each list's own Create
     * button is, and found by that title in English too. Offered while
     * searching only: the list Search opens on stays as it was.
     */
    const listCreateCommands: Partial<Record<PaletteActionId, PaletteCommand>> =
      {};

    for (const action of PALETTE_LIST_CREATE_ACTIONS) {
      const listAction: PaletteListCreateAction = action;
      const title: string =
        translator.translateText(listAction.title) || listAction.title;

      listCreateCommands[listAction.id] = {
        id: listAction.id,
        title: title,
        titleAliases: title === listAction.title ? [] : [listAction.title],
        icon: listAction.icon,
        iconColor: listAction.iconColor,
        category: actionsCategory,
        keywords: listAction.keywords,
        isSearchOnly: true,
        onSelect: () => {
          navigateToListCreateForm(listAction.page);
        },
        onOpenInNewTab: () => {
          navigateToListCreateForm(listAction.page, { openInNewTab: true });
        },
      };
    }

    const actionCommandsById: Record<PaletteActionId, PaletteCommand> = {
      ...(listCreateCommands as Record<PaletteActionId, PaletteCommand>),
      "action-declare-incident": {
        id: "action-declare-incident",
        title: t("commandPalette.actions.declareIncident", "Declare Incident"),
        icon: IconProp.Alert,
        iconColor: "rose",
        category: actionsCategory,
        keywords: ["new", "create", "report", "outage"],
        onSelect: () => {
          navigateToPageMap(PageMap.INCIDENT_CREATE);
        },
        onOpenInNewTab: () => {
          navigateToPageMap(PageMap.INCIDENT_CREATE, { openInNewTab: true });
        },
      },
      "action-create-monitor": {
        id: "action-create-monitor",
        title: t("commandPalette.actions.createMonitor", "Create Monitor"),
        icon: IconProp.AltGlobe,
        iconColor: "blue",
        category: actionsCategory,
        keywords: ["new", "add", "check", "uptime"],
        onSelect: () => {
          navigateToPageMap(PageMap.MONITOR_CREATE);
        },
        onOpenInNewTab: () => {
          navigateToPageMap(PageMap.MONITOR_CREATE, { openInNewTab: true });
        },
      },
      "action-create-alert": {
        id: "action-create-alert",
        title: t("commandPalette.actions.createAlert", "Create Alert"),
        icon: IconProp.ExclaimationCircle,
        iconColor: "amber",
        category: actionsCategory,
        keywords: ["new", "add"],
        onSelect: () => {
          navigateToPageMap(PageMap.ALERT_CREATE);
        },
        onOpenInNewTab: () => {
          navigateToPageMap(PageMap.ALERT_CREATE, { openInNewTab: true });
        },
      },
      "action-create-scheduled-maintenance": {
        id: "action-create-scheduled-maintenance",
        title: t(
          "commandPalette.actions.createScheduledMaintenance",
          "Create Scheduled Maintenance",
        ),
        icon: IconProp.Clock,
        iconColor: "cyan",
        category: actionsCategory,
        keywords: ["new", "add", "downtime", "window"],
        onSelect: () => {
          navigateToPageMap(PageMap.SCHEDULED_MAINTENANCE_EVENT_CREATE);
        },
        onOpenInNewTab: () => {
          navigateToPageMap(PageMap.SCHEDULED_MAINTENANCE_EVENT_CREATE, {
            openInNewTab: true,
          });
        },
      },
      "action-create-announcement": {
        id: "action-create-announcement",
        title: t(
          "commandPalette.actions.createAnnouncement",
          "Create Announcement",
        ),
        icon: IconProp.Announcement,
        iconColor: "emerald",
        category: actionsCategory,
        keywords: ["new", "add", "status page", "post"],
        onSelect: () => {
          navigateToPageMap(PageMap.ANNOUNCEMENT_CREATE);
        },
        onOpenInNewTab: () => {
          navigateToPageMap(PageMap.ANNOUNCEMENT_CREATE, {
            openInNewTab: true,
          });
        },
      },
      "action-toggle-theme": {
        id: "action-toggle-theme",
        title:
          theme === Theme.Dark
            ? t("commandPalette.actions.lightTheme", "Switch to light theme")
            : t("commandPalette.actions.darkTheme", "Switch to dark theme"),
        icon: theme === Theme.Dark ? IconProp.Sun : IconProp.Moon,
        iconColor: "indigo",
        category: actionsCategory,
        keywords: ["theme", "dark", "light", "mode", "appearance"],
        onSelect: () => {
          ThemeUtil.toggleTheme();
        },
      },
      /*
       * Back to the device's light or dark, once Light or Dark was picked:
       * the user menu's System, from the keyboard.
       */
      "action-system-theme": {
        id: "action-system-theme",
        title: t(
          "commandPalette.actions.systemTheme",
          "Switch to system theme",
        ),
        icon: IconProp.ComputerDesktop,
        iconColor: "indigo",
        category: actionsCategory,
        keywords: [
          "theme",
          "system",
          "device",
          "auto",
          "dark",
          "light",
          "mode",
          "appearance",
        ],
        onSelect: () => {
          ThemeUtil.setPreference(ThemePreference.System);
        },
      },
      "action-ask-ai": {
        id: "action-ask-ai",
        title: t("commandPalette.actions.askAi", "Ask AI"),
        icon: IconProp.Sparkles,
        iconColor: "violet",
        category: actionsCategory,
        keywords: ["chat", "copilot", "assistant"],
        shortcut: [KeyboardKey.Mod, "I"],
        onSelect: () => {
          closePalette();
          GlobalEvents.dispatchEvent(EventName.AI_CHAT_TOGGLE);
        },
      },
      "action-keyboard-shortcuts": {
        id: "action-keyboard-shortcuts",
        title: t("keyboardShortcuts.title", "Keyboard shortcuts"),
        icon: IconProp.Keyboard,
        iconColor: "slate",
        category: actionsCategory,
        keywords: ["keys", "hotkeys", "shortcut", "keyboard"],
        shortcut: ["?"],
        onSelect: () => {
          closePalette();
          GlobalEvents.dispatchEvent(EventName.KEYBOARD_SHORTCUTS_TOGGLE);
        },
      },
      /*
       * The map of the product, from the keyboard (#6936): how a problem
       * moves through OneUptime, and every product it has, by category
       * (#8891). The dialog records that it was opened from here.
       */
      "action-how-oneuptime-works": {
        id: "action-how-oneuptime-works",
        title: t("help.howOneUptimeWorks", "How OneUptime works"),
        icon: IconProp.Map,
        iconColor: "indigo",
        category: actionsCategory,
        keywords: [
          "how it works",
          "overview",
          "getting started",
          "concepts",
          "introduction",
          "tour",
          "help",
          "features",
          "capabilities",
          "all products",
          "what can oneuptime do",
        ],
        onSelect: () => {
          closePalette();
          openHowOneUptimeWorks(HowOneUptimeWorksOpenedFrom.CommandPalette);
        },
      },
      // Every word OneUptime uses, on the docs, in the reader's language.
      "action-glossary": {
        id: "action-glossary",
        title: t("help.glossary", "Glossary"),
        icon: IconProp.BookOpen,
        iconColor: "slate",
        category: actionsCategory,
        keywords: [
          "terms",
          "definitions",
          "dictionary",
          "vocabulary",
          "words",
          "meaning",
          "help",
        ],
        onSelect: () => {
          closePalette();
          Navigation.navigate(
            URL.fromString(getDocsPageUrl(GLOSSARY_INDEX_DOCS_PAGE, language)),
            { openInNewTab: true },
          );
        },
      },
      /*
       * Tell OneUptime what was hard (#6832): the dialog Help opens, kept
       * on this server for its admins.
       */
      "action-give-feedback": {
        id: "action-give-feedback",
        title: t("help.giveFeedback", "Give feedback"),
        icon: IconProp.ChatBubbleLeftRight,
        iconColor: "indigo",
        category: actionsCategory,
        keywords: [
          "feedback",
          "suggestion",
          "confusing",
          "hard",
          "report a problem",
          "tell us",
          "help",
        ],
        onSelect: () => {
          closePalette();
          openGiveFeedback(GiveFeedbackOpenedFrom.CommandPalette);
        },
      },
      "action-active-incidents": {
        id: "action-active-incidents",
        title: t("commandPalette.actions.activeIncidents", "Active Incidents"),
        icon: IconProp.Alert,
        iconColor: "rose",
        category: quickLinksCategory,
        // Every project's incidents not resolved yet, in one list (#12604).
        keywords: [
          "ongoing",
          "open",
          "unresolved",
          "not acknowledged",
          "all projects",
          "across projects",
        ],
        onSelect: () => {
          navigateToPageMap(PageMap.ACTIVE_INCIDENTS);
        },
        onOpenInNewTab: () => {
          navigateToPageMap(PageMap.ACTIVE_INCIDENTS, { openInNewTab: true });
        },
      },
      "action-my-on-call-policies": {
        id: "action-my-on-call-policies",
        title: t(
          "commandPalette.actions.myOnCallPolicies",
          "My On-Call Policies",
        ),
        icon: IconProp.Call,
        iconColor: "stone",
        category: quickLinksCategory,
        keywords: ["duty", "escalation", "schedule"],
        onSelect: () => {
          navigateToPageMap(PageMap.MY_ON_CALL_POLICIES);
        },
        onOpenInNewTab: () => {
          navigateToPageMap(PageMap.MY_ON_CALL_POLICIES, {
            openInNewTab: true,
          });
        },
      },
      "action-project-invitations": {
        id: "action-project-invitations",
        title: t(
          "commandPalette.actions.projectInvitations",
          "Project Invitations",
        ),
        icon: IconProp.Email,
        iconColor: "blue",
        category: quickLinksCategory,
        keywords: ["invite", "join", "team"],
        onSelect: () => {
          navigateToPageMap(PageMap.PROJECT_INVITATIONS);
        },
        onOpenInNewTab: () => {
          navigateToPageMap(PageMap.PROJECT_INVITATIONS, {
            openInNewTab: true,
          });
        },
      },
      "action-admin-dashboard": {
        id: "action-admin-dashboard",
        title: t("commandPalette.actions.adminDashboard", "Admin Dashboard"),
        icon: IconProp.Settings,
        iconColor: "slate",
        category: accountCategory,
        keywords: ["master", "administration"],
        onSelect: () => {
          closePalette();
          Navigation.navigate(ADMIN_DASHBOARD_URL);
        },
        onOpenInNewTab: () => {
          closePalette();
          Navigation.navigate(ADMIN_DASHBOARD_URL, { openInNewTab: true });
        },
      },
      "action-log-out": {
        id: "action-log-out",
        title: t("commandPalette.actions.signOut", "Sign Out"),
        icon: IconProp.Logout,
        iconColor: "slate",
        category: accountCategory,
        // Found by the name it had until #9212, too.
        keywords: ["sign out", "exit", "log out", "logout"],
        onSelect: () => {
          navigateToPageMap(PageMap.LOGOUT);
        },
      },
    };

    const actionCommands: Array<PaletteCommand> = visibleActionIds.map(
      (actionId: PaletteActionId): PaletteCommand => {
        return actionCommandsById[actionId];
      },
    );

    // --- every page the menus link to: built below, and kept (useMemo) ----
    pageCatalogEntries = catalogEntries;
    pageAvailability = {
      isBillingEnabled: BILLING_ENABLED,
      isMonitorGroupsEnabled: isMonitorGroupsEnabled(),
      isDashboardRecordingOn: isDashboardRecordingConfigured(),
      isMobileAppOffered: isMobileAppOffered,
      canDeleteProject:
        hasProjectSelected &&
        canDeleteProject({ held: heldPermissions, isMasterAdmin }),
    };

    /*
     * --- the person's other projects (#6816) -----------------------------
     * "Switch to Acme Staging", found by the project's name or "switch
     * project", through the project picker's own switch.
     */
    const onProjectSelected: ((project: Project) => void) | undefined =
      props.onProjectSelected;
    const projectsCategory: string =
      translator.translateText("Projects") || "Projects";
    const projectCommands: Array<PaletteCommand> = onProjectSelected
      ? buildProjectSwitchDescriptors({
          projects: (props.projects || []).map(
            (project: Project): { id: string; name: string } => {
              return {
                id: project._id?.toString() || project.id?.toString() || "",
                name: project.name?.toString() || "",
              };
            },
          ),
          currentProjectId: currentProjectId,
        }).map((descriptor: PaletteProjectSwitchDescriptor): PaletteCommand => {
          return {
            id: descriptor.id,
            title: translator.translateTemplate("Switch to {{projectName}}", {
              projectName: descriptor.name,
            }),
            keywords: [descriptor.name, ...PROJECT_SWITCH_KEYWORDS],
            icon: IconProp.Folder,
            iconColor: "slate",
            category: projectsCategory,
            isSearchOnly: true,
            searchPriority: PALETTE_SEARCH_PRIORITY.action,
            onSelect: () => {
              const project: Project | undefined = (props.projects || []).find(
                (candidate: Project): boolean => {
                  return (
                    (candidate._id?.toString() || candidate.id?.toString()) ===
                    descriptor.projectId
                  );
                },
              );

              closePalette();

              if (!project) {
                return;
              }

              /*
               * The switch reloads the app in the other project: a page
               * holding unsaved work asks first, before anything switches
               * (LeaveGuard), as the project picker's own switch does.
               */
              LeaveGuard.whenLeaving(
                `/dashboard/${descriptor.projectId}`,
                () => {
                  onProjectSelected(project);
                },
              );
            },
          };
        })
      : [];

    /*
     * --- the Glossary's terms (#6936) ------------------------------------
     * "probe" offers Probe, opened on the Glossary page in a new tab.
     */
    const glossaryCategory: string = t("help.glossary", "Glossary");
    const glossaryCommands: Array<PaletteCommand> =
      buildGlossaryTermDescriptors(glossaryEntries).map(
        (descriptor: PaletteGlossaryTermDescriptor): PaletteCommand => {
          return {
            id: descriptor.id,
            title: descriptor.title,
            keywords: descriptor.keywords,
            breadcrumb: [glossaryCategory],
            breadcrumbKeywords: ["Glossary"],
            icon: IconProp.BookOpen,
            iconColor: "slate",
            category: glossaryCategory,
            isSearchOnly: true,
            searchPriority: PALETTE_SEARCH_PRIORITY.action,
            onSelect: () => {
              closePalette();
              Navigation.navigate(
                URL.fromString(
                  getGlossaryTermUrl(
                    descriptor.termId as GlossaryTerm,
                    language,
                  ),
                ),
                { openInNewTab: true },
              );
            },
          };
        },
      );

    /*
     * --- explicit Theme, Switch Language & Create Project quick commands ---
     * Search-only so browse mode stays calm while power users can jump
     * straight to Light / Dark / System theme, any supported language, or
     * creating a new project from Cmd/Ctrl+K.
     */
    const directThemeCommands: Array<PaletteCommand> = [
      {
        id: "action-theme-light",
        title: t("commandPalette.actions.themeLight", "Theme: Light"),
        icon: IconProp.Sun,
        iconColor: "indigo",
        category: actionsCategory,
        keywords: ["theme", "light", "mode", "appearance", "bright"],
        isSearchOnly: true,
        searchPriority: PALETTE_SEARCH_PRIORITY.action,
        onSelect: () => {
          ThemeUtil.setPreference(ThemePreference.Light);
        },
      },
      {
        id: "action-theme-dark",
        title: t("commandPalette.actions.themeDark", "Theme: Dark"),
        icon: IconProp.Moon,
        iconColor: "indigo",
        category: actionsCategory,
        keywords: ["theme", "dark", "mode", "appearance", "night"],
        isSearchOnly: true,
        searchPriority: PALETTE_SEARCH_PRIORITY.action,
        onSelect: () => {
          ThemeUtil.setPreference(ThemePreference.Dark);
        },
      },
      {
        id: "action-theme-system",
        title: t("commandPalette.actions.themeSystem", "Theme: System"),
        icon: IconProp.ComputerDesktop,
        iconColor: "indigo",
        category: actionsCategory,
        keywords: ["theme", "system", "device", "auto", "mode", "appearance"],
        isSearchOnly: true,
        searchPriority: PALETTE_SEARCH_PRIORITY.action,
        onSelect: () => {
          ThemeUtil.setPreference(ThemePreference.System);
        },
      },
    ];

    const languageCommands: Array<PaletteCommand> =
      SUPPORTED_DASHBOARD_LANGUAGES.map(
        (lang: DashboardLanguage): PaletteCommand => {
          return {
            id: `action-switch-language-${lang.code.toLowerCase()}`,
            title: translator.translateTemplate(
              "Switch language: {{language}}",
              {
                language: lang.nativeName,
              },
            ),
            keywords: [
              "language",
              "locale",
              "translate",
              "switch language",
              lang.nativeName,
              lang.englishName,
              lang.code,
            ],
            icon: IconProp.Language,
            iconColor: "indigo",
            category: accountCategory,
            isSearchOnly: true,
            searchPriority: PALETTE_SEARCH_PRIORITY.action,
            onSelect: () => {
              closePalette();
              if (i18n && typeof i18n.changeLanguage === "function") {
                switchDashboardLanguage(i18n, lang.code)
                  .then(() => {
                    return UserLanguageUtil.saveSignedInUserLanguage(lang.code);
                  })
                  .catch((): void => {
                    // Best-effort switch and persistence.
                  });
              }
            },
          };
        },
      );

    const createProjectCommands: Array<PaletteCommand> =
      props.onCreateProject && canCreateProject
        ? [
            {
              id: "action-create-project",
              title:
                translator.translateText("Create New Project") ||
                "Create New Project",
              keywords: [
                "create project",
                "new project",
                "add project",
                "workspace",
              ],
              icon: IconProp.Add,
              iconColor: "indigo",
              category: projectsCategory,
              isSearchOnly: true,
              searchPriority: PALETTE_SEARCH_PRIORITY.action,
              onSelect: () => {
                closePalette();
                props.onCreateProject?.();
              },
            },
          ]
        : [];

    /*
     * --- recently opened records (scoped per project) ----------------------
     * Stored when the user opens a monitor, incident, alert, status page, user
     * or other entity through Search so they appear in Recents on empty query.
     */
    const recentRecordCommands: Array<PaletteCommand> = hasProjectSelected
      ? readRecentRecords(currentProjectId).map(
          (record: RecentPaletteRecord): PaletteCommand => {
            return {
              id: getRecentRecordCommandId(record.id),
              title: record.title,
              breadcrumb: [record.kindTitle],
              icon: record.icon,
              iconColor: record.iconColor,
              category: record.kindTitle,
              isSearchOnly: true,
              searchPriority: PALETTE_SEARCH_PRIORITY.action,
              onSelect: () => {
                recordOpenedRecord(record);
                closePalette();
                Navigation.navigate(new Route(record.routePath));
              },
              onOpenInNewTab: () => {
                recordOpenedRecord(record);
                closePalette();
                Navigation.navigate(new Route(record.routePath), {
                  openInNewTab: true,
                });
              },
            };
          },
        )
      : [];

    commands = [
      ...actionCommands,
      ...directThemeCommands,
      ...navigationCommands,
      ...projectCommands,
      ...createProjectCommands,
      ...languageCommands,
      ...recentRecordCommands,
      ...glossaryCommands,
    ];
  }

  /*
   * --- live entity, member, record-page and docs search providers ----------
   * Memoized on a stable key so async state updates inside the open palette
   * (glossaryEntries, openRecordTitles, feedbackSettings, theme) never change
   * the `searchProviders` array identity or reset useProviderSearch's debounce.
   */
  const searchProvidersKey: string = isOpen
    ? JSON.stringify([
        currentProjectId,
        hasProjectSelected,
        language || "",
        translator.language,
        isMasterAdmin,
        heldPermissions.allowed,
        heldPermissions.blocked,
        products.answer.usage,
        products.answer.hidden,
        offProducts,
        /*
         * Monitor groups, which a status page's Monitor Group Rules waits
         * for (#13431). Not the rest of what the project offers: the
         * server's Mobile Apps setting can arrive while Search is open, and
         * no record's page waits for it.
         */
        Boolean(pageAvailability?.isMonitorGroupsEnabled),
      ])
    : "";

  const searchProviders: Array<PaletteSearchProvider> | undefined =
    useMemo(() => {
      if (!isOpen) {
        return undefined;
      }

      let providers: Array<PaletteSearchProvider> = [];

      if (hasProjectSelected) {
        const specs: Array<PaletteEntitySearchSpec> = getEntitySearchSpecs();

        providers = ENTITY_SEARCH_KINDS.filter(
          (kind: EntitySearchKind): boolean => {
            // Scope live fan-out to products active/in-use and not hidden/off (#11668).
            const viewPage: PageMap | undefined = specs.find(
              (spec: PaletteEntitySearchSpec): boolean => {
                return spec.id === kind.specId;
              },
            )?.viewPageMap;
            const product: ProductKey | null = viewPage
              ? getProductOfPage(viewPage)
              : null;

            if (
              !isEntitySearchKindScopedIn({
                specId: kind.specId,
                product,
                usage: products.answer.usage,
                hiddenProducts: products.answer.hidden,
                offProducts,
              })
            ) {
              return false;
            }

            return canSearchRecordsOf({
              model: new kind.modelType(),
              held: heldPermissions,
              isMasterAdmin,
            });
          },
        ).map((kind: EntitySearchKind): PaletteSearchProvider => {
          return createEntitySearchProvider<DatabaseBaseModel>({
            spec: specs.find((spec: PaletteEntitySearchSpec): boolean => {
              return spec.id === kind.specId;
            }) as PaletteEntitySearchSpec,
            modelType: kind.modelType,
            sectionTitle: kind.sectionKey
              ? t(kind.sectionKey, kind.sectionTitle)
              : translator.translateText(kind.sectionTitle) ||
                kind.sectionTitle,
            onNavigate: closePalette,
            onRecordOpened: recordOpenedRecord,
          });
        });

        /*
         * --- the project's people (#7036), after the kinds of record ------
         * Only for someone who may see them on the Users page; the server
         * holds anyone else to a refusal too.
         */
        if (
          !offProducts.includes(ProductKey.Users) &&
          canSearchMembers({ held: heldPermissions, isMasterAdmin })
        ) {
          providers = [
            ...providers,
            createMemberSearchProvider({
              sectionTitle: translator.translateText("Users") || "Users",
              onNavigate: closePalette,
              onRecordOpened: recordOpenedRecord,
            }),
          ];
        }

        /*
         * --- a record's pages (#9204): "status page sso" ------------------
         * Looked up in the kinds the person may read, whose product is on.
         */
        const recordPageModels: Map<string, RecordPageSearchModel> =
          getRecordPageSearchModels();
        const recordPageKinds: Array<RecordPageSearchKind> =
          getRecordPageSearchKinds()
            .filter((kind: RecordPageSearchKind): boolean => {
              const model: RecordPageSearchModel | undefined =
                recordPageModels.get(kind.id);
              const product: ProductKey | null = kind.pages[0]
                ? getProductOfPage(kind.pages[0].page as PageMap)
                : null;

              return (
                Boolean(model) &&
                !(product && offProducts.includes(product)) &&
                canSearchRecordsOf({
                  model: new model!.modelType(),
                  held: heldPermissions,
                  isMasterAdmin,
                })
              );
            })
            // A host's Security Events only while its menu shows them (#9547).
            .map((kind: RecordPageSearchKind): RecordPageSearchKind => {
              return withResourcePagesShown(kind, products.answer);
            });

        if (recordPageKinds.length > 0) {
          providers = [
            ...providers,
            createRecordPageSearchProvider({
              kinds: recordPageKinds,
              models: recordPageModels,
              translate: (text: string): string => {
                return translator.translateText(text) || text;
              },
              sectionTitle: t(
                "commandPalette.sections.recordPages",
                "Pages of Records",
              ),
              onNavigate: closePalette,
              // A status page's Monitor Group Rules only with monitor groups (#13431).
              availability: pageAvailability,
            }),
          ];
        }
      }

      /*
       * --- the docs (#6822), under the pages and records -------------------
       * Read from the installation's own docs search, in the reader's
       * language, with or without a project; each opens in a new tab, so
       * the page the person was on stays where it was.
       */
      providers = [
        ...providers,
        createDocsSearchProvider({
          sectionTitle: t("help.documentation", "Documentation"),
          language,
          onNavigate: closePalette,
        }),
      ];

      return providers;
    }, [searchProvidersKey, closePalette, recordOpenedRecord]);

  /*
   * Every page the menus link to, and the actions done on them: about four
   * hundred rows. They are built when Search opens, and again only when the
   * project, the language, the products menu or what the user may do
   * changes. A re-render while Search is open keeps the same rows, so the
   * search keeps the work it did on them (PaletteFilter caches it per row).
   */
  const pageCommandsKey: string = pageAvailability
    ? JSON.stringify([
        currentProjectId,
        translator.language,
        pageAvailability,
        offProducts,
        pageCatalogEntries.map(
          (entry: PaletteNavigationCatalogEntry): Array<string> => {
            return [entry.routePath, entry.title];
          },
        ),
      ])
    : "";

  const pageCommands: Array<PaletteCommand> = useMemo(() => {
    if (!pageAvailability) {
      return [];
    }

    const pagesCategory: string = t("commandPalette.categories.pages", "Pages");
    const actionsCategory: string = t(
      "commandPalette.categories.actions",
      "Actions",
    );

    // The products menu's own names, so a breadcrumb names a product the same way.
    const productTitleByRoutePath: Map<string, string> = new Map();
    pageCatalogEntries.forEach((entry: PaletteNavigationCatalogEntry): void => {
      if (!productTitleByRoutePath.has(entry.routePath)) {
        productTitleByRoutePath.set(entry.routePath, entry.title);
      }
    });

    return buildPageSearchCommandDescriptors({
      areas: getPageSearchAreas(),
      availability: pageAvailability,
      getRouteTemplate: (pageKey: string): string | undefined => {
        return RouteMap[pageKey]?.toString();
      },
      getRoutePath: (pageKey: string): string | undefined => {
        const route: Route | undefined = RouteMap[pageKey];
        return route
          ? RouteUtil.populateRouteParams(route).toString()
          : undefined;
      },
      getProductTitle: (routePath: string): string | undefined => {
        return productTitleByRoutePath.get(routePath);
      },
      translate: (text: string): string => {
        return translator.translateText(text) || text;
      },
      catalog: pageCatalogEntries,
    })
      .filter((descriptor: PageSearchCommandDescriptor): boolean => {
        // A page of a product switched off on the server is not offered.
        const product: ProductKey | null = getProductOfPath(
          descriptor.routePath,
        );
        return !product || !offProducts.includes(product);
      })
      .map((descriptor: PageSearchCommandDescriptor): PaletteCommand => {
        return {
          id: descriptor.id,
          title: descriptor.title,
          titleAliases: descriptor.titleAliases,
          keywords: descriptor.keywords,
          breadcrumb: descriptor.breadcrumb,
          breadcrumbKeywords: descriptor.breadcrumbKeywords,
          icon: descriptor.icon,
          iconColor: descriptor.iconColor,
          /*
           * A setting is listed among the pages, by how well it matches: in
           * a group of its own, a page that only held the words somewhere in
           * a keyword ("processors" for "sso") was drawn above "Require SSO
           * for Login".
           */
          category: descriptor.isAction ? actionsCategory : pagesCategory,
          isSearchOnly: true,
          /*
           * Between equally good matches a page before a setting, and a
           * setting never before its page.
           */
          ...getPageSearchCommandRanking(descriptor),
          onSelect: () => {
            closePalette();
            Navigation.navigate(new Route(descriptor.routePath));
          },
          onOpenInNewTab: () => {
            closePalette();
            Navigation.navigate(new Route(descriptor.routePath), {
              openInNewTab: true,
            });
          },
        };
      });
  }, [pageCommandsKey]);

  if (pageCommands.length > 0) {
    commands = [...commands, ...pageCommands];
  }

  // The open record's own pages, by their names alone (#9204).
  if (isOpen && openRecord) {
    commands = [
      ...commands,
      ...buildOpenRecordPageCommands({
        openRecord: {
          ...openRecord,
          kind: withResourcePagesShown(openRecord.kind, products.answer),
        },
        recordTitle: openRecordTitles[openRecordKey],
        translate: (text: string): string => {
          return translator.translateText(text) || text;
        },
        category: t("commandPalette.categories.pages", "Pages"),
        onNavigate: closePalette,
        // A status page's Monitor Group Rules only with monitor groups (#13431).
        availability: pageAvailability,
      }),
    ];
  }

  /*
   * A search that found nothing (issue #6830): how many there are, and on
   * OneUptime Cloud the words - cut short, and dropped off Cloud
   * (ProductEvent's search/no_results).
   */
  const recordSearchFoundNothing: (searchedQuery: string) => void = (
    searchedQuery: string,
  ): void => {
    ProductEvents.send(ProductEventName.SearchFoundNothing, {
      source: "command_palette",
      query_length: searchedQuery.length,
      query: searchedQuery,
    });
  };

  /*
   * A question nothing answers (#6816): "how do I add a phone number" finds
   * no page or record, so Search offers to ask it, as the last row. Ask AI
   * opens on a new conversation with the question in its composer, unsent.
   * The search still counts as one that found nothing.
   */
  const getFallbackCommands: (query: string) => Array<PaletteCommand> = (
    query: string,
  ): Array<PaletteCommand> => {
    if (!isQuestion(query) || offProducts.includes(ProductKey.AIChat)) {
      return [];
    }

    const question: string = query.trim();

    return [
      {
        id: "ask-ai-question",
        title: translator.translateTemplate("Ask AI: {{question}}", {
          question: question,
        }),
        icon: IconProp.Sparkles,
        iconColor: "violet",
        category: translator.translateText("Ask AI") || "Ask AI",
        onSelect: () => {
          closePalette();
          openAskAi({ prompt: question });
        },
      },
    ];
  };

  return (
    <CommandPalette
      commands={commands}
      searchProviders={searchProviders}
      isOpen={isOpen}
      onClose={closePalette}
      recentStorageKey={PALETTE_RECENTS_STORAGE_KEY}
      initialQuery={initialQuery}
      browseHint={browseHint}
      onSearchFoundNothing={recordSearchFoundNothing}
      getFallbackCommands={getFallbackCommands}
    />
  );
};

export default DashboardCommandPalette;
