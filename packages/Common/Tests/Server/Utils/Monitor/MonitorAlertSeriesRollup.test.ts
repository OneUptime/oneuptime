/*
 * The alert creation path pulls the native isolated-vm addon through its
 * template renderer. Nothing under test here touches the sandbox, and the
 * prebuilt binary cannot always dlopen in the test environment.
 */
jest.mock("isolated-vm", () => {
  return {};
});

import Alert from "../../../../Models/DatabaseModels/Alert";
import AlertSeverity from "../../../../Models/DatabaseModels/AlertSeverity";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import AlertService from "../../../../Server/Services/AlertService";
import AlertSeverityService from "../../../../Server/Services/AlertSeverityService";
import AlertStateService from "../../../../Server/Services/AlertStateService";
import NetworkDeviceOwnerUserService from "../../../../Server/Services/NetworkDeviceOwnerUserService";
import logger from "../../../../Server/Utils/Logger";
import DataToProcess from "../../../../Server/Utils/Monitor/DataToProcess";
import MonitorAlert from "../../../../Server/Utils/Monitor/MonitorAlert";
import { MONITOR_EVALUATION_LOCK_TIMEOUT_MS } from "../../../../Server/Utils/Monitor/MonitorEvaluationLock";
import MonitorResourceContextUtil from "../../../../Server/Utils/Monitor/MonitorResourceContext";
import { MAX_SERIES_RECORDS_PER_EVALUATION } from "../../../../Server/Utils/Monitor/MonitorSeriesRollup";
import { SeriesResourcesOfEvaluation } from "../../../../Server/Utils/Monitor/SeriesResourceLinker";
import OwnerRuleAssignment from "../../../../Server/Utils/Rules/OwnerRuleAssignment";
import Dictionary from "../../../../Types/Dictionary";
import { JSONObject } from "../../../../Types/JSON";
import MonitorCriteriaInstance from "../../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorEvaluationSummary from "../../../../Types/Monitor/MonitorEvaluationSummary";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import { PerSeriesCriteriaMatch } from "../../../../Types/Probe/ProbeApiIngestResponse";
import ProbeMonitorResponse from "../../../../Types/Probe/ProbeMonitorResponse";
import MetricSeriesFingerprint from "../../../../Utils/Metrics/MetricSeriesFingerprint";
import { mockProjectStates } from "../../TestingUtils/Services/ProjectStatesHelper";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";

