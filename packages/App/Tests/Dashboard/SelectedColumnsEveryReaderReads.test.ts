import {
  SIGNED_IN_PERMISSIONS,
  SelectedColumnFinding,
  SelectedColumnsScan,
  getFindingKey,
  getReaderHeldPermissions,
  getRefusedReaders,
  getTableReaders,
  scanSelectedColumns,
} from "./SelectedColumnsScan";
import { SelectedColumnSite } from "./RelationSelectScan";
import CloudBudget from "Common/Models/DatabaseModels/CloudBudget";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Project from "Common/Models/DatabaseModels/Project";
import Service from "Common/Models/DatabaseModels/Service";
import VideoCallConnection from "Common/Models/DatabaseModels/VideoCallConnection";
import ColumnRefusalMessage from "Common/Server/Types/Database/Permissions/ColumnRefusalMessage";
import UserPermissionUtil from "Common/Server/Utils/UserPermission/UserPermission";
import { ColumnAccessControl } from "Common/Types/BaseDatabase/AccessControl";
import Dictionary from "Common/Types/Dictionary";
import HeldPermissionsUtil, {
  HeldPermissions,
} from "Common/Types/HeldPermissions";
import ObjectID from "Common/Types/ObjectID";
import Permission, {
  PermissionHelper,
  UserPermission,
  UserTenantAccessPermission,
} from "Common/Types/Permission";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";

/*
 * A SELECT NAMES ONLY THE COLUMNS EVERY READER OF ITS TABLE READS (#11561).
 *
 * The server refuses a whole read that selects one column its reader may
 * not read (SelectPermission), so a select that names a column narrower
 * than its table fails for every reader the column leaves out - their page
 * blank, or an error. #11561's was the services a telemetry page names,
 * read with each one's archive switch whoever read them; Cloud > Budgets >
 * a budget read the budget's alerts' state, which nobody but a master
 * admin might read then, and was an error for every reader of the budget
 * (every reader of a budget reads it since #11628).
 *
 * SelectedColumnsScan weighs each column a `select` names beside its
 * `modelType`, across the Dashboard and the shared UI, as the server
 * weighs it, for each reader the table lets in. A column some of them may
 * not read is asked for only when PermissionGate.canReadColumn says the
 * reader may (ArchiveSwitchSelect, MonitorSecretKeySelect), decided as the
 * read goes out - which the scan does not see, and should not.
 *
 * No read is known to be refused (#11615). The guard came with a list of
 * 36 it found on main, which could only shrink. 34 were the project's
 * settings, weighed for its billing roles and Security Admin without what
 * the server gives every member of a project - Project User and the rows
 * every project's set starts with, which those settings' lists name
 * (getReaderHeldPermissions) - so the server answers them all
 * (READS_11615_FOUND_REFUSED below; on the real server:
 * Common/Tests/Server/API/SelectedColumnsEveryReaderReadsPostgres). The
 * other two were a video call connection's account and configuration,
 * read by members who may read only its name: they are asked for only of
 * who may read them now (VideoCallConnectionReads). So the list is gone,
 * and every finding fails the guard.
 */

/*
 * The 34 reads of the project's settings the guard found refused when it
 * came (#11615), weighed for the billing roles and Security Admin without
 * what every member holds. Every one is still made as it was, and none is
 * refused to anyone: each column's list names Project User.
 */
