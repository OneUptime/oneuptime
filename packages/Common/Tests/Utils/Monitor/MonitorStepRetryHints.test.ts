import FilterCondition from "../../../Types/Filter/FilterCondition";
import {
  CheckOn,
  CriteriaFilter,
  EvaluateOverTimeType,
  FilterType,
} from "../../../Types/Monitor/CriteriaFilter";
import MonitorCriteria from "../../../Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance, {
  MonitorCriteriaInstanceType,
} from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import StatusCodeRanges from "../../../Types/Monitor/StatusCodeRanges";
import ObjectID from "../../../Types/ObjectID";
import MonitorStepRetryHints, {
  StatusFilterJudgement,
  StepRetryHints,
} from "../../../Utils/Monitor/MonitorStepRetryHints";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT A WEBSITE OR API STEP'S CRITERIA SAY ABOUT RETRYING ITS CHECK (#12305).
 *
 * A probe tried every error status and every answer slower than ten seconds
 * again, up to four times, HEAD and GET each - because it never sees the
 * criteria. The server now works out from them, before it takes them out,
 * the error statuses they take as healthy and whether one reads the response
 * time. What is pinned here: a status is healthy only when an answer with it
 * can meet nothing but criteria that open nothing and leave the monitor in
 * its default status; whatever cannot be known from the status alone counts
 * against it; and monitors with the criteria they start with keep every
 * retry they had.
 */

const OPERATIONAL: ObjectID = new ObjectID(
  "aaaaaaaa-0000-4000-8000-00000000000a",
);
const OFFLINE: ObjectID = new ObjectID("bbbbbbbb-0000-4000-8000-00000000000b");
const DEGRADED: ObjectID = new ObjectID("cccccccc-0000-4000-8000-00000000000c");

function status(
  filterType: FilterType,
  value: number | string,
): CriteriaFilter {
  return {
    checkOn: CheckOn.ResponseStatusCode,
    filterType: filterType,
    value: value,
  };
}

const IS_OFFLINE: CriteriaFilter = {
  checkOn: CheckOn.IsOnline,
  filterType: FilterType.False,
  value: undefined,
};

const IS_SLOW: CriteriaFilter = {
  checkOn: CheckOn.ResponseTime,
  filterType: FilterType.GreaterThan,
  value: 5000,
};

function criteria(
  data: Partial<MonitorCriteriaInstanceType> & {
    filters: Array<CriteriaFilter>;
  },
): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();

  instance.data = {
    id: ObjectID.generate().toString(),
    monitorStatusId: undefined,
    filterCondition: FilterCondition.All,
    incidents: [],
    alerts: [],
    name: "",
    description: "",
    changeMonitorStatus: false,
    createIncidents: false,
    createAlerts: false,
    isEnabled: true,
    ...data,
  };

  return instance;
}

// Puts the monitor in its operational status, opening nothing.
function online(
  filters: Array<CriteriaFilter>,
  filterCondition: FilterCondition = FilterCondition.All,
): MonitorCriteriaInstance {
  return criteria({
    monitorStatusId: OPERATIONAL,
    changeMonitorStatus: true,
    filterCondition: filterCondition,
    filters: filters,
  });
}

// Takes the monitor offline and opens an incident.
function offline(
  filters: Array<CriteriaFilter>,
  filterCondition: FilterCondition = FilterCondition.Any,
): MonitorCriteriaInstance {
  return criteria({
    monitorStatusId: OFFLINE,
    changeMonitorStatus: true,
    createIncidents: true,
    incidents: [
      {
        id: ObjectID.generate().toString(),
        title: "The site is offline",
        description: "It answered with an error.",
        incidentSeverityId: ObjectID.generate(),
        autoResolveIncident: true,
        onCallPolicyIds: [],
      },
    ],
    filterCondition: filterCondition,
    filters: filters,
  });
}

function stepWith(instances: Array<MonitorCriteriaInstance>): MonitorStep {
  const step: MonitorStep = new MonitorStep();
  const monitorCriteria: MonitorCriteria = new MonitorCriteria();
  monitorCriteria.data!.monitorCriteriaInstanceArray = instances;
  step.data!.monitorCriteria = monitorCriteria;

  return step;
}

