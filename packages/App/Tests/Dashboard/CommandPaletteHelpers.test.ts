import HeldPermissionsUtil from "Common/Types/HeldPermissions";
import {
  buildEntitySearchQuery,
  buildEntitySearchSelect,
  buildEntitySearchSort,
  buildGlossaryTermDescriptors,
  buildNavigationCommandDescriptors,
  buildProjectSwitchDescriptors,
  canSearchMembers,
  canSearchRecordsOf,
  computeCreateActionGates,
  CORE_ENTITY_SEARCH_KIND_IDS,
  getEntitySearchResultDescription,
  getEntitySearchResultTitle,
  getEntitySearchSpecs,
  getVisibleActionIds,
  isEntitySearchKindScopedIn,
  isProductShownInPaletteBrowse,
  isQuestion,
  isRoutePathNavigable,
  PALETTE_ACTION_PRODUCTS,
  PALETTE_ENTITY_SEARCH_LIMIT,
  PALETTE_LIST_CREATE_ACTIONS,
  PALETTE_RECENTS_STORAGE_KEY,
  PaletteActionId,
  PaletteCreateActionGates,
  PaletteListCreateAction,
  PaletteEntitySearchSpec,
  PaletteNavigationCatalogEntry,
  PaletteNavigationCommandDescriptor,
  slugifyPaletteCommandId,
  withoutActionsOfProductsOff,
} from "../../FeatureSet/Dashboard/src/Components/CommandPalette/DashboardCommandPaletteHelpers";
import PageMap from "../../FeatureSet/Dashboard/src/Utils/PageMap";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertEpisode from "Common/Models/DatabaseModels/AlertEpisode";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import CephCluster from "Common/Models/DatabaseModels/CephCluster";
import CloudAccount from "Common/Models/DatabaseModels/CloudAccount";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import CodeRepository from "Common/Models/DatabaseModels/CodeRepository";
import CustomRole from "Common/Models/DatabaseModels/CustomRole";
import Dashboard from "Common/Models/DatabaseModels/Dashboard";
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
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import ProductKey from "Common/Types/Product/ProductKey";
import { ProductUsage } from "Common/Types/Product/ProductUsage";
import { ProductPlacement } from "Common/Types/Product/ProjectProducts";
import MultiSearch from "Common/Types/BaseDatabase/MultiSearch";
import { TableColumnMetadata } from "Common/Types/Database/TableColumn";
import TableColumnType from "Common/Types/Database/TableColumnType";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { JSONObject, ObjectType } from "Common/Types/JSON";
import Permission from "Common/Types/Permission";
import { describe, expect, test } from "@jest/globals";

/*
 * The command palette's decision logic lives in a React-free helper module so
 * it can be pinned here, in the plain-node App suite: which catalog entries
 * become commands, which actions a permission snapshot unlocks, and what the
 * entity-search requests look like on the wire.
 */

function entry(
  overrides: Partial<PaletteNavigationCatalogEntry>,
): PaletteNavigationCatalogEntry {
  return {
    title: "Monitors",
    description: "Monitor anything.",
    category: "Essentials",
    routePath: "/dashboard/abc123/monitors",
    templatePath: "/dashboard/:projectId/monitors",
    ...overrides,
  };
}

describe("isRoutePathNavigable (the ':'-guard)", () => {
  test("a fully populated path is navigable", () => {
    expect(isRoutePathNavigable("/dashboard/abc123/monitors")).toBe(true);
  });

  test("a path with an unresolved :projectId is not navigable", () => {
    /*
     * populateRouteParams leaves ":projectId" in place when no project is
     * selected; navigating there lands on the 404 route, so the palette must
     * hide the entry — same guard Breadcrumbs/Helper.ts applies.
     */
    expect(isRoutePathNavigable("/dashboard/:projectId/monitors")).toBe(false);
  });

  test("a path with an unresolved :id is not navigable either", () => {
    expect(isRoutePathNavigable("/dashboard/abc123/monitors/:id")).toBe(false);
  });

  test("an empty path is not navigable", () => {
    expect(isRoutePathNavigable("")).toBe(false);
  });
});

describe("buildNavigationCommandDescriptors", () => {
  test("maps catalog entries and keeps their display fields", () => {
    const descriptors: Array<PaletteNavigationCommandDescriptor> =
      buildNavigationCommandDescriptors([entry({})]);

    expect(descriptors).toHaveLength(1);
    expect(descriptors[0]!.title).toBe("Monitors");
    expect(descriptors[0]!.description).toBe("Monitor anything.");
    expect(descriptors[0]!.category).toBe("Essentials");
    expect(descriptors[0]!.routePath).toBe("/dashboard/abc123/monitors");
  });

  test("preserves search aliases while keeping command ids tied to routes", () => {
    const descriptors: Array<PaletteNavigationCommandDescriptor> =
      buildNavigationCommandDescriptors([
        entry({
          title: "Real User Monitoring",
          keywords: ["rum", "browser monitoring"],
          routePath: "/dashboard/abc123/rum",
          templatePath: "/dashboard/:projectId/rum",
        }),
        entry({
          title: "Kubernetes",
          keywords: ["k8s", "pods"],
          routePath: "/dashboard/abc123/kubernetes",
          templatePath: "/dashboard/:projectId/kubernetes",
        }),
        entry({}),
      ]);

    expect(descriptors[0]).toMatchObject({
      id: "nav-dashboard-projectid-rum",
      keywords: ["rum", "browser monitoring"],
      routePath: "/dashboard/abc123/rum",
    });
    expect(descriptors[1]).toMatchObject({
      id: "nav-dashboard-projectid-kubernetes",
      keywords: ["k8s", "pods"],
      routePath: "/dashboard/abc123/kubernetes",
    });
    expect(descriptors[2]!.keywords).toBeUndefined();
  });

  test("drops entries whose populated route still has a ':' placeholder", () => {
    const descriptors: Array<PaletteNavigationCommandDescriptor> =
      buildNavigationCommandDescriptors([
        entry({}),
        entry({
          title: "Unpopulated",
          routePath: "/dashboard/:projectId/incidents",
          templatePath: "/dashboard/:projectId/incidents",
        }),
      ]);

    expect(descriptors).toHaveLength(1);
    expect(descriptors[0]!.title).toBe("Monitors");
  });

  test("ids come from the route TEMPLATE, so recents survive a project switch", () => {
    /*
     * Recents are persisted as command ids. If the id were derived from the
     * populated path it would embed the project id and every recent would be
     * orphaned on project switch; the template is project-independent.
     */
    const inProjectA: Array<PaletteNavigationCommandDescriptor> =
      buildNavigationCommandDescriptors([
        entry({ routePath: "/dashboard/project-a/monitors" }),
      ]);
    const inProjectB: Array<PaletteNavigationCommandDescriptor> =
      buildNavigationCommandDescriptors([
        entry({ routePath: "/dashboard/project-b/monitors" }),
      ]);

    expect(inProjectA[0]!.id).toBe(inProjectB[0]!.id);
    // And it is a DOM-safe slug (used in data-testids).
    expect(inProjectA[0]!.id).toMatch(/^nav-[a-z0-9-]+$/);
  });

  test("slugifyPaletteCommandId strips everything but alphanumerics", () => {
    expect(
      slugifyPaletteCommandId("nav", "/dashboard/:projectId/on-call"),
    ).toBe("nav-dashboard-projectid-on-call");
  });
});

