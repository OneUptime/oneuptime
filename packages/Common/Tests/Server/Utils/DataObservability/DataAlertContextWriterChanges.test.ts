import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Alert from "../../../../Models/DatabaseModels/Alert";
import DataAlert from "../../../../Models/DatabaseModels/DataAlert";
import DataAssetUsage from "../../../../Models/DatabaseModels/DataAssetUsage";
import AlertService from "../../../../Server/Services/AlertService";
import ChangeEventService from "../../../../Server/Services/ChangeEventService";
import DataAlertService from "../../../../Server/Services/DataAlertService";
import DataAssetFeedService from "../../../../Server/Services/DataAssetFeedService";
import DataAssetLineageService from "../../../../Server/Services/DataAssetLineageService";
import DataAssetUsageService from "../../../../Server/Services/DataAssetUsageService";
import AnalyticsModelPermission from "../../../../Server/Types/AnalyticsDatabase/ModelPermission";
import DataAlertContext from "../../../../Server/Utils/DataObservability/DataAlertContext";
import DataAlertLineageReader from "../../../../Server/Utils/DataObservability/DataAlertLineage";
import DataTableAnswerer from "../../../../Server/Utils/DataObservability/DataTableAnswer";
import DataTableLineageReader, {
  DataLineageReadable,
} from "../../../../Server/Utils/DataObservability/DataTableLineage";
import { DataAssetAccessKind } from "../../../../Types/DataObservability/DataAssetUsage";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  AnsweredReads,
  answerReadsOf,
} from "../../../Helpers/ClickhouseRequest";
import { echoStatement } from "../../../Helpers/StatementEcho";