/*
 * AT MOST SO MANY ALERTS ONE EVALUATION OPENS FOR A CRITERIA'S SERIES, AND
 * ONE MORE THAT STANDS FOR THE REST (issue #12327).
 *
 * A node going down made every pod on it breach a grouped criteria at once,
 * and one evaluation opened an alert for each, one after the other under
 * the monitor's lock - thousands of creates, each of which then paged and
 * posted. Now the first MAX_SERIES_RECORDS_PER_EVALUATION series of an
 * evaluation open their own, and one more alert stands for the rest: it
 * keeps their fingerprints, so the next evaluation opens nothing more for
 * them, and it resolves once none of them breaches any more.
 *
 * Driven through the real create and resolve passes, with the services
 * stood in for.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const SEVERITY_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);

const CRITERIA_ID: string = "criteria-pod-restarting";
const CRITERIA_NAME: string = "Pod restarting";
const OTHER_CRITERIA_ID: string = "criteria-pod-pending";

// What a create costs here: far less than the 20 to 30 statements of a real one.
const CREATE_LATENCY_MS: number = 2;

function monitor(): Monitor {
  const model: Monitor = new Monitor();
  model._id = MONITOR_ID.toString();
  model.projectId = PROJECT_ID;
  model.monitorType = MonitorType.Metrics;
  model.name = "Pods by name";
  return model;
}

function criteriaInstance(): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data!.id = CRITERIA_ID;
  instance.data!.name = CRITERIA_NAME;
  instance.data!.createIncidents = false;
  instance.data!.createAlerts = true;
  instance.data!.alerts = [
    {
      id: "alert-template-1",
      title: "Pod restarting",
      description: "A pod keeps restarting.",
      alertSeverityId: SEVERITY_ID,
      autoResolveAlert: true,
      onCallPolicyIds: [],
    },
  ];
  return instance;
}

const dataToProcess: ProbeMonitorResponse = {
  projectId: PROJECT_ID,
  monitorId: MONITOR_ID,
  monitoredAt: new Date("2026-12-03T10:04:00.000Z"),
} as unknown as ProbeMonitorResponse;

function seriesMatch(index: number): PerSeriesCriteriaMatch {
  return {
    criteriaMetId: CRITERIA_ID,
    fingerprint: `fp-${index}`,
    labels: { "k8s.pod.name": `checkout-${index}` },
    rootCause: `checkout-${index} restarted 4 times`,
  };
}

function seriesOf(from: number, to: number): Array<PerSeriesCriteriaMatch> {
  const series: Array<PerSeriesCriteriaMatch> = [];

  for (let index: number = from; index < to; index++) {
    series.push(seriesMatch(index));
  }

  return series;
}

function fingerprintsOf(from: number, to: number): Array<string> {
  return seriesOf(from, to).map((match: PerSeriesCriteriaMatch): string => {
    return match.fingerprint;
  });
}

function isRollup(alert: Alert): boolean {
  return MetricSeriesFingerprint.isRollupFingerprint(alert.seriesFingerprint);
}

let createdAlerts: Array<Alert>;
// The labels of the series whose resources were read before the pass.
let labelsReadBefore: Array<JSONObject>;

beforeEach(() => {
  mockProjectStates();
  createdAlerts = [];
  labelsReadBefore = [];

  jest.spyOn(AlertService, "findBy").mockResolvedValue([]);

  jest
    .spyOn(AlertSeverityService, "findOneBy")
    .mockImplementation(async (): Promise<AlertSeverity | null> => {
      const severity: AlertSeverity = new AlertSeverity();
      severity._id = SEVERITY_ID.toString();
      severity.projectId = PROJECT_ID;
      return severity;
    });

  jest
    .spyOn(MonitorResourceContextUtil, "resolveResourceContextForMonitor")
    .mockResolvedValue(MonitorResourceContextUtil.emptyContext());
  jest
    .spyOn(MonitorResourceContextUtil, "resolveLinkedResourcesForMonitor")
    .mockResolvedValue(MonitorResourceContextUtil.emptyContext());

  jest
    .spyOn(SeriesResourcesOfEvaluation.prototype, "resolve")
    .mockImplementation(
      async (seriesLabels: ReadonlyArray<JSONObject>): Promise<void> => {
        labelsReadBefore.push(...seriesLabels);
      },
    );
  jest
    .spyOn(SeriesResourcesOfEvaluation.prototype, "linkSeriesResourcesToModel")
    .mockResolvedValue(undefined);

  jest
    .spyOn(NetworkDeviceOwnerUserService, "getDeviceOwnersForMonitor")
    .mockResolvedValue({ ownerUserIds: [], ownerTeamIds: [] });

  jest
    .spyOn(AlertService, "create")
    .mockImplementation(async (createBy: unknown): Promise<Alert> => {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, CREATE_LATENCY_MS);
      });

      const alert: Alert = (createBy as { data: Alert }).data;
      alert._id = ObjectID.generate().toString();
      createdAlerts.push(alert);
      return alert;
    });

  jest
    .spyOn(AlertService, "addOwners")
    .mockResolvedValue(OwnerRuleAssignment.noOwnersAdded());

  jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined as never;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function createPass(input: {
  series: Array<PerSeriesCriteriaMatch>;
  openAlerts?: Array<Alert> | undefined;
  summary?: MonitorEvaluationSummary | undefined;
  suppressedSeriesFingerprints?: Set<string> | undefined;
  keepEvaluationLock?: (() => Promise<void>) | undefined;
}): Promise<void> {
  await MonitorAlert.criteriaMetCreateAlertsAndUpdateMonitorStatus({
    criteriaInstance: criteriaInstance(),
    monitor: monitor(),
    dataToProcess: dataToProcess,
    rootCause: "Pods are restarting",
    autoResolveCriteriaInstanceIdAlertIdsDictionary: {},
    props: {},
    matchesPerSeries: input.series,
    openAlerts: input.openAlerts || [],
    evaluationSummary: input.summary,
    suppressedSeriesFingerprints: input.suppressedSeriesFingerprints,
    keepEvaluationLock: input.keepEvaluationLock,
  });
}

function newSummary(): MonitorEvaluationSummary {
  return {
    criteriaResults: [],
    events: [],
  } as unknown as MonitorEvaluationSummary;
}

describe("the alert create pass, over more breaching series than it opens alerts for at once", () => {
  /*
   * Given long enough for the pass as it was - an alert for every series - to
   * finish, and fail on what it opened rather than on the time it took.
   */
  it("REGRESSION (#12327): 5,000 breaching series open 50 alerts and one more for the other 4,950, within the lock's budget", async () => {
    const summary: MonitorEvaluationSummary = newSummary();
    let lockChecks: number = 0;

    const startedAt: number = Date.now();

    await createPass({
      series: seriesOf(0, 5000),
      summary,
      keepEvaluationLock: async (): Promise<void> => {
        lockChecks++;
      },
    });

    const tookMs: number = Date.now() - startedAt;

    // At most the limit and one more: not one alert per series.
    expect(AlertService.create).toHaveBeenCalledTimes(
      MAX_SERIES_RECORDS_PER_EVALUATION + 1,
    );
    expect(createdAlerts).toHaveLength(MAX_SERIES_RECORDS_PER_EVALUATION + 1);
    expect(tookMs).toBeLessThan(MONITOR_EVALUATION_LOCK_TIMEOUT_MS);

    // The lock is still checked before each series, the held back ones too.
    expect(lockChecks).toBe(5000 + 1);

    // The first 50, each its own, as before.
    const own: Array<Alert> = createdAlerts.slice(
      0,
      MAX_SERIES_RECORDS_PER_EVALUATION,
    );
    expect(
      own.map((alert: Alert): string => {
        return String(alert.seriesFingerprint);
      }),
    ).toEqual(fingerprintsOf(0, MAX_SERIES_RECORDS_PER_EVALUATION));
    expect(own.some(isRollup)).toBe(false);
    expect(
      own.every((alert: Alert): boolean => {
        return alert.rolledUpSeriesFingerprints === undefined;
      }),
    ).toBe(true);

    // The one after them stands for the rest.
    const rollup: Alert = createdAlerts[MAX_SERIES_RECORDS_PER_EVALUATION]!;
    expect(isRollup(rollup)).toBe(true);
    expect(rollup.rolledUpSeriesFingerprints).toEqual(
      fingerprintsOf(MAX_SERIES_RECORDS_PER_EVALUATION, 5000),
    );
    expect(rollup.createdCriteriaId).toBe(CRITERIA_ID);
    expect(rollup.title).toBe("Pod restarting - 4950 more series");
    expect(rollup.description).toContain("A pod keeps restarting.");
    expect(rollup.description).toContain("**4950 more series**");
    expect(rollup.description).toContain("checkout-50");
    expect(rollup.description).toContain("and 4850 more");
    expect(rollup.rootCause).toContain(
      "4950 more series met this criteria. The first of them, Pod: checkout-50:",
    );
    expect(rollup.rootCause).toContain("checkout-50 restarted 4 times");
    // About no one series: no labels of one.
    expect(rollup.seriesLabels).toBeUndefined();

    // The resources of the 4,950 are never read before the pass.
    expect(labelsReadBefore).toHaveLength(MAX_SERIES_RECORDS_PER_EVALUATION);

    // The monitor log says what the one more alert is.
    const created: Array<MonitorEvaluationSummary["events"][number]> =
      summary.events.filter(
        (event: MonitorEvaluationSummary["events"][number]): boolean => {
          return event.type === "alert-created";
        },
      );
    expect(created).toHaveLength(MAX_SERIES_RECORDS_PER_EVALUATION + 1);
    expect(created[MAX_SERIES_RECORDS_PER_EVALUATION]!.message).toBe(
      `Alert triggered from criteria "${CRITERIA_NAME}" for 4950 more series: an evaluation opens at most ${MAX_SERIES_RECORDS_PER_EVALUATION} alerts of a criteria at once, and this one stands for the rest.`,
    );
    // An event about the whole monitor, never one series.
    expect(
      created[MAX_SERIES_RECORDS_PER_EVALUATION]!.seriesFingerprint,
    ).toBeUndefined();
  }, 120000);

  it("the next evaluation opens nothing more for them; a series that starts to breach then opens its own", async () => {
    await createPass({ series: seriesOf(0, 5000) });

    const firstPass: Array<Alert> = [...createdAlerts];
    const rollup: Alert = firstPass[MAX_SERIES_RECORDS_PER_EVALUATION]!;
    createdAlerts = [];

    const summary: MonitorEvaluationSummary = newSummary();

    await createPass({
      series: seriesOf(0, 5001),
      openAlerts: firstPass,
      summary,
    });

    expect(
      createdAlerts.map((alert: Alert): string => {
        return String(alert.seriesFingerprint);
      }),
    ).toEqual(["fp-5000"]);

    // Each of the 4,950 is skipped for the alert that stands for it.
    const skippedFor: Dictionary<number> = {};
    for (const event of summary.events) {
      if (event.type === "alert-skipped" && event.relatedAlertId) {
        skippedFor[event.relatedAlertId] =
          (skippedFor[event.relatedAlertId] || 0) + 1;
      }
    }
    expect(skippedFor[rollup.id!.toString()]).toBe(4950);
  });

  it("a series' own alert comes before the one that stands for it", async () => {
    const own: Alert = new Alert();
    own._id = ObjectID.generate().toString();
    own.createdCriteriaId = CRITERIA_ID;
    own.seriesFingerprint = "fp-7";

    const rollup: Alert = new Alert();
    rollup._id = ObjectID.generate().toString();
    rollup.createdCriteriaId = CRITERIA_ID;
    rollup.seriesFingerprint = MetricSeriesFingerprint.RollupFingerprintPrefix;
    rollup.rolledUpSeriesFingerprints = ["fp-7", "fp-8"];

    const summary: MonitorEvaluationSummary = newSummary();

    await createPass({
      series: seriesOf(7, 9),
      openAlerts: [rollup, own],
      summary,
    });

    expect(createdAlerts).toEqual([]);
    expect(
      summary.events.map(
        (event: MonitorEvaluationSummary["events"][number]): string => {
          return String(event.relatedAlertId);
        },
      ),
    ).toEqual([own.id!.toString(), rollup.id!.toString()]);
  });

  it("another criteria's alert standing for a series does not hold this one's back", async () => {
    const rollup: Alert = new Alert();
    rollup._id = ObjectID.generate().toString();
    rollup.createdCriteriaId = OTHER_CRITERIA_ID;
    rollup.seriesFingerprint = MetricSeriesFingerprint.RollupFingerprintPrefix;
    rollup.rolledUpSeriesFingerprints = ["fp-1", "fp-2"];

    await createPass({ series: seriesOf(0, 3), openAlerts: [rollup] });

    expect(
      createdAlerts.map((alert: Alert): string => {
        return String(alert.seriesFingerprint);
      }),
    ).toEqual(["fp-0", "fp-1", "fp-2"]);
  });

  it(`up to ${MAX_SERIES_RECORDS_PER_EVALUATION} series to open, as before: each its own alert, and nothing more`, async () => {
    await createPass({
      series: seriesOf(0, MAX_SERIES_RECORDS_PER_EVALUATION),
    });

    expect(createdAlerts).toHaveLength(MAX_SERIES_RECORDS_PER_EVALUATION);
    expect(createdAlerts.some(isRollup)).toBe(false);
    expect(labelsReadBefore).toHaveLength(MAX_SERIES_RECORDS_PER_EVALUATION);
  });

  it("one series past the limit: one more alert, standing for that one", async () => {
    await createPass({
      series: seriesOf(0, MAX_SERIES_RECORDS_PER_EVALUATION + 1),
    });

    expect(createdAlerts).toHaveLength(MAX_SERIES_RECORDS_PER_EVALUATION + 1);
    expect(createdAlerts[MAX_SERIES_RECORDS_PER_EVALUATION]!.title).toBe(
      "Pod restarting - 1 more series",
    );
    expect(
      createdAlerts[MAX_SERIES_RECORDS_PER_EVALUATION]!
        .rolledUpSeriesFingerprints,
    ).toEqual([`fp-${MAX_SERIES_RECORDS_PER_EVALUATION}`]);
  });

  it("series already open or under maintenance do not count: only those that would open an alert do", async () => {
    // 100 series: 30 already open, 20 under maintenance, 50 to open.
    const openAlerts: Array<Alert> = seriesOf(0, 30).map(
      (match: PerSeriesCriteriaMatch): Alert => {
        const alert: Alert = new Alert();
        alert._id = ObjectID.generate().toString();
        alert.createdCriteriaId = CRITERIA_ID;
        alert.seriesFingerprint = match.fingerprint;
        return alert;
      },
    );

    await createPass({
      series: seriesOf(0, 100),
      openAlerts,
      suppressedSeriesFingerprints: new Set<string>(fingerprintsOf(30, 50)),
    });

    expect(
      createdAlerts.map((alert: Alert): string => {
        return String(alert.seriesFingerprint);
      }),
    ).toEqual(fingerprintsOf(50, 100));
  });

  it("a lost lock stops the pass before the alert that stands for the rest, too", async () => {
    let checks: number = 0;

    await expect(
      createPass({
        series: seriesOf(0, MAX_SERIES_RECORDS_PER_EVALUATION + 5),
        keepEvaluationLock: async (): Promise<void> => {
          checks++;

          if (checks > MAX_SERIES_RECORDS_PER_EVALUATION + 5) {
            throw new Error("the evaluation lost its lock");
          }
        },
      }),
    ).rejects.toThrow("the evaluation lost its lock");

    expect(createdAlerts).toHaveLength(MAX_SERIES_RECORDS_PER_EVALUATION);
    expect(createdAlerts.some(isRollup)).toBe(false);
  });

  it("a failed create of the one that stands for the rest is about no one series", async () => {
    jest
      .spyOn(AlertService, "create")
      .mockImplementation(async (createBy: unknown): Promise<Alert> => {
        const alert: Alert = (createBy as { data: Alert }).data;

        if (isRollup(alert)) {
          throw new Error("insert refused");
        }

        alert._id = ObjectID.generate().toString();
        createdAlerts.push(alert);
        return alert;
      });

    const summary: MonitorEvaluationSummary = newSummary();

    await createPass({
      series: seriesOf(0, MAX_SERIES_RECORDS_PER_EVALUATION + 3),
      summary,
    });

    expect(createdAlerts).toHaveLength(MAX_SERIES_RECORDS_PER_EVALUATION);

    const failed: Array<MonitorEvaluationSummary["events"][number]> =
      summary.events.filter(
        (event: MonitorEvaluationSummary["events"][number]): boolean => {
          return event.type === "alert-skipped";
        },
      );
    expect(failed).toHaveLength(1);
    expect(failed[0]!.title).toBe("Alert creation failed");
    expect(failed[0]!.message).toBe(
      "Could not create an alert: insert refused",
    );
    expect(failed[0]!.seriesFingerprint).toBeUndefined();
  });
});