describe("computeCreateActionGates (BaseModelTable's create gating, mirrored)", () => {
  test("a master admin can run every create action regardless of permissions", () => {
    const gates: PaletteCreateActionGates = computeCreateActionGates({
      held: null,
      isMasterAdmin: true,
    });

    expect(gates.canCreateIncident).toBe(true);
    expect(gates.canCreateMonitor).toBe(true);
    expect(gates.canCreateAlert).toBe(true);
    expect(gates.canCreateScheduledMaintenance).toBe(true);
    expect(gates.canCreateAnnouncement).toBe(true);
  });

  test("a missing permission snapshot (e.g. right after SSO) hides all create actions", () => {
    const gates: PaletteCreateActionGates = computeCreateActionGates({
      held: null,
      isMasterAdmin: false,
    });

    expect(
      Object.values(gates).every((gate: boolean) => {
        return !gate;
      }),
    ).toBe(true);
  });

  test("an empty permission list grants nothing", () => {
    const gates: PaletteCreateActionGates = computeCreateActionGates({
      held: HeldPermissionsUtil.fromPermissions([]),
      isMasterAdmin: false,
    });

    expect(
      Object.values(gates).every((gate: boolean) => {
        return !gate;
      }),
    ).toBe(true);
  });

  test("a Project Owner can create all five entity types", () => {
    const gates: PaletteCreateActionGates = computeCreateActionGates({
      held: HeldPermissionsUtil.fromPermissions([Permission.ProjectOwner]),
      isMasterAdmin: false,
    });

    expect(gates.canCreateIncident).toBe(true);
    expect(gates.canCreateMonitor).toBe(true);
    expect(gates.canCreateAlert).toBe(true);
    expect(gates.canCreateScheduledMaintenance).toBe(true);
    expect(gates.canCreateAnnouncement).toBe(true);
  });

  test("a scoped permission unlocks only its own create action", () => {
    const gates: PaletteCreateActionGates = computeCreateActionGates({
      held: HeldPermissionsUtil.fromPermissions([
        Permission.CreateProjectIncident,
      ]),
      isMasterAdmin: false,
    });

    expect(gates.canCreateIncident).toBe(true);
    expect(gates.canCreateMonitor).toBe(false);
    expect(gates.canCreateAlert).toBe(false);
    expect(gates.canCreateScheduledMaintenance).toBe(false);
    expect(gates.canCreateAnnouncement).toBe(false);
  });
});

describe("getVisibleActionIds", () => {
  const allGatesOpen: PaletteCreateActionGates = {
    canCreateIncident: true,
    canCreateMonitor: true,
    canCreateAlert: true,
    canCreateScheduledMaintenance: true,
    canCreateAnnouncement: true,
  };

  test("without a project, no create action is offered (their routes cannot be populated)", () => {
    const actionIds: Array<PaletteActionId> = getVisibleActionIds({
      ...allGatesOpen,
      hasProjectSelected: false,
      isMasterAdmin: false,
    });

    expect(actionIds).not.toContain("action-declare-incident");
    expect(actionIds).not.toContain("action-create-monitor");
    expect(actionIds).not.toContain("action-create-alert");
    expect(actionIds).not.toContain("action-create-scheduled-maintenance");
    expect(actionIds).not.toContain("action-create-announcement");
  });

  test("the always-available actions survive every snapshot", () => {
    const actionIds: Array<PaletteActionId> = getVisibleActionIds({
      canCreateIncident: false,
      canCreateMonitor: false,
      canCreateAlert: false,
      canCreateScheduledMaintenance: false,
      canCreateAnnouncement: false,
      hasProjectSelected: false,
      isMasterAdmin: false,
    });

    expect(actionIds).toContain("action-toggle-theme");
    expect(actionIds).toContain("action-ask-ai");
    expect(actionIds).toContain("action-log-out");
    /*
     * The shortcuts dialog is a reference, not a capability. Someone who has
     * just found the palette for the first time is exactly the person who
     * needs it, and they may have no project and no permissions yet.
     */
    expect(actionIds).toContain("action-keyboard-shortcuts");
    /*
     * How OneUptime works and the Glossary (#6936): for whoever is lost,
     * with no project and no permission.
     */
    expect(actionIds).toContain("action-how-oneuptime-works");
    expect(actionIds).toContain("action-glossary");
    // The global (non-project) pages stay reachable without a project.
    expect(actionIds).toContain("action-active-incidents");
    expect(actionIds).toContain("action-my-on-call-policies");
    expect(actionIds).toContain("action-project-invitations");
  });

  test("with a project and open gates, the create actions appear", () => {
    const actionIds: Array<PaletteActionId> = getVisibleActionIds({
      ...allGatesOpen,
      hasProjectSelected: true,
      isMasterAdmin: false,
    });

    expect(actionIds).toContain("action-declare-incident");
    expect(actionIds).toContain("action-create-monitor");
    expect(actionIds).toContain("action-create-alert");
    expect(actionIds).toContain("action-create-scheduled-maintenance");
    expect(actionIds).toContain("action-create-announcement");
  });

  test("a closed gate hides exactly its own create action", () => {
    const actionIds: Array<PaletteActionId> = getVisibleActionIds({
      ...allGatesOpen,
      canCreateMonitor: false,
      hasProjectSelected: true,
      isMasterAdmin: false,
    });

    expect(actionIds).not.toContain("action-create-monitor");
    expect(actionIds).toContain("action-declare-incident");
  });

  test("the admin dashboard action requires master admin", () => {
    const asAdmin: Array<PaletteActionId> = getVisibleActionIds({
      ...allGatesOpen,
      hasProjectSelected: true,
      isMasterAdmin: true,
    });
    const asMortal: Array<PaletteActionId> = getVisibleActionIds({
      ...allGatesOpen,
      hasProjectSelected: true,
      isMasterAdmin: false,
    });

    expect(asAdmin).toContain("action-admin-dashboard");
    expect(asMortal).not.toContain("action-admin-dashboard");
  });

  test("the way back to the system theme is offered only while Light or Dark is picked", () => {
    const withPick: Array<PaletteActionId> = getVisibleActionIds({
      ...allGatesOpen,
      hasProjectSelected: true,
      isMasterAdmin: false,
      isThemeFollowingDevice: false,
    });
    const followingDevice: Array<PaletteActionId> = getVisibleActionIds({
      ...allGatesOpen,
      hasProjectSelected: true,
      isMasterAdmin: false,
      isThemeFollowingDevice: true,
    });
    const unsaid: Array<PaletteActionId> = getVisibleActionIds({
      ...allGatesOpen,
      hasProjectSelected: true,
      isMasterAdmin: false,
    });

    expect(withPick).toContain("action-system-theme");
    // Right after the switch to the other theme.
    expect(withPick.indexOf("action-system-theme")).toBe(
      withPick.indexOf("action-toggle-theme") + 1,
    );
    expect(followingDevice).not.toContain("action-system-theme");
    expect(unsaid).not.toContain("action-system-theme");
    // The switch to the other theme is there either way.
    expect(followingDevice).toContain("action-toggle-theme");
    expect(withPick).toContain("action-toggle-theme");
  });

  test("the theme actions need no project and no permission", () => {
    const actionIds: Array<PaletteActionId> = getVisibleActionIds({
      canCreateIncident: false,
      canCreateMonitor: false,
      canCreateAlert: false,
      canCreateScheduledMaintenance: false,
      canCreateAnnouncement: false,
      hasProjectSelected: false,
      isMasterAdmin: false,
      isThemeFollowingDevice: false,
    });

    expect(actionIds).toContain("action-toggle-theme");
    expect(actionIds).toContain("action-system-theme");
  });

  test("no action id is offered twice", () => {
    /*
     * The host maps each id straight onto a command, so a duplicate becomes
     * two identical palette rows with the same React key.
     */
    const actionIds: Array<PaletteActionId> = getVisibleActionIds({
      ...allGatesOpen,
      hasProjectSelected: true,
      isMasterAdmin: true,
      isThemeFollowingDevice: false,
    });

    expect(new Set(actionIds).size).toBe(actionIds.length);
  });
});

