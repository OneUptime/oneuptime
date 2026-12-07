import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import ClaimedMonitor, {
  PROBE_MONITOR_STEPS_VERSION,
} from "../../../../Server/Utils/Probe/ClaimedMonitor";
import Hostname from "../../../../Types/API/Hostname";
import HTTPMethod from "../../../../Types/API/HTTPMethod";
import URL from "../../../../Types/API/URL";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import FilterCondition from "../../../../Types/Filter/FilterCondition";
import {
  CheckOn,
  CriteriaFilter,
  FilterType,
} from "../../../../Types/Monitor/CriteriaFilter";
import MonitorCriteria from "../../../../Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "../../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../../../Types/Monitor/MonitorSteps";
import MonitorStepsColumnTransformer from "../../../../Types/Monitor/MonitorStepsColumnTransformer";
import MonitorType, {
  MonitorTypeHelper,
} from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * A MONITOR'S STEPS AS A PROBE IS HANDED THEM, MADE ONCE AND KEPT (#12302).
 *
 * The claim kept reading every claimed monitor's whole steps - criteria,
 * incident and alert templates and all - on every check, for the route to
 * take the criteria out again (ClaimedMonitor.stripCriteriaForProbe). Now
 * the monitor keeps them stripped (Monitor.probeMonitorSteps), made by
 * ClaimedMonitor.deriveProbeMonitorSteps from the steps as stored, and the
 * claim reads those. What is pinned here:
 *
 *   - handed out, they answer a probe to the byte as the whole steps do,
 *     for every type a probe checks, and for the criteria the two flags a
 *     probe reads are worked out from;
 *   - they are a fraction of the whole steps (#12302 asks for 2.5 times
 *     less at least);
 *   - they are the steps as stored, with only the criteria emptied and the
 *     flags written in: what this release does not read of a step is kept;
 *   - they keep the flags, which the steps' own column transformer drops -
 *     so they are written as JSON;
 *   - steps that cannot be made so give none, and the claim hands those
 *     out whole as before;
 *   - what they are is pinned with PROBE_MONITOR_STEPS_VERSION, so a
 *     change to them comes with a new version;
 *   - a Website or API step carries the retry hints worked out from its
 *     criteria (#12305), and handed on stripped they are never worked out
 *     again from the empty criteria.
 *
 * ProbeMonitorStepsPostgres.test.ts keeps and reads them on Postgres.
 */

const MONITOR_ID: string = "1f1f1f1f-0000-4000-8000-00000000001f";
const PROJECT_ID: string = "2e2e2e2e-0000-4000-8000-00000000002e";

const PROBE_TYPES: Array<MonitorType> = Object.values(MonitorType).filter(
  (type: MonitorType): boolean => {
    return MonitorTypeHelper.isProbableMonitor(type);
  },
);

// Steps as the Dashboard makes them for a new monitor of `type`.
function defaultSteps(type: MonitorType): MonitorSteps {
  const steps: MonitorSteps = MonitorSteps.getDefaultMonitorSteps({
    defaultMonitorStatusId: ObjectID.generate(),
    monitorType: type,
    monitorName: "Checkout API (production, eu-west-1)",
    onlineMonitorStatusId: ObjectID.generate(),
    offlineMonitorStatusId: ObjectID.generate(),
    defaultIncidentSeverityId: ObjectID.generate(),
    defaultAlertSeverityId: ObjectID.generate(),
  });

  const step: MonitorStep = steps.data!.monitorStepsInstanceArray[0]!;

  if (type === MonitorType.Ping || type === MonitorType.DNS) {
    step.data!.monitorDestination = Hostname.fromString("example.com");
  } else {
    step.data!.monitorDestination = URL.fromString(
      "https://example.com/health",
    );
  }

  return steps;
}

// Steps as the database holds them: what the column's transformer writes, as JSON.
function asStored(steps: MonitorSteps): JSONObject {
  return JSON.parse(
    JSON.stringify(MonitorSteps.getDatabaseTransformer().to(steps)),
  ) as JSONObject;
}

// Criteria with one filter.
function criteriaChecking(checkOn: CheckOn): MonitorCriteria {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data!.filters = [
    {
      checkOn: checkOn,
      filterType:
        checkOn === CheckOn.ResponseBody
          ? FilterType.Contains
          : FilterType.True,
      value: checkOn === CheckOn.ResponseBody ? "healthy" : undefined,
    },
  ];

  const criteria: MonitorCriteria = new MonitorCriteria();
  criteria.data!.monitorCriteriaInstanceArray = [instance];

  return criteria;
}

/*
 * What a probe is handed of a monitor whose steps the claim read as
 * `monitorSteps`: as the route answers it - read as the claim reads a row,
 * the criteria stripped, written as the answer writes a monitor.
 */
function answerOf(monitorSteps: unknown, monitorType: MonitorType): string {
  const monitor: Monitor = ClaimedMonitor.fromRow({
    monitorId: MONITOR_ID,
    monitorProjectId: PROJECT_ID,
    monitorType: monitorType,
    monitoringInterval: "* * * * *",
    monitorSteps: monitorSteps,
  });

  ClaimedMonitor.stripCriteriaForProbe(monitor);

  return JSON.stringify(BaseModel.toJSONArray([monitor], Monitor));
}

function derive(
  monitorSteps: unknown,
  monitorType: MonitorType,
): JSONObject | null {
  return ClaimedMonitor.deriveProbeMonitorSteps({
    monitorSteps: monitorSteps,
    monitorType: monitorType,
  });
}

function stepValuesOf(steps: JSONObject | null): Array<JSONObject> {
  return (
    (steps!["value"] as JSONObject)["monitorStepsInstanceArray"] as JSONArray
  ).map((step: unknown): JSONObject => {
    return (step as JSONObject)["value"] as JSONObject;
  });
}

function deepFreeze<T>(value: T): T {
  if (value && typeof value === "object") {
    for (const child of Object.values(value as Record<string, unknown>)) {
      deepFreeze(child);
    }

    Object.freeze(value);
  }

  return value;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ClaimedMonitor.deriveProbeMonitorSteps", () => {
  test("handed out, they answer a probe to the byte as the whole steps do, for every type a probe checks", () => {
    expect(PROBE_TYPES.length).toBeGreaterThanOrEqual(10);

    for (const type of PROBE_TYPES) {
      const stored: JSONObject = asStored(defaultSteps(type));
      const derived: JSONObject | null = derive(stored, type);

      expect({ type, made: derived !== null }).toEqual({ type, made: true });
      expect({ type, answer: answerOf(derived, type) }).toEqual({
        type,
        answer: answerOf(stored, type),
      });
    }
  });

  test("a Website step keeps whether it may check with HEAD, as worked out from its criteria", () => {
    const cases: Array<{
      requestType: HTTPMethod;
      checkOn: CheckOn | null;
      useHeadRequest: boolean;
    }> = [
      // Nothing reads the body: HEAD answers the criteria.
      { requestType: HTTPMethod.GET, checkOn: null, useHeadRequest: true },
      {
        requestType: HTTPMethod.GET,
        checkOn: CheckOn.ResponseBody,
        useHeadRequest: false,
      },
      {
        requestType: HTTPMethod.GET,
        checkOn: CheckOn.JavaScriptExpression,
        useHeadRequest: false,
      },
      { requestType: HTTPMethod.POST, checkOn: null, useHeadRequest: false },
    ];

    for (const one of cases) {
      const steps: MonitorSteps = defaultSteps(MonitorType.Website);
      const step: MonitorStep = steps.data!.monitorStepsInstanceArray[0]!;
      step.data!.requestType = one.requestType;

      if (one.checkOn) {
        step.data!.monitorCriteria = criteriaChecking(one.checkOn);
      }

      const stored: JSONObject = asStored(steps);
      const derived: JSONObject | null = derive(stored, MonitorType.Website);

      expect({
        ...one,
        kept: stepValuesOf(derived)[0]!["useHeadRequest"],
      }).toEqual({
        ...one,
        kept: one.useHeadRequest,
      });
      expect(answerOf(derived, MonitorType.Website)).toBe(
        answerOf(stored, MonitorType.Website),
      );
    }
  });

  test("a DNS step keeps whether it checks DNSSEC, as worked out from its criteria", () => {
    for (const withDnssec of [true, false]) {
      const steps: MonitorSteps = defaultSteps(MonitorType.DNS);
      steps.data!.monitorStepsInstanceArray[0]!.data!.monitorCriteria =
        criteriaChecking(
          withDnssec ? CheckOn.DnssecIsValid : CheckOn.DnsIsOnline,
        );

      const stored: JSONObject = asStored(steps);
      const derived: JSONObject | null = derive(stored, MonitorType.DNS);

      expect(stepValuesOf(derived)[0]!["checkDnssec"]).toBe(withDnssec);
      expect(answerOf(derived, MonitorType.DNS)).toBe(
        answerOf(stored, MonitorType.DNS),
      );
    }
  });

  test("each step gets its own flags, from its own criteria", () => {
    const steps: MonitorSteps = defaultSteps(MonitorType.Website);
    const second: MonitorStep = MonitorStep.fromJSON(
      steps.data!.monitorStepsInstanceArray[0]!.toJSON(),
    );
    second.data!.id = ObjectID.generate().toString();
    second.data!.monitorCriteria = criteriaChecking(CheckOn.ResponseBody);
    steps.data!.monitorStepsInstanceArray.push(second);

    const stored: JSONObject = asStored(steps);
    const derived: JSONObject | null = derive(stored, MonitorType.Website);

    expect(
      stepValuesOf(derived).map((value: JSONObject): unknown => {
        return value["useHeadRequest"];
      }),
    ).toEqual([true, false]);
    expect(answerOf(derived, MonitorType.Website)).toBe(
      answerOf(stored, MonitorType.Website),
    );
  });

  test("a type that reads neither flag gets neither", () => {
    for (const type of [
      MonitorType.API,
      MonitorType.Ping,
      MonitorType.SSLCertificate,
    ]) {
      const value: JSONObject = stepValuesOf(
        derive(asStored(defaultSteps(type)), type),
      )[0]!;

      expect({
        type,
        keys: Object.keys(value).filter((key: string): boolean => {
          return key === "useHeadRequest" || key === "checkDnssec";
        }),
      }).toEqual({ type, keys: [] });
    }
  });

  test("they are a fraction of the whole steps: at least 2.5 times smaller with the criteria a monitor starts with", () => {
    for (const type of [
      MonitorType.Website,
      MonitorType.API,
      MonitorType.Ping,
      MonitorType.DNS,
      MonitorType.SSLCertificate,
    ]) {
      const stored: JSONObject = asStored(defaultSteps(type));
      const whole: number = JSON.stringify(stored).length;
      const forProbe: number = JSON.stringify(derive(stored, type)).length;

      expect({ type, smallerBy: whole / forProbe >= 2.5 }).toEqual({
        type,
        smallerBy: true,
      });
    }
  });

  /*
   * What they are, pinned with the version they are made by: change what a
   * probe is handed of a step - stripCriteriaForProbe, a flag, this - and
   * this fails until PROBE_MONITOR_STEPS_VERSION is counted up with it, so
   * no monitor keeps handing out steps made the older way.
   */
  test("are the steps as stored, with only the criteria emptied and the flags written in - version 2", () => {
    const steps: MonitorSteps = defaultSteps(MonitorType.Website);
    steps.data!.monitorStepsInstanceArray[0]!.data!.monitorCriteria =
      criteriaChecking(CheckOn.ResponseBody);

    const stored: JSONObject = asStored(steps);
    const storedStep: JSONObject = (
      (stored["value"] as JSONObject)["monitorStepsInstanceArray"] as JSONArray
    )[0] as JSONObject;

    expect(PROBE_MONITOR_STEPS_VERSION).toBe(2);
    expect(derive(stored, MonitorType.Website)).toEqual({
      ...stored,
      value: {
        ...(stored["value"] as JSONObject),
        monitorStepsInstanceArray: [
          {
            ...storedStep,
            value: {
              ...(storedStep["value"] as JSONObject),
              monitorCriteria: {
                _type: "MonitorCriteria",
                value: { monitorCriteriaInstanceArray: [] },
              },
              useHeadRequest: false,
              // Its one criteria opens nothing and sets no status: no answer is worth asking for again.
              healthyErrorStatusCodes: [[400, 599]],
              retrySlowResponses: false,
            },
          },
        ],
      },
    });
  });

  test("keep what this release does not read of a step, or of the steps, for the release that does", () => {
    const stored: JSONObject = asStored(defaultSteps(MonitorType.API));
    const value: JSONObject = stored["value"] as JSONObject;
    const step: JSONObject = (
      value["monitorStepsInstanceArray"] as JSONArray
    )[0] as JSONObject;

    (step["value"] as JSONObject)["aSettingANewerReleaseWrites"] = {
      retries: 3,
    };
    value["anotherOne"] = "kept";

    const derived: JSONObject | null = derive(stored, MonitorType.API);

    expect(stepValuesOf(derived)[0]!["aSettingANewerReleaseWrites"]).toEqual({
      retries: 3,
    });
    expect((derived!["value"] as JSONObject)["anotherOne"]).toBe("kept");
  });

  test("keep the flags a probe reads, which the steps' own column transformer drops - so they are written as JSON", () => {
    const steps: MonitorSteps = defaultSteps(MonitorType.DNS);
    steps.data!.monitorStepsInstanceArray[0]!.data!.monitorCriteria =
      criteriaChecking(CheckOn.DnssecIsValid);

    const derived: JSONObject | null = derive(asStored(steps), MonitorType.DNS);
    const throughTheColumn: JSONObject = MonitorStepsColumnTransformer.to(
      MonitorStepsColumnTransformer.from(derived),
    ) as JSONObject;

    expect(stepValuesOf(derived)[0]!["checkDnssec"]).toBe(true);
    expect(stepValuesOf(throughTheColumn)[0]!["checkDnssec"]).toBeUndefined();
    // Read back as the claim reads them, they hand the flag on.
    expect(
      ClaimedMonitor.fromRow({ monitorSteps: derived }).monitorSteps!.data!
        .monitorStepsInstanceArray[0]!.data!.checkDnssec,
    ).toBe(true);
  });

  test("are plain JSON, change nothing of the steps they are made from, and made again from themselves are the same", () => {
    // Frozen: a write to the steps read would throw.
    const stored: JSONObject = deepFreeze(
      asStored(defaultSteps(MonitorType.Website)),
    );
    const before: string = JSON.stringify(stored);
    const derived: JSONObject | null = derive(stored, MonitorType.Website);

    expect(derived).not.toBeNull();
    expect(JSON.stringify(stored)).toBe(before);
    expect(JSON.parse(JSON.stringify(derived))).toEqual(derived);
    expect(derive(derived, MonitorType.Website)).toEqual(derived);
  });

  test("steps that cannot be made so give none: the claim hands those out whole, as it always did", () => {
    const step: JSONObject = (
      (asStored(defaultSteps(MonitorType.Website))["value"] as JSONObject)[
        "monitorStepsInstanceArray"
      ] as JSONArray
    )[0] as JSONObject;

    const cannot: Array<unknown> = [
      null,
      undefined,
      "steps",
      42,
      [],
      { not: "monitor steps" },
      { _type: "MonitorSteps" },
      { _type: "MonitorSteps", value: "steps" },
      { _type: "MonitorSteps", value: {} },
      { _type: "MonitorSteps", value: { monitorStepsInstanceArray: "steps" } },
      {
        _type: "MonitorSteps",
        value: { monitorStepsInstanceArray: [{ not: "a step" }] },
      },
      {
        _type: "MonitorSteps",
        value: { monitorStepsInstanceArray: [step, null] },
      },
      { _type: "SomethingElse", value: { monitorStepsInstanceArray: [step] } },
    ];

    for (const monitorSteps of cannot) {
      expect({
        monitorSteps,
        made: derive(monitorSteps, MonitorType.Website),
      }).toEqual({
        monitorSteps,
        made: null,
      });
    }
  });

  test("no steps at all - an empty list - are steps: made, and handed out as the whole steps are", () => {
    const stored: JSONObject = {
      _type: "MonitorSteps",
      value: { monitorStepsInstanceArray: [] },
    };
    const derived: JSONObject | null = derive(stored, MonitorType.Website);

    expect(derived).toEqual(stored);
    expect(answerOf(derived, MonitorType.Website)).toBe(
      answerOf(stored, MonitorType.Website),
    );
  });

  test("steps that would answer a probe otherwise than the whole steps do are never kept", () => {
    const steps: MonitorSteps = defaultSteps(MonitorType.Website);
    steps.data!.monitorStepsInstanceArray[0]!.data!.requestType =
      HTTPMethod.POST;

    // Worked out wrong while they are made, right when the whole steps are stripped.
    jest
      .spyOn(ClaimedMonitor, "computeUseHeadRequest")
      .mockReturnValueOnce(true);

    expect(derive(asStored(steps), MonitorType.Website)).toBeNull();
  });
});