// Null: a monitor without a default status.
function hintsOf(
  instances: Array<MonitorCriteriaInstance>,
  defaultMonitorStatusId: ObjectID | null = OPERATIONAL,
): StepRetryHints {
  return MonitorStepRetryHints.of({
    monitorStep: stepWith(instances),
    defaultMonitorStatusId: defaultMonitorStatusId,
  });
}

function isHealthy(hints: StepRetryHints, statusCode: number): boolean {
  return StatusCodeRanges.includes(hints.healthyErrorStatusCodes, statusCode);
}

// "401 is online, anything else is offline": a page behind a login.
function onlyUnauthorizedIsOnline(): Array<MonitorCriteriaInstance> {
  return [
    online([status(FilterType.EqualTo, 401)]),
    offline([IS_OFFLINE, status(FilterType.NotEqualTo, 401)]),
  ];
}

// Steps as the Dashboard makes them for a new monitor: the default status is the operational one.
function dashboardSteps(monitorType: MonitorType): MonitorSteps {
  return MonitorSteps.getDefaultMonitorSteps({
    defaultMonitorStatusId: OPERATIONAL,
    monitorType: monitorType,
    monitorName: "Checkout",
    onlineMonitorStatusId: OPERATIONAL,
    offlineMonitorStatusId: OFFLINE,
    defaultIncidentSeverityId: ObjectID.generate(),
    defaultAlertSeverityId: ObjectID.generate(),
  });
}