/*
 * The lists' create forms (#7035): Create Status Page, Create On-Call
 * Policy, Create On-Call Schedule, Create Dashboard, Create Workflow and
 * Invite User. Each is offered only to someone who may create the list's
 * record - the rule the server and the list's own Create button follow -
 * and only in a project, where its list's address can be filled in.
 */
describe("the lists' create forms in Search (#7035)", () => {
  const LIST_CREATE_IDS: Array<PaletteActionId> = [
    "action-create-status-page",
    "action-create-on-call-policy",
    "action-create-on-call-schedule",
    "action-create-dashboard",
    "action-create-workflow",
    "action-invite-user",
  ];

  // The record each action's form creates.
  const MODEL_OF: Record<string, BaseModel> = {
    "action-create-status-page": new StatusPage(),
    "action-create-on-call-policy": new OnCallDutyPolicy(),
    "action-create-on-call-schedule": new OnCallDutyPolicySchedule(),
    "action-create-dashboard": new Dashboard(),
    "action-create-workflow": new Workflow(),
    "action-invite-user": new TeamMember(),
  };

  const noGates: PaletteCreateActionGates = {
    canCreateIncident: false,
    canCreateMonitor: false,
    canCreateAlert: false,
    canCreateScheduledMaintenance: false,
    canCreateAnnouncement: false,
  };

  test("there are six, each opening its own list, with an id of its own", () => {
    expect(
      PALETTE_LIST_CREATE_ACTIONS.map((action: PaletteListCreateAction) => {
        return [action.id, action.title, action.page];
      }),
    ).toEqual([
      ["action-create-status-page", "Create Status Page", PageMap.STATUS_PAGES],
      [
        "action-create-on-call-policy",
        "Create On-Call Policy",
        PageMap.ON_CALL_DUTY_POLICIES,
      ],
      [
        "action-create-on-call-schedule",
        "Create On-Call Schedule",
        PageMap.ON_CALL_DUTY_SCHEDULES,
      ],
      ["action-create-dashboard", "Create Dashboard", PageMap.DASHBOARDS],
      ["action-create-workflow", "Create Workflow", PageMap.WORKFLOWS],
      ["action-invite-user", "Invite User", PageMap.USERS],
    ]);
  });

  test("a master admin, and a Project Owner, may run every one", () => {
    for (const gates of [
      computeCreateActionGates({ held: null, isMasterAdmin: true }),
      computeCreateActionGates({
        held: HeldPermissionsUtil.fromPermissions([Permission.ProjectOwner]),
        isMasterAdmin: false,
      }),
    ]) {
      for (const action of PALETTE_LIST_CREATE_ACTIONS) {
        expect({ id: action.id, open: gates[action.gate] }).toEqual({
          id: action.id,
          open: true,
        });
      }
    }
  });

  test("with no permission snapshot, or an empty one, none is offered", () => {
    for (const held of [null, HeldPermissionsUtil.fromPermissions([])]) {
      const gates: PaletteCreateActionGates = computeCreateActionGates({
        held: held,
        isMasterAdmin: false,
      });

      for (const action of PALETTE_LIST_CREATE_ACTIONS) {
        expect(gates[action.gate]).toBe(false);
      }
    }
  });

  test("a member who may only read sees none of them", () => {
    const gates: PaletteCreateActionGates = computeCreateActionGates({
      held: HeldPermissionsUtil.fromPermissions([
        Permission.Viewer,
        Permission.ReadProjectStatusPage,
        Permission.ReadDashboard,
        Permission.ReadWorkflow,
      ]),
      isMasterAdmin: false,
    });

    for (const action of PALETTE_LIST_CREATE_ACTIONS) {
      expect({ id: action.id, open: gates[action.gate] }).toEqual({
        id: action.id,
        open: false,
      });
    }
  });

  test.each([
    [Permission.CreateProjectStatusPage, "action-create-status-page"],
    [Permission.CreateProjectOnCallDutyPolicy, "action-create-on-call-policy"],
    [
      Permission.CreateProjectOnCallDutyPolicySchedule,
      "action-create-on-call-schedule",
    ],
    [Permission.CreateDashboard, "action-create-dashboard"],
    [Permission.CreateWorkflow, "action-create-workflow"],
    [Permission.InviteProjectTeamMembers, "action-invite-user"],
  ] as Array<[Permission, PaletteActionId]>)(
    "%p opens %p and no other of them",
    (permission: Permission, opened: PaletteActionId) => {
      const gates: PaletteCreateActionGates = computeCreateActionGates({
        held: HeldPermissionsUtil.fromPermissions([permission]),
        isMasterAdmin: false,
      });

      for (const action of PALETTE_LIST_CREATE_ACTIONS) {
        expect({ id: action.id, open: gates[action.gate] }).toEqual({
          id: action.id,
          open:
            action.id === opened ||
            MODEL_OF[action.id]!.getCreatePermissions().includes(permission),
        });
      }

      // The model's own create rule is what opens it.
      expect(MODEL_OF[opened]!.getCreatePermissions()).toContain(permission);
    },
  );

  test("a team's block on the permission takes the action away", () => {
    const gates: PaletteCreateActionGates = computeCreateActionGates({
      held: {
        ...HeldPermissionsUtil.fromPermissions([
          Permission.CreateProjectStatusPage,
        ]),
        blocked: [Permission.CreateProjectStatusPage],
      },
      isMasterAdmin: false,
    });

    expect(gates.canCreateStatusPage).toBe(false);
  });

  test("with a project and their gates open, every one is offered, after the five that have pages of their own", () => {
    const actionIds: Array<PaletteActionId> = getVisibleActionIds({
      ...noGates,
      canCreateAnnouncement: true,
      canCreateStatusPage: true,
      canCreateOnCallPolicy: true,
      canCreateOnCallSchedule: true,
      canCreateDashboard: true,
      canCreateWorkflow: true,
      canInviteUser: true,
      hasProjectSelected: true,
      isMasterAdmin: false,
    });

    expect(
      actionIds.filter((id: PaletteActionId): boolean => {
        return LIST_CREATE_IDS.includes(id);
      }),
    ).toEqual(LIST_CREATE_IDS);
    expect(actionIds.indexOf("action-create-status-page")).toBe(
      actionIds.indexOf("action-create-announcement") + 1,
    );
    expect(new Set(actionIds).size).toBe(actionIds.length);
  });

  test("a closed gate hides exactly its own action, and a gate left out is closed", () => {
    const actionIds: Array<PaletteActionId> = getVisibleActionIds({
      ...noGates,
      canCreateStatusPage: true,
      canCreateOnCallPolicy: false,
      canCreateDashboard: true,
      hasProjectSelected: true,
      isMasterAdmin: false,
    });

    expect(actionIds).toContain("action-create-status-page");
    expect(actionIds).toContain("action-create-dashboard");
    expect(actionIds).not.toContain("action-create-on-call-policy");
    // Left out: not offered.
    expect(actionIds).not.toContain("action-create-on-call-schedule");
    expect(actionIds).not.toContain("action-create-workflow");
    expect(actionIds).not.toContain("action-invite-user");
  });

  test("without a project none is offered: its list's address cannot be filled in", () => {
    const actionIds: Array<PaletteActionId> = getVisibleActionIds({
      ...noGates,
      ...computeCreateActionGates({ held: null, isMasterAdmin: true }),
      hasProjectSelected: false,
      isMasterAdmin: true,
    });

    for (const id of LIST_CREATE_IDS) {
      expect(actionIds).not.toContain(id);
    }
  });

  test("each belongs to its list's product: switched off on the server, it goes with it", () => {
    expect(
      LIST_CREATE_IDS.map((id: PaletteActionId) => {
        return [id, PALETTE_ACTION_PRODUCTS[id]];
      }),
    ).toEqual([
      ["action-create-status-page", ProductKey.StatusPages],
      ["action-create-on-call-policy", ProductKey.OnCall],
      ["action-create-on-call-schedule", ProductKey.OnCall],
      ["action-create-dashboard", ProductKey.Dashboards],
      ["action-create-workflow", ProductKey.Workflows],
      ["action-invite-user", ProductKey.Users],
    ]);

    const left: Array<PaletteActionId> = withoutActionsOfProductsOff(
      LIST_CREATE_IDS,
      [ProductKey.OnCall, ProductKey.Workflows],
    );

    expect(left).toEqual([
      "action-create-status-page",
      "action-create-dashboard",
      "action-invite-user",
    ]);
  });

  test("each is found by what people type to make one, in English", () => {
    for (const action of PALETTE_LIST_CREATE_ACTIONS) {
      expect(action.keywords).toEqual(expect.arrayContaining(["new", "add"]));
      expect(action.where.length).toBeGreaterThan(0);
      // Title Case, the verb first, as a button says it (Docs/ux/README.md#tone-capitals-and-buttons).
      expect(action.title).toMatch(/^(Create|Invite) [A-Z]/);
    }
  });
});

