import { mockRouter } from "./Helpers";
import PostgresListRouteHarness, {
  ItemRequest,
  ListRequest,
} from "./PostgresListRouteHarness";
import CloudBudgetAPI from "../../../Server/API/CloudBudgetAPI";
import ProjectAPI from "../../../Server/API/ProjectAPI";
import VideoCallConnectionAPI from "../../../Server/API/VideoCallConnectionAPI";
import ColumnRefusalMessage from "../../../Server/Types/Database/Permissions/ColumnRefusalMessage";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import CloudBudget from "../../../Models/DatabaseModels/CloudBudget";
import Project from "../../../Models/DatabaseModels/Project";
import VideoCallConnection from "../../../Models/DatabaseModels/VideoCallConnection";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import TableColumnType from "../../../Types/Database/TableColumnType";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { PermissionHelper } from "../../../Types/PermissionHelper";
import VideoCallProvider from "../../../Types/VideoCall/VideoCallProvider";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import { EXCLUDED_COLUMN_NAMES } from "../../../../App/Tests/Dashboard/RelationSelectScan";
import {
  getRefusedReaders,
  getTableReaders,
} from "../../../../App/Tests/Dashboard/SelectedColumnsScan";
import {
  READS_11615_FOUND_REFUSED,
  ROLES_11615_NAMED,
  getColumnOfRead,
  getReadsOf11615ByFile,
} from "../../../../App/Tests/Dashboard/ProjectSettingsReadsOf11615";
import {
  CLOUD_BUDGET_PAGE_SELECT,
  getCloudBudgetPassedThresholds,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Budgets/CloudBudgetReads";
import useEntityRiskSettings, {
  EntityRiskSettings,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/EntityRisk/useEntityRiskSettings";
import { fetchProjectDefaultLayout } from "../../../../App/FeatureSet/Dashboard/src/Components/Topology/NetworkTopologyDefaultLayout";
import {
  readConnectedVideoCallConnection,
  readRuleVideoCallConnections,
} from "../../../../App/FeatureSet/Dashboard/src/Components/VideoCall/VideoCallConnectionReads";
import { getJestSpyOn } from "../../Spy";
import { RenderHookResult, renderHook, waitFor } from "@testing-library/react";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * EVERY READER THE SELECT GUARD WEIGHS, READ THROUGH THE REAL SERVER
 * (#11615, #11628).
 *
 * The server refuses a whole read that selects one column its reader may
 * not read (SelectPermission). SelectedColumnsEveryReaderReads (App) weighs
 * each column the Dashboard selects as the server does, for each reader a
 * table lets in, and came listing 36 reads as refused. 34 were the
 * project's settings, refused - it said - to the project's billing roles
 * and Security Admin. Here a person whose one team in the project holds
 * one of those roles reads each of them through POST /project/:id/get-item
 * on migrated Postgres - the real user middleware building their set from
 * their team's rows, the permission pipeline and TypeORM - and is answered
 * every one: the server gives every member Project User and the rows every
 * project's set starts with, which those settings' lists name. The guard
 * had weighed them without; it weighs them as the server does now
 * (getReaderHeldPermissions), and this holds it to the server for every
 * reader of three tables, column by column.
 *
 * The other two were real: a video call connection's configuration and
 * the account it signed in as, refused to members who may read only its
 * name. Their old selects are refused here in the server's own words; the
 * reads the Dashboard makes now (VideoCallConnectionReads), run as each
 * reader through the real routes, are answered. And a Cloud budget's
 * alerts' state, OneUptime's alone until #11628, is read by every reader
 * of the budget.
 *
 * Opt in with RUN_POSTGRES_PICKER_SEARCH_TESTS=true (see the harness).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_PICKER_SEARCH_TESTS"] === "true"
    ? describe
    : describe.skip;

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

jest.mock("../../../Server/Utils/Express", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/Utils/Express",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: {
      ...((actual["default"] as Record<string, unknown>) || {}),
      getRouter: () => {
        return mockRouter;
      },
    },
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendEntityResponse: jest.fn(),
      sendEntityArrayResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
      sendEmptySuccessResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
      setNoCacheHeaders: jest.fn(),
    },
  };
});

// The data source is the harness's; the app's own needs no migrations.
jest.mock("../../../Server/Infrastructure/Postgres/DataSourceOptions", () => {
  return {};
});

type ModelType = { new (): BaseModel };