describe("MonitorStepRetryHints.of", () => {
  test.each([MonitorType.Website, MonitorType.API])(
    "a new %s monitor's criteria take no error status as healthy: every one is still tried again",
    (monitorType: MonitorType) => {
      const steps: MonitorSteps = dashboardSteps(monitorType);
      const hints: StepRetryHints = MonitorStepRetryHints.of({
        monitorStep: steps.data!.monitorStepsInstanceArray[0]!,
        defaultMonitorStatusId: steps.data!.defaultMonitorStatusId,
      });

      expect(hints).toEqual({
        healthyErrorStatusCodes: [],
        successCanBeHealthy: true,
        readsResponseTime: false,
      });
      expect(MonitorStepRetryHints.expectsErrorStatus(hints)).toBe(false);
    },
  );

  test("criteria that say 401 is online take 401 alone as healthy, and only error answers", () => {
    const hints: StepRetryHints = hintsOf(onlyUnauthorizedIsOnline());

    expect(hints.healthyErrorStatusCodes).toEqual([[401, 401]]);
    expect(hints.successCanBeHealthy).toBe(false);
    expect(MonitorStepRetryHints.expectsErrorStatus(hints)).toBe(true);
  });

  test("a status written as text is read as the server reads it", () => {
    expect(
      hintsOf([
        online([status(FilterType.EqualTo, "404")]),
        offline([IS_OFFLINE, status(FilterType.NotEqualTo, "404")]),
      ]).healthyErrorStatusCodes,
    ).toEqual([[404, 404]]);
  });

  test("criteria that only take 5xx offline take every 4xx as healthy, and success too", () => {
    const hints: StepRetryHints = hintsOf([
      offline([status(FilterType.GreaterThanOrEqualTo, 500)]),
    ]);

    expect(hints.healthyErrorStatusCodes).toEqual([[400, 499]]);
    expect(hints.successCanBeHealthy).toBe(true);
    expect(MonitorStepRetryHints.expectsErrorStatus(hints)).toBe(false);
  });

  test("anything below 500 is up: every 4xx is healthy", () => {
    expect(
      hintsOf([
        online([status(FilterType.LessThan, 500)]),
        offline([IS_OFFLINE, status(FilterType.GreaterThanOrEqualTo, 500)]),
      ]).healthyErrorStatusCodes,
    ).toEqual([[400, 499]]);
  });

  test("a status that may meet criteria opening an incident is not healthy, in whatever order they come", () => {
    // The offline criteria first: Is Online is decided (an answer is online), so it cannot meet a 404.
    expect(
      hintsOf([
        offline([IS_OFFLINE, status(FilterType.NotEqualTo, 404)]),
        online([status(FilterType.EqualTo, 404)]),
      ]).healthyErrorStatusCodes,
    ).toEqual([[404, 404]]);

    // ...but with a filter the status cannot decide, it may.
    expect(
      hintsOf([
        offline([IS_OFFLINE, IS_SLOW, status(FilterType.NotEqualTo, 404)]),
        online([status(FilterType.EqualTo, 404)]),
      ]).healthyErrorStatusCodes,
    ).toEqual([]);
  });

  test("a healthy-looking criteria that also reads something the status cannot decide does not make it healthy", () => {
    // 401 online only when fast: a slow 401 goes on to the offline criteria.
    expect(
      hintsOf([
        online([status(FilterType.EqualTo, 401), IS_SLOW]),
        offline([IS_OFFLINE, IS_SLOW, status(FilterType.NotEqualTo, 401)]),
      ]).healthyErrorStatusCodes,
    ).toEqual([]);
  });

  test("criteria that set another status are not healthy, even when they open nothing", () => {
    const hints: StepRetryHints = hintsOf([
      online([
        status(FilterType.GreaterThanOrEqualTo, 200),
        status(FilterType.LessThan, 400),
      ]),
      criteria({
        monitorStatusId: DEGRADED,
        changeMonitorStatus: true,
        filters: [status(FilterType.EqualTo, 429)],
      }),
      offline([IS_OFFLINE, status(FilterType.GreaterThanOrEqualTo, 400)]),
    ]);

    expect(isHealthy(hints, 429)).toBe(false);
    expect(hints.healthyErrorStatusCodes).toEqual([]);
  });

  test("criteria that open an alert and change no status are not healthy", () => {
    const hints: StepRetryHints = hintsOf([
      criteria({
        createAlerts: true,
        alerts: [
          {
            id: ObjectID.generate().toString(),
            title: "Unauthorized",
            description: "The page asked for a login.",
          },
        ],
        filters: [status(FilterType.EqualTo, 401)],
      }),
      online([status(FilterType.EqualTo, 401)]),
    ]);

    expect(isHealthy(hints, 401)).toBe(false);
  });

  test("a first match that changes no status leaves the status to the criteria after it, which are read too", () => {
    // Opens nothing and changes nothing - and then the offline criteria sets the status.
    expect(
      hintsOf([
        criteria({ filters: [status(FilterType.EqualTo, 401)] }),
        offline([IS_OFFLINE, status(FilterType.NotEqualTo, 200)]),
      ]).healthyErrorStatusCodes,
    ).toEqual([]);
  });

  test("criteria that are switched off are not read", () => {
    const switchedOff: MonitorCriteriaInstance = offline([
      status(FilterType.EqualTo, 401),
    ]);
    switchedOff.data!.isEnabled = false;

    expect(
      hintsOf([switchedOff, ...onlyUnauthorizedIsOnline()])
        .healthyErrorStatusCodes,
    ).toEqual([[401, 401]]);
  });

  test("criteria judged only at some hours may not be judged at all", () => {
    // An offline criteria held to its hours may still open its incident.
    const offlineAtNight: MonitorCriteriaInstance = offline([
      status(FilterType.EqualTo, 503),
    ]);
    offlineAtNight.data!.activeHours = { anything: "set" };

    expect(isHealthy(hintsOf([offlineAtNight]), 503)).toBe(false);

    // An online criteria held to its hours does not decide a status for certain: what comes after does.
    const onlineByDay: MonitorCriteriaInstance = online([
      status(FilterType.EqualTo, 401),
    ]);
    onlineByDay.data!.activeHours = { anything: "set" };

    expect(
      hintsOf([onlineByDay, offline([status(FilterType.GreaterThan, 0)])])
        .healthyErrorStatusCodes,
    ).toEqual([]);
  });

  test("with a criteria that recovers on a condition of its own, no status is taken as healthy", () => {
    const instances: Array<MonitorCriteriaInstance> =
      onlyUnauthorizedIsOnline();
    instances[1]!.data!.recoveryFilters = [status(FilterType.EqualTo, 401)];

    const hints: StepRetryHints = hintsOf(instances);

    expect(hints.healthyErrorStatusCodes).toEqual([]);
    expect(hints.successCanBeHealthy).toBe(false);
  });

  test("without a default status, no status is taken as healthy", () => {
    expect(
      hintsOf(onlyUnauthorizedIsOnline(), null).healthyErrorStatusCodes,
    ).toEqual([]);
  });

  test("criteria setting a status that is not the monitor's default are not healthy", () => {
    // The monitor starts offline: the operational status is not its default.
    expect(
      hintsOf(onlyUnauthorizedIsOnline(), OFFLINE).healthyErrorStatusCodes,
    ).toEqual([]);
  });

  test("a status filter judged over a window of checks is not known", () => {
    const overTime: CriteriaFilter = {
      ...status(FilterType.GreaterThanOrEqualTo, 400),
      evaluateOverTime: true,
      evaluateOverTimeOptions: {
        timeValueInMinutes: 5,
        evaluateOverTimeType: EvaluateOverTimeType.AllValues,
      },
    };

    expect(hintsOf([offline([overTime])]).healthyErrorStatusCodes).toEqual([]);
  });

  test("a step with no criteria takes every status as healthy: nothing could come of an answer", () => {
    expect(hintsOf([])).toEqual({
      healthyErrorStatusCodes: [[400, 599]],
      successCanBeHealthy: true,
      readsResponseTime: false,
    });
  });

  test("a criteria without filters is never met, under All or Any", () => {
    for (const filterCondition of [FilterCondition.All, FilterCondition.Any]) {
      expect(
        hintsOf([offline([], filterCondition), ...onlyUnauthorizedIsOnline()])
          .healthyErrorStatusCodes,
      ).toEqual([[401, 401]]);
    }
  });

  test("a filter condition this release does not know may be met", () => {
    expect(
      hintsOf([
        offline(
          [status(FilterType.EqualTo, 500)],
          "Some Newer Condition" as FilterCondition,
        ),
        ...onlyUnauthorizedIsOnline(),
      ]).healthyErrorStatusCodes,
    ).toEqual([]);
  });

  test("worked out the same from the step read back from its JSON", () => {
    const step: MonitorStep = stepWith(onlyUnauthorizedIsOnline());
    const readBack: MonitorStep = MonitorStep.fromJSON(
      JSON.parse(JSON.stringify(step.toJSON())),
    );

    expect(
      MonitorStepRetryHints.of({
        monitorStep: readBack,
        defaultMonitorStatusId: OPERATIONAL.toString(),
      }),
    ).toEqual(
      MonitorStepRetryHints.of({
        monitorStep: step,
        defaultMonitorStatusId: OPERATIONAL,
      }),
    );
  });
});