/*
 * WHAT AN INVESTIGATION OF A DATA ALERT IS TOLD OF ITS WRITERS' CHANGES
 * (#12542).
 *
 * The services seen writing the alert's table, and their deploys and
 * other changes from the day before the alert to the hour after, read
 * from ClickHouse. The read was made with Postgres's QueryHelper.any,
 * which ClickHouse's client could not send, so it failed for every alert -
 * and the failure was told as a fact: "No deploy or other change of those
 * services was recorded", which rules a deploy out for the investigation.
 * Now the read is sent by the writers' ids, and one that fails says the
 * changes could not be read.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012542",
);
const ALERT_ID: ObjectID = new ObjectID("0192f1a0-0000-7000-8000-0000000a0001");
const TABLE_ID: ObjectID = new ObjectID("0192f1a0-0000-7000-8000-0000000b0001");
const ORDERS_API: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-0000000d0001",
);
const BILLING_WORKER: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-0000000d0004",
);
const ALERTED_AT: Date = new Date("2026-11-04T09:00:00.000Z");
const NOW: Date = new Date("2026-11-04T12:00:00.000Z");

const WRITERS_LINE: string =
  "- Services seen writing this table, from their database spans in the last hour they were read:";
const CHANGES_LINE: string =
  "- Deploys and other changes of those services from the day before the alert to the hour after, newest first:";
const NO_CHANGE_LINE: string =
  "- No deploy or other change of those services was recorded from the day before the alert to the hour after.";
const UNREAD_LINE: string =
  "- The deploys and other changes of those services could not be read, so whether one changed from the day before the alert to the hour after is not known.";

function writer(
  serviceId: ObjectID,
  serviceName: string,
  callCount: number,
): DataAssetUsage {
  const usage: DataAssetUsage = new DataAssetUsage();
  usage.serviceId = serviceId;
  usage.serviceName = serviceName;
  usage.callCount = callCount;
  usage.errorCount = 0;
  usage.lastSeenAt = new Date("2026-11-04T11:30:00.000Z");
  return usage;
}

describe("a data alert's writers' changes, as its investigation is told them", () => {
  beforeEach(() => {
    jest.restoreAllMocks();

    const row: DataAlert = new DataAlert();
    row.dataAssetId = TABLE_ID;

    jest.spyOn(DataAlertService, "findOneBy").mockResolvedValue(row);
    jest
      .spyOn(AlertService, "findOneBy")
      .mockImplementation((async (): Promise<Alert> => {
        const alert: Alert = new Alert();
        alert.createdAt = ALERTED_AT;
        return alert;
      }) as never);
    jest.spyOn(DataTableAnswerer, "answer").mockResolvedValue(null as never);
    jest
      .spyOn(DataAssetLineageService, "findBy")
      .mockResolvedValue([] as never);
    jest.spyOn(DataAssetFeedService, "findBy").mockResolvedValue([] as never);
    jest
      .spyOn(DataAssetUsageService, "findBy")
      .mockImplementation((async (options: {
        query: { accessKind?: unknown };
      }): Promise<Array<DataAssetUsage>> => {
        return options.query.accessKind === DataAssetAccessKind.Write
          ? [
              writer(ORDERS_API, "orders-api", 120),
              writer(BILLING_WORKER, "billing-worker", 50),
            ]
          : [];
      }) as never);

    // The lineage is another section's: read here as none.
    jest
      .spyOn(DataTableLineageReader, "getReadable")
      .mockImplementation(((): DataLineageReadable => {
        return {
          readableTableIds: async (ids: Array<string>) => {
            return new Set(ids);
          },
          readablePipelineIds: async (ids: Array<string>) => {
            return new Set(ids);
          },
        };
      }) as never);
    jest
      .spyOn(DataAlertLineageReader, "getDatabaseAlertReader")
      .mockReturnValue({} as never);
    jest
      .spyOn(DataTableLineageReader, "getScopedDatabaseReader")
      .mockResolvedValue({} as never);
    jest
      .spyOn(DataAlertLineageReader, "build")
      .mockResolvedValue(null as never);

    // OneUptime's own read, for nobody in particular: as its query says.
    jest
      .spyOn(AnalyticsModelPermission, "checkReadPermission")
      .mockImplementation((async (
        _modelType: unknown,
        query: unknown,
        select: unknown,
      ): Promise<unknown> => {
        return { query, select };
      }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function section(): Promise<string> {
    return await DataAlertContext.buildContextSection({
      projectId: PROJECT_ID,
      alertId: ALERT_ID,
      now: NOW,
    });
  }

  test("the writers' changes, newest first, read from ClickHouse by the writers' ids in the alert's window", async () => {
    const reads: AnsweredReads = answerReadsOf(
      ChangeEventService,
      (): Array<JSONObject> => {
        return [
          {
            time: "2026-11-04 08:00:00.000000000",
            eventType: "deployment",
            title: "orders-api v1.4.2",
            primaryEntityId: ORDERS_API.toString(),
          },
          {
            time: "2026-11-04 06:00:00.000000000",
            eventType: "config-change",
            title: "pool size 20",
            primaryEntityId: BILLING_WORKER.toString(),
          },
        ];
      },
    );

    const told: string = await section();

    expect(told).toContain(WRITERS_LINE);
    expect(told).toContain(
      [
        CHANGES_LINE,
        '  - deployment of orders-api: "orders-api v1.4.2", 4 hours ago (2026-11-04T08:00:00.000Z).',
        '  - config-change of billing-worker: "pool size 20", 6 hours ago (2026-11-04T06:00:00.000Z).',
      ].join("\n"),
    );
    expect(told).not.toContain(NO_CHANGE_LINE);
    expect(told).not.toContain(UNREAD_LINE);

    // One read, in the alert's project, by the writers' ids, from the day before the alert to the hour after.
    expect(reads.statements).toHaveLength(1);

    const sent: string = echoStatement(reads.statements[0]!);

    expect(sent).toContain(`projectId = '${PROJECT_ID.toString()}'`);
    expect(sent).toContain(
      `primaryEntityId IN _CAST(['${ORDERS_API.toString()}', '${BILLING_WORKER.toString()}'], 'Array(String)')`,
    );
    expect(sent).toMatch(
      /time >= _CAST\('2026-11-03 09:00:00(\.0+)?', 'DateTime64\(9\)'\)/,
    );
    expect(sent).toMatch(
      /time <= _CAST\('2026-11-04 10:00:00(\.0+)?', 'DateTime64\(9\)'\)/,
    );
  });

  test("changes that could not be read are said so, never told as no deploy", async () => {
    const reads: AnsweredReads = answerReadsOf(
      ChangeEventService,
      (): Array<JSONObject> => {
        throw new Error("Timeout error.");
      },
    );

    const told: string = await section();

    expect(reads.statements).toHaveLength(1);
    // The writers are still told: only their changes are unknown.
    expect(told).toContain(WRITERS_LINE);
    expect(told).toContain("  - orders-api: 120 writes, 0 of them failed;");
    expect(told).toContain(UNREAD_LINE);
    expect(told).not.toContain(NO_CHANGE_LINE);
    expect(told).not.toContain(CHANGES_LINE);
  });

  test("no change in the window, once read, is said as none", async () => {
    answerReadsOf(ChangeEventService);

    const told: string = await section();

    expect(told).toContain(NO_CHANGE_LINE);
    expect(told).not.toContain(UNREAD_LINE);
  });
});
