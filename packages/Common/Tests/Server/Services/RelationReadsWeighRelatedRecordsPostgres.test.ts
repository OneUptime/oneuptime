import CommonAPI from "../../../Server/API/CommonAPI";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import DataAssetService from "../../../Server/Services/DataAssetService";
import DataStoreFindingService from "../../../Server/Services/DataStoreFindingService";
import DataStoreService from "../../../Server/Services/DataStoreService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import NetworkDeviceService from "../../../Server/Services/NetworkDeviceService";
import ProjectService from "../../../Server/Services/ProjectService";
import UserService from "../../../Server/Services/UserService";
import ColumnRefusalMessage from "../../../Server/Types/Database/Permissions/ColumnRefusalMessage";
import QueryHelper from "../../../Server/Types/Database/QueryHelper";
import {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../../../Server/Utils/Express";
import JSONWebToken from "../../../Server/Utils/JsonWebToken";
import UserPermissionUtil from "../../../Server/Utils/UserPermission/UserPermission";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DataAsset from "../../../Models/DatabaseModels/DataAsset";
import DataStore from "../../../Models/DatabaseModels/DataStore";
import DataStoreFinding from "../../../Models/DatabaseModels/DataStoreFinding";
import Entities from "../../../Models/DatabaseModels/Index";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import { DataStoreKind } from "../../../Types/DataSecurity/DataStoreKind";
import DataSensitivity from "../../../Types/DataSecurity/DataSensitivity";
import Dictionary from "../../../Types/Dictionary";
import JSONWebTokenData from "../../../Types/JsonWebTokenData";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { getJestSpyOn } from "../../Spy";
import DashboardRequestsOverHttp, {
  SentRequest,
} from "../TestingUtils/DashboardRequestsOverHttp";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import express from "express";
import { DataSource, Logger } from "typeorm";

/*
 * A RELATED RECORD'S COLUMN, READ THROUGH A RELATION, WEIGHS THAT RECORD'S
 * LABELS, OWNERS AND BLOCKS (#10472), ON A MIGRATED POSTGRES.
 *
 * A column held to its own read through a relation (RelationReaders
 * .ColumnReaders) - a data store's sensitivity and risk score through the
 * data assets in it, a scan's counts through the findings it last checked,
 * a probe's SNMP trap report through a network device, a cloud account's
 * id through a data store - is read only by who may read it on the related
 * record. That was asked as whether one of its read permissions is held at
 * all, so a team whose read of data stores reaches only the stores it owns,
 * or loses the stores labelled Payments to a block, read every store's
 * facts through any data asset it could read; #11438 left them out of the
 * related records outside a grant's labels, for a related model that
 * carries labels of its own, and nothing else. A filter or an order
 * through the relation by such a column answered for every related record
 * too.
 *
 * Now every related record is weighed as a read of its own table weighs
 * it: its labels (or, for a record with none of its own, the labels of the
 * records it names), its owners and the blocks with labels. The rows are
 * read by the services themselves, with the props the real user middleware
 * builds from the tables below.
 *
 * Opt in with RUN_POSTGRES_RELATION_READS_WEIGH_RECORDS_TESTS=true against
 * a database the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_RELATION_READS_WEIGH_RECORDS_TESTS=true \
 *   RELATION_READS_WEIGH_RECORDS_TEST_DATABASE_HOST=127.0.0.1 \
 *   RELATION_READS_WEIGH_RECORDS_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/RelationReadsWeighRelatedRecordsPostgres.test.ts
 *
 * RELATION_READS_WEIGH_RECORDS_MEASURE=true also times a list that reads a
 * relation, for each kind of reader, and prints the medians.
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml. The tables it
 * writes are copied from public into a uniquely named schema that is
 * dropped afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_RELATION_READS_WEIGH_RECORDS_TESTS"] === "true"
    ? describe
    : describe.skip;

const describeMeasure: typeof describe.skip =
  process.env["RELATION_READS_WEIGH_RECORDS_MEASURE"] === "true"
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

// The data source below is built here; the app's own needs no migrations.
jest.mock("../../../Server/Infrastructure/Postgres/DataSourceOptions", () => {
  return {};
});

jest.mock("isolated-vm", () => {
  return {};
});

jest.setTimeout(15 * 60 * 1000);

const TABLES: Array<string> = [
  "User",
  "Project",
  "Team",
  "TeamMember",
  "TeamPermission",
  "TeamPermissionLabel",
  "Label",
  "CloudAccount",
  "CloudAccountLabel",
  "DataStore",
  "DataStoreLabel",
  "DataStoreOwnerUser",
  "DataStoreOwnerTeam",
  "DataAsset",
  "DataAssetLabel",
  "DataAssetOwnerUser",
  "DataAssetOwnerTeam",
  "DataSecurityScan",
  "DataStoreFinding",
  "Probe",
  "ProbeLabel",
  "ProbeOwnerUser",
  "ProbeOwnerTeam",
  "NetworkDevice",
  "NetworkDeviceLabel",
  "NetworkDeviceOwnerUser",
  "NetworkDeviceOwnerTeam",
];

interface PermissionRow {
  permission: Permission;
  scope?: PermissionScope | undefined;
  labelIds?: Array<ObjectID> | undefined;
  isBlock?: boolean | undefined;
}

// A data store, who owns it and what it holds: one per kind of reach.
interface StoreFixture {
  id: ObjectID;
  name: string;
  isPayments: boolean;
  ownedBy: "reader" | "team" | null;
  sensitivity: DataSensitivity;
  riskScore: number;
  cloudAccount: "payments" | "plain";
  // Its data asset, the scan that last read it and the finding of that scan.
  assetId: ObjectID;
  scanId: ObjectID;
  rowsRead: number;
  findingId: ObjectID;
}

describePostgres(
  "a related record's column, read through a relation, on Postgres",
  () => {
    const schema: string = `weigh_related_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;

    let database: DataSource;
    let server: DashboardRequestsOverHttp;
    let capturedProps: DatabaseCommonInteractionProps | null = null;

    // Every statement the data source runs, counted: what a read costs.
    let statementsRun: number = 0;

    const statementCounter: Logger = {
      logQuery: (): void => {
        statementsRun++;
      },
      logQueryError: (): void => {},
      logQuerySlow: (): void => {},
      logSchemaBuild: (): void => {},
      logMigration: (): void => {},
      log: (): void => {},
    };

    const projectId: ObjectID = ObjectID.generate();
    const readerId: ObjectID = ObjectID.generate();
    const teamId: ObjectID = ObjectID.generate();
    const paymentsLabelId: ObjectID = ObjectID.generate();
    const paymentsAccountId: ObjectID = ObjectID.generate();
    const plainAccountId: ObjectID = ObjectID.generate();
    const paymentsProbeId: ObjectID = ObjectID.generate();
    const plainProbeId: ObjectID = ObjectID.generate();
    const paymentsDeviceId: ObjectID = ObjectID.generate();
    const plainDeviceId: ObjectID = ObjectID.generate();

    const store: (
      name: string,
      data: Omit<
        StoreFixture,
        "id" | "name" | "assetId" | "scanId" | "findingId"
      >,
    ) => StoreFixture = (
      name: string,
      data: Omit<
        StoreFixture,
        "id" | "name" | "assetId" | "scanId" | "findingId"
      >,
    ): StoreFixture => {
      return {
        id: ObjectID.generate(),
        name: name,
        assetId: ObjectID.generate(),
        scanId: ObjectID.generate(),
        findingId: ObjectID.generate(),
        ...data,
      };
    };

    const STORES: Array<StoreFixture> = [
      store("payments-db", {
        isPayments: true,
        ownedBy: null,
        sensitivity: DataSensitivity.Restricted,
        riskScore: 91,
        cloudAccount: "payments",
        rowsRead: 9100,
      }),
      store("orders-db", {
        isPayments: false,
        ownedBy: "reader",
        sensitivity: DataSensitivity.Confidential,
        riskScore: 72,
        cloudAccount: "plain",
        rowsRead: 7200,
      }),
      store("hr-db", {
        isPayments: false,
        ownedBy: "team",
        sensitivity: DataSensitivity.Internal,
        riskScore: 55,
        cloudAccount: "plain",
        rowsRead: 5500,
      }),
      store("archive-db", {
        isPayments: false,
        ownedBy: null,
        sensitivity: DataSensitivity.Public,
        riskScore: 33,
        cloudAccount: "plain",
        rowsRead: 3300,
      }),
    ];

    const storeNamed: (name: string) => StoreFixture = (
      name: string,
    ): StoreFixture => {
      return STORES.find((each: StoreFixture): boolean => {
        return each.name === name;
      })!;
    };

    const insert: (
      table: string,
      row: Dictionary<unknown>,
    ) => Promise<void> = async (
      table: string,
      row: Dictionary<unknown>,
    ): Promise<void> => {
      const columns: Array<string> = Object.keys(row);

      await database.query(
        `INSERT INTO "${schema}"."${table}" (${columns
          .map((column: string): string => {
            return `"${column}"`;
          })
          .join(", ")}) VALUES (${columns
          .map((_column: string, index: number): string => {
            return `$${index + 1}`;
          })
          .join(", ")})`,
        columns.map((column: string): unknown => {
          const value: unknown = row[column];
          return value instanceof ObjectID ? value.toString() : value;
        }),
      );
    };

    // The reader's team's rows, replaced; the props the real middleware builds from them.
    const signInAs: (
      rows: Array<PermissionRow>,
    ) => Promise<DatabaseCommonInteractionProps> = async (
      rows: Array<PermissionRow>,
    ): Promise<DatabaseCommonInteractionProps> => {
      await database.query(
        `DELETE FROM "${schema}"."TeamPermissionLabel" WHERE "teamPermissionId" IN (SELECT "_id" FROM "${schema}"."TeamPermission")`,
      );
      await database.query(`DELETE FROM "${schema}"."TeamPermission"`);

      for (const row of rows) {
        const id: ObjectID = ObjectID.generate();

        await insert("TeamPermission", {
          _id: id,
          projectId: projectId,
          teamId: teamId,
          permission: row.permission,
          isBlockPermission: Boolean(row.isBlock),
          ...(row.isBlock ? {} : { scope: row.scope || PermissionScope.All }),
          version: 1,
        });

        for (const labelId of row.labelIds || []) {
          await insert("TeamPermissionLabel", {
            teamPermissionId: id,
            labelId: labelId,
          });
        }
      }

      UserPermissionUtil.clearL1Cache();
      capturedProps = null;

      const answer: SentRequest = await server.request(
        "GET",
        "/api/test/reader-props",
      );

      expect(answer.status).toBe(200);
      expect(capturedProps).not.toBeNull();

      return capturedProps!;
    };

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["RELATION_READS_WEIGH_RECORDS_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["RELATION_READS_WEIGH_RECORDS_TEST_DATABASE_PORT"] ||
            "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["RELATION_READS_WEIGH_RECORDS_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        synchronize: false,
        logging: ["query"],
        logger: statementCounter,
        extra: { options: `-c search_path=${schema},public` },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      getJestSpyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      getJestSpyOn(PostgresAppInstance, "getDataSource").mockReturnValue(
        database,
      );

      // The session token names the reader; it is not a signed token here.
      getJestSpyOn(JSONWebToken, "decode").mockImplementation(((
        token: string,
      ): JSONWebTokenData => {
        return {
          userId: new ObjectID(token),
          isMasterAdmin: false,
          isGlobalLogin: true,
        } as JSONWebTokenData;
      }) as never);

      // Permissions are read from the tables every time: nothing is cached.
      getJestSpyOn(GlobalCache, "getJSONObject").mockResolvedValue(
        null as never,
      );
      getJestSpyOn(GlobalCache, "setJSON").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(GlobalCache, "deleteKey").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(UserService, "isUserBlocked").mockResolvedValue(
        false as never,
      );
      getJestSpyOn(UserService, "updateLastActive").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(ProjectService, "updateLastActive").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(ProjectService, "getRequireSsoForLogin").mockResolvedValue(
        false as never,
      );
      getJestSpyOn(ProjectService, "isProjectBlocked").mockResolvedValue(
        false as never,
      );
      getJestSpyOn(
        GlobalConfigService,
        "getRequireSsoForLogin",
      ).mockResolvedValue(false as never);

      for (const service of [
        DataAssetService,
        DataStoreService,
        DataStoreFindingService,
        NetworkDeviceService,
      ] as Array<DatabaseService<BaseModel>>) {
        getJestSpyOn(service, "onTriggerWorkflow").mockResolvedValue(
          undefined as never,
        );
        getJestSpyOn(service, "onTriggerRealtime").mockResolvedValue(
          undefined as never,
        );
      }

      await insert("Project", {
        _id: projectId,
        name: "Acme Payments",
        slug: projectId.toString(),
        version: 1,
      });

      await insert("User", {
        _id: readerId,
        name: "Ana Lima",
        email: `${readerId.toString()}@example.com`,
        slug: readerId.toString(),
        version: 1,
      });

      await insert("Team", {
        _id: teamId,
        projectId: projectId,
        name: "Analysts",
        slug: teamId.toString(),
        version: 1,
      });

      await insert("TeamMember", {
        _id: ObjectID.generate(),
        projectId: projectId,
        teamId: teamId,
        userId: readerId,
        hasAcceptedInvitation: true,
        version: 1,
      });

      await insert("Label", {
        _id: paymentsLabelId,
        projectId: projectId,
        name: "Payments",
        slug: paymentsLabelId.toString(),
        color: "#000000",
        version: 1,
      });

      for (const [id, name, isPayments] of [
        [paymentsAccountId, "Payments account", true],
        [plainAccountId, "Shared account", false],
      ] as Array<[ObjectID, string, boolean]>) {
        await insert("CloudAccount", {
          _id: id,
          projectId: projectId,
          name: name,
          provider: CloudProvider.AWS,
          accountId: `account-of-${name}`,
          resourceCount: isPayments ? 410 : 120,
          version: 1,
        });

        if (isPayments) {
          await insert("CloudAccountLabel", {
            cloudAccountId: id,
            labelId: paymentsLabelId,
          });
        }
      }

      for (const each of STORES) {
        await insert("DataStore", {
          _id: each.id,
          projectId: projectId,
          name: each.name,
          storeKey: `store-${each.name}`,
          kind: DataStoreKind.AwsRdsInstance,
          sensitivity: each.sensitivity,
          riskScore: each.riskScore,
          cloudAccountId:
            each.cloudAccount === "payments"
              ? paymentsAccountId
              : plainAccountId,
          version: 1,
        });

        if (each.isPayments) {
          await insert("DataStoreLabel", {
            dataStoreId: each.id,
            labelId: paymentsLabelId,
          });
        }

        if (each.ownedBy === "reader") {
          await insert("DataStoreOwnerUser", {
            _id: ObjectID.generate(),
            projectId: projectId,
            dataStoreId: each.id,
            userId: readerId,
            version: 1,
          });
        } else if (each.ownedBy === "team") {
          await insert("DataStoreOwnerTeam", {
            _id: ObjectID.generate(),
            projectId: projectId,
            dataStoreId: each.id,
            teamId: teamId,
            version: 1,
          });
        }

        await insert("DataAsset", {
          _id: each.assetId,
          projectId: projectId,
          dataStoreId: each.id,
          assetKey: `asset-${each.name}`,
          name: `${each.name}.customers`,
          version: 1,
        });

        await insert("DataSecurityScan", {
          _id: each.scanId,
          projectId: projectId,
          dataStoreId: each.id,
          kind: "Content",
          status: "Finished",
          rowsRead: each.rowsRead,
          version: 1,
        });

        await insert("DataStoreFinding", {
          _id: each.findingId,
          projectId: projectId,
          dataStoreId: each.id,
          lastScanId: each.scanId,
          findingKey: `finding-${each.name}`,
          dataTypeId: "email-address",
          location: `${each.name}.customers.email`,
          version: 1,
        });
      }

      for (const [id, name, isPayments] of [
        [paymentsProbeId, "Payments probe", true],
        [plainProbeId, "Frankfurt", false],
      ] as Array<[ObjectID, string, boolean]>) {
        await insert("Probe", {
          _id: id,
          projectId: projectId,
          name: name,
          slug: id.toString(),
          key: ObjectID.generate().toString(),
          probeVersion: "1.0.0",
          snmpTrapReceiver: JSON.stringify({
            isEnabled: true,
            port: 162,
            refusedTraps: [{ sourceAddress: `${name}-source` }],
          }),
          version: 1,
        });

        if (isPayments) {
          await insert("ProbeLabel", {
            probeId: id,
            labelId: paymentsLabelId,
          });
        }
      }

      for (const [id, name, probeId] of [
        [paymentsDeviceId, "pay-sw-1", paymentsProbeId],
        [plainDeviceId, "core-sw-1", plainProbeId],
      ] as Array<[ObjectID, string, ObjectID]>) {
        await insert("NetworkDevice", {
          _id: id,
          projectId: projectId,
          name: name,
          hostname: `${name}.example.com`,
          slug: id.toString(),
          probeId: probeId,
          version: 1,
        });
      }

      // The reader's session, as the browser's cookie carries it.
      const session: ExpressRouter =
        express.Router() as unknown as ExpressRouter;

      session.use(
        (req: ExpressRequest, _res: ExpressResponse, next: NextFunction) => {
          req.headers["authorization"] = `Bearer ${readerId.toString()}`;
          req.headers["tenantid"] = projectId.toString();
          next();
        },
      );

      const props: ExpressRouter = express.Router() as unknown as ExpressRouter;

      props.get(
        "/test/reader-props",
        UserMiddleware.getUserMiddleware,
        async (req: ExpressRequest, res: ExpressResponse) => {
          capturedProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);
          res.status(200).json({});
        },
      );

      server = new DashboardRequestsOverHttp();
      await server.start([session, props]);
    });

    afterAll(async () => {
      await server?.stop();
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    const PAYMENTS: Array<ObjectID> = [paymentsLabelId];

    // Every reader reads the data assets: Data Observability's Viewer.
    const VIEWER: PermissionRow = {
      permission: Permission.Viewer,
      scope: PermissionScope.All,
    };

    const READERS: Record<string, Array<PermissionRow>> = {
      "Security Viewer over the project": [
        VIEWER,
        { permission: Permission.SecurityViewer, scope: PermissionScope.All },
      ],
      "Security Viewer on Payments": [
        VIEWER,
        {
          permission: Permission.SecurityViewer,
          scope: PermissionScope.Labels,
          labelIds: PAYMENTS,
        },
      ],
      "Security Viewer of what the team owns": [
        VIEWER,
        {
          permission: Permission.SecurityViewer,
          scope: PermissionScope.Owned,
        },
      ],
      "Security Viewer, blocked on Payments": [
        VIEWER,
        { permission: Permission.SecurityViewer, scope: PermissionScope.All },
        {
          permission: Permission.SecurityViewer,
          isBlock: true,
          labelIds: PAYMENTS,
        },
      ],
    };

    // Each data asset, by its store's name, with what it read of the store.
    const readAssets: (data: {
      props: DatabaseCommonInteractionProps;
      query?: Dictionary<unknown>;
      sort?: Dictionary<unknown>;
    }) => Promise<Dictionary<unknown>> = async (data: {
      props: DatabaseCommonInteractionProps;
      query?: Dictionary<unknown>;
      sort?: Dictionary<unknown>;
    }): Promise<Dictionary<unknown>> => {
      const assets: Array<DataAsset> = await DataAssetService.findBy({
        query: (data.query || {}) as never,
        select: {
          name: true,
          dataStore: {
            _id: true,
            name: true,
            sensitivity: true,
            riskScore: true,
          },
        } as never,
        ...(data.sort ? { sort: data.sort as never } : {}),
        skip: 0,
        limit: 50,
        props: data.props,
      });

      const read: Dictionary<unknown> = {};

      for (const asset of assets) {
        read[asset.dataStore?.name || ""] = {
          sensitivity: asset.dataStore?.sensitivity ?? null,
          riskScore: asset.dataStore?.riskScore ?? null,
        };
      }

      return read;
    };

    // What a store's facts read as, for each store whose facts the reader reads.
    const factsOf: (names: Array<string>) => Dictionary<unknown> = (
      names: Array<string>,
    ): Dictionary<unknown> => {
      const facts: Dictionary<unknown> = {};

      for (const each of STORES) {
        facts[each.name] = names.includes(each.name)
          ? { sensitivity: each.sensitivity, riskScore: each.riskScore }
          : { sensitivity: null, riskScore: null };
      }

      return facts;
    };

    describe("a select through a relation", () => {
      test("over the whole project: every store's facts, as before", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs(
          READERS["Security Viewer over the project"]!,
        );

        expect(await readAssets({ props: props })).toEqual(
          factsOf(["payments-db", "orders-db", "hr-db", "archive-db"]),
        );
      });

      test("limited to Payments: the facts of the Payments store alone", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs(
          READERS["Security Viewer on Payments"]!,
        );

        expect(await readAssets({ props: props })).toEqual(
          factsOf(["payments-db"]),
        );
      });

      test("scoped to Owned: the facts of the stores the reader or the team owns, and no other", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs(
          READERS["Security Viewer of what the team owns"]!,
        );

        expect(await readAssets({ props: props })).toEqual(
          factsOf(["orders-db", "hr-db"]),
        );
      });

      test("blocked on Payments: every store's facts but the Payments store's", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs(
          READERS["Security Viewer, blocked on Payments"]!,
        );

        expect(await readAssets({ props: props })).toEqual(
          factsOf(["orders-db", "hr-db", "archive-db"]),
        );
      });

      test("a store's name, the relation's own, is read whatever the reach", async () => {
        for (const rows of Object.values(READERS)) {
          const read: Dictionary<unknown> = await readAssets({
            props: await signInAs(rows),
          });

          expect(Object.keys(read).sort()).toEqual(
            ["archive-db", "hr-db", "orders-db", "payments-db"].sort(),
          );
        }
      });

      test("a scan, which carries no labels of its own, is weighed by the store it names", async () => {
        // Every finding, through Read Data Store Finding; scans through Security Viewer on Payments.
        const props: DatabaseCommonInteractionProps = await signInAs([
          {
            permission: Permission.ReadDataStoreFinding,
            scope: PermissionScope.All,
          },
          {
            permission: Permission.SecurityViewer,
            scope: PermissionScope.Labels,
            labelIds: PAYMENTS,
          },
        ]);

        const findings: Array<DataStoreFinding> =
          await DataStoreFindingService.findBy({
            query: {},
            select: {
              location: true,
              lastScan: { _id: true, rowsRead: true },
            } as never,
            skip: 0,
            limit: 50,
            props: props,
          });

        const rowsRead: Dictionary<unknown> = {};

        for (const finding of findings) {
          rowsRead[finding.location || ""] = finding.lastScan?.rowsRead ?? null;
        }

        expect(rowsRead).toEqual({
          "payments-db.customers.email": 9100,
          "orders-db.customers.email": null,
          "hr-db.customers.email": null,
          "archive-db.customers.email": null,
        });
      });

      test("a probe's trap report, through a network device, is left out of the probe a block takes away", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs([
          {
            permission: Permission.ReadNetworkDevice,
            scope: PermissionScope.All,
          },
          {
            permission: Permission.ReadProjectProbe,
            scope: PermissionScope.All,
          },
          {
            permission: Permission.ReadProjectProbe,
            isBlock: true,
            labelIds: PAYMENTS,
          },
        ]);

        const devices: Array<NetworkDevice> = await NetworkDeviceService.findBy(
          {
            query: {},
            select: {
              name: true,
              probe: { _id: true, name: true, snmpTrapReceiver: true },
            },
            skip: 0,
            limit: 50,
            props: props,
          },
        );

        const reports: Dictionary<unknown> = {};

        for (const device of devices) {
          reports[device.name || ""] = device.probe?.snmpTrapReceiver
            ? "read"
            : "left out";
        }

        expect(reports).toEqual({
          "pay-sw-1": "left out",
          "core-sw-1": "read",
        });
      });

      test("a cloud account's id, through a data store, is left out of the account a block takes away", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs([
          VIEWER,
          { permission: Permission.SecurityViewer, scope: PermissionScope.All },
          { permission: Permission.Viewer, isBlock: true, labelIds: PAYMENTS },
        ]);

        const stores: Array<DataStore> = await DataStoreService.findBy({
          query: {},
          select: {
            name: true,
            cloudAccount: { _id: true, name: true, accountId: true },
          } as never,
          skip: 0,
          limit: 50,
          props: props,
        });

        const accounts: Dictionary<unknown> = {};

        for (const each of stores) {
          accounts[each.name || ""] = each.cloudAccount?.accountId ?? null;
        }

        expect(accounts).toEqual({
          "payments-db": null,
          "orders-db": "account-of-Shared account",
          "hr-db": "account-of-Shared account",
          "archive-db": "account-of-Shared account",
        });
      });
    });

    describe("a filter through a relation", () => {
      // The stores whose data assets a filter by a store's risk score finds.
      const storesMatching: (
        props: DatabaseCommonInteractionProps,
        riskScore: number,
      ) => Promise<Array<string>> = async (
        props: DatabaseCommonInteractionProps,
        riskScore: number,
      ): Promise<Array<string>> => {
        return Object.keys(
          await readAssets({
            props: props,
            query: { dataStore: { riskScore: riskScore } },
          }),
        );
      };

      test("over the whole project: finds the asset of any store, as before", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs(
          READERS["Security Viewer over the project"]!,
        );

        for (const each of STORES) {
          expect(await storesMatching(props, each.riskScore)).toEqual([
            each.name,
          ]);
        }
      });

      test("scoped to Owned: finds only through the stores the reader or the team owns", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs(
          READERS["Security Viewer of what the team owns"]!,
        );

        expect(
          await storesMatching(props, storeNamed("orders-db").riskScore),
        ).toEqual(["orders-db"]);
        expect(
          await storesMatching(props, storeNamed("hr-db").riskScore),
        ).toEqual(["hr-db"]);
        // A guess at a store's risk score outside the reach is answered as no match.
        expect(
          await storesMatching(props, storeNamed("archive-db").riskScore),
        ).toEqual([]);
        expect(
          await storesMatching(props, storeNamed("payments-db").riskScore),
        ).toEqual([]);
      });

      test("limited to Payments: finds only through the Payments store", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs(
          READERS["Security Viewer on Payments"]!,
        );

        expect(
          await storesMatching(props, storeNamed("payments-db").riskScore),
        ).toEqual(["payments-db"]);
        expect(
          await storesMatching(props, storeNamed("archive-db").riskScore),
        ).toEqual([]);
      });

      test("blocked on Payments: finds through every store but the Payments one", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs(
          READERS["Security Viewer, blocked on Payments"]!,
        );

        expect(
          await storesMatching(props, storeNamed("archive-db").riskScore),
        ).toEqual(["archive-db"]);
        expect(
          await storesMatching(props, storeNamed("payments-db").riskScore),
        ).toEqual([]);
      });

      test("a filter through a scan, which carries no labels of its own, finds only through the scans of the reader's stores", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs([
          {
            permission: Permission.ReadDataStoreFinding,
            scope: PermissionScope.All,
          },
          {
            permission: Permission.SecurityViewer,
            scope: PermissionScope.Labels,
            labelIds: PAYMENTS,
          },
        ]);

        const locationsOf: (
          rowsRead: number,
        ) => Promise<Array<string>> = async (
          rowsRead: number,
        ): Promise<Array<string>> => {
          return (
            await DataStoreFindingService.findBy({
              query: { lastScan: { rowsRead: rowsRead } } as never,
              select: { location: true },
              skip: 0,
              limit: 50,
              props: props,
            })
          ).map((finding: DataStoreFinding): string => {
            return finding.location || "";
          });
        };

        expect(await locationsOf(9100)).toEqual([
          "payments-db.customers.email",
        ]);
        expect(await locationsOf(3300)).toEqual([]);
      });

      test("a count is narrowed the same way", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs(
          READERS["Security Viewer of what the team owns"]!,
        );

        const count: (riskScore: number) => Promise<number> = async (
          riskScore: number,
        ): Promise<number> => {
          return (
            await DataAssetService.countBy({
              query: { dataStore: { riskScore: riskScore } } as never,
              props: props,
            })
          ).toNumber();
        };

        expect(await count(storeNamed("orders-db").riskScore)).toBe(1);
        expect(await count(storeNamed("archive-db").riskScore)).toBe(0);
      });
    });

    describe("an order through a relation", () => {
      const BY_RISK: Dictionary<unknown> = {
        dataStore: { riskScore: SortOrder.Descending },
      };

      test("over the whole project: ordered by every store's risk score, as before", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs(
          READERS["Security Viewer over the project"]!,
        );

        expect(
          Object.keys(await readAssets({ props: props, sort: BY_RISK })),
        ).toEqual(["payments-db", "orders-db", "hr-db", "archive-db"]);
      });

      test("scoped to Owned: refused while a row names a store outside the reach, saying why", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs(
          READERS["Security Viewer of what the team owns"]!,
        );

        // The refusal as the rule writes it, not a copy of its words.
        await expect(
          readAssets({ props: props, sort: BY_RISK }),
        ).rejects.toThrow(
          ColumnRefusalMessage.getRelationSortOutsideReachRefusal({
            column: "riskScore",
            relatedModelName: new DataStore().singularName || "",
            relatedModelPluralName: new DataStore().pluralName || "",
            relationColumn: "dataStore",
          }),
        );
      });

      test("scoped to Owned: ordered as asked when every row names a store in the reach", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs(
          READERS["Security Viewer of what the team owns"]!,
        );

        expect(
          Object.keys(
            await readAssets({
              props: props,
              query: {
                dataStoreId: QueryHelper.any([
                  storeNamed("hr-db").id,
                  storeNamed("orders-db").id,
                ]),
              },
              sort: BY_RISK,
            }),
          ),
        ).toEqual(["orders-db", "hr-db"]);
      });
    });

    describe("what a list that reads a relation costs, in statements", () => {
      // The statements one read of the data assets runs, with `dataStore` read as asked.
      const statementsOf: (data: {
        props: DatabaseCommonInteractionProps;
        dataStore: Dictionary<boolean>;
      }) => Promise<number> = async (data: {
        props: DatabaseCommonInteractionProps;
        dataStore: Dictionary<boolean>;
      }): Promise<number> => {
        statementsRun = 0;

        await DataAssetService.findBy({
          query: {},
          select: { name: true, dataStore: data.dataStore } as never,
          skip: 0,
          limit: 100,
          props: data.props,
        });

        return statementsRun;
      };

      const FACTS: Dictionary<boolean> = {
        _id: true,
        name: true,
        sensitivity: true,
        riskScore: true,
      };

      // Each store's name alone: a label every reader reads, weighed by nothing.
      const NAME_ONLY: Dictionary<boolean> = { _id: true, name: true };

      test("over the whole project, a store's facts cost nothing beyond its name, as before", async () => {
        const props: DatabaseCommonInteractionProps = await signInAs(
          READERS["Security Viewer over the project"]!,
        );

        expect(await statementsOf({ props: props, dataStore: FACTS })).toBe(
          await statementsOf({ props: props, dataStore: NAME_ONLY }),
        );
      });

      test("a reader whose reach narrows costs one lookup of the related records, Owned included", async () => {
        const extra: Dictionary<number> = {};

        for (const name of [
          "Security Viewer on Payments",
          "Security Viewer, blocked on Payments",
          "Security Viewer of what the team owns",
        ]) {
          const props: DatabaseCommonInteractionProps = await signInAs(
            READERS[name]!,
          );

          extra[name] =
            (await statementsOf({ props: props, dataStore: FACTS })) -
            (await statementsOf({ props: props, dataStore: NAME_ONLY }));
        }

        expect(extra).toEqual({
          "Security Viewer on Payments": 1,
          "Security Viewer, blocked on Payments": 1,
          /*
           * Who owns the stores - the reader's own and their team's - is
           * read in that lookup's own statement (#12191), no longer by two
           * reads of the owner tables before it.
           */
          "Security Viewer of what the team owns": 1,
        });
      });
    });

    describeMeasure("what a list that reads a relation costs", () => {
      test("the median of each reader's reads, printed", async () => {
        const MORE_ASSETS: number = 400;

        for (let index: number = 0; index < MORE_ASSETS; index++) {
          const each: StoreFixture = STORES[index % STORES.length]!;

          await insert("DataAsset", {
            _id: ObjectID.generate(),
            projectId: projectId,
            dataStoreId: each.id,
            assetKey: `asset-${each.name}-${index}`,
            name: `${each.name}.table_${index}`,
            version: 1,
          });
        }

        const timings: Dictionary<number> = {};

        for (const [name, rows] of Object.entries(READERS)) {
          const props: DatabaseCommonInteractionProps = await signInAs(rows);
          const took: Array<number> = [];

          for (let run: number = 0; run < 25; run++) {
            const startedAt: number = performance.now();

            await DataAssetService.findBy({
              query: {},
              select: {
                name: true,
                dataStore: {
                  _id: true,
                  name: true,
                  sensitivity: true,
                  riskScore: true,
                },
              } as never,
              skip: 0,
              limit: 100,
              props: props,
            });

            took.push(performance.now() - startedAt);
          }

          took.sort((a: number, b: number): number => {
            return a - b;
          });

          timings[name] =
            Math.round(took[Math.floor(took.length / 2)]! * 10) / 10;
        }

        // eslint-disable-next-line no-console
        console.log(
          `A page of 100 data assets with their stores' facts, median of 25 reads (ms): ${JSON.stringify(timings)}`,
        );

        expect(Object.keys(timings).length).toBe(Object.keys(READERS).length);
      });
    });
  },
);