/*
 * The project's people in Search (#7036): only for someone who may see them
 * as the Users page lists them, by the rule the server holds the search to.
 */
describe("canSearchMembers", () => {
  test.each([
    [Permission.ProjectOwner],
    [Permission.ProjectAdmin],
    [Permission.ProjectMember],
    [Permission.Viewer],
    [Permission.ReadProjectTeam],
    // What every member of a project holds, whatever their role.
    [Permission.ProjectUser],
  ])("someone holding %p may", (permission: Permission) => {
    expect(
      canSearchMembers({
        held: HeldPermissionsUtil.fromPermissions([permission]),
        isMasterAdmin: false,
      }),
    ).toBe(true);
  });

  test.each([
    [[Permission.ReadService]],
    [[Permission.CreateProjectIncident, Permission.ReadService]],
    // Their own memberships only: never the project's people.
    [[Permission.CurrentUser]],
  ])("someone holding only %p may not", (permissions: Array<Permission>) => {
    expect(
      canSearchMembers({
        held: HeldPermissionsUtil.fromPermissions(permissions),
        isMasterAdmin: false,
      }),
    ).toBe(false);
  });

  test("a team's block on what would let them takes it away", () => {
    expect(
      canSearchMembers({
        held: {
          ...HeldPermissionsUtil.fromPermissions([Permission.ReadProjectTeam]),
          blocked: [Permission.ReadProjectTeam],
        },
        isMasterAdmin: false,
      }),
    ).toBe(false);
  });

  test("a master admin may; a snapshot not read yet leaves it to the server", () => {
    expect(
      canSearchMembers({
        held: HeldPermissionsUtil.fromPermissions([Permission.ReadService]),
        isMasterAdmin: true,
      }),
    ).toBe(true);
    expect(canSearchMembers({ held: null, isMasterAdmin: false })).toBe(true);
    expect(
      canSearchMembers({
        held: HeldPermissionsUtil.fromPermissions([]),
        isMasterAdmin: false,
      }),
    ).toBe(true);
  });

  test("the rule is the user column's own read, which leaves out the reader's own memberships", () => {
    const userColumnReaders: Array<Permission> =
      new TeamMember().getColumnAccessControlFor("user")?.read || [];

    expect(userColumnReaders).toContain(Permission.ReadProjectTeam);
    expect(userColumnReaders).not.toContain(Permission.CurrentUser);
    expect(new TeamMember().getReadPermissions()).toContain(
      Permission.CurrentUser,
    );
  });
});