// What the project's settings are, as stored: what a read answered must say.
const RISK_CASE_THRESHOLD: number = 65;
const NETWORK_LAYOUT: string = "radial";
const PROJECT_NAME: string = "Kiosk fleet";

// A standing bridge's link, and the account a sign-in made a connection as.
const STANDING_LINK: string = "https://example.zoom.us/j/81234567890";
const CONNECTED_ACCOUNT: string = "incidents@example.com";

// The thresholds a budget's spend passed in the window it was last checked in.
const BUDGET_WINDOW: string = "2026-11";
const BUDGET_PASSED: Array<number> = [50, 80];

// The selects the two video call reads sent every reader before #11615.
const OLD_RULE_CONNECTIONS_SELECT: JSONObject = {
  _id: true,
  name: true,
  provider: true,
  config: true,
};
const OLD_CONNECT_NOTICE_SELECT: JSONObject = {
  name: true,
  provider: true,
  connectedAccount: true,
};

// Each table weighed, column by column, as every reader it lets in.
const TABLES: Array<{ modelType: ModelType; path: string }> = [
  { modelType: Project, path: "/project" },
  { modelType: VideoCallConnection, path: "/video-call-connection" },
  { modelType: CloudBudget, path: "/cloud-budget" },
];

/*
 * The readers of a table a person can be, through a team of the project:
 * each of its read permissions a team may hold.
 */
const membersReading: (modelType: ModelType) => Array<Permission> = (
  modelType: ModelType,
): Array<Permission> => {
  return getTableReaders(new modelType()).filter(
    (reader: Permission): boolean => {
      return PermissionHelper.isAssignableToTenant(reader);
    },
  );
};

/*
 * The columns of a model a select names one by one: every column with a
 * read rule the server checks, but the relations, which a select names
 * with the related record's own columns.
 */
const selectableColumnsOf: (model: BaseModel) => Array<string> = (
  model: BaseModel,
): Array<string> => {
  return Object.keys(model.getColumnAccessControlForAllColumns()).filter(
    (column: string): boolean => {
      const type: TableColumnType | undefined =
        model.getTableColumnMetadata(column)?.type;

      return (
        Boolean(type) &&
        type !== TableColumnType.Entity &&
        type !== TableColumnType.EntityArray &&
        !EXCLUDED_COLUMN_NAMES.includes(column)
      );
    },
  );
};

const selectOf: (columns: Array<string>) => JSONObject = (
  columns: Array<string>,
): JSONObject => {
  const select: JSONObject = { _id: true };

  for (const column of columns) {
    select[column] = true;
  }

  return select;
};

// What the server says when it refuses a read of `column`.
const refusalOf: (model: BaseModel, column: string) => string = (
  model: BaseModel,
  column: string,
): string => {
  return ColumnRefusalMessage.getSelectRefusal({
    column: column,
    permissions: model.getColumnAccessControlFor(column)?.read || [],
  });
};