describe("MonitorStepRetryHints.readsResponseTime", () => {
  test("a Response Time filter, or an expression, reads it - in the filters or the recovery condition", () => {
    const expression: CriteriaFilter = {
      checkOn: CheckOn.JavaScriptExpression,
      filterType: FilterType.EvaluatesToTrue,
      value: "{{responseTimeInMs}} > 3000",
    };
    const recovering: MonitorCriteriaInstance = offline([IS_OFFLINE]);
    recovering.data!.recoveryFilters = [IS_SLOW];

    expect(hintsOf([offline([IS_SLOW])]).readsResponseTime).toBe(true);
    expect(hintsOf([offline([expression])]).readsResponseTime).toBe(true);
    expect(hintsOf([recovering]).readsResponseTime).toBe(true);
    expect(hintsOf(onlyUnauthorizedIsOnline()).readsResponseTime).toBe(false);
  });

  test("a criteria that is switched off reads nothing", () => {
    const switchedOff: MonitorCriteriaInstance = offline([IS_SLOW]);
    switchedOff.data!.isEnabled = false;

    expect(hintsOf([switchedOff]).readsResponseTime).toBe(false);
  });

  test("whether there is a default status or not", () => {
    expect(hintsOf([offline([IS_SLOW])], null).readsResponseTime).toBe(true);
  });
});