describe("entity search specs and query construction", () => {
  // The model class each provider searches — same pairing the palette host wires up.
  const modelTypeBySpecId: Record<string, { new (): BaseModel }> = {
    monitors: Monitor,
    incidents: Incident,
    alerts: Alert,
    "status-pages": StatusPage,
    "on-call-policies": OnCallDutyPolicy,
    services: Service,
    hosts: Host,
    "on-call-schedules": OnCallDutyPolicySchedule,
    "scheduled-maintenance": ScheduledMaintenance,
    dashboards: Dashboard,
    workflows: Workflow,
    runbooks: Runbook,
    teams: Team,
    slos: ServiceLevelObjective,
    "security-cases": SecurityCase,
    "security-playbooks": SecurityPlaybook,
    "kubernetes-clusters": KubernetesCluster,
    "database-servers": DatabaseServer,
    "message-queues": MessageQueue,
    "cloud-accounts": CloudAccount,
    "cloud-resources": CloudResource,
    "app-platform-environments": CloudResource,
    "rum-applications": RumApplication,
    "code-repositories": CodeRepository,
    "data-security-stores": DataStore,
    "data-security-issues": DataSecurityIssue,
    "data-products": DataProduct,
    "ai-insights": AIInsight,
    "network-devices": NetworkDevice,
    "network-sites": NetworkSite,
    "inventory-items": InventoryItem,
    forms: Form,
    "monitor-groups": MonitorGroup,
    "incident-episodes": IncidentEpisode,
    "alert-episodes": AlertEpisode,
    announcements: StatusPageAnnouncement,
    "incoming-call-policies": IncomingCallPolicy,
    "custom-roles": CustomRole,
    "docker-hosts": DockerHost,
    "docker-swarm-clusters": DockerSwarmCluster,
    "podman-hosts": PodmanHost,
    "serverless-functions": ServerlessFunction,
    "proxmox-clusters": ProxmoxCluster,
    "openstack-clouds": OpenStackCloud,
    "vmware-vcenters": VMwareVCenter,
    "xcp-ng-pools": XcpNgPool,
    "ceph-clusters": CephCluster,
    "storage-arrays": StorageArray,
    "iot-fleets": IoTFleet,
  };

  test("every spec searches real text columns of its model", () => {
    /*
     * A wrong field name reaches TypeORM as raw SQL and errors server-side.
     * Rather than comparing the spec to a copy of itself, each spec's fields
     * are checked against the MODEL's own column metadata, so a model-side
     * rename (or a repoint at a non-text column no ILIKE can search) turns
     * this suite red.
     */
    const specs: Array<PaletteEntitySearchSpec> = getEntitySearchSpecs();

    expect(
      specs
        .map((spec: PaletteEntitySearchSpec) => {
          return spec.id;
        })
        .sort(),
    ).toEqual(Object.keys(modelTypeBySpecId).sort());

    // The one-OR-joined-ILIKE the server builds only makes sense over text.
    const searchableColumnTypes: Array<TableColumnType> = [
      TableColumnType.ShortText,
      TableColumnType.LongText,
      TableColumnType.VeryLongText,
      TableColumnType.Markdown,
    ];

    for (const spec of specs) {
      const model: BaseModel = new modelTypeBySpecId[spec.id]!();

      // The displayed column must itself be searched, or results look random.
      expect(spec.searchFields).toContain(spec.titleField);

      for (const field of new Set<string>([
        ...spec.searchFields,
        spec.titleField,
      ])) {
        // The column exists on the model...
        expect(model.hasColumn(field)).toBe(true);

        /*
         * ...and is a free-text one, or the list of plain texts a result
         * says it was found by.
         */
        const metadata: TableColumnMetadata =
          model.getTableColumnMetadata(field);
        expect(
          field === spec.foundBy?.field
            ? [TableColumnType.JSON]
            : searchableColumnTypes,
        ).toContain(metadata.type);
      }
    }
  });

  test("each spec's view route is its entity's view page", () => {
    // Routing is a UI decision the models cannot verify — pin it directly.
    const byId: Map<string, PaletteEntitySearchSpec> = new Map(
      getEntitySearchSpecs().map((spec: PaletteEntitySearchSpec) => {
        return [spec.id, spec];
      }),
    );

    expect(byId.get("monitors")!.viewPageMap).toBe(PageMap.MONITOR_VIEW);
    expect(byId.get("incidents")!.viewPageMap).toBe(PageMap.INCIDENT_VIEW);
    expect(byId.get("alerts")!.viewPageMap).toBe(PageMap.ALERT_VIEW);
    expect(byId.get("status-pages")!.viewPageMap).toBe(
      PageMap.STATUS_PAGE_VIEW,
    );
    expect(byId.get("on-call-policies")!.viewPageMap).toBe(
      PageMap.ON_CALL_DUTY_POLICY_VIEW,
    );
    // The next most opened kinds (#6816).
    expect(byId.get("services")!.viewPageMap).toBe(PageMap.SERVICE_VIEW);
    expect(byId.get("hosts")!.viewPageMap).toBe(PageMap.HOST_VIEW);
    expect(byId.get("on-call-schedules")!.viewPageMap).toBe(
      PageMap.ON_CALL_DUTY_SCHEDULE_VIEW,
    );
    expect(byId.get("scheduled-maintenance")!.viewPageMap).toBe(
      PageMap.SCHEDULED_MAINTENANCE_VIEW,
    );
    expect(byId.get("dashboards")!.viewPageMap).toBe(PageMap.DASHBOARD_VIEW);
    expect(byId.get("workflows")!.viewPageMap).toBe(PageMap.WORKFLOW_VIEW);
    expect(byId.get("runbooks")!.viewPageMap).toBe(PageMap.RUNBOOK_VIEW);
    expect(byId.get("teams")!.viewPageMap).toBe(PageMap.TEAM_VIEW);
  });

  test("the kinds Search always found come first, in their old order", () => {
    expect(
      getEntitySearchSpecs()
        .slice(0, 5)
        .map((spec: PaletteEntitySearchSpec): string => {
          return spec.id;
        }),
    ).toEqual([
      "monitors",
      "incidents",
      "alerts",
      "status-pages",
      "on-call-policies",
    ]);
  });

  test("scheduled maintenance is numbered, so its result leads with its number and the number finds it", () => {
    const spec: PaletteEntitySearchSpec = getEntitySearchSpecs().find(
      (candidate: PaletteEntitySearchSpec): boolean => {
        return candidate.id === "scheduled-maintenance";
      },
    )!;

    expect(spec.numberFields).toBeDefined();
    expect(spec.searchFields).toContain(
      spec.numberFields!.numberWithPrefixColumn,
    );
    expect(buildEntitySearchSelect(spec)).toEqual({
      _id: true,
      title: true,
      [spec.numberFields!.numberColumn]: true,
      [spec.numberFields!.numberWithPrefixColumn]: true,
    });
  });

  test("the query carries a MultiSearch under _multiFieldSearch, exactly like the table search box", () => {
    const spec: PaletteEntitySearchSpec = getEntitySearchSpecs()[0]!;
    const query: JSONObject = buildEntitySearchQuery(spec, "  api server  ");

    const operator: MultiSearch = query[
      "_multiFieldSearch"
    ] as unknown as MultiSearch;

    expect(operator).toBeInstanceOf(MultiSearch);
    expect(operator.fields).toEqual(spec.searchFields);
    // BaseModelTable searches the trimmed text; the palette must match.
    expect(operator.value).toBe("api server");

    // And it serializes to the wire shape the server's QueryUtil expects.
    expect(operator.toJSON()).toEqual({
      _type: ObjectType.MultiSearch,
      value: "api server",
      fields: spec.searchFields,
    });
  });

  test("select fetches only the id and the display column, and a numbered entity's number", () => {
    const monitorsSpec: PaletteEntitySearchSpec = getEntitySearchSpecs()[0]!;
    expect(buildEntitySearchSelect(monitorsSpec)).toEqual({
      _id: true,
      name: true,
    });

    const incidentsSpec: PaletteEntitySearchSpec = getEntitySearchSpecs()[1]!;
    expect(buildEntitySearchSelect(incidentsSpec)).toEqual({
      _id: true,
      title: true,
      incidentNumber: true,
      incidentNumberWithPrefix: true,
    });

    const alertsSpec: PaletteEntitySearchSpec = getEntitySearchSpecs()[2]!;
    expect(buildEntitySearchSelect(alertsSpec)).toEqual({
      _id: true,
      title: true,
      alertNumber: true,
      alertNumberWithPrefix: true,
    });
  });

  test("sort is ascending on the display column", () => {
    const monitorsSpec: PaletteEntitySearchSpec = getEntitySearchSpecs()[0]!;
    expect(buildEntitySearchSort(monitorsSpec)).toEqual({
      name: SortOrder.Ascending,
    });
  });

  test("all 49 entity search specs are unique, with five rows per kind and 13 core fallbacks (#11668)", () => {
    expect(getEntitySearchSpecs()).toHaveLength(49);
    expect(CORE_ENTITY_SEARCH_KIND_IDS).toHaveLength(13);
    expect(PALETTE_ENTITY_SEARCH_LIMIT).toBe(5);
    expect(
      new Set(
        getEntitySearchSpecs().map((spec: PaletteEntitySearchSpec): string => {
          return spec.id;
        }),
      ).size,
    ).toBe(49);
  });

  test("live search fan-out scopes to in-use visible products once usage is loaded (#11668)", () => {
    const usage: Partial<Record<ProductKey, ProductUsage>> = {
      [ProductKey.Monitors]: ProductUsage.InUse,
      [ProductKey.Kubernetes]: ProductUsage.InUse,
      [ProductKey.SecurityEvents]: ProductUsage.InUse,
      [ProductKey.Databases]: ProductUsage.NotSetUp,
      [ProductKey.Incidents]: ProductUsage.NothingYet,
    };

    // In-use visible product is searched.
    expect(
      isEntitySearchKindScopedIn({
        specId: "kubernetes-clusters",
        product: ProductKey.Kubernetes,
        usage,
        hiddenProducts: [],
        offProducts: [],
      }),
    ).toBe(true);

    // Unused product is skipped once usage is populated.
    expect(
      isEntitySearchKindScopedIn({
        specId: "database-servers",
        product: ProductKey.Databases,
        usage,
        hiddenProducts: [],
        offProducts: [],
      }),
    ).toBe(false);

    // Hidden product is skipped even if previously in use.
    expect(
      isEntitySearchKindScopedIn({
        specId: "security-cases",
        product: ProductKey.SecurityEvents,
        usage,
        hiddenProducts: [ProductKey.SecurityEvents],
        offProducts: [],
      }),
    ).toBe(false);

    // Server-off product is never searched.
    expect(
      isEntitySearchKindScopedIn({
        specId: "monitors",
        product: ProductKey.Monitors,
        usage,
        hiddenProducts: [],
        offProducts: [ProductKey.Monitors],
      }),
    ).toBe(false);

    // Always-shown settings models (Teams, Custom Roles) stay searchable.
    expect(
      isEntitySearchKindScopedIn({
        specId: "teams",
        product: ProductKey.Teams,
        usage,
        hiddenProducts: [],
        offProducts: [],
      }),
    ).toBe(true);

    // Before usage arrives (empty usage), fall back to the 13 core kinds only.
    expect(
      isEntitySearchKindScopedIn({
        specId: "monitors",
        product: ProductKey.Monitors,
        usage: {},
        hiddenProducts: [],
        offProducts: [],
      }),
    ).toBe(true);
    expect(
      isEntitySearchKindScopedIn({
        specId: "kubernetes-clusters",
        product: ProductKey.Kubernetes,
        usage: {},
        hiddenProducts: [],
        offProducts: [],
      }),
    ).toBe(false);
  });

  test("empty-query browse mode keeps only Essentials and pinned products (#11668)", () => {
    expect(
      isProductShownInPaletteBrowse({
        product: ProductKey.Monitors,
        placement: ProductPlacement.Listed,
        pinned: [],
      }),
    ).toBe(true);

    expect(
      isProductShownInPaletteBrowse({
        product: ProductKey.Kubernetes,
        placement: ProductPlacement.Listed,
        pinned: [],
      }),
    ).toBe(false);

    expect(
      isProductShownInPaletteBrowse({
        product: ProductKey.Kubernetes,
        placement: ProductPlacement.Listed,
        pinned: [ProductKey.Kubernetes],
      }),
    ).toBe(true);

    expect(
      isProductShownInPaletteBrowse({
        product: ProductKey.Monitors,
        placement: ProductPlacement.Hidden,
        pinned: [ProductKey.Monitors],
      }),
    ).toBe(false);
  });

  test("the recents storage key is the agreed dashboard-wide constant", () => {
    expect(PALETTE_RECENTS_STORAGE_KEY).toBe(
      "oneuptime-command-palette-recents",
    );
  });
});

