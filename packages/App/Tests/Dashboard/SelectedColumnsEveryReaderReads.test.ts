import {
  SelectedColumnFinding,
  SelectedColumnsScan,
  getRefusedReaders,
  getTableReaders,
  scanSelectedColumns,
} from "./SelectedColumnsScan";
import { SelectedColumnSite } from "./RelationSelectScan";
import CloudBudget from "Common/Models/DatabaseModels/CloudBudget";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Project from "Common/Models/DatabaseModels/Project";
import Service from "Common/Models/DatabaseModels/Service";
import ColumnRefusalMessage from "Common/Server/Types/Database/Permissions/ColumnRefusalMessage";
import { ColumnAccessControl } from "Common/Types/BaseDatabase/AccessControl";
import Dictionary from "Common/Types/Dictionary";
import Permission from "Common/Types/Permission";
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
 * admin may read, and was an error for every reader of the budget.
 *
 * SelectedColumnsScan weighs each column a `select` names beside its
 * `modelType`, across the Dashboard and the shared UI, as the server
 * weighs it, for each reader the table lets in. A column some of them may
 * not read is asked for only when PermissionGate.canReadColumn says the
 * reader may (ArchiveSwitchSelect, MonitorSecretKeySelect), decided as the
 * read goes out - which the scan does not see, and should not.
 *
 * KNOWN_UNREADABLE_SELECTS were on main when the guard came: settings of
 * the project that its billing and security roles read the project
 * without (Project's columns each decide: Common/Utils/Project/
 * ProjectBilling), and a video call connection's account and configuration
 * read by members who may read only its name. Each one fails for a reader
 * with only those roles. They are follow-up #11615: the list only
 * shrinks, and an entry whose read is fixed fails the guard until it goes.
 */

/*
 * "<file> <Model>.<column>": a read of a column some readers of its table
 * may not read, on main when this guard came (#11615).
 */
const KNOWN_UNREADABLE_SELECTS: Array<string> = [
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
  "App/FeatureSet/Dashboard/src/Components/VideoCall/VideoCallConnectNotice.tsx VideoCallConnection.connectedAccount",
  "App/FeatureSet/Dashboard/src/Components/Workspace/WorkspaceNotificationRulesTable.tsx VideoCallConnection.config",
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

  test("no select names a column some readers of its table may not read, past the known ones", () => {
    expect(
      result.findings
        .filter((finding: SelectedColumnFinding): boolean => {
          return !KNOWN_UNREADABLE_SELECTS.includes(finding.key);
        })
        .map((finding: SelectedColumnFinding): string => {
          return finding.message;
        }),
    ).toEqual([]);
  });

  test("the known ones only go: each is still read as it was, until its read is fixed and its entry taken out", () => {
    const keys: Set<string> = new Set(
      result.findings.map((finding: SelectedColumnFinding): string => {
        return finding.key;
      }),
    );

    expect(
      KNOWN_UNREADABLE_SELECTS.filter((key: string): boolean => {
        return !keys.has(key);
      }),
    ).toEqual([]);
    expect(new Set(KNOWN_UNREADABLE_SELECTS).size).toBe(
      KNOWN_UNREADABLE_SELECTS.length,
    );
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

  test("a budget's page is weighed: what it reads of every reader, never the alerts' state", () => {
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
      expect.arrayContaining(["name", "alertThresholds", "spentThisPeriod"]),
    );
    expect(
      budgetPage.some((site: SelectedColumnSite): boolean => {
        return site.column === "alertState";
      }),
    ).toBe(false);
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

  test("a column OneUptime keeps to itself is refused every reader", () => {
    expect(getRefusedReaders(new CloudBudget(), "alertState")).toEqual(
      getTableReaders(new CloudBudget()),
    );
  });

  test("a service's archive switch is read by every reader of a service, as the models stand", () => {
    expect(getRefusedReaders(new Service(), "isArchived")).toEqual([]);
  });

  test("a project's setting is refused the billing and security roles, who read the project only for its billing record", () => {
    expect(getRefusedReaders(new Project(), "enableAi")).toContain(
      Permission.SecurityAdmin,
    );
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
    // A setting in a constant of another file, named whole.
    "PlantedSettingSelect.ts": [
      'import Project from "Common/Models/DatabaseModels/Project";',
      'import Select from "Common/Types/BaseDatabase/Select";',
      "",
      "export const PLANTED_PROJECT_SELECT: Select<Project> = {",
      "  _id: true,",
      "  enableAi: true,",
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
    // The budget page's own shape before: a column nobody but OneUptime reads.
    "PlantedNobody.ts": [
      'import CloudBudget from "Common/Models/DatabaseModels/CloudBudget";',
      'import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";',
      "",
      "const BUDGET_SELECT = { _id: true, name: true, alertState: true };",
      "",
      "export async function readBudget(id: never): Promise<unknown> {",
      "  return await ModelAPI.getItem<CloudBudget>({",
      "    modelType: CloudBudget,",
      "    id: id,",
      "    select: { ...BUDGET_SELECT } as never,",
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
    expect(findings[0]!.site.column).toBe("enableAi");
    expect(findings[0]!.site.writtenAt).toContain("PlantedSettingSelect.ts");
    expect(findings[0]!.refusedReaders).toContain(Permission.SecurityAdmin);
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
    ).toEqual(["alertState"]);
    expect(findings[0]!.refusedReaders).toEqual(
      getTableReaders(new CloudBudget()),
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