const READS_11615_FOUND_REFUSED: Array<string> = [
  "App/FeatureSet/Dashboard/src/Components/AISettings/useProjectAiReadiness.ts Project.enableAi",
  "App/FeatureSet/Dashboard/src/Components/AutoRemediation/useTwoApprovalsRule.ts Project.requireTwoApprovalsForRiskierFixes",
  "App/FeatureSet/Dashboard/src/Components/DashboardRecording/DashboardRecording.tsx Project.disableDashboardRecording",
  "App/FeatureSet/Dashboard/src/Components/GuidedSetup/WebsiteDown/WebsiteDownApi.ts Project.doNotAddGlobalProbesByDefaultOnNewMonitors",
  "App/FeatureSet/Dashboard/src/Components/Incident/useDeclareIncidentDefaults.ts Project.notifyStatusPageSubscribersOfNewIncidentsByDefault",
  "App/FeatureSet/Dashboard/src/Components/Incident/useDeclareIncidentDefaults.ts Project.startIncidentsDeclaredByHandAcknowledged",
  "App/FeatureSet/Dashboard/src/Components/IncomingRequestSecret/UseIncomingRequestSecretStatus.ts Project.requireIncomingRequestSecret",
  "App/FeatureSet/Dashboard/src/Components/NotificationRule/PagingLadder/DefaultPagingLadderCard.tsx Project.defaultPagingLadder",
  "App/FeatureSet/Dashboard/src/Components/NotificationRule/PagingLadder/PagingLadderApi.ts Project.defaultPagingLadder",
  "App/FeatureSet/Dashboard/src/Components/NotificationRule/PagingLadder/PagingLadderApi.ts Project.requirePhoneMethodForOnCall",
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/Readiness/ApplyDefaultLadder.tsx Project.defaultPagingLadder",
  "App/FeatureSet/Dashboard/src/Components/Project/RequireSsoForLoginLeftover.tsx Project.manageSignInWithSso",
  "App/FeatureSet/Dashboard/src/Components/Project/RequireSsoForLoginLeftover.tsx Project.requireSsoForLogin",
  "App/FeatureSet/Dashboard/src/Components/Runner/RunnerChoices.ts Project.useGlobalRunners",
  "App/FeatureSet/Dashboard/src/Components/SecurityEvents/EntityRisk/useEntityRiskSettings.ts Project.enableSecurityRiskCases",
  "App/FeatureSet/Dashboard/src/Components/SecurityEvents/EntityRisk/useEntityRiskSettings.ts Project.securityRiskCaseThreshold",
  "App/FeatureSet/Dashboard/src/Components/SecurityEvents/TrustedProxies/SecurityAccessLogsCard.tsx Project.securityAccessLogFormat",
  "App/FeatureSet/Dashboard/src/Components/SecurityEvents/TrustedProxies/SecurityTrustedAutomaticallyCard.tsx Project.securityTrustPrivateAddresses",
  "App/FeatureSet/Dashboard/src/Components/Topology/NetworkTopologyDefaultLayout.ts Project.defaultNetworkTopologyLayout",
  "App/FeatureSet/Dashboard/src/Components/UserSettings/SetupChecklist/useSetupChecklist.ts Project.disableOnCallNotificationFallback",
  "App/FeatureSet/Dashboard/src/Pages/Global/ActiveAlertEpisodes.tsx Project.name",
  "App/FeatureSet/Dashboard/src/Pages/Global/ActiveAlerts.tsx Project.name",
  "App/FeatureSet/Dashboard/src/Pages/Global/ActiveIncidentEpisodes.tsx Project.name",
  "App/FeatureSet/Dashboard/src/Pages/Global/ActiveIncidents.tsx Project.name",
  "App/FeatureSet/Dashboard/src/Pages/Global/MyOnCallPolicies.tsx Project.name",
  "App/FeatureSet/Dashboard/src/Pages/Monitor/Create.tsx Project.doNotAddGlobalProbesByDefaultOnNewMonitors",
  "App/FeatureSet/Dashboard/src/Pages/Settings/Billing.tsx Project.billingMarketplace",
  "App/FeatureSet/Dashboard/src/Pages/Settings/Billing.tsx Project.paymentProviderPlanId",
  "App/FeatureSet/Dashboard/src/Pages/Settings/Billing.tsx Project.paymentProviderSubscriptionSeats",
  "App/FeatureSet/Dashboard/src/Pages/Settings/Billing.tsx Project.trialEndsAt",
  "App/FeatureSet/Dashboard/src/Pages/Settings/Invoices.tsx Project.paymentProviderMeteredSubscriptionStatus",
  "App/FeatureSet/Dashboard/src/Pages/Settings/Invoices.tsx Project.paymentProviderSubscriptionStatus",
  "App/FeatureSet/Dashboard/src/Pages/Users/View/OnCall/Context.tsx Project.disableOnCallNotificationFallback",
  "Common/UI/Components/ModelTable/ProjectDefaultColumns.ts Project.defaultTableColumns",
];

