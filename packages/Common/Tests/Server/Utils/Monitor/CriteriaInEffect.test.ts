import CriteriaInEffect, {
  OpenCriteriaRecord,
} from "../../../../Server/Utils/Monitor/CriteriaInEffect";
import AlertService from "../../../../Server/Services/AlertService";
import AlertStateService from "../../../../Server/Services/AlertStateService";
import IncidentService from "../../../../Server/Services/IncidentService";
import IncidentStateService from "../../../../Server/Services/IncidentStateService";
import Alert from "../../../../Models/DatabaseModels/Alert";
import Incident from "../../../../Models/DatabaseModels/Incident";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import FilterCondition from "../../../../Types/Filter/FilterCondition";
import { JSONObject } from "../../../../Types/JSON";
import MonitorCriteriaInstance from "../../../../Types/Monitor/MonitorCriteriaInstance";
import ObjectID from "../../../../Types/ObjectID";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * Whether a criteria is already in effect for a series of a monitor: what
 * lets "All Values" keep judging a firing series on its data points while
 * a series the criteria has not acted on yet waits for a full window
 * (#4793). A criteria that opens alerts or incidents is in effect while
 * one it opened for that series is open; a criteria that only sets the
 * monitor's status, while the monitor has that status.
 */

const OFFLINE_STATUS: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const ONLINE_STATUS: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const PROJECT_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const UNRESOLVED_ALERT_STATE: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);
const UNRESOLVED_INCIDENT_STATE: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);

const FIRING_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const HEALTHY_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

function criteria(input: {
  id: string;
  statusId?: ObjectID | undefined;
  changeMonitorStatus?: boolean | undefined;
  createAlerts?: boolean | undefined;
  createIncidents?: boolean | undefined;
  withTemplates?: boolean | undefined;
}): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  const withTemplates: boolean = input.withTemplates !== false;

  instance.data = {
    id: input.id,
    monitorStatusId: input.statusId,
    filterCondition: FilterCondition.Any,
    filters: [],
    incidents:
      input.createIncidents && withTemplates
        ? [
            {
              id: ObjectID.generate().toString(),
              title: "Incident",
              description: "",
              incidentSeverityId: ObjectID.generate(),
              autoResolveIncident: true,
              onCallPolicyIds: [],
            },
          ]
        : [],
    alerts:
      input.createAlerts && withTemplates
        ? [
            {
              id: ObjectID.generate().toString(),
              title: "Alert",
              description: "",
              alertSeverityId: ObjectID.generate(),
              autoResolveAlert: true,
              onCallPolicyIds: [],
            },
          ]
        : [],
    name: input.id,
    description: "",
    changeMonitorStatus: input.changeMonitorStatus,
    createAlerts: input.createAlerts,
    createIncidents: input.createIncidents,
  };

  return instance;
}

// The template's offline criteria: status, an incident and an alert.
const firing: MonitorCriteriaInstance = criteria({
  id: FIRING_ID,
  statusId: OFFLINE_STATUS,
  changeMonitorStatus: true,
  createAlerts: true,
  createIncidents: true,
});

// The template's healthy criteria: the status alone.
const healthy: MonitorCriteriaInstance = criteria({
  id: HEALTHY_ID,
  statusId: ONLINE_STATUS,
  changeMonitorStatus: true,
});

function monitorWithStatus(statusId: ObjectID | undefined): Monitor {
  const monitor: Monitor = new Monitor();
  monitor.id = MONITOR_ID;
  monitor.projectId = PROJECT_ID;
  if (statusId) {
    monitor.currentMonitorStatusId = statusId;
  }
  return monitor;
}

function reading(
  records: Array<OpenCriteriaRecord>,
): () => Promise<Array<OpenCriteriaRecord>> {
  return async (): Promise<Array<OpenCriteriaRecord>> => {
    return records;
  };
}

