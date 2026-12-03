import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import { createClient, ClickHouseClient } from "@clickhouse/client";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ChangeEvent from "../../../Models/AnalyticsModels/ChangeEvent";
import Alert from "../../../Models/DatabaseModels/Alert";
import DataAlert from "../../../Models/DatabaseModels/DataAlert";
import DataAssetUsage from "../../../Models/DatabaseModels/DataAssetUsage";
import ClickhouseDatabase from "../../../Server/Infrastructure/ClickhouseDatabase";
import AlertService from "../../../Server/Services/AlertService";
import ChangeEventService from "../../../Server/Services/ChangeEventService";
import DataAlertService from "../../../Server/Services/DataAlertService";
import DataAssetFeedService from "../../../Server/Services/DataAssetFeedService";
import DataAssetLineageService from "../../../Server/Services/DataAssetLineageService";
import DataAssetOwnerTeamService from "../../../Server/Services/DataAssetOwnerTeamService";
import DataAssetOwnerUserService from "../../../Server/Services/DataAssetOwnerUserService";
import DataAssetService from "../../../Server/Services/DataAssetService";
import DataAssetUsageService from "../../../Server/Services/DataAssetUsageService";
import DataStoreService from "../../../Server/Services/DataStoreService";
import DatabaseServerService from "../../../Server/Services/DatabaseServerService";
import HostOwnerTeamService from "../../../Server/Services/HostOwnerTeamService";
import HostOwnerUserService from "../../../Server/Services/HostOwnerUserService";
import HostService from "../../../Server/Services/HostService";
import CloudResourceOwnerTeamService from "../../../Server/Services/CloudResourceOwnerTeamService";
import CloudResourceOwnerUserService from "../../../Server/Services/CloudResourceOwnerUserService";
import MonitorService from "../../../Server/Services/MonitorService";
import NetworkDeviceService from "../../../Server/Services/NetworkDeviceService";
import SecurityCaseService from "../../../Server/Services/SecurityCaseService";
import ServiceOwnerTeamService from "../../../Server/Services/ServiceOwnerTeamService";
import ServiceOwnerUserService from "../../../Server/Services/ServiceOwnerUserService";
import AnalyticsModelPermission from "../../../Server/Types/AnalyticsDatabase/ModelPermission";
import PostgresQueryHelper from "../../../Server/Types/Database/QueryHelper";
import ModelPermission from "../../../Server/Types/Database/Permissions/Index";
import { getClickhouseDatabaseName } from "../../../Server/Utils/AnalyticsDatabase/ClusterConfig";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import DataTableDashboards from "../../../Server/Utils/DataObservability/Bi/DataTableDashboards";
import DataAlertExplanationReader from "../../../Server/Utils/DataObservability/DataAlertExplanation";
import DataTableErrors from "../../../Server/Utils/DataObservability/DataTableErrors";
import logger from "../../../Server/Utils/Logger";
import SecurityCaseDataAtRisk from "../../../Server/Utils/SecurityCase/Context/SecurityCaseDataAtRisk";
import SecurityCaseImpact from "../../../Server/Utils/SecurityCase/Context/SecurityCaseImpact";
import SecurityConnections from "../../../Server/Utils/SecurityEvent/Connections/SecurityConnections";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import Includes from "../../../Types/BaseDatabase/Includes";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import {
  DataAlertCauseKind,
  DataAlertExplanation,
  DataAlertLikelyCause,
} from "../../../Types/DataObservability/DataAlertFeedback";
import { DataAssetAccessKind } from "../../../Types/DataObservability/DataAssetUsage";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  SecurityCaseImpactJson,
  SecurityCaseImpactRecordJson,
} from "../../../Types/SecurityCase/SecurityCaseContext";
import {
  SecurityConnectedResourceJson,
  SecurityConnectionCertainty,
  SecurityConnectionKind,
} from "../../../Types/SecurityCase/SecurityConnection";
import { SecurityEntityType } from "../../../Types/SecurityCase/SecurityEntity";