/*
 * Two incidents can share a title - "Manually declared", or a monitor's
 * "Checkout API p95 latency above 2s" each time it fails - and the palette
 * listed them as two identical rows. A numbered entity's result leads with
 * its number, as its page is headed ("INC-18 Manually declared"), and the
 * number is searched: "INC-18" finds it.
 */
describe("a numbered entity's results lead with its number", () => {
  const specById: (id: string) => PaletteEntitySearchSpec = (
    id: string,
  ): PaletteEntitySearchSpec => {
    return getEntitySearchSpecs().find((spec: PaletteEntitySearchSpec) => {
      return spec.id === id;
    })!;
  };

  const incidentNumbered: (number: number) => Incident = (
    number: number,
  ): Incident => {
    const incident: Incident = new Incident();
    incident.title = "Manually declared";
    incident.incidentNumber = number;
    incident.incidentNumberWithPrefix = "INC-" + String(number);
    return incident;
  };

  test("incidents and alerts are numbered by their models' own columns", () => {
    expect(specById("incidents").numberFields).toEqual({
      numberColumn: "incidentNumber",
      numberWithPrefixColumn: "incidentNumberWithPrefix",
    });
    expect(specById("alerts").numberFields).toEqual({
      numberColumn: "alertNumber",
      numberWithPrefixColumn: "alertNumberWithPrefix",
    });
  });

  test("the rest are not numbered", () => {
    for (const id of ["monitors", "status-pages", "on-call-policies"]) {
      expect({ id, numberFields: specById(id).numberFields }).toEqual({
        id,
        numberFields: undefined,
      });
    }
  });

  test("the number with its prefix is searched, so INC-18 finds it", () => {
    expect(specById("incidents").searchFields).toEqual([
      "title",
      "description",
      "incidentNumberWithPrefix",
    ]);
    expect(specById("alerts").searchFields).toEqual([
      "title",
      "description",
      "alertNumberWithPrefix",
    ]);

    const query: JSONObject = buildEntitySearchQuery(
      specById("incidents"),
      " INC-18 ",
    );
    const operator: MultiSearch = query[
      "_multiFieldSearch"
    ] as unknown as MultiSearch;
    expect(operator.fields).toContain("incidentNumberWithPrefix");
    expect(operator.value).toBe("INC-18");
  });

  test("an incident's result is its number, then its title", () => {
    expect(
      getEntitySearchResultTitle(specById("incidents"), incidentNumbered(18)),
    ).toBe("INC-18 Manually declared");
  });

  test("two incidents of one title are two results that read differently", () => {
    expect(
      [17, 18].map((number: number): string => {
        return getEntitySearchResultTitle(
          specById("incidents"),
          incidentNumbered(number),
        );
      }),
    ).toEqual(["INC-17 Manually declared", "INC-18 Manually declared"]);
  });

  test("a record keeps the prefix it was numbered with; one numbered before prefixes reads #7", () => {
    const renamed: Alert = new Alert();
    renamed.title = "CPU high on web-1";
    renamed.alertNumber = 7;
    renamed.alertNumberWithPrefix = "OPS/7";
    expect(getEntitySearchResultTitle(specById("alerts"), renamed)).toBe(
      "OPS/7 CPU high on web-1",
    );

    const old: Alert = new Alert();
    old.title = "CPU high on web-1";
    old.alertNumber = 7;
    expect(getEntitySearchResultTitle(specById("alerts"), old)).toBe(
      "#7 CPU high on web-1",
    );
  });

  test("a record without a number is its title alone, as before", () => {
    const incident: Incident = new Incident();
    incident.title = "Manually declared";

    expect(getEntitySearchResultTitle(specById("incidents"), incident)).toBe(
      "Manually declared",
    );
  });

  test("a row with no title is left out, whatever its number", () => {
    const incident: Incident = incidentNumbered(18);
    incident.title = "  ";

    expect(getEntitySearchResultTitle(specById("incidents"), incident)).toBe(
      "",
    );
    expect(getEntitySearchResultTitle(specById("incidents"), null)).toBe("");
  });

  test("a monitor's result is its name, with nothing before it", () => {
    const monitor: Monitor = new Monitor();
    monitor.name = "Website: acme.com";

    expect(getEntitySearchResultTitle(specById("monitors"), monitor)).toBe(
      "Website: acme.com",
    );
  });

  test("a row read as JSON is named the same way", () => {
    expect(
      getEntitySearchResultTitle(specById("incidents"), {
        _id: "5f8b9c1a-0000-4000-8000-000000000018",
        title: "Manually declared",
        incidentNumber: 18,
        incidentNumberWithPrefix: "INC-18",
      }),
    ).toBe("INC-18 Manually declared");
  });
});