describe("CriteriaInEffect", () => {
  describe("a criteria that opens alerts or incidents", () => {
    test("is in effect for a series while one it opened for that series is open", async () => {
      const inEffect: CriteriaInEffect = new CriteriaInEffect({
        monitor: monitorWithStatus(OFFLINE_STATUS),
        readOpenRecords: reading([
          { createdCriteriaId: FIRING_ID, seriesFingerprint: "series-a" },
        ]),
      });

      expect(
        await inEffect.isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: "series-a",
        }),
      ).toBe(true);
      expect(
        await inEffect.isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: "series-b",
        }),
      ).toBe(false);
    });

    test("not for a record another criteria opened", async () => {
      const inEffect: CriteriaInEffect = new CriteriaInEffect({
        monitor: monitorWithStatus(OFFLINE_STATUS),
        readOpenRecords: reading([
          {
            createdCriteriaId: "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
            seriesFingerprint: "series-a",
          },
        ]),
      });

      expect(
        await inEffect.isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: "series-a",
        }),
      ).toBe(false);
    });

    test("an ungrouped monitor's record - no series - is in effect for the whole monitor only", async () => {
      const inEffect: CriteriaInEffect = new CriteriaInEffect({
        monitor: monitorWithStatus(OFFLINE_STATUS),
        readOpenRecords: reading([
          { createdCriteriaId: FIRING_ID, seriesFingerprint: undefined },
        ]),
      });

      expect(
        await inEffect.isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: undefined,
        }),
      ).toBe(true);
      expect(
        await inEffect.isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: "series-a",
        }),
      ).toBe(false);
    });

    /*
     * One evaluation opens at most so many records for a criteria's series,
     * and one more that stands for the rest (MonitorSeriesRollup, #12327):
     * the criteria is in effect for each series that one stands for, as if
     * it had its own - its own fingerprint is no series'.
     */
    test("is in effect for each series a record standing for many stands for", async () => {
      const inEffect: CriteriaInEffect = new CriteriaInEffect({
        monitor: monitorWithStatus(OFFLINE_STATUS),
        readOpenRecords: reading([
          {
            createdCriteriaId: FIRING_ID,
            seriesFingerprint: "series-rollup:0001",
            rolledUpSeriesFingerprints: ["series-c", "series-d"],
          },
        ]),
      });

      for (const series of ["series-c", "series-d"]) {
        expect(
          await inEffect.isInEffect({
            criteriaInstance: firing,
            seriesFingerprint: series,
          }),
        ).toBe(true);
      }

      for (const series of ["series-e", undefined]) {
        expect(
          await inEffect.isInEffect({
            criteriaInstance: firing,
            seriesFingerprint: series,
          }),
        ).toBe(false);
      }
    });

    /*
     * The leak this refuses: a grouped monitor is offline because series A
     * is firing, and series B - brand new, one reading - would pass for
     * "in effect" off the monitor's status and page at once.
     */
    test("never off the monitor's status: another series firing does not let a new one skip its window", async () => {
      const inEffect: CriteriaInEffect = new CriteriaInEffect({
        monitor: monitorWithStatus(OFFLINE_STATUS),
        readOpenRecords: reading([
          { createdCriteriaId: FIRING_ID, seriesFingerprint: "series-a" },
        ]),
      });

      expect(
        await inEffect.isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: "series-b",
        }),
      ).toBe(false);
    });

    test("reads the open records once, and only when asked about such a criteria", async () => {
      let reads: number = 0;
      const inEffect: CriteriaInEffect = new CriteriaInEffect({
        monitor: monitorWithStatus(ONLINE_STATUS),
        readOpenRecords: async (): Promise<Array<OpenCriteriaRecord>> => {
          reads++;
          return [];
        },
      });

      await inEffect.isInEffect({
        criteriaInstance: healthy,
        seriesFingerprint: "series-a",
      });
      expect(reads).toBe(0);

      for (const series of ["series-a", "series-b", "series-c"]) {
        await inEffect.isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: series,
        });
      }
      expect(reads).toBe(1);
    });

    test("without a reader, nothing it opened counts as open", async () => {
      expect(
        await new CriteriaInEffect({
          monitor: monitorWithStatus(OFFLINE_STATUS),
        }).isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: undefined,
        }),
      ).toBe(false);
    });

    test("a read that fails fails the evaluation - it is never taken for nothing open", async () => {
      const inEffect: CriteriaInEffect = new CriteriaInEffect({
        monitor: monitorWithStatus(OFFLINE_STATUS),
        readOpenRecords: async (): Promise<Array<OpenCriteriaRecord>> => {
          throw new Error("postgres unavailable");
        },
      });

      await expect(
        inEffect.isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: "series-a",
        }),
      ).rejects.toThrow("postgres unavailable");
    });
  });

  describe("a criteria that only sets the monitor's status", () => {
    test("is in effect while the monitor has its status, for every series", async () => {
      const inEffect: CriteriaInEffect = new CriteriaInEffect({
        monitor: monitorWithStatus(ONLINE_STATUS),
      });

      for (const series of [undefined, "series-a", "series-b"]) {
        expect(
          await inEffect.isInEffect({
            criteriaInstance: healthy,
            seriesFingerprint: series,
          }),
        ).toBe(true);
      }
    });

    test("not while the monitor has another status, or none", async () => {
      expect(
        await new CriteriaInEffect({
          monitor: monitorWithStatus(OFFLINE_STATUS),
        }).isInEffect({ criteriaInstance: healthy, seriesFingerprint: "a" }),
      ).toBe(false);
      expect(
        await new CriteriaInEffect({
          monitor: monitorWithStatus(undefined),
        }).isInEffect({ criteriaInstance: healthy, seriesFingerprint: "a" }),
      ).toBe(false);
    });

    test("a criteria switched on to open records it has no template for only sets the status", async () => {
      const statusOnly: MonitorCriteriaInstance = criteria({
        id: FIRING_ID,
        statusId: OFFLINE_STATUS,
        changeMonitorStatus: true,
        createAlerts: true,
        createIncidents: true,
        withTemplates: false,
      });

      expect(
        await new CriteriaInEffect({
          monitor: monitorWithStatus(OFFLINE_STATUS),
          readOpenRecords: reading([]),
        }).isInEffect({ criteriaInstance: statusOnly, seriesFingerprint: "a" }),
      ).toBe(true);
    });

    test("a criteria that neither sets a status nor opens anything is never in effect", async () => {
      const inert: MonitorCriteriaInstance = criteria({
        id: FIRING_ID,
        statusId: OFFLINE_STATUS,
        changeMonitorStatus: false,
      });

      expect(
        await new CriteriaInEffect({
          monitor: monitorWithStatus(OFFLINE_STATUS),
        }).isInEffect({ criteriaInstance: inert, seriesFingerprint: "a" }),
      ).toBe(false);
    });
  });

  test("no criteria, or one without an id, is never in effect", async () => {
    const inEffect: CriteriaInEffect = new CriteriaInEffect({
      monitor: monitorWithStatus(ONLINE_STATUS),
    });

    expect(
      await inEffect.isInEffect({
        criteriaInstance: undefined,
        seriesFingerprint: undefined,
      }),
    ).toBe(false);

    const withoutId: MonitorCriteriaInstance = criteria({
      id: "",
      statusId: ONLINE_STATUS,
      changeMonitorStatus: true,
    });

    expect(
      await inEffect.isInEffect({
        criteriaInstance: withoutId,
        seriesFingerprint: undefined,
      }),
    ).toBe(false);
  });

  describe("forMonitor reads what MonitorResource's resolve passes read", () => {
    let alertQueries: Array<JSONObject> = [];
    let incidentQueries: Array<JSONObject> = [];

    beforeEach(() => {
      alertQueries = [];
      incidentQueries = [];

      jest
        .spyOn(AlertStateService, "getUnresolvedAlertStateIds")
        .mockResolvedValue([UNRESOLVED_ALERT_STATE]);
      jest
        .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
        .mockResolvedValue([UNRESOLVED_INCIDENT_STATE]);

      jest
        .spyOn(AlertService, "findBy")
        .mockImplementation(async (findBy: unknown): Promise<Array<Alert>> => {
          alertQueries.push(findBy as JSONObject);
          const alert: Alert = new Alert();
          alert.createdCriteriaId = FIRING_ID;
          alert.seriesFingerprint = "series-a";
          // One standing for the series past those an evaluation opens at once.
          const rollup: Alert = new Alert();
          rollup.createdCriteriaId = FIRING_ID;
          rollup.seriesFingerprint = "series-rollup:0001";
          rollup.rolledUpSeriesFingerprints = ["series-c"];
          return [alert, rollup];
        });
      jest
        .spyOn(IncidentService, "findBy")
        .mockImplementation(
          async (findBy: unknown): Promise<Array<Incident>> => {
            incidentQueries.push(findBy as JSONObject);
            const incident: Incident = new Incident();
            incident.createdCriteriaId = FIRING_ID;
            // An ungrouped incident of the same criteria.
            return [incident];
          },
        );
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("the monitor's open alerts and incidents: an open alert or an open incident keeps its series in effect", async () => {
      const inEffect: CriteriaInEffect = CriteriaInEffect.forMonitor(
        monitorWithStatus(OFFLINE_STATUS),
      );

      expect(
        await inEffect.isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: "series-a",
        }),
      ).toBe(true);
      expect(
        await inEffect.isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: undefined,
        }),
      ).toBe(true);
      expect(
        await inEffect.isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: "series-b",
        }),
      ).toBe(false);
      expect(
        await inEffect.isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: "series-c",
        }),
      ).toBe(true);

      expect(alertQueries).toHaveLength(1);
      expect(incidentQueries).toHaveLength(1);
    });

    test("scoped to the monitor and the project's unresolved states, reading only what it needs, as root", async () => {
      await CriteriaInEffect.forMonitor(
        monitorWithStatus(OFFLINE_STATUS),
      ).isInEffect({ criteriaInstance: firing, seriesFingerprint: "x" });

      const alertQuery: JSONObject = alertQueries[0]!["query"] as JSONObject;
      expect(String(alertQuery["monitor"])).toBe(MONITOR_ID.toString());
      expect(JSON.stringify(alertQuery["currentAlertStateId"])).toContain(
        UNRESOLVED_ALERT_STATE.toString(),
      );
      expect(alertQueries[0]!["select"]).toEqual({
        _id: true,
        createdCriteriaId: true,
        seriesFingerprint: true,
        rolledUpSeriesFingerprints: true,
      });
      expect(alertQueries[0]!["props"]).toEqual({ isRoot: true });

      const incidentQuery: JSONObject = incidentQueries[0]![
        "query"
      ] as JSONObject;
      expect(
        (incidentQuery["monitors"] as Array<ObjectID>).map((id: ObjectID) => {
          return id.toString();
        }),
      ).toEqual([MONITOR_ID.toString()]);
      expect(JSON.stringify(incidentQuery["currentIncidentStateId"])).toContain(
        UNRESOLVED_INCIDENT_STATE.toString(),
      );
      expect(incidentQueries[0]!["select"]).toEqual({
        _id: true,
        createdCriteriaId: true,
        seriesFingerprint: true,
        rolledUpSeriesFingerprints: true,
      });

      expect(AlertStateService.getUnresolvedAlertStateIds).toHaveBeenCalledWith(
        PROJECT_ID,
      );
      expect(
        IncidentStateService.getUnresolvedIncidentStateIds,
      ).toHaveBeenCalledWith(PROJECT_ID);
    });

    test("a monitor without an id or a project has nothing open", async () => {
      const monitor: Monitor = new Monitor();

      expect(
        await CriteriaInEffect.forMonitor(monitor).isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: undefined,
        }),
      ).toBe(false);
      expect(alertQueries).toEqual([]);
      expect(incidentQueries).toEqual([]);
    });
  });
});