/*
 * THE RETRY HINTS (#12305): what a Website or API probe needs of a step's
 * criteria to decide what it asks again - the error statuses they take as
 * healthy, and whether one reads the response time.
 */
describe("ClaimedMonitor.deriveProbeMonitorSteps - the retry hints", () => {
  const OPERATIONAL: ObjectID = ObjectID.generate();
  const OFFLINE: ObjectID = ObjectID.generate();

  // Steps as the Dashboard makes them, the default status the operational one, with these criteria.
  function stepsWith(
    type: MonitorType,
    instances?: Array<MonitorCriteriaInstance>,
  ): MonitorSteps {
    const steps: MonitorSteps = MonitorSteps.getDefaultMonitorSteps({
      defaultMonitorStatusId: OPERATIONAL,
      monitorType: type,
      monitorName: "Checkout",
      onlineMonitorStatusId: OPERATIONAL,
      offlineMonitorStatusId: OFFLINE,
      defaultIncidentSeverityId: ObjectID.generate(),
      defaultAlertSeverityId: ObjectID.generate(),
    });
    const step: MonitorStep = steps.data!.monitorStepsInstanceArray[0]!;
    step.data!.monitorDestination = URL.fromString(
      "https://example.com/account",
    );

    if (instances) {
      const criteria: MonitorCriteria = new MonitorCriteria();
      criteria.data!.monitorCriteriaInstanceArray = instances;
      step.data!.monitorCriteria = criteria;
    }

    return steps;
  }

  function criteriaWith(data: {
    filters: Array<CriteriaFilter>;
    filterCondition: FilterCondition;
    isOffline: boolean;
  }): MonitorCriteriaInstance {
    const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
    instance.data!.filters = data.filters;
    instance.data!.filterCondition = data.filterCondition;
    instance.data!.changeMonitorStatus = true;
    instance.data!.monitorStatusId = data.isOffline ? OFFLINE : OPERATIONAL;

    if (data.isOffline) {
      instance.data!.createIncidents = true;
      instance.data!.incidents = [
        {
          id: ObjectID.generate().toString(),
          title: "Offline",
          description: "Offline",
          incidentSeverityId: ObjectID.generate(),
        },
      ];
    }

    return instance;
  }

  // "This status is online, anything else is offline."
  function onlineOn(statusCode: number): Array<MonitorCriteriaInstance> {
    return [
      criteriaWith({
        filters: [
          {
            checkOn: CheckOn.ResponseStatusCode,
            filterType: FilterType.EqualTo,
            value: statusCode,
          },
        ],
        filterCondition: FilterCondition.All,
        isOffline: false,
      }),
      criteriaWith({
        filters: [
          {
            checkOn: CheckOn.IsOnline,
            filterType: FilterType.False,
            value: undefined,
          },
          {
            checkOn: CheckOn.ResponseStatusCode,
            filterType: FilterType.NotEqualTo,
            value: statusCode,
          },
        ],
        filterCondition: FilterCondition.Any,
        isOffline: true,
      }),
    ];
  }

  function slowIsOffline(): Array<MonitorCriteriaInstance> {
    return [
      criteriaWith({
        filters: [
          {
            checkOn: CheckOn.ResponseTime,
            filterType: FilterType.GreaterThan,
            value: 3000,
          },
        ],
        filterCondition: FilterCondition.All,
        isOffline: true,
      }),
    ];
  }

  test.each([
    {
      name: "a new Website monitor's criteria: every error answer still tried again, HEAD kept",
      type: MonitorType.Website,
      instances: undefined,
      healthyErrorStatusCodes: [],
      retrySlowResponses: false,
      useHeadRequest: true,
    },
    {
      name: "a new API monitor's criteria: every error answer still tried again",
      type: MonitorType.API,
      instances: undefined,
      healthyErrorStatusCodes: [],
      retrySlowResponses: false,
      useHeadRequest: undefined,
    },
    {
      name: "a Website page behind a login: its 401 not asked again, and asked with GET",
      type: MonitorType.Website,
      instances: onlineOn(401),
      healthyErrorStatusCodes: [[401, 401]],
      retrySlowResponses: false,
      useHeadRequest: false,
    },
    {
      name: "an API address that must stay gone: its 404 not asked again",
      type: MonitorType.API,
      instances: onlineOn(404),
      healthyErrorStatusCodes: [[404, 404]],
      retrySlowResponses: false,
      useHeadRequest: undefined,
    },
    {
      name: "a Website whose criteria read the response time: a slow answer tried again",
      type: MonitorType.Website,
      instances: slowIsOffline(),
      healthyErrorStatusCodes: [],
      retrySlowResponses: true,
      useHeadRequest: true,
    },
  ])(
    "$name",
    (one: {
      type: MonitorType;
      instances: Array<MonitorCriteriaInstance> | undefined;
      healthyErrorStatusCodes: Array<Array<number>>;
      retrySlowResponses: boolean;
      useHeadRequest: boolean | undefined;
    }) => {
      const stored: JSONObject = asStored(stepsWith(one.type, one.instances));
      const derived: JSONObject | null = derive(stored, one.type);
      const value: JSONObject = stepValuesOf(derived)[0]!;

      expect({
        healthyErrorStatusCodes: value["healthyErrorStatusCodes"],
        retrySlowResponses: value["retrySlowResponses"],
        useHeadRequest: value["useHeadRequest"],
      }).toEqual({
        healthyErrorStatusCodes: one.healthyErrorStatusCodes,
        retrySlowResponses: one.retrySlowResponses,
        useHeadRequest: one.useHeadRequest,
      });
      // Handed out, the same answer as the whole steps, stripped on the way.
      expect(answerOf(derived, one.type)).toBe(answerOf(stored, one.type));
    },
  );

  test("a probe reads them back from the answer it is handed", () => {
    const derived: JSONObject | null = derive(
      asStored(stepsWith(MonitorType.Website, onlineOn(401))),
      MonitorType.Website,
    );
    const answer: Array<JSONObject> = JSON.parse(
      answerOf(derived, MonitorType.Website),
    ) as Array<JSONObject>;
    const handed: Monitor = BaseModel.fromJSON(answer[0]!, Monitor) as Monitor;
    const step: MonitorStep =
      handed.monitorSteps!.data!.monitorStepsInstanceArray[0]!;

    expect(step.data!.healthyErrorStatusCodes).toEqual([[401, 401]]);
    expect(step.data!.retrySlowResponses).toBe(false);
    expect(step.data!.useHeadRequest).toBe(false);
  });

  test("handed on stripped, they are never worked out again from the empty criteria, which no answer could meet", () => {
    for (const type of [MonitorType.Website, MonitorType.API]) {
      const derived: JSONObject | null = derive(
        asStored(stepsWith(type, slowIsOffline())),
        type,
      );
      const monitor: Monitor = ClaimedMonitor.fromRow({
        monitorSteps: derived,
        monitorType: type,
      });

      ClaimedMonitor.stripCriteriaForProbe(monitor);
      ClaimedMonitor.stripCriteriaForProbe(monitor);

      const step: MonitorStep =
        monitor.monitorSteps!.data!.monitorStepsInstanceArray[0]!;

      expect({
        type,
        healthyErrorStatusCodes: step.data!.healthyErrorStatusCodes,
        retrySlowResponses: step.data!.retrySlowResponses,
      }).toEqual({
        type,
        healthyErrorStatusCodes: [],
        retrySlowResponses: true,
      });
      expect(derive(derived, type)).toEqual(derived);
    }
  });

  test("a type whose probe retries otherwise gets none", () => {
    for (const type of [
      MonitorType.Ping,
      MonitorType.DNS,
      MonitorType.SSLCertificate,
      MonitorType.Port,
    ]) {
      const value: JSONObject = stepValuesOf(
        derive(asStored(defaultSteps(type)), type),
      )[0]!;

      expect({
        type,
        keys: Object.keys(value).filter((key: string): boolean => {
          return (
            key === "healthyErrorStatusCodes" || key === "retrySlowResponses"
          );
        }),
      }).toEqual({ type, keys: [] });
    }
  });

  test("never written to the monitor's own steps", () => {
    const derived: JSONObject | null = derive(
      asStored(stepsWith(MonitorType.Website, onlineOn(401))),
      MonitorType.Website,
    );
    const throughTheColumn: JSONObject = MonitorStepsColumnTransformer.to(
      MonitorStepsColumnTransformer.from(derived),
    ) as JSONObject;

    expect(stepValuesOf(derived)[0]!["healthyErrorStatusCodes"]).toEqual([
      [401, 401],
    ]);
    expect(
      stepValuesOf(throughTheColumn)[0]!["healthyErrorStatusCodes"],
    ).toBeUndefined();
    expect(
      stepValuesOf(throughTheColumn)[0]!["retrySlowResponses"],
    ).toBeUndefined();
  });
});