/*
 * Search looks only for the kinds of record the person may read (#6816):
 * a kind they may not would send a request the server refuses, every
 * keystroke.
 */
describe("canSearchRecordsOf", () => {
  test("a master admin searches every kind", () => {
    expect(
      canSearchRecordsOf({
        model: new Service(),
        held: HeldPermissionsUtil.fromPermissions([]),
        isMasterAdmin: true,
      }),
    ).toBe(true);
  });

  test("with no snapshot yet, or one holding nothing, the server decides, as Search always let it", () => {
    expect(
      canSearchRecordsOf({
        model: new Team(),
        held: null,
        isMasterAdmin: false,
      }),
    ).toBe(true);
    expect(
      canSearchRecordsOf({
        model: new Team(),
        held: HeldPermissionsUtil.fromPermissions([]),
        isMasterAdmin: false,
      }),
    ).toBe(true);
  });

  test("someone holding a kind's read permission searches it", () => {
    const model: Service = new Service();

    expect(
      canSearchRecordsOf({
        model: model,
        held: HeldPermissionsUtil.fromPermissions([
          model.getReadPermissions()[0]!,
        ]),
        isMasterAdmin: false,
      }),
    ).toBe(true);
  });

  test("someone holding none of a kind's read permissions does not", () => {
    expect(
      canSearchRecordsOf({
        model: new Workflow(),
        held: HeldPermissionsUtil.fromPermissions([Permission.CurrentUser]),
        isMasterAdmin: false,
      }),
    ).toBe(false);
  });

  test("a team's block on the permission takes the kind away", () => {
    const model: Runbook = new Runbook();
    const permission: Permission = model.getReadPermissions()[0]!;

    expect(
      canSearchRecordsOf({
        model: model,
        held: {
          allowed: [permission],
          allowedProjectWide: [permission],
          blocked: [permission],
          blockedForSomeLabels: [],
        },
        isMasterAdmin: false,
      }),
    ).toBe(false);
  });
});

