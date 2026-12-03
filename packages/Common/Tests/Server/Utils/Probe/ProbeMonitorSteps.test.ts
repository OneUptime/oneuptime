import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import ClaimedMonitor, {
  PROBE_MONITOR_STEPS_VERSION,
} from "../../../../Server/Utils/Probe/ClaimedMonitor";
import Hostname from "../../../../Types/API/Hostname";
import HTTPMethod from "../../../../Types/API/HTTPMethod";
import URL from "../../../../Types/API/URL";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import { CheckOn, FilterType } from "../../../../Types/Monitor/CriteriaFilter";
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
 *     change to them comes with a new version.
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
  test("are the steps as stored, with only the criteria emptied and the flags written in - version 1", () => {
    const steps: MonitorSteps = defaultSteps(MonitorType.Website);
    steps.data!.monitorStepsInstanceArray[0]!.data!.monitorCriteria =
      criteriaChecking(CheckOn.ResponseBody);

    const stored: JSONObject = asStored(steps);
    const storedStep: JSONObject = (
      (stored["value"] as JSONObject)["monitorStepsInstanceArray"] as JSONArray
    )[0] as JSONObject;

    expect(PROBE_MONITOR_STEPS_VERSION).toBe(1);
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