describe("MonitorStepRetryHints.judgeFilter", () => {
  test.each([
    [FilterType.EqualTo, 401, 401, StatusFilterJudgement.Met],
    [FilterType.EqualTo, 401, 403, StatusFilterJudgement.NotMet],
    [FilterType.NotEqualTo, 401, 403, StatusFilterJudgement.Met],
    [FilterType.NotEqualTo, 401, 401, StatusFilterJudgement.NotMet],
    [FilterType.GreaterThan, 499, 500, StatusFilterJudgement.Met],
    [FilterType.GreaterThan, 500, 500, StatusFilterJudgement.NotMet],
    [FilterType.LessThan, 500, 499, StatusFilterJudgement.Met],
    [FilterType.LessThan, 500, 500, StatusFilterJudgement.NotMet],
    [FilterType.GreaterThanOrEqualTo, 500, 500, StatusFilterJudgement.Met],
    [FilterType.GreaterThanOrEqualTo, 500, 499, StatusFilterJudgement.NotMet],
    [FilterType.LessThanOrEqualTo, 499, 499, StatusFilterJudgement.Met],
    [FilterType.LessThanOrEqualTo, 499, 500, StatusFilterJudgement.NotMet],
    [FilterType.Contains, 401, 401, StatusFilterJudgement.NotKnown],
  ])(
    "status %s %i, answered %i: %s",
    (
      filterType: FilterType,
      threshold: number,
      statusCode: number,
      judgement: StatusFilterJudgement,
    ) => {
      expect(
        MonitorStepRetryHints.judgeFilter(
          status(filterType, threshold),
          statusCode,
        ),
      ).toBe(judgement);
    },
  );

  test("an answer is online and did not time out", () => {
    const judge: (
      checkOn: CheckOn,
      filterType: FilterType,
    ) => StatusFilterJudgement = (
      checkOn: CheckOn,
      filterType: FilterType,
    ): StatusFilterJudgement => {
      return MonitorStepRetryHints.judgeFilter(
        { checkOn: checkOn, filterType: filterType, value: undefined },
        404,
      );
    };

    expect(judge(CheckOn.IsOnline, FilterType.True)).toBe(
      StatusFilterJudgement.Met,
    );
    expect(judge(CheckOn.IsOnline, FilterType.False)).toBe(
      StatusFilterJudgement.NotMet,
    );
    expect(judge(CheckOn.IsRequestTimeout, FilterType.True)).toBe(
      StatusFilterJudgement.NotMet,
    );
    expect(judge(CheckOn.IsRequestTimeout, FilterType.False)).toBe(
      StatusFilterJudgement.Met,
    );
    expect(judge(CheckOn.IsOnline, FilterType.EqualTo)).toBe(
      StatusFilterJudgement.NotKnown,
    );
  });

  test("what the status cannot decide is not known", () => {
    for (const filter of [
      IS_SLOW,
      {
        checkOn: CheckOn.ResponseBody,
        filterType: FilterType.Contains,
        value: "Sign in",
      },
      {
        checkOn: CheckOn.ResponseHeader,
        filterType: FilterType.Contains,
        value: "www-authenticate",
      },
      status(FilterType.EqualTo, "not a number"),
      status(FilterType.EqualTo, ""),
      { checkOn: CheckOn.ResponseStatusCode, filterType: FilterType.EqualTo },
      { ...IS_OFFLINE, evaluateOverTime: true },
    ] as Array<CriteriaFilter>) {
      expect(MonitorStepRetryHints.judgeFilter(filter, 401)).toBe(
        StatusFilterJudgement.NotKnown,
      );
    }
  });
});

describe("StatusCodeRanges", () => {
  test("codes are written as the fewest ranges that hold exactly them", () => {
    expect(StatusCodeRanges.fromCodes([])).toEqual([]);
    expect(StatusCodeRanges.fromCodes([401])).toEqual([[401, 401]]);
    expect(StatusCodeRanges.fromCodes([404, 401, 402, 403, 410, 404])).toEqual([
      [401, 404],
      [410, 410],
    ]);
  });

  test("a code is in them when a range holds it, both ends included", () => {
    const ranges: Array<[number, number]> = [
      [401, 404],
      [410, 410],
    ];

    expect(StatusCodeRanges.includes(ranges, 401)).toBe(true);
    expect(StatusCodeRanges.includes(ranges, 404)).toBe(true);
    expect(StatusCodeRanges.includes(ranges, 410)).toBe(true);
    expect(StatusCodeRanges.includes(ranges, 405)).toBe(false);
    expect(StatusCodeRanges.includes(undefined, 401)).toBe(false);
    expect(StatusCodeRanges.includes(ranges, undefined)).toBe(false);
  });

  test("read from JSON only as pairs of whole numbers, low to high", () => {
    expect(StatusCodeRanges.read([[401, 401]])).toEqual([[401, 401]]);
    expect(StatusCodeRanges.read([])).toEqual([]);

    for (const notRanges of [
      undefined,
      null,
      "401",
      401,
      [401],
      [[401]],
      [[401, 402, 403]],
      [[404, 401]],
      [[401.5, 402]],
      [["401", "401"]],
      [[401, 401], "x"],
    ]) {
      expect(StatusCodeRanges.read(notRanges)).toBeUndefined();
    }
  });
});