describe("switching project (#6816)", () => {
  test("each other project is a result, in the picker's order, never the one the person is in", () => {
    expect(
      buildProjectSwitchDescriptors({
        projects: [
          { id: "a", name: "Acme Production" },
          { id: "b", name: "Acme Staging" },
          { id: "c", name: "Side project" },
        ],
        currentProjectId: "a",
      }),
    ).toEqual([
      { id: "project-switch-b", projectId: "b", name: "Acme Staging" },
      { id: "project-switch-c", projectId: "c", name: "Side project" },
    ]);
  });

  test("a project with no id or no name to show is left out, and each project is listed once", () => {
    expect(
      buildProjectSwitchDescriptors({
        projects: [
          { id: "", name: "No id" },
          { id: "b", name: "   " },
          { id: "c", name: " Spaced " },
          { id: "c", name: "Spaced again" },
        ],
        currentProjectId: "",
      }),
    ).toEqual([{ id: "project-switch-c", projectId: "c", name: "Spaced" }]);
  });

  test("with one project there is nothing to switch to", () => {
    expect(
      buildProjectSwitchDescriptors({
        projects: [{ id: "a", name: "Only" }],
        currentProjectId: "a",
      }),
    ).toEqual([]);
  });

  test("the result's id names the project, not its name, so a renamed project is still the recent one", () => {
    const [first] = buildProjectSwitchDescriptors({
      projects: [{ id: "65f0", name: "Renamed" }],
      currentProjectId: "x",
    });

    expect(first!.id).toBe("project-switch-65f0");
  });
});

describe("the Glossary's terms (#6936)", () => {
  test("each term is a result found by its name and its other names", () => {
    expect(
      buildGlossaryTermDescriptors([
        { id: "probe", term: "Probe", alsoCalled: ["Monitoring location"] },
        {
          id: "escalation-rule",
          term: "Escalation Rule",
          alsoCalled: [],
        },
      ]),
    ).toEqual([
      {
        id: "glossary-term-probe",
        termId: "probe",
        title: "Probe",
        keywords: ["Monitoring location"],
      },
      {
        id: "glossary-term-escalation-rule",
        termId: "escalation-rule",
        title: "Escalation Rule",
        keywords: [],
      },
    ]);
  });

  test("a term with no id or no words is left out", () => {
    expect(
      buildGlossaryTermDescriptors([
        { id: "", term: "Nothing", alsoCalled: [] },
        { id: "blank", term: "  ", alsoCalled: [] },
      ]),
    ).toEqual([]);
  });

  test("a translated term keeps its English anchor, so it opens at the same place", () => {
    const [sonde] = buildGlossaryTermDescriptors([
      { id: "probe", term: "Sonde", alsoCalled: [] },
    ]);

    expect(sonde!.title).toBe("Sonde");
    expect(sonde!.termId).toBe("probe");
    expect(sonde!.id).toBe("glossary-term-probe");
  });
});

/*
 * A question typed into Search went nowhere (#6816): when nothing matches,
 * Search offers to ask it. What reads as one?
 */
describe("isQuestion", () => {
  test.each([
    "how do I add a phone number",
    "How do I add a phone number",
    "what is an escalation rule",
    "why was I not paged",
    "where are my API keys",
    "can I page by SMS",
    "does a status page need a domain",
    "is my monitor down",
    "monitor down?",
    "  who is on call?  ",
    "warum wurde ich nicht benachrichtigt?",
    "چرا پیامک نیامد؟",
    "为什么没有通知我？",
  ])("%p is a question", (text: string) => {
    expect(isQuestion(text)).toBe(true);
  });

  test.each([
    "",
    "   ",
    "?",
    " ? ",
    "how",
    "how to",
    "status pages",
    "api keys",
    "INC-18",
    "showcase add phone",
    "whatever works best",
    "dashboard?x",
  ])("%p is not", (text: string) => {
    expect(isQuestion(text)).toBe(false);
  });
});

/*
 * A cloud resource is found by the host names and IP addresses it answers
 * on, and its result says which: its name seldom holds one (#16313).
 */
describe("a cloud resource found by its address", () => {
  const spec: PaletteEntitySearchSpec = getEntitySearchSpecs().find(
    (candidate: PaletteEntitySearchSpec): boolean => {
      return candidate.id === "cloud-resources";
    },
  )!;
  const resource: CloudResource = new CloudResource();
  resource.name = "web-ip";
  resource.cloudEndpoints = ["203.0.113.10", "web.westeurope.example.com"];

  test("its addresses are searched, and read with the result", () => {
    expect(spec.searchFields).toContain("cloudEndpoints");
    expect(buildEntitySearchSelect(spec)).toEqual({
      _id: true,
      name: true,
      cloudEndpoints: true,
    });
  });

  test.each([
    ["the whole address", "203.0.113.10", "203.0.113.10"],
    ["a part of it, with a space after it", "0.113. ", "203.0.113.10"],
    ["a host name in capitals", "WestEurope", "web.westeurope.example.com"],
    ["words its name holds", "WEB", undefined],
    ["words found in its description", "storefront", undefined],
  ])("%s", (_case: string, text: string, said: string | undefined) => {
    expect(getEntitySearchResultDescription(spec, resource, text)).toBe(said);
  });

  test("a kind that names no such column says nothing", () => {
    expect(
      getEntitySearchResultDescription(
        getEntitySearchSpecs()[0]!,
        { name: "Checkout", cloudEndpoints: ["203.0.113.10"] },
        "203.0.113.10",
      ),
    ).toBeUndefined();
  });
});
