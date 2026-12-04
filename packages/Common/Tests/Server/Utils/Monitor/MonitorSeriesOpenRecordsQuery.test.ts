import AlertService from "../../../../Server/Services/AlertService";
import AlertStateService from "../../../../Server/Services/AlertStateService";
import IncidentService from "../../../../Server/Services/IncidentService";
import IncidentStateService from "../../../../Server/Services/IncidentStateService";
import MonitorSeriesOpenRecordsQuery from "../../../../Server/Utils/Monitor/MonitorSeriesOpenRecordsQuery";
import Alert from "../../../../Models/DatabaseModels/Alert";
import Incident from "../../../../Models/DatabaseModels/Incident";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import {
  MonitorSeriesOpenRecordJSON,
  RECORDS_READ_PER_SERIES,
} from "../../../../Types/Monitor/MonitorSeriesOpenRecords";
import ObjectID from "../../../../Types/ObjectID";
import MetricSeriesFingerprint from "../../../../Utils/Metrics/MetricSeriesFingerprint";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * THE OPEN RECORDS OF A GROUPED MONITOR'S LISTED SERIES, A RECORD THAT
 * STANDS FOR MANY OF THEM INCLUDED (#12680).
 *
 * One evaluation opens records of their own for at most 50 series of a
 * criteria, and one more that stands for the rest (#12327), keeping their
 * fingerprints. The Series card read the open records by their own series
 * alone, so a series such a record stood for showed none. A fake service
 * answers each read here as Postgres would - by project, monitor, open
 * state and series, the newest first, up to the read's limit - from the
 * monitor's records.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12680000-0000-4000-8000-000000000000",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "12680000-0000-4000-8000-0000000000a1",
);
const OTHER_MONITOR_ID: ObjectID = new ObjectID(
  "12680000-0000-4000-8000-0000000000a2",
);
const OPEN_STATE_ID: ObjectID = new ObjectID(
  "12680000-0000-4000-8000-0000000000b1",
);
const RESOLVED_STATE_ID: ObjectID = new ObjectID(
  "12680000-0000-4000-8000-0000000000b2",
);
const PROPS: DatabaseCommonInteractionProps = {
  userId: new ObjectID("12680000-0000-4000-8000-0000000000c1"),
  tenantId: PROJECT_ID,
};

// Pods 1 to 3,000; the card lists ten of them.
const pod: (n: number) => string = (n: number): string => {
  return `pod-${String(n).padStart(4, "0")}`;
};

const LISTED: Array<string> = [
  pod(1),
  pod(2),
  pod(3),
  pod(51),
  pod(52),
  pod(53),
  pod(2999),
  pod(3000),
  pod(3001),
  pod(3002),
];

interface StoredRecord {
  id: string;
  number: number;
  monitorId: ObjectID;
  stateId: ObjectID;
  createdAt: Date;
  seriesFingerprint?: string | undefined;
  rolledUpSeriesFingerprints?: Array<string> | undefined;
}

let stored: Array<StoredRecord> = [];
const reads: Array<{
  query: Record<string, unknown>;
  limit: number;
  props: unknown;
  sort: unknown;
}> = [];

// The values a condition QueryHelper writes binds: its one parameter.
function boundValues(condition: unknown): Array<string> {
  const parameters: Record<string, unknown> =
    (condition as FindOperator<unknown>).objectLiteralParameters || {};

  return ((Object.values(parameters)[0] as Array<unknown>) || []).map(
    (value: unknown): string => {
      return String(value);
    },
  );
}

// What Postgres answers the read: the stored records that meet its query.
function answer(
  query: Record<string, unknown>,
  limit: number,
): Array<StoredRecord> {
  const monitorIds: Array<string> = query["monitors"]
    ? (query["monitors"] as Array<ObjectID>).map((id: ObjectID): string => {
        return id.toString();
      })
    : [String(query["monitorId"])];
  const stateIds: Array<string> = boundValues(
    query["currentIncidentStateId"] || query["currentAlertStateId"],
  );
  const ownSeries: Array<string> | null = query["seriesFingerprint"]
    ? boundValues(query["seriesFingerprint"])
    : null;
  const standsFor: Array<string> | null = query["rolledUpSeriesFingerprints"]
    ? boundValues(query["rolledUpSeriesFingerprints"])
    : null;

  return stored
    .filter((record: StoredRecord): boolean => {
      if (
        !monitorIds.includes(record.monitorId.toString()) ||
        !stateIds.includes(record.stateId.toString())
      ) {
        return false;
      }

      if (ownSeries) {
        return ownSeries.includes(record.seriesFingerprint || "");
      }

      if (standsFor) {
        return (record.rolledUpSeriesFingerprints || []).some(
          (fingerprint: string): boolean => {
            return standsFor.includes(fingerprint);
          },
        );
      }

      return true;
    })
    .sort((first: StoredRecord, second: StoredRecord): number => {
      return second.createdAt.getTime() - first.createdAt.getTime();
    })
    .slice(0, limit);
}

type FindArguments = {
  query: Record<string, unknown>;
  limit: number;
  props: unknown;
  sort: unknown;
};

function record(data: Partial<StoredRecord> & { n: number }): StoredRecord {
  return {
    id: `12680000-0000-4000-8000-${String(data.n).padStart(12, "0")}`,
    number: data.n,
    monitorId: MONITOR_ID,
    stateId: OPEN_STATE_ID,
    createdAt: new Date(Date.UTC(2026, 11, 4, 9, data.n)),
    ...data,
  };
}

// A record that stands for the pods from `from` to `to`.
function standingFor(data: {
  n: number;
  from: number;
  to: number;
  minute?: number | undefined;
}): StoredRecord {
  const fingerprints: Array<string> = [];

  for (let n: number = data.from; n <= data.to; n++) {
    fingerprints.push(pod(n));
  }

  return record({
    n: data.n,
    seriesFingerprint: `${MetricSeriesFingerprint.RollupFingerprintPrefix}${ObjectID.generate().toString()}`,
    rolledUpSeriesFingerprints: fingerprints,
    ...(data.minute !== undefined
      ? { createdAt: new Date(Date.UTC(2026, 11, 4, 9, data.minute)) }
      : {}),
  });
}

async function findOpenRecords(
  kind: "Incident" | "Alert",
  fingerprints: Array<string> = LISTED,
): Promise<Array<MonitorSeriesOpenRecordJSON>> {
  return await MonitorSeriesOpenRecordsQuery.findOpenRecords({
    projectId: PROJECT_ID,
    props: PROPS,
    request: { monitorId: MONITOR_ID, kind, fingerprints },
  });
}

describe("MonitorSeriesOpenRecordsQuery", () => {
  beforeEach(() => {
    stored = [];
    reads.length = 0;

    jest
      .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
      .mockResolvedValue([OPEN_STATE_ID]);
    jest
      .spyOn(AlertStateService, "getUnresolvedAlertStateIds")
      .mockResolvedValue([OPEN_STATE_ID]);

    jest.spyOn(IncidentService, "findBy").mockImplementation((async (
      args: FindArguments,
    ): Promise<Array<Incident>> => {
      reads.push(args);

      return answer(args.query, args.limit).map(
        (each: StoredRecord): Incident => {
          const incident: Incident = new Incident();
          incident._id = each.id;
          incident.incidentNumber = each.number;
          incident.incidentNumberWithPrefix = `INC-${each.number}`;
          incident.createdAt = each.createdAt;

          if (each.seriesFingerprint) {
            incident.seriesFingerprint = each.seriesFingerprint;
          }

          if (each.rolledUpSeriesFingerprints) {
            incident.rolledUpSeriesFingerprints =
              each.rolledUpSeriesFingerprints;
          }

          return incident;
        },
      );
    }) as never);

    jest.spyOn(AlertService, "findBy").mockImplementation((async (
      args: FindArguments,
    ): Promise<Array<Alert>> => {
      reads.push(args);

      return answer(args.query, args.limit).map((each: StoredRecord): Alert => {
        const alert: Alert = new Alert();
        alert._id = each.id;
        alert.alertNumber = each.number;
        alert.createdAt = each.createdAt;

        if (each.seriesFingerprint) {
          alert.seriesFingerprint = each.seriesFingerprint;
        }

        if (each.rolledUpSeriesFingerprints) {
          alert.rolledUpSeriesFingerprints = each.rolledUpSeriesFingerprints;
        }

        return alert;
      });
    }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a listed series that an incident standing for the rest holds shows that incident, as one with its own shows its own", async () => {
    stored = [
      record({ n: 1, seriesFingerprint: pod(1) }),
      record({ n: 2, seriesFingerprint: pod(2) }),
      // Pods 51 to 3,000: held back by the evaluation that opened the two.
      standingFor({ n: 3, from: 51, to: 3000 }),
    ];

    expect(await findOpenRecords("Incident")).toEqual([
      {
        _id: stored[2]!.id,
        number: "INC-3",
        fingerprints: [pod(51), pod(52), pod(53), pod(2999), pod(3000)],
      },
      { _id: stored[1]!.id, number: "INC-2", fingerprints: [pod(2)] },
      { _id: stored[0]!.id, number: "INC-1", fingerprints: [pod(1)] },
    ]);
  });

  test("of the thousands of series a record stands for, only those listed are answered", async () => {
    stored = [standingFor({ n: 3, from: 51, to: 3000 })];

    const answered: Array<MonitorSeriesOpenRecordJSON> =
      await findOpenRecords("Incident");

    expect(answered).toHaveLength(1);
    expect(answered[0]!.fingerprints).toEqual([
      pod(51),
      pod(52),
      pod(53),
      pod(2999),
      pod(3000),
    ]);
    expect(JSON.stringify(answered).length).toBeLessThan(400);
  });

  test("alerts are read by the monitor they are of, and answered as # and the number", async () => {
    stored = [
      record({ n: 4, seriesFingerprint: pod(3) }),
      standingFor({ n: 5, from: 3001, to: 3002 }),
      // Another monitor's, for the same pods.
      record({ n: 6, seriesFingerprint: pod(3), monitorId: OTHER_MONITOR_ID }),
      standingFor({ n: 7, from: 1, to: 3002 }),
    ];
    stored[3]!.monitorId = OTHER_MONITOR_ID;

    expect(await findOpenRecords("Alert")).toEqual([
      {
        _id: stored[1]!.id,
        number: "#5",
        fingerprints: [pod(3001), pod(3002)],
      },
      { _id: stored[0]!.id, number: "#4", fingerprints: [pod(3)] },
    ]);

    for (const read of reads) {
      expect(read.query["monitorId"]).toEqual(MONITOR_ID);
      expect(read.query["monitors"]).toBeUndefined();
    }
  });

  test("a resolved record answers for no series, whichever it stood for", async () => {
    stored = [
      record({ n: 1, seriesFingerprint: pod(1), stateId: RESOLVED_STATE_ID }),
      {
        ...standingFor({ n: 3, from: 51, to: 3000 }),
        stateId: RESOLVED_STATE_ID,
      },
    ];

    expect(await findOpenRecords("Incident")).toEqual([]);
  });

  test("each kind is read in two queries, under the reader's own permissions, by the monitor, its open states and the listed series", async () => {
    await findOpenRecords("Incident");

    expect(reads).toHaveLength(2);

    for (const read of reads) {
      expect(read.props).toBe(PROPS);
      expect(read.limit).toBe(LISTED.length * RECORDS_READ_PER_SERIES);
      expect(read.sort).toEqual({ createdAt: SortOrder.Descending });
      expect(read.query["projectId"]).toEqual(PROJECT_ID);
      expect(read.query["monitors"]).toEqual([MONITOR_ID]);
      expect(boundValues(read.query["currentIncidentStateId"])).toEqual([
        OPEN_STATE_ID.toString(),
      ]);
    }

    // Its own series...
    expect(boundValues(reads[0]!.query["seriesFingerprint"])).toEqual(LISTED);
    expect(reads[0]!.query["rolledUpSeriesFingerprints"]).toBeUndefined();

    // ...and the series a record standing for many holds.
    expect(reads[1]!.query["seriesFingerprint"]).toBeUndefined();
    expect(boundValues(reads[1]!.query["rolledUpSeriesFingerprints"])).toEqual(
      LISTED,
    );
  });

  test("the series a record stands for are looked for in Postgres, bound as one parameter, never written into the SQL", () => {
    const condition: FindOperator<unknown> =
      MonitorSeriesOpenRecordsQuery.standsForAnyOf([
        "pod-a",
        'x\'); DROP TABLE "Incident"; --',
      ]) as unknown as FindOperator<unknown>;

    const sql: string = (condition.getSql as (column: string) => string)(
      '"Incident"."rolledUpSeriesFingerprints"',
    );

    expect(sql).toContain(
      'jsonb_array_elements_text(CASE WHEN jsonb_typeof("Incident"."rolledUpSeriesFingerprints") = \'array\'',
    );
    expect(sql).not.toContain("pod-a");
    expect(sql).not.toContain("DROP TABLE");
    expect(boundValues(condition)).toEqual([
      "pod-a",
      'x\'); DROP TABLE "Incident"; --',
    ]);
  });

  test("a record read by both queries is answered once, with every listed series it is open for", async () => {
    // Odd, but a record whose own series is listed and that stands for others too.
    stored = [
      {
        ...record({ n: 8, seriesFingerprint: pod(2) }),
        rolledUpSeriesFingerprints: [pod(51), pod(52)],
      },
    ];

    expect(await findOpenRecords("Incident")).toEqual([
      {
        _id: stored[0]!.id,
        number: "INC-8",
        fingerprints: [pod(2), pod(51), pod(52)],
      },
    ]);
  });

  test("a project with no open state, or no series asked for: nothing is read", async () => {
    jest
      .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
      .mockResolvedValue([]);
    jest
      .spyOn(AlertStateService, "getUnresolvedAlertStateIds")
      .mockResolvedValue([]);

    expect(await findOpenRecords("Incident")).toEqual([]);
    expect(await findOpenRecords("Alert")).toEqual([]);
    expect(reads).toHaveLength(0);

    jest
      .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
      .mockResolvedValue([OPEN_STATE_ID]);

    expect(await findOpenRecords("Incident", [])).toEqual([]);
    expect(reads).toHaveLength(0);
  });
});