describePostgres(
  "every reader the select guard weighs, read through the real server (#11615, #11628)",
  () => {
    const harness: PostgresListRouteHarness = new PostgresListRouteHarness({
      schemaPrefix: "every_reader_reads",
      tables: ["VideoCallConnection", "CloudBudget"],
    });

    // The routes, as the app registers them.
    new ProjectAPI();
    new VideoCallConnectionAPI();
    new CloudBudgetAPI();

    const projectId: ObjectID = ObjectID.generate();
    const connectionId: ObjectID = ObjectID.generate();
    const budgetId: ObjectID = ObjectID.generate();

    // One person per permission a team of the project holds, their only one.
    const members: Map<Permission, ObjectID> = new Map();

    const memberWith: (permission: Permission) => ObjectID = (
      permission: Permission,
    ): ObjectID => {
      const userId: ObjectID | undefined = members.get(permission);

      if (!userId) {
        throw new Error(`No member holds ${permission} in this suite.`);
      }

      return userId;
    };

    // The id of the record of each table every reader reads.
    const recordOf: (modelType: ModelType) => ObjectID = (
      modelType: ModelType,
    ): ObjectID => {
      if (modelType === Project) {
        return projectId;
      }

      return modelType === VideoCallConnection ? connectionId : budgetId;
    };

    beforeAll(async () => {
      await harness.setUp();

      await harness.insertProject(projectId, PROJECT_NAME);
      await harness.query(
        `UPDATE "${harness.schema}"."Project"
         SET "enableAi" = true,
             "enableSecurityRiskCases" = true,
             "securityRiskCaseThreshold" = $2,
             "defaultNetworkTopologyLayout" = $3,
             "requireTwoApprovalsForRiskierFixes" = true,
             "requirePhoneMethodForOnCall" = true,
             "disableOnCallNotificationFallback" = true,
             "paymentProviderSubscriptionSeats" = 12
         WHERE "_id" = $1`,
        [projectId.toString(), RISK_CASE_THRESHOLD, NETWORK_LAYOUT],
      );

      const permissions: Set<Permission> = new Set([
        ...ROLES_11615_NAMED,
        ...TABLES.flatMap((table: { modelType: ModelType }) => {
          return membersReading(table.modelType);
        }),
      ]);

      for (const permission of permissions) {
        const userId: ObjectID = ObjectID.generate();

        await harness.insertMember({
          userId: userId,
          projectId: projectId,
          teamId: ObjectID.generate(),
          permission: permission,
        });

        members.set(permission, userId);
      }

      // A standing bridge, connected by signing in as an account.
      await harness.insert("VideoCallConnection", {
        _id: connectionId,
        version: 1,
        projectId: projectId,
        name: "Standing bridge",
        provider: VideoCallProvider.CustomLink,
        config: JSON.stringify({ joinUrl: STANDING_LINK }),
        connectedAccount: CONNECTED_ACCOUNT,
      });

      // A budget whose spend passed two of its thresholds this window.
      await harness.insert("CloudBudget", {
        _id: budgetId,
        version: 1,
        projectId: projectId,
        name: "Production spend",
        monthlyAmount: 1000,
        alertState: JSON.stringify({
          month: BUDGET_WINDOW,
          thresholds: BUDGET_PASSED,
          projection: false,
          anomalies: [],
          alertIds: [],
        }),
      });
    }, 600000);

    beforeEach(() => {
      // Each test's reader: the browser keeps what the server last told it, and no more.
      harness.forgetReaderPermissions();
      getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
        projectId,
      );
    });

    afterEach(() => {
      // Only this suite's own: the harness's mocks stay until tearDown.
      jest.mocked(ProjectUtil.getCurrentProjectId).mockRestore();
    });

    afterAll(async () => {
      await harness.tearDown();
    });

    describe("the 34 reads of the project's settings #11615 found refused, as each role it named", () => {
      test("they are the 34, of 26 settings, in 26 files", () => {
        const byFile: Map<string, Array<string>> = getReadsOf11615ByFile();

        expect(READS_11615_FOUND_REFUSED).toHaveLength(34);
        expect(
          new Set(READS_11615_FOUND_REFUSED.map(getColumnOfRead)).size,
        ).toBe(26);
        expect(byFile.size).toBe(26);
      });

      test.each([...ROLES_11615_NAMED])(
        "a person whose one role in the project is %s is answered each of them, file by file, with the settings as stored",
        async (role: Permission) => {
          for (const [file, columns] of getReadsOf11615ByFile()) {
            const project: Project | null = await harness.getItem<Project>({
              path: "/project",
              id: projectId,
              select: selectOf(columns),
              userId: memberWith(role),
              projectId: projectId,
            });

            expect({ file, answered: project !== null }).toEqual({
              file,
              answered: true,
            });
          }

          // Every one at once, and what each says.
          const project: Project | null = await harness.getItem<Project>({
            path: "/project",
            id: projectId,
            select: selectOf([
              ...new Set(READS_11615_FOUND_REFUSED.map(getColumnOfRead)),
            ]),
            userId: memberWith(role),
            projectId: projectId,
          });

          expect(project).toMatchObject({
            name: PROJECT_NAME,
            enableAi: true,
            enableSecurityRiskCases: true,
            securityRiskCaseThreshold: RISK_CASE_THRESHOLD,
            defaultNetworkTopologyLayout: NETWORK_LAYOUT,
            requireTwoApprovalsForRiskierFixes: true,
            requirePhoneMethodForOnCall: true,
            disableOnCallNotificationFallback: true,
            paymentProviderSubscriptionSeats: 12,
          });
        },
      );

      test.each([...ROLES_11615_NAMED])(
        "the server tells the browser of a person whose one role is %s so: the gate says they read each of them",
        async (role: Permission) => {
          await harness.keepReaderPermissions({
            path: "/project",
            userId: memberWith(role),
            projectId: projectId,
          });

          expect(PermissionGate.hasPermissionSnapshot()).toBe(true);

          for (const read of READS_11615_FOUND_REFUSED) {
            expect({
              read,
              readable: PermissionGate.canReadColumn(
                new Project(),
                getColumnOfRead(read),
              ),
            }).toEqual({ read, readable: true });
          }

          // What they hold, as the server gave it: their role and the project's membership.
          expect(PermissionGate.getHeldPermissions().allowed).toEqual(
            expect.arrayContaining([role, Permission.ProjectUser]),
          );
        },
      );

      test("Security Admin's own product reads the project's risk settings, through the page's own hook: the threshold as set, and cases on", async () => {
        const reads: Array<ItemRequest> = harness.routeModelAPIItemReads({
          userId: memberWith(Permission.SecurityAdmin),
          projectId: projectId,
        });

        const hook: RenderHookResult<EntityRiskSettings, unknown> = renderHook(
          () => {
            return useEntityRiskSettings();
          },
        );

        await waitFor(() => {
          expect(hook.result.current.isLoaded).toBe(true);
        });

        // Refused, it would read the default (100) and say nothing of cases.
        expect(hook.result.current).toEqual({
          threshold: RISK_CASE_THRESHOLD,
          isRiskCaseEnabled: true,
          isLoaded: true,
        });
        expect(reads).toHaveLength(1);
        expect(reads[0]!.select).toEqual({
          securityRiskCaseThreshold: true,
          enableSecurityRiskCases: true,
        });
      });

      test("a Billing Viewer's network maps open on the project's default layout, through the map's own read", async () => {
        harness.routeModelAPIItemReads({
          userId: memberWith(Permission.BillingViewer),
          projectId: projectId,
        });

        await expect(fetchProjectDefaultLayout()).resolves.toBe(NETWORK_LAYOUT);
      });
    });

    /*
     * The guard's reader model, held to the server: for each reader of each
     * table, the columns the guard says they read are answered in one read,
     * and each it says they may not is refused, in the server's words.
     */
    describe.each(TABLES)(
      "each reader of $path, column by column: what the guard says they read is what the server answers them",
      (table: { modelType: ModelType; path: string }) => {
        const model: BaseModel = new table.modelType();
        const columns: Array<string> = selectableColumnsOf(model);

        test("the guard weighs every column of it", () => {
          expect(columns.length).toBeGreaterThan(5);
        });

        test.each(membersReading(table.modelType))(
          "a person let in by %s",
          async (reader: Permission) => {
            const refused: Array<string> = columns.filter(
              (column: string): boolean => {
                return getRefusedReaders(model, column).includes(reader);
              },
            );
            const read: Array<string> = columns.filter(
              (column: string): boolean => {
                return !refused.includes(column);
              },
            );

            const record: BaseModel | null = await harness.getItem({
              path: table.path,
              id: recordOf(table.modelType),
              select: selectOf(read),
              userId: memberWith(reader),
              projectId: projectId,
            });

            expect(record).not.toBeNull();

            for (const column of refused) {
              await expect(
                harness.getItem({
                  path: table.path,
                  id: recordOf(table.modelType),
                  select: selectOf([column]),
                  userId: memberWith(reader),
                  projectId: projectId,
                }),
              ).rejects.toThrow(refusalOf(model, column));
            }
          },
        );
      },
    );

    describe("a video call connection's account and configuration (#11615)", () => {
      const connection: VideoCallConnection = new VideoCallConnection();

      test("the rules table's old read, asked of a Project Member, is refused whole - in the server's own words: not one connection to start a call with", async () => {
        await expect(
          harness.list<VideoCallConnection>({
            path: "/video-call-connection",
            query: { projectId: projectId },
            select: OLD_RULE_CONNECTIONS_SELECT,
            sort: {},
            limit: 10,
            userId: memberWith(Permission.ProjectMember),
            projectId: projectId,
          }),
        ).rejects.toThrow(refusalOf(connection, "config"));
      });

      test("the connect notice's old read, asked of a Project Member, is refused whole - in the server's own words: never told it is connected", async () => {
        await expect(
          harness.getItem<VideoCallConnection>({
            path: "/video-call-connection",
            id: connectionId,
            select: OLD_CONNECT_NOTICE_SELECT,
            userId: memberWith(Permission.ProjectMember),
            projectId: projectId,
          }),
        ).rejects.toThrow(refusalOf(connection, "connectedAccount"));
      });

      test.each([
        Permission.ProjectMember,
        Permission.Viewer,
        Permission.IncidentMember,
        Permission.AlertViewer,
      ])(
        "a person whose one role is %s reads a rule's connections and the one a sign-in made, by name, through the Dashboard's reads",
        async (reader: Permission) => {
          await harness.keepReaderPermissions({
            path: "/video-call-connection",
            userId: memberWith(reader),
            projectId: projectId,
          });

          const lists: Array<ListRequest> = harness.routeModelAPIReads({
            userId: memberWith(reader),
            projectId: projectId,
          });

          const connections: Array<VideoCallConnection> =
            await readRuleVideoCallConnections(projectId);

          expect(
            connections.map((item: VideoCallConnection): string => {
              return item.name || "";
            }),
          ).toEqual(["Standing bridge"]);
          expect(connections[0]!.config).toBeUndefined();
          expect(lists[0]!.select).toEqual({
            _id: true,
            name: true,
            provider: true,
          });

          const items: Array<ItemRequest> = harness.routeModelAPIItemReads({
            userId: memberWith(reader),
            projectId: projectId,
          });

          const made: VideoCallConnection | null =
            await readConnectedVideoCallConnection(connectionId);

          expect(made?.name).toBe("Standing bridge");
          expect(made?.provider).toBe(VideoCallProvider.CustomLink);
          expect(made?.connectedAccount).toBeUndefined();
          expect(items[0]!.select).toEqual({ name: true, provider: true });
        },
      );

      test("someone who looks after the settings is asked for both, and reads the standing link and the account", async () => {
        await harness.keepReaderPermissions({
          path: "/video-call-connection",
          userId: memberWith(Permission.SettingsViewer),
          projectId: projectId,
        });

        harness.routeModelAPIReads({
          userId: memberWith(Permission.SettingsViewer),
          projectId: projectId,
        });

        const connections: Array<VideoCallConnection> =
          await readRuleVideoCallConnections(projectId);

        expect(connections[0]!.config?.["joinUrl"]).toBe(STANDING_LINK);

        harness.routeModelAPIItemReads({
          userId: memberWith(Permission.SettingsViewer),
          projectId: projectId,
        });

        const made: VideoCallConnection | null =
          await readConnectedVideoCallConnection(connectionId);

        expect(made?.connectedAccount).toBe(CONNECTED_ACCOUNT);
      });
    });

    describe("a Cloud budget's alerts' state (#11628)", () => {
      test.each(membersReading(CloudBudget))(
        "a person whose one role is %s reads the budget's page, and the thresholds it passed this period",
        async (reader: Permission) => {
          const budget: CloudBudget | null = await harness.getItem<CloudBudget>(
            {
              path: "/cloud-budget",
              id: budgetId,
              select: CLOUD_BUDGET_PAGE_SELECT,
              userId: memberWith(reader),
              projectId: projectId,
            },
          );

          expect(budget?.name).toBe("Production spend");
          expect(
            getCloudBudgetPassedThresholds({
              budget: budget!,
              windowKey: BUDGET_WINDOW,
            }),
          ).toEqual(BUDGET_PASSED);
        },
      );

      test("with the state kept to OneUptime, as before #11628, the page's read is refused a Cloud Viewer whole - in the server's own words", async () => {
        const columnsOf: () => Dictionary<ColumnAccessControl> =
          CloudBudget.prototype.getColumnAccessControlForAllColumns;

        const kept: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
          CloudBudget.prototype,
          "getColumnAccessControlForAllColumns",
        ).mockImplementation(function (
          this: CloudBudget,
        ): Dictionary<ColumnAccessControl> {
          const columns: Dictionary<ColumnAccessControl> = columnsOf.call(this);

          return {
            ...columns,
            alertState: {
              ...(columns["alertState"] as ColumnAccessControl),
              read: [],
            },
          };
        } as never);

        try {
          await expect(
            harness.getItem<CloudBudget>({
              path: "/cloud-budget",
              id: budgetId,
              select: CLOUD_BUDGET_PAGE_SELECT,
              userId: memberWith(Permission.CloudViewer),
              projectId: projectId,
            }),
          ).rejects.toThrow(refusalOf(new CloudBudget(), "alertState"));
        } finally {
          kept.mockRestore();
        }
      });
    });
  },
);