/*
 * THE CHANGES READ BESIDE A SECURITY CASE AND A DATA ALERT, IN A REAL
 * CLICKHOUSE (#12542).
 *
 * A case's Impact read the changes of the records it names - and a data
 * alert's investigation and likely causes the deploys of the services
 * writing its table - with Postgres's QueryHelper.any, a TypeORM operator
 * the ClickHouse client could not write into the request ("TypeError:
 * Cannot convert a Symbol value to a string"). The Impact said every time
 * that the changes could not be read; a data alert never knew of a deploy.
 *
 * Here, against the change table the model builds, with the rows as the
 * product writes them and the real client sending each read:
 *
 *  - a case's Impact names each record's last change: a service's and a
 *    host's by their ids, a cloud resource's by the attribute naming it -
 *    and the read finds nothing outside the case's project, records or
 *    window;
 *  - a data alert's likely causes are the deploys of the services seen
 *    writing its table, in the day before it and the hour after;
 *  - a Postgres operator is refused before a read is sent, naming the
 *    column, and nothing reaches the server.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -p 127.0.0.1:8193:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 * then TEST_CLICKHOUSE_URL=http://default:test@localhost:8193 npx jest <this file>.
 * The suite creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `change_reads_${process.pid}_${Date.now()}`;
// The database the product's statements name, swapped for this suite's own.
const defaultDatabase: string = getClickhouseDatabaseName();

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012542",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012543",
);
const CASE_ID: ObjectID = new ObjectID("0192f1a0-0000-7000-8000-0000000c0001");
const ALERT_ID: ObjectID = new ObjectID("0192f1a0-0000-7000-8000-0000000a0001");
const SERVICE_ID: string = "0192f1a0-0000-7000-8000-0000000d0001";
const HOST_ID: string = "0192f1a0-0000-7000-8000-0000000d0002";
const CLOUD_ID: string = "0192f1a0-0000-7000-8000-0000000d0003";
const OTHER_SERVICE_ID: string = "0192f1a0-0000-7000-8000-0000000d0004";

// The case was first detected at 06:00, and is read at noon.
const FIRST: Date = new Date("2026-11-20T06:00:00.000Z");
const NOW: Date = new Date("2026-11-20T12:00:00.000Z");
const HOUR: number = 60 * 60 * 1000;

const READER: DatabaseCommonInteractionProps = {
  userId: new ObjectID("0192f1a0-0000-7000-8000-0000000e0001"),
  tenantId: PROJECT_ID,
};

type ChangeRow =
  | "serviceDeploy"
  | "serviceOlderDeploy"
  | "serviceBeforeTheLookback"
  | "hostChange"
  | "otherServiceDeploy"
  | "otherProjectDeploy"
  | "cloudChange";

// The rows: each change's id, then where it falls.
const CHANGE: Readonly<Record<ChangeRow, string>> = {
  serviceDeploy: "0192f1a0-0000-7000-8000-0000000f0001",
  serviceOlderDeploy: "0192f1a0-0000-7000-8000-0000000f0002",
  serviceBeforeTheLookback: "0192f1a0-0000-7000-8000-0000000f0003",
  hostChange: "0192f1a0-0000-7000-8000-0000000f0004",
  otherServiceDeploy: "0192f1a0-0000-7000-8000-0000000f0005",
  otherProjectDeploy: "0192f1a0-0000-7000-8000-0000000f0006",
  cloudChange: "0192f1a0-0000-7000-8000-0000000f0007",
};

let client: ClickHouseClient;

interface SentRead {
  statement: Statement;
  // The ids of the rows ClickHouse answered it with, sorted.
  ids: Array<string>;
}

// Each read sent, in the order it was sent.
const sent: Array<SentRead> = [];

function answeredIds(): Array<Array<string>> {
  return sent.map((read: SentRead): Array<string> => {
    return read.ids;
  });
}

// ClickHouse's own DateTime64(9) text, in UTC.
function clickhouseTime(date: Date): string {
  return `${date.toISOString().replace("T", " ").replace("Z", "")}000000`;
}

function changeRow(data: {
  id: string;
  projectId?: ObjectID;
  primaryEntityId: string;
  primaryEntityType: string;
  at: Date;
  eventType: string;
  title: string;
  attributes?: Record<string, string>;
}): JSONObject {
  const attributes: Record<string, string> = data.attributes || {};

  return {
    _id: data.id,
    projectId: (data.projectId || PROJECT_ID).toString(),
    primaryEntityId: data.primaryEntityId,
    primaryEntityType: data.primaryEntityType,
    time: clickhouseTime(data.at),
    eventType: data.eventType,
    title: data.title,
    description: "",
    attributes,
    attributeKeys: Object.keys(attributes),
    // Kept: the read leaves out rows past their retention.
    retentionDate: clickhouseTime(new Date(Date.now() + 30 * 24 * HOUR)).slice(
      0,
      19,
    ),
    createdAt: clickhouseTime(data.at).slice(0, 19),
    updatedAt: clickhouseTime(data.at).slice(0, 19),
  };
}

async function run(statement: Statement): Promise<Array<JSONObject>> {
  const result: { json: () => Promise<unknown> } = await client.query({
    query: statement.query.split(`${defaultDatabase}.`).join(`${database}.`),
    query_params: Object.fromEntries(
      Object.entries(statement.query_params).map(
        ([key, value]: [string, unknown]): [string, unknown] => {
          return [key, value === defaultDatabase ? database : value];
        },
      ),
    ),
    format: "JSON",
  });

  return ((await result.json()) as { data: Array<JSONObject> }).data;
}

function connectedResource(
  kind: SecurityConnectionKind,
  id: string,
  name: string,
): SecurityConnectedResourceJson {
  return {
    kind,
    id,
    name,
    certainty: SecurityConnectionCertainty.Exact,
    matches: [],
    activeIncidents: { count: 0, items: [] },
    activeAlerts: { count: 0, items: [] },
    monitors: { count: 0, items: [] },
    recentChanges: [],
  };
}

function recordOf(
  json: SecurityCaseImpactJson,
  kind: SecurityConnectionKind,
): SecurityCaseImpactRecordJson {
  return json.records.find((record: SecurityCaseImpactRecordJson): boolean => {
    return record.kind === kind;
  })!;
}

integration(
  "the changes read beside a case and a data alert, in a real ClickHouse",
  () => {
    beforeAll(async (): Promise<void> => {
      // The real ClickHouse HTTP client needs Node timers with unref().
      jest.spyOn(globalThis, "setTimeout").mockImplementation(nodeSetTimeout);
      jest
        .spyOn(globalThis, "clearTimeout")
        .mockImplementation(nodeClearTimeout);

      const url: URL = new URL(endpoint!);

      if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
        throw new Error(
          "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
        );
      }

      // The credentials the URL names, as CI writes it; else config.env's.
      client = createClient({
        url: `${url.protocol}//${url.host}`,
        username:
          decodeURIComponent(url.username) ||
          process.env["CLICKHOUSE_USER"] ||
          "default",
        password: url.username
          ? decodeURIComponent(url.password)
          : process.env["CLICKHOUSE_PASSWORD"] || "",
        request_timeout: 300000,
      });

      await client.command({ query: `CREATE DATABASE ${database}` });

      // The change table with the model's own columns and keys.
      const model: ChangeEvent = new ChangeEvent();
      const columns: Statement = new StatementGenerator<ChangeEvent>({
        modelType: ChangeEvent,
        database: {
          getDatasourceOptions: (): { database: string } => {
            return { database };
          },
        } as unknown as ClickhouseDatabase,
      }).toColumnsCreateStatement(model.tableColumns);

      await client.command({
        query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
        query_params: columns.query_params,
      });

      await client.insert({
        table: `${database}.${model.tableName}`,
        format: "JSONEachRow",
        values: [
          // The case's service: a deploy two hours before the first detection, and one three days before.
          changeRow({
            id: CHANGE.serviceDeploy,
            primaryEntityId: SERVICE_ID,
            primaryEntityType: "Service",
            at: new Date(FIRST.getTime() - 2 * HOUR),
            eventType: "deployment",
            title: "orders-api v1.4.2",
            attributes: { "service.version": "v1.4.2" },
          }),
          changeRow({
            id: CHANGE.serviceOlderDeploy,
            primaryEntityId: SERVICE_ID,
            primaryEntityType: "Service",
            at: new Date(FIRST.getTime() - 72 * HOUR),
            eventType: "deployment",
            title: "orders-api v1.4.1",
            attributes: { "service.version": "v1.4.1" },
          }),
          // Ten days before: past the week the Impact looks back.
          changeRow({
            id: CHANGE.serviceBeforeTheLookback,
            primaryEntityId: SERVICE_ID,
            primaryEntityType: "Service",
            at: new Date(FIRST.getTime() - 240 * HOUR),
            eventType: "deployment",
            title: "orders-api v1.3.0",
          }),
          // The case's host.
          changeRow({
            id: CHANGE.hostChange,
            primaryEntityId: HOST_ID,
            primaryEntityType: "Host",
            at: new Date(FIRST.getTime() - HOUR),
            eventType: "config-change",
            title: "kernel 6.8.0-49",
          }),
          // A service the case does not name, which writes the data alert's table.
          changeRow({
            id: CHANGE.otherServiceDeploy,
            primaryEntityId: OTHER_SERVICE_ID,
            primaryEntityType: "Service",
            at: new Date(FIRST.getTime() - HOUR / 2),
            eventType: "deployment",
            title: "billing-worker v7",
          }),
          // The case's service's id, in another project.
          changeRow({
            id: CHANGE.otherProjectDeploy,
            projectId: OTHER_PROJECT_ID,
            primaryEntityId: SERVICE_ID,
            primaryEntityType: "Service",
            at: new Date(FIRST.getTime() - HOUR / 3),
            eventType: "deployment",
            title: "another project's deploy",
          }),
          // A cloud resource's change, as CloudChangeRecorder writes it: named by its attribute.
          changeRow({
            id: CHANGE.cloudChange,
            primaryEntityId: "",
            primaryEntityType: "",
            at: new Date(FIRST.getTime() - 45 * 60 * 1000),
            eventType: "cloud-change",
            title: "Failed: DeleteLoadBalancer on checkout-alb",
            attributes: {
              "oneuptime.change.source": "cloud",
              "oneuptime.cloud.operation": "DeleteLoadBalancer",
              "oneuptime.change.status": "failed",
              "oneuptime.cloud.resource_name": "checkout-alb",
              "oneuptime.resource.type": "CloudResource",
              "oneuptime.resource.id": CLOUD_ID,
            },
          }),
        ],
      });
    });

    beforeEach((): void => {
      sent.length = 0;

      // Each read the product makes, sent by the real client to this suite's database.
      jest.spyOn(ChangeEventService, "executeQuery").mockImplementation((async (
        statement: Statement | string,
      ): Promise<unknown> => {
        const read: SentRead = { statement: statement as Statement, ids: [] };

        sent.push(read);

        const data: Array<JSONObject> = await run(read.statement);

        read.ids = data
          .map((row: JSONObject): string => {
            return String(row["_id"]);
          })
          .sort();

        return {
          json: (): Promise<unknown> => {
            return Promise.resolve({ data });
          },
        };
      }) as never);
      // The reader may read changes: who may read them is not what this suite reads.
      jest
        .spyOn(AnalyticsModelPermission, "checkReadPermission")
        .mockImplementation((async (
          _modelType: unknown,
          query: unknown,
          select: unknown,
        ): Promise<unknown> => {
          return { query, select };
        }) as never);
      jest.spyOn(logger, "error").mockImplementation((): void => {});
    });

    afterAll(async (): Promise<void> => {
      // Closed while the client still has Node's timers to close with.
      if (client) {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
        await client.close();
      }

      jest.restoreAllMocks();
    });

    test("a case's Impact names each record's last change, and reads nothing outside the case", async () => {
      // A case naming a service, a host and a cloud resource; no address, so no flow is read.
      jest.spyOn(SecurityCaseService, "findOneBy").mockResolvedValue({
        _id: CASE_ID.toString(),
        id: CASE_ID,
        projectId: PROJECT_ID,
        entities: [{ type: SecurityEntityType.Host, value: "web-1" }],
        createdAt: FIRST,
        firstDetectedAt: FIRST,
        lastDetectedAt: new Date(FIRST.getTime() + HOUR),
      } as never);
      jest.spyOn(SecurityConnections, "forCase").mockResolvedValue({
        windowStart: FIRST.toISOString(),
        windowEnd: NOW.toISOString(),
        resources: [
          connectedResource(
            SecurityConnectionKind.Service,
            SERVICE_ID,
            "orders-api",
          ),
          connectedResource(SecurityConnectionKind.Host, HOST_ID, "web-1"),
          connectedResource(
            SecurityConnectionKind.CloudResource,
            CLOUD_ID,
            "checkout-alb",
          ),
        ],
        hasMoreResources: false,
        unmatched: [],
        unreadableKinds: [],
        failedKinds: [],
      });
      jest
        .spyOn(ModelPermission, "checkReadQueryPermission")
        .mockResolvedValue({} as never);

      // No record has an owner here.
      jest.spyOn(ServiceOwnerTeamService, "findBy").mockResolvedValue([]);
      jest.spyOn(ServiceOwnerUserService, "findBy").mockResolvedValue([]);
      jest.spyOn(HostOwnerTeamService, "findBy").mockResolvedValue([]);
      jest.spyOn(HostOwnerUserService, "findBy").mockResolvedValue([]);
      jest.spyOn(CloudResourceOwnerTeamService, "findBy").mockResolvedValue([]);
      jest.spyOn(CloudResourceOwnerUserService, "findBy").mockResolvedValue([]);

      jest.spyOn(MonitorService, "findBy").mockResolvedValue([]);
      jest.spyOn(HostService, "findBy").mockResolvedValue([]);
      jest.spyOn(NetworkDeviceService, "findBy").mockResolvedValue([]);
      jest.spyOn(SecurityCaseDataAtRisk, "read").mockResolvedValue({
        stores: [],
        identities: [],
        hasMoreStores: false,
      });

      const json: SecurityCaseImpactJson | null =
        await SecurityCaseImpact.build({
          projectId: PROJECT_ID,
          securityCaseId: CASE_ID,
          props: READER,
          now: NOW,
        });

      expect(json).not.toBeNull();
      // Read: before #12542 the Changes failed here, for every case.
      expect(json!.failedSources).toEqual([]);
      expect(json!.unreadableSources).toEqual([]);
      expect(logger.error).not.toHaveBeenCalled();

      expect(
        recordOf(json!, SecurityConnectionKind.Service).lastChange,
      ).toEqual({
        id: CHANGE.serviceDeploy,
        time: new Date(FIRST.getTime() - 2 * HOUR).toISOString(),
        title: "orders-api v1.4.2",
        eventType: "deployment",
        version: "v1.4.2",
        isBeforeFirstDetection: true,
      });
      expect(recordOf(json!, SecurityConnectionKind.Host).lastChange).toEqual({
        id: CHANGE.hostChange,
        time: new Date(FIRST.getTime() - HOUR).toISOString(),
        title: "kernel 6.8.0-49",
        eventType: "config-change",
        isBeforeFirstDetection: true,
      });
      expect(
        recordOf(json!, SecurityConnectionKind.CloudResource).lastChange,
      ).toEqual({
        id: CHANGE.cloudChange,
        time: new Date(FIRST.getTime() - 45 * 60 * 1000).toISOString(),
        title: "Failed: DeleteLoadBalancer on checkout-alb",
        eventType: "cloud-change",
        cloudChange: {
          operation: "DeleteLoadBalancer",
          resource: "checkout-alb",
          failed: true,
        },
        isBeforeFirstDetection: true,
      });

      /*
       * What ClickHouse answered each read: the records' own changes in the
       * case's project and its week before - not the deploy ten days old,
       * another service's, or another project's - then the cloud resource's
       * by its attribute.
       */
      expect(answeredIds()).toEqual([
        [
          CHANGE.serviceDeploy,
          CHANGE.serviceOlderDeploy,
          CHANGE.hostChange,
        ].sort(),
        [CHANGE.cloudChange],
      ]);
    });

    test("a data alert's likely causes are the deploys of the services writing its table, in its window", async () => {
      const alertedAt: Date = FIRST;
      const row: DataAlert = new DataAlert();
      row.dataAssetId = ObjectID.generate();
      row.dataStoreId = ObjectID.generate();

      const alert: Alert = new Alert();
      alert.createdAt = alertedAt;

      jest.spyOn(DataAlertService, "findOneBy").mockResolvedValue(row);
      jest.spyOn(AlertService, "findOneBy").mockResolvedValue(alert);
      jest.spyOn(DataAssetLineageService, "findBy").mockResolvedValue([]);
      jest.spyOn(DataAssetService, "findOneById").mockResolvedValue(null);
      jest.spyOn(DataAssetService, "findBy").mockResolvedValue([]);
      jest.spyOn(DataAssetOwnerUserService, "findBy").mockResolvedValue([]);
      jest.spyOn(DataAssetOwnerTeamService, "findBy").mockResolvedValue([]);
      jest.spyOn(DataTableDashboards, "find").mockResolvedValue([]);
      jest.spyOn(DataTableErrors, "read").mockResolvedValue({
        services: [],
        exceptions: [],
        logs: [],
      });
      jest.spyOn(DataAssetFeedService, "findBy").mockResolvedValue([]);
      jest.spyOn(DataStoreService, "findOneBy").mockResolvedValue(null);
      jest.spyOn(DatabaseServerService, "findOneBy").mockResolvedValue(null);
      // The services seen writing the table: the case's service, and another.
      jest
        .spyOn(DataAssetUsageService, "findBy")
        .mockImplementation(async (options: unknown): Promise<Array<never>> => {
          const query: { accessKind?: unknown } = (
            options as { query: { accessKind?: unknown } }
          ).query;

          if (query.accessKind !== DataAssetAccessKind.Write) {
            return [];
          }

          return [
            { id: SERVICE_ID, name: "orders-api" },
            { id: OTHER_SERVICE_ID, name: "billing-worker" },
          ].map((writer: { id: string; name: string }): DataAssetUsage => {
            const usage: DataAssetUsage = new DataAssetUsage();
            usage.serviceId = new ObjectID(writer.id);
            usage.serviceName = writer.name;
            usage.callCount = 40;
            usage.errorCount = 0;
            usage.lastSeenAt = alertedAt;
            return usage;
          }) as Array<never>;
        });

      const explanation: DataAlertExplanation | null =
        await DataAlertExplanationReader.read({
          projectId: PROJECT_ID,
          alertId: ALERT_ID,
        });

      // The day before the alert to the hour after: the writers' two deploys, newest first.
      expect(
        explanation!.causes.filter((cause: DataAlertLikelyCause): boolean => {
          return cause.kind === DataAlertCauseKind.Deploy;
        }),
      ).toEqual([
        {
          kind: DataAlertCauseKind.Deploy,
          title: "billing-worker: billing-worker v7",
          at: new Date(FIRST.getTime() - HOUR / 2).toISOString(),
        },
        {
          kind: DataAlertCauseKind.Deploy,
          title: "orders-api: orders-api v1.4.2",
          at: new Date(FIRST.getTime() - 2 * HOUR).toISOString(),
        },
      ]);
      expect(answeredIds()).toEqual([
        [CHANGE.serviceDeploy, CHANGE.otherServiceDeploy].sort(),
      ]);
    });

    test("the writers' read, as the alert's investigation makes it, finds the same deploys", async () => {
      const rows: Array<ChangeEvent> = await ChangeEventService.findBy({
        query: {
          projectId: PROJECT_ID,
          time: new InBetween(
            new Date(FIRST.getTime() - 24 * HOUR),
            new Date(FIRST.getTime() + HOUR),
          ),
          primaryEntityId: new Includes([
            new ObjectID(SERVICE_ID),
            new ObjectID(OTHER_SERVICE_ID),
          ]),
        },
        select: { _id: true, time: true, title: true, primaryEntityId: true },
        limit: 10,
        skip: 0,
        props: { isRoot: true },
      });

      expect(
        rows.map((change: ChangeEvent): string => {
          return change._id!.toString();
        }),
      ).toEqual([CHANGE.otherServiceDeploy, CHANGE.serviceDeploy]);
    });

    test("a Postgres operator is refused before the read is sent, naming its column", async () => {
      const read: Promise<Array<ChangeEvent>> = ChangeEventService.findBy({
        query: {
          projectId: PROJECT_ID,
          primaryEntityId: PostgresQueryHelper.any([new ObjectID(SERVICE_ID)]),
        },
        select: { _id: true },
        limit: 10,
        skip: 0,
        props: { isRoot: true },
      });

      await expect(read).rejects.toThrow(BadDataException);
      await expect(read).rejects.toThrow(/primaryEntityId/);
      // Nothing was sent: it once failed in the client, writing the request.
      expect(sent).toEqual([]);
    });
  },
);