// The readers #11615 named: the project's billing roles and Security Admin.
const ROLES_11615_NAMED: Array<Permission> = [
  Permission.BillingAdmin,
  Permission.BillingMember,
  Permission.BillingViewer,
  Permission.SecurityAdmin,
];

describe("every column a select names is one every reader of its table reads", () => {
  let result: SelectedColumnsScan;

  beforeAll(async () => {
    result = await scanSelectedColumns();
  }, 600000);

  const sitesWhere: (
    matches: (site: SelectedColumnSite) => boolean,
  ) => Array<SelectedColumnSite> = (
    matches: (site: SelectedColumnSite) => boolean,
  ): Array<SelectedColumnSite> => {
    return result.sites.filter(matches);
  };

  test("no select names a column some readers of its table may not read", () => {
    expect(
      result.findings.map((finding: SelectedColumnFinding): string => {
        return finding.message;
      }),
    ).toEqual([]);
  });

  test("a video call connection is read by name of every reader, and how it is set up only of who may read it (#11615)", () => {
    const reads: Array<SelectedColumnSite> = sitesWhere(
      (site: SelectedColumnSite): boolean => {
        return (
          site.modelName === "VideoCallConnection" &&
          site.file.endsWith("Components/VideoCall/VideoCallConnectionReads.ts")
        );
      },
    );

    expect(
      reads.map((site: SelectedColumnSite): string => {
        return site.column;
      }),
    ).toEqual(expect.arrayContaining(["name", "provider"]));
    expect(
      reads.filter((site: SelectedColumnSite): boolean => {
        return ["config", "connectedAccount"].includes(site.column);
      }),
    ).toEqual([]);

    // The two pages read through it, and name no connection column of their own.
    for (const page of [
      "Components/VideoCall/VideoCallConnectNotice.tsx",
      "Components/Workspace/WorkspaceNotificationRulesTable.tsx",
    ]) {
      expect(
        sitesWhere((site: SelectedColumnSite): boolean => {
          return (
            site.modelName === "VideoCallConnection" && site.file.endsWith(page)
          );
        }),
      ).toEqual([]);
    }
  });

  test("the 34 reads of the project's settings #11615 found refused are each still made as they were, and refused to nobody", () => {
    const readKeys: Set<string> = new Set(
      result.sites.map((site: SelectedColumnSite): string => {
        return getFindingKey(site);
      }),
    );
    const findingKeys: Set<string> = new Set(
      result.findings.map((finding: SelectedColumnFinding): string => {
        return finding.key;
      }),
    );

    // Still read where #11615 found them: the guard weighs them, and passes them.
    expect(
      READS_11615_FOUND_REFUSED.filter((key: string): boolean => {
        return !readKeys.has(key);
      }),
    ).toEqual([]);
    expect(
      READS_11615_FOUND_REFUSED.filter((key: string): boolean => {
        return findingKeys.has(key);
      }),
    ).toEqual([]);
    expect(new Set(READS_11615_FOUND_REFUSED).size).toBe(34);

    for (const key of READS_11615_FOUND_REFUSED) {
      const column: string = key.split(" Project.")[1]!;

      expect({
        column,
        refused: getRefusedReaders(new Project(), column),
      }).toEqual({
        column,
        refused: [],
      });
    }
  });

  test("the scan found selects to weigh: thousands of columns, as the Dashboard reads them", () => {
    /*
     * Guards the tests above against passing because the parse found
     * nothing: 5,990 columns named beside their model when the guard came,
     * 5,177 of them weighed (the rest the server never checks, or of a
     * model it could not load).
     */
    expect(result.sites.length).toBeGreaterThan(4000);
    expect(result.checkedCount).toBeGreaterThan(4000);
  });

  test("a budget's page is weighed: what it reads of every reader, the alerts' state among it (#11628)", () => {
    const budgetPage: Array<SelectedColumnSite> = sitesWhere(
      (site: SelectedColumnSite): boolean => {
        return (
          site.file.endsWith("Pages/Cloud/Budget.tsx") &&
          site.modelName === "CloudBudget"
        );
      },
    );

    expect(
      budgetPage.map((site: SelectedColumnSite): string => {
        return site.column;
      }),
    ).toEqual(
      expect.arrayContaining([
        "name",
        "alertThresholds",
        "spentThisPeriod",
        "alertState",
      ]),
    );
    expect(getRefusedReaders(new CloudBudget(), "alertState")).toEqual([]);
  });

  test("a constant spread in is weighed where it is read, and what a function adds for each reader is not: the monitor overview", () => {
    const overview: Array<SelectedColumnSite> = sitesWhere(
      (site: SelectedColumnSite): boolean => {
        return (
          site.modelName === "Monitor" &&
          site.file.endsWith("Overview/useMonitorOverviewData.ts")
        );
      },
    );

    expect(
      overview.some((site: SelectedColumnSite): boolean => {
        return (
          site.column === "monitorType" &&
          site.writtenAt.includes("MonitorOverviewSelect.ts")
        );
      }),
    ).toBe(true);
    // getReadableMonitorSecretKeySelect(): asked for only of who may read it.
    expect(
      overview.some((site: SelectedColumnSite): boolean => {
        return site.column === "serverMonitorSecretKey";
      }),
    ).toBe(false);
  });
});