/*
 * The alert that stands for many series resolves once none of them
 * breaches any more - read from the evaluation where absence is recovery,
 * and from what each request says where series are resolved only when
 * something says so.
 */
describe("the alert that stands for the rest, resolved", () => {
  const ROLLUP_FINGERPRINT: string = `${MetricSeriesFingerprint.RollupFingerprintPrefix}0001`;

  let openAlerts: Array<Alert>;
  let resolved: Array<{ alert: Alert; rootCause: string }>;
  let updates: Array<{ id: string; data: JSONObject }>;

  function rollupAlert(rolledUp: Array<string>): Alert {
    const alert: Alert = new Alert();
    alert._id = "00000000-0000-4000-8000-000000000001";
    alert.projectId = PROJECT_ID;
    alert.title = "Pod restarting - 3 more series";
    alert.createdCriteriaId = CRITERIA_ID;
    alert.seriesFingerprint = ROLLUP_FINGERPRINT;
    alert.rolledUpSeriesFingerprints = rolledUp;
    return alert;
  }

  beforeEach(() => {
    openAlerts = [];
    resolved = [];
    updates = [];

    jest.spyOn(AlertService, "findBy").mockImplementation(async () => {
      return openAlerts as never;
    });
    jest
      .spyOn(AlertStateService, "getUnresolvedAlertStateIds")
      .mockResolvedValue([ObjectID.generate()] as never);
    jest
      .spyOn(
        MonitorAlert as unknown as {
          resolveOpenAlert: (input: {
            openAlert: Alert;
            rootCause: string;
          }) => Promise<void>;
        },
        "resolveOpenAlert",
      )
      .mockImplementation(
        async (input: { openAlert: Alert; rootCause: string }) => {
          resolved.push({ alert: input.openAlert, rootCause: input.rootCause });
        },
      );
    jest
      .spyOn(AlertService, "updateOneById")
      .mockImplementation(async (updateBy: unknown): Promise<never> => {
        const update: { id: ObjectID; data: JSONObject } = updateBy as {
          id: ObjectID;
          data: JSONObject;
        };
        updates.push({ id: update.id.toString(), data: update.data });
        return undefined as never;
      });
  });

  describe("by absence, as a grouped metric monitor's evaluations read it", () => {
    async function evaluate(input: {
      breaching: Array<string>;
      byCriteria?: boolean | undefined;
    }): Promise<Array<Alert>> {
      const breaching: Set<string> = new Set<string>(input.breaching);

      return await MonitorAlert.checkOpenAlertsAndCloseIfResolved({
        projectId: PROJECT_ID,
        monitorId: MONITOR_ID,
        autoResolveCriteriaInstanceIdAlertIdsDictionary: {
          [CRITERIA_ID]: ["alert-template-1"],
        },
        rootCause: "Pods are restarting",
        criteriaInstance: criteriaInstance(),
        dataToProcess: dataToProcess,
        breachingSeriesFingerprints: breaching,
        breachingSeriesFingerprintsByCriteriaId: input.byCriteria
          ? { [CRITERIA_ID]: breaching }
          : undefined,
        criteriaInstancesById: { [CRITERIA_ID]: criteriaInstance() },
      });
    }

    it.each([
      { byCriteria: false, read: "the evaluation's breaching series" },
      { byCriteria: true, read: "each criteria's breaching series" },
    ])(
      "stays open while any of its series breaches, and resolves when none does, from $read",
      async (input: { byCriteria: boolean; read: string }) => {
        openAlerts = [rollupAlert(["fp-50", "fp-51", "fp-52"])];

        // fp-52 still breaches; fp-50 and fp-51 recovered.
        expect(
          await evaluate({
            breaching: ["fp-0", "fp-52"],
            byCriteria: input.byCriteria,
          }),
        ).toHaveLength(1);
        expect(resolved).toEqual([]);

        // None of them breaches, though another series still does.
        expect(
          await evaluate({
            breaching: ["fp-0", "fp-1"],
            byCriteria: input.byCriteria,
          }),
        ).toEqual([]);
        expect(resolved).toHaveLength(1);
        expect(resolved[0]!.rootCause).toBe(
          `None of the 3 series it stood for satisfies criteria "${CRITERIA_NAME}" any more.`,
        );
      },
    );

    it("its own fingerprint breaching means nothing: it is no series", async () => {
      openAlerts = [rollupAlert(["fp-50"])];

      await evaluate({ breaching: [ROLLUP_FINGERPRINT] });

      expect(resolved).toHaveLength(1);
    });

    it("never changes the series it stands for: nobody is told of the ones that recover", async () => {
      openAlerts = [rollupAlert(["fp-50", "fp-51"])];

      await evaluate({ breaching: ["fp-51"] });

      expect(updates).toEqual([]);
    });
  });

  describe("where series are resolved only when something says so", () => {
    async function report(input: {
      recovered: Array<string>;
      byCriteria?: Dictionary<Array<string>> | undefined;
      autoResolve?: boolean | undefined;
    }): Promise<void> {
      await MonitorAlert.resolveSeriesAlertsByFingerprint({
        monitor: monitor(),
        fingerprints: input.recovered,
        fingerprintsByCriteriaId: input.byCriteria,
        rootCause: "Incoming request reported this key as resolved.",
        dataToProcess: {} as DataToProcess,
        autoResolveCriteriaInstanceIdAlertIdsDictionary:
          input.autoResolve === false
            ? {}
            : { [CRITERIA_ID]: ["alert-template-1"] },
      });
    }

    it("stands for fewer as its series are reported recovered, and resolves with the last of them", async () => {
      openAlerts = [rollupAlert(["fp-50", "fp-51", "fp-52"])];

      await report({ recovered: ["fp-51", "fp-9"] });

      expect(resolved).toEqual([]);
      expect(updates).toEqual([
        {
          id: "00000000-0000-4000-8000-000000000001",
          data: { rolledUpSeriesFingerprints: ["fp-50", "fp-52"] },
        },
      ]);

      openAlerts = [rollupAlert(["fp-50", "fp-52"])];
      updates = [];

      await report({ recovered: ["fp-50", "fp-52"] });

      expect(updates).toEqual([]);
      expect(resolved).toHaveLength(1);
      expect(resolved[0]!.rootCause).toBe(
        "Incoming request reported this key as resolved.",
      );
    });

    it("a report naming none of its series changes nothing", async () => {
      openAlerts = [rollupAlert(["fp-50", "fp-51"])];

      await report({ recovered: ["fp-9", ROLLUP_FINGERPRINT] });

      expect(updates).toEqual([]);
      expect(resolved).toEqual([]);
    });

    it("only what the criteria that opened it reads recovered counts", async () => {
      openAlerts = [rollupAlert(["fp-50", "fp-51"])];

      await report({
        recovered: ["fp-50", "fp-51"],
        byCriteria: {
          [CRITERIA_ID]: ["fp-51"],
          [OTHER_CRITERIA_ID]: ["fp-50"],
        },
      });

      expect(updates).toEqual([
        {
          id: "00000000-0000-4000-8000-000000000001",
          data: { rolledUpSeriesFingerprints: ["fp-50"] },
        },
      ]);
      expect(resolved).toEqual([]);
    });

    it("with Auto Resolve Alert off, it is left as it is", async () => {
      openAlerts = [rollupAlert(["fp-50", "fp-51"])];

      await report({ recovered: ["fp-50", "fp-51"], autoResolve: false });

      expect(updates).toEqual([]);
      expect(resolved).toEqual([]);
    });

    it("is never resolved by absence there", async () => {
      openAlerts = [rollupAlert(["fp-50"])];

      const survivors: Array<Alert> =
        await MonitorAlert.checkOpenAlertsAndCloseIfResolved({
          projectId: PROJECT_ID,
          monitorId: MONITOR_ID,
          autoResolveCriteriaInstanceIdAlertIdsDictionary: {
            [CRITERIA_ID]: ["alert-template-1"],
          },
          rootCause: "A request arrived",
          criteriaInstance: criteriaInstance(),
          dataToProcess: dataToProcess,
          breachingSeriesFingerprints: new Set<string>(),
          disableSeriesAbsenceResolution: true,
        });

      expect(survivors).toHaveLength(1);
      expect(resolved).toEqual([]);
    });
  });
});