/*
 * THOUSANDS OF SERIES ASKING (issue #10108).
 *
 * A grouped monitor asks for every series that waits on its window whether
 * a criteria is in effect for it: 16,250 of them for the #10108 fleet, and
 * each ask scanned every open record of the monitor. The open records are
 * now read into each criteria's open series once, the first time anything
 * is asked, and each ask is a lookup. Every answer must be the scan's.
 */
describe("CriteriaInEffect, asked for thousands of series", () => {
  const CRITERIA_IDS: Array<string> = [
    FIRING_ID,
    "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
    "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
  ];

  const opening: Array<MonitorCriteriaInstance> = CRITERIA_IDS.map(
    (id: string): MonitorCriteriaInstance => {
      return criteria({ id, statusId: OFFLINE_STATUS, createAlerts: true });
    },
  );

  // What the scan before #10108 answered.
  function scanned(input: {
    records: Array<OpenCriteriaRecord>;
    criteriaId: string;
    seriesFingerprint: string | undefined;
  }): boolean {
    return input.records.some((record: OpenCriteriaRecord) => {
      return (
        record.createdCriteriaId === input.criteriaId &&
        (record.seriesFingerprint || "") === (input.seriesFingerprint || "")
      );
    });
  }

  test("4,000 open records, 8,000 asks: every answer the scan's, the records read once", async () => {
    const random: SeededRandom = seededRandom(10108);
    const records: Array<OpenCriteriaRecord> = [];

    for (let index: number = 0; index < 4_000; index++) {
      const pick: number = random(10);

      records.push({
        // Now and then a record no criteria opened.
        createdCriteriaId:
          pick === 0 ? undefined : CRITERIA_IDS[random(CRITERIA_IDS.length)],
        // Now and then one for the whole monitor.
        seriesFingerprint:
          pick === 1 ? undefined : pick === 2 ? "" : `series-${random(6_000)}`,
      });
    }

    let reads: number = 0;
    const inEffect: CriteriaInEffect = new CriteriaInEffect({
      monitor: monitorWithStatus(OFFLINE_STATUS),
      readOpenRecords: async (): Promise<Array<OpenCriteriaRecord>> => {
        reads++;
        return records;
      },
    });

    let inEffectCount: number = 0;

    for (let ask: number = 0; ask < 8_000; ask++) {
      const criteriaIndex: number = random(CRITERIA_IDS.length);
      const pick: number = random(20);
      const seriesFingerprint: string | undefined =
        pick === 0 ? undefined : pick === 1 ? "" : `series-${random(6_000)}`;

      const answer: boolean = await inEffect.isInEffect({
        criteriaInstance: opening[criteriaIndex]!,
        seriesFingerprint,
      });

      expect(answer).toBe(
        scanned({
          records,
          criteriaId: CRITERIA_IDS[criteriaIndex]!,
          seriesFingerprint,
        }),
      );

      if (answer) {
        inEffectCount++;
      }
    }

    // Both answers were given, many times.
    expect(inEffectCount).toBeGreaterThan(500);
    expect(inEffectCount).toBeLessThan(7_500);
    expect(reads).toBe(1);
  });

  test("series asking at once share the one read", async () => {
    let reads: number = 0;
    const inEffect: CriteriaInEffect = new CriteriaInEffect({
      monitor: monitorWithStatus(OFFLINE_STATUS),
      readOpenRecords: async (): Promise<Array<OpenCriteriaRecord>> => {
        reads++;
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 5);
        });
        return [
          { createdCriteriaId: FIRING_ID, seriesFingerprint: "series-7" },
        ];
      },
    });

    const answers: Array<boolean> = await Promise.all(
      Array.from({ length: 50 }, (_: unknown, index: number) => {
        return inEffect.isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: `series-${index}`,
        });
      }),
    );

    expect(reads).toBe(1);
    expect(
      answers
        .map((answer: boolean, index: number): number => {
          return answer ? index : -1;
        })
        .filter((index: number): boolean => {
          return index >= 0;
        }),
    ).toEqual([7]);
  });

  test("a read that fails fails every ask, as before", async () => {
    const inEffect: CriteriaInEffect = new CriteriaInEffect({
      monitor: monitorWithStatus(OFFLINE_STATUS),
      readOpenRecords: async (): Promise<Array<OpenCriteriaRecord>> => {
        throw new Error("Postgres is unreachable");
      },
    });

    for (let ask: number = 0; ask < 2; ask++) {
      await expect(
        inEffect.isInEffect({
          criteriaInstance: firing,
          seriesFingerprint: "series-a",
        }),
      ).rejects.toThrow("Postgres is unreachable");
    }
  });
});