describe("the readers a table lets in, as the server weighs them", () => {
  test("each of a table's read permissions, and an operational resource's wildcard", () => {
    const readers: Array<Permission> = getTableReaders(new Monitor());

    expect(readers).toEqual(
      expect.arrayContaining([
        Permission.ProjectOwner,
        Permission.Viewer,
        Permission.ReadProjectMonitor,
        Permission.ReadAllOperationalResources,
      ]),
    );
    expect(getTableReaders(new CloudBudget())).not.toContain(
      Permission.ReadAllOperationalResources,
    );
  });

  test("a secret only editors read is refused the table's read-only roles", () => {
    expect(getRefusedReaders(new Monitor(), "serverMonitorSecretKey")).toEqual(
      expect.arrayContaining([
        Permission.Viewer,
        Permission.MonitorViewer,
        Permission.ReadProjectMonitor,
      ]),
    );
    expect(getRefusedReaders(new Monitor(), "name")).toEqual([]);
  });

  test("a column OneUptime keeps to itself is refused every reader: a video call connection's credentials", () => {
    expect(getRefusedReaders(new VideoCallConnection(), "secrets")).toEqual(
      getTableReaders(new VideoCallConnection()),
    );
  });

  test("a budget's alerts' state is every reader of the budget's, as its spend is (#11628)", () => {
    expect(getRefusedReaders(new CloudBudget(), "alertState")).toEqual([]);
    expect(
      new CloudBudget().getColumnAccessControlFor("alertState")?.read,
    ).toEqual(
      new CloudBudget().getColumnAccessControlFor("spentThisMonth")?.read,
    );
  });

  test("a service's archive switch is read by every reader of a service, as the models stand", () => {
    expect(getRefusedReaders(new Service(), "isArchived")).toEqual([]);
  });

  test("a member holds, besides their role, what the server gives every member of a project: Project User and the rows every project's set starts with", () => {
    // As AccessTokenService builds a member's set, by the same functions.
    const membership: Array<Permission> =
      UserPermissionUtil.withProjectUserPermission(
        UserPermissionUtil.getDefaultUserTenantAccessPermission(
          ObjectID.generate(),
        ),
      ).permissions.map((row: UserPermission): Permission => {
        return row.permission;
      });

    expect(membership).toEqual(
      expect.arrayContaining([
        Permission.ProjectUser,
        Permission.CurrentUser,
        Permission.UnAuthorizedSsoUser,
      ]),
    );

    for (const role of [...ROLES_11615_NAMED, Permission.MonitorViewer]) {
      const held: HeldPermissions = getReaderHeldPermissions(role);

      expect([...held.allowed].sort()).toEqual(
        [...new Set([role, ...membership, ...SIGNED_IN_PERMISSIONS])].sort(),
      );
      expect(held.allowedProjectWide).toEqual(
        expect.arrayContaining([role, Permission.ProjectUser]),
      );
      expect(held.blocked).toEqual([]);
    }
  });

  test("a reader let in by a permission no team holds is weighed with it alone: Public, User and Logged in User need be no member", () => {
    for (const reader of [
      Permission.Public,
      Permission.User,
      Permission.CurrentUser,
    ]) {
      expect(PermissionHelper.isAssignableToTenant(reader)).toBe(false);

      const held: HeldPermissions = getReaderHeldPermissions(reader);

      expect(held.allowed).not.toContain(Permission.ProjectUser);
      expect(held.allowed).not.toContain(Permission.UnAuthorizedSsoUser);
      expect([...held.allowed].sort()).toEqual(
        [...new Set([reader, ...SIGNED_IN_PERMISSIONS])].sort(),
      );
    }
  });

  test("the browser weighs a member as the guard does: their snapshot is the set the server built, read by the same rule (#11615)", () => {
    // The member's set as their browser keeps it (PermissionGate.getHeldPermissionsInProject).
    const defaults: UserTenantAccessPermission =
      UserPermissionUtil.getDefaultUserTenantAccessPermission(
        ObjectID.generate(),
      );
    const member: UserTenantAccessPermission =
      UserPermissionUtil.withProjectUserPermission({
        ...defaults,
        permissions: [
          ...defaults.permissions,
          {
            permission: Permission.BillingViewer,
            labelIds: [],
            isBlockPermission: false,
            _type: "UserPermission",
          },
        ],
      });
    const asTheBrowserHoldsIt: HeldPermissions = HeldPermissionsUtil.fromRows({
      rows: member.permissions,
      globalPermissions: SIGNED_IN_PERMISSIONS,
    });

    expect([...asTheBrowserHoldsIt.allowed].sort()).toEqual(
      [...getReaderHeldPermissions(Permission.BillingViewer).allowed].sort(),
    );
  });

  test("the project's settings #11615 named are read by every member of the project, whatever their role: their lists name Project User", () => {
    const project: Project = new Project();
    const tableReaders: Array<Permission> = getTableReaders(project);

    for (const role of ROLES_11615_NAMED) {
      expect(tableReaders).toContain(role);
    }

    for (const key of READS_11615_FOUND_REFUSED) {
      const column: string = key.split(" Project.")[1]!;

      expect(project.getColumnAccessControlFor(column)?.read).toEqual(
        expect.arrayContaining([Permission.ProjectUser]),
      );
      expect(getRefusedReaders(project, column)).toEqual([]);
    }
  });

  test("a column kept from some members is still refused them: a project's AI context, a video call connection's account and configuration", () => {
    // Narrower than membership on purpose: no Project User in its list.
    expect(getRefusedReaders(new Project(), "aiContext")).toEqual(
      expect.arrayContaining(ROLES_11615_NAMED),
    );
    expect(getRefusedReaders(new Project(), "aiContext")).not.toContain(
      Permission.ProjectMember,
    );

    // How a connection is set up: the people who look after the settings read it.
    for (const column of ["connectedAccount", "config"]) {
      expect(getRefusedReaders(new VideoCallConnection(), column)).toEqual([
        Permission.ProjectMember,
        Permission.Viewer,
        Permission.IncidentAdmin,
        Permission.IncidentMember,
        Permission.IncidentViewer,
        Permission.AlertAdmin,
        Permission.AlertMember,
        Permission.AlertViewer,
      ]);
    }

    expect(getRefusedReaders(new VideoCallConnection(), "name")).toEqual([]);
  });
});

/*
 * Every kind of select the server refuses some of its readers, planted in a
 * folder of its own and scanned as the tree is: the guard finds each, where
 * it is read, and passes the reads that ask the gate first.
 */
describe("the guard finds a planted select some readers are refused", () => {
  let folder: string;
  let planted: SelectedColumnsScan;

  const PLANTED: Record<string, string> = {
    // A secret written out, beside its model.
    "PlantedSecret.ts": [
      'import Monitor from "Common/Models/DatabaseModels/Monitor";',
      'import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";',
      "",
      "export async function readMonitor(id: never): Promise<unknown> {",
      "  return await ModelAPI.getItem<Monitor>({",
      "    modelType: Monitor,",
      "    id: id,",
      "    select: { name: true, serverMonitorSecretKey: true },",
      "  });",
      "}",
    ].join("\n"),
    // A setting kept from some members, in a constant of another file, named whole.
    "PlantedSettingSelect.ts": [
      'import Project from "Common/Models/DatabaseModels/Project";',
      'import Select from "Common/Types/BaseDatabase/Select";',
      "",
      "export const PLANTED_PROJECT_SELECT: Select<Project> = {",
      "  _id: true,",
      "  aiContext: true,",
      "};",
    ].join("\n"),
    "PlantedSettingRead.ts": [
      'import Project from "Common/Models/DatabaseModels/Project";',
      'import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";',
      'import { PLANTED_PROJECT_SELECT } from "./PlantedSettingSelect";',
      "",
      "export async function readProject(id: never): Promise<unknown> {",
      "  return await ModelAPI.getItem<Project>({",
      "    modelType: Project,",
      "    id: id,",
      "    select: PLANTED_PROJECT_SELECT,",
      "  });",
      "}",
    ].join("\n"),
    // The budget page's shape before #11628: a column nobody but OneUptime reads, spread in.
    "PlantedNobody.ts": [
      'import VideoCallConnection from "Common/Models/DatabaseModels/VideoCallConnection";',
      'import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";',
      "",
      "const CONNECTION_SELECT = { _id: true, name: true, secrets: true };",
      "",
      "export async function readConnection(id: never): Promise<unknown> {",
      "  return await ModelAPI.getItem<VideoCallConnection>({",
      "    modelType: VideoCallConnection,",
      "    id: id,",
      "    select: { ...CONNECTION_SELECT } as never,",
      "  });",
      "}",
    ].join("\n"),
    // A column the table does not have: refused to everyone.
    "PlantedNotAColumn.ts": [
      'import Team from "Common/Models/DatabaseModels/Team";',
      'import RecordsById from "Common/UI/Utils/RecordsById";',
      "",
      "export async function readTeams(ids: Array<string>): Promise<unknown> {",
      "  return await RecordsById.read<Team>({",
      "    modelType: Team,",
      "    ids: ids,",
      "    select: { name: true, isArchived: true } as never,",
      "  });",
      "}",
    ].join("\n"),
    // #11561's own shape: the page's services, read with their switch.
    "PlantedServicesOnPage.ts": [
      'import Service from "Common/Models/DatabaseModels/Service";',
      'import Select from "Common/Types/BaseDatabase/Select";',
      'import RecordsById from "Common/UI/Utils/RecordsById";',
      "",
      "export const TELEMETRY_ROW_SERVICE_SELECT: Select<Service> = {",
      "  name: true,",
      "  serviceColor: true,",
      "  isArchived: true,",
      "};",
      "",
      "export async function readServices(ids: Array<string>): Promise<unknown> {",
      "  return await RecordsById.read<Service>({",
      "    modelType: Service,",
      "    ids: ids,",
      "    select: TELEMETRY_ROW_SERVICE_SELECT,",
      "  });",
      "}",
    ].join("\n"),
    /*
     * Asked of the gate: the switch added only for who may read it, and a
     * secret read only once the gate says the reader may.
     */
    "PlantedGated.ts": [
      'import Monitor from "Common/Models/DatabaseModels/Monitor";',
      'import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";',
      'import PermissionGate from "Common/UI/Utils/PermissionGate";',
      "",
      "export async function readMonitor(id: never): Promise<unknown> {",
      "  return await ModelAPI.getItem<Monitor>({",
      "    modelType: Monitor,",
      "    id: id,",
      "    select: {",
      "      name: true,",
      '      ...(PermissionGate.canReadColumn(new Monitor(), "incomingRequestSecretKey")',
      "        ? { incomingRequestSecretKey: true }",
      "        : {}),",
      "    } as never,",
      "  });",
      "}",
      "",
      "export async function readSecret(id: never): Promise<unknown> {",
      '  if (!PermissionGate.canReadColumn(new Monitor(), "serverMonitorSecretKey")) {',
      "    return null;",
      "  }",
      "",
      "  return await ModelAPI.getItem<Monitor>({",
      "    modelType: Monitor,",
      "    id: id,",
      "    select: { serverMonitorSecretKey: true },",
      "  });",
      "}",
    ].join("\n"),
    // A table's columns: BaseModelTable leaves out what a reader may not read.
    "PlantedTable.tsx": [
      'import Monitor from "Common/Models/DatabaseModels/Monitor";',
      "",
      "export const Planted = () => {",
      "  return (",
      "    <ModelTable<Monitor>",
      "      modelType={Monitor}",
      '      columns={[{ field: { serverMonitorSecretKey: true }, title: "Key" }]}',
      "    />",
      "  );",
      "};",
    ].join("\n"),
  };

  beforeAll(async () => {
    folder = fs.mkdtempSync(path.join(os.tmpdir(), "selected-columns-guard-"));

    for (const [name, source] of Object.entries(PLANTED)) {
      fs.writeFileSync(path.join(folder, name), source);
    }

    planted = await scanSelectedColumns([folder]);
  }, 600000);

  afterAll(() => {
    fs.rmSync(folder, { recursive: true, force: true });
  });

  const findingsOf: (
    scan: SelectedColumnsScan,
    fileName: string,
  ) => Array<SelectedColumnFinding> = (
    scan: SelectedColumnsScan,
    fileName: string,
  ): Array<SelectedColumnFinding> => {
    return scan.findings.filter((finding: SelectedColumnFinding): boolean => {
      return finding.site.file.endsWith(fileName);
    });
  };

  test("a secret written out is found, with the readers it is refused and the server's words", () => {
    const findings: Array<SelectedColumnFinding> = findingsOf(
      planted,
      "PlantedSecret.ts",
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]!.site.column).toBe("serverMonitorSecretKey");
    expect(findings[0]!.refusedReaders).toEqual(
      expect.arrayContaining([
        Permission.Viewer,
        Permission.ReadProjectMonitor,
      ]),
    );
    // In the server's own words, whoever writes them (ColumnRefusalMessage).
    expect(findings[0]!.message).toContain(
      ColumnRefusalMessage.getSelectRefusal({
        column: "serverMonitorSecretKey",
        permissions:
          new Monitor().getColumnAccessControlFor("serverMonitorSecretKey")
            ?.read || [],
      }),
    );
  });

  test("a setting in a constant of another file is found where it is read, and where it is written", () => {
    const findings: Array<SelectedColumnFinding> = findingsOf(
      planted,
      "PlantedSettingRead.ts",
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]!.site.column).toBe("aiContext");
    expect(findings[0]!.site.writtenAt).toContain("PlantedSettingSelect.ts");
    expect(findings[0]!.refusedReaders).toEqual(
      expect.arrayContaining(ROLES_11615_NAMED),
    );
  });

  test("a setting every member reads is no finding, whatever role lets them in: what #11615 found refused, planted", async () => {
    const memberFolder: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "selected-columns-guard-members-"),
    );

    try {
      fs.writeFileSync(
        path.join(memberFolder, "PlantedMemberSetting.ts"),
        [
          'import Project from "Common/Models/DatabaseModels/Project";',
          'import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";',
          "",
          "export async function readProject(id: never): Promise<unknown> {",
          "  return await ModelAPI.getItem<Project>({",
          "    modelType: Project,",
          "    id: id,",
          "    select: { _id: true, enableAi: true, requireSsoForLogin: true, securityRiskCaseThreshold: true },",
          "  });",
          "}",
        ].join("\n"),
      );

      const scanned: SelectedColumnsScan = await scanSelectedColumns([
        memberFolder,
      ]);

      expect(
        scanned.sites
          .map((site: SelectedColumnSite): string => {
            return site.column;
          })
          .filter((column: string): boolean => {
            return column !== "_id";
          })
          .sort(),
      ).toEqual([
        "enableAi",
        "requireSsoForLogin",
        "securityRiskCaseThreshold",
      ]);
      expect(scanned.checkedCount).toBe(3);
      expect(scanned.findings).toEqual([]);
    } finally {
      fs.rmSync(memberFolder, { recursive: true, force: true });
    }
  });

  test("a column nobody but OneUptime reads is found, refused to every reader, spread in or not", () => {
    const findings: Array<SelectedColumnFinding> = findingsOf(
      planted,
      "PlantedNobody.ts",
    );

    expect(
      findings.map((finding: SelectedColumnFinding): string => {
        return finding.site.column;
      }),
    ).toEqual(["secrets"]);
    expect(findings[0]!.refusedReaders).toEqual(
      getTableReaders(new VideoCallConnection()),
    );
  });

  test("a column the table does not have is found: the server refuses everyone", () => {
    const findings: Array<SelectedColumnFinding> = findingsOf(
      planted,
      "PlantedNotAColumn.ts",
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]!.isNotAColumn).toBe(true);
    expect(findings[0]!.site.column).toBe("isArchived");
  });

  test("what asks the gate first is no finding, nor is a table's column", () => {
    expect(findingsOf(planted, "PlantedGated.ts")).toEqual([]);
    expect(findingsOf(planted, "PlantedTable.tsx")).toEqual([]);
  });

  test("#11561's select is no finding as the models stand: every reader of a service reads its switch", () => {
    expect(findingsOf(planted, "PlantedServicesOnPage.ts")).toEqual([]);
  });

  test("#11561's select is found the moment a service's switch is read by fewer than its table: the page's services would go unnamed", async () => {
    const columnsOf: () => Dictionary<ColumnAccessControl> =
      Service.prototype.getColumnAccessControlForAllColumns;
    const narrowed: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Service.prototype, "getColumnAccessControlForAllColumns")
      .mockImplementation(function (
        this: Service,
      ): Dictionary<ColumnAccessControl> {
        const columns: Dictionary<ColumnAccessControl> = columnsOf.call(this);

        return {
          ...columns,
          isArchived: {
            ...(columns["isArchived"] as ColumnAccessControl),
            read: [Permission.ProjectOwner, Permission.ProjectAdmin],
          },
        };
      } as never);

    try {
      const rescanned: SelectedColumnsScan = await scanSelectedColumns([
        folder,
      ]);
      const findings: Array<SelectedColumnFinding> = findingsOf(
        rescanned,
        "PlantedServicesOnPage.ts",
      );

      expect(
        findings.map((finding: SelectedColumnFinding): string => {
          return finding.site.column;
        }),
      ).toEqual(["isArchived"]);
      expect(findings[0]!.refusedReaders).toContain(Permission.ProjectMember);
      expect(findings[0]!.refusedReaders).not.toContain(
        Permission.ProjectAdmin,
      );
    } finally {
      narrowed.mockRestore();
    }
  });
});
