import Hostname from "../../../Types/API/Hostname";
import URL from "../../../Types/API/URL";
import DatabaseProperty from "../../../Types/Database/DatabaseProperty";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import IP from "../../../Types/IP/IP";
import {
  CheckOn,
  EvaluateOverTimeType,
  FilterType,
  NoDataPolicy,
  PreviousCheckChangeType,
} from "../../../Types/Monitor/CriteriaFilter";
import CriteriaFilterValues from "../../../Types/Monitor/CriteriaFilterValues";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorStepMetricViewConfigUtil from "../../../Types/Monitor/MonitorStepMetricViewConfigUtil";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import Port from "../../../Types/Port";
import RollingTime from "../../../Types/RollingTime/RollingTime";
import RollingTimeUtil from "../../../Types/RollingTime/RollingTimeUtil";
import MetricConditionNames from "../../../Utils/Monitor/MetricConditionNames";
import MonitorStepsValuesUtil from "../../../Utils/Monitor/MonitorStepsValuesUtil";
import SyntheticMonitorStepsUtil from "../../../Utils/Monitor/SyntheticMonitorStepsUtil";
import {
  JSONArray,
  JSONObject,
  JSONValue,
  ObjectType,
} from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * WHAT THE RUST SERVER SAVES OF A MONITOR'S STEPS IS WHAT THIS CODE READS IN THEM (#17033).
 *
 * The Dashboard's form, the Terraform provider and the server each read a
 * value written another way ("GreaterThan", ">", "15 minutes") as the one it
 * means, and refuse one that means none. The server's reading is Rust
 * (rust/crates/ou-model-hooks/src/monitor_steps), so the cases below and what
 * this code makes of them are written to a file its tests are held to: a
 * check, a comparison or a rolling time added here alone fails this test, and
 * then the Rust ones.
 */

const FIXTURE_FILE: string = path.resolve(
  __dirname,
  "../../../../..",
  "rust/crates/ou-model-hooks/tests/fixtures/monitor_steps_values.json",
);

// A name in the other cases and spacings people write one in.
const spellings: (name: string) => Array<string> = (
  name: string,
): Array<string> => {
  const words: Array<string> = name.split(" ");

  return [
    name,
    name.toLowerCase(),
    words.join(""),
    words.join("_").toUpperCase(),
    `  ${words.join("-")}\t`,
  ];
};

// What means nothing anywhere, and what only looks like a value.
const MEANS_NOTHING: Array<JSONValue> = [
  "",
  " ",
  "_",
  "x",
  "Is Equal",
  "Not Received In Minutes",
  "Status Code",
  "XOR",
  "> 5",
  "a".repeat(129),
  15,
  true,
  null,
  ["All"],
  {},
];

const LENGTHS: Array<JSONValue> = [
  "15 mins",
  "15m",
  "Last 15 Minutes",
  "PAST_15_MINUTES",
  "15-minute",
  "PT15M",
  "pt900s",
  "0.25 hours",
  "past hour",
  "previous day",
  "1 week",
  "P1W",
  "P1DT0H0M0S",
  "24h",
  "31536000 seconds",
  "\uFEFF15 minutes",
  "15\u00A0minutes",
  "20 minutes",
  "hour",
  "past h",
  "15",
  "PT",
  "P1DT",
  "1h30m",
  "1..5 hours",
  "1 month",
  "P1M",
  "Past1Hours",
  "-15 minutes",
  "1234567890 minutes",
  `15${" ".repeat(55)}minutes`,
  `15${" ".repeat(56)}minutes`,
];

interface Field {
  values: Array<string>;
  names: Array<string>;
  read: (written: unknown) => string | null;
}

const FIELDS: Record<string, Field> = {
  checkOn: {
    values: Object.values(CheckOn),
    names: CriteriaFilterValues.getNamesRead("checkOn"),
    read: CriteriaFilterValues.readCheckOn,
  },
  filterType: {
    values: Object.values(FilterType),
    names: CriteriaFilterValues.getNamesRead("filterType"),
    read: CriteriaFilterValues.readFilterType,
  },
  filterCondition: {
    values: Object.values(FilterCondition),
    names: CriteriaFilterValues.getNamesRead("filterCondition"),
    read: CriteriaFilterValues.readFilterCondition,
  },
  evaluateOverTimeType: {
    values: Object.values(EvaluateOverTimeType),
    names: CriteriaFilterValues.getNamesRead("evaluateOverTimeType"),
    read: CriteriaFilterValues.readEvaluateOverTimeType,
  },
  onNoDataPolicy: {
    values: Object.values(NoDataPolicy),
    names: CriteriaFilterValues.getNamesRead("noDataPolicy"),
    read: CriteriaFilterValues.readNoDataPolicy,
  },
  changeType: {
    values: Object.values(PreviousCheckChangeType),
    names: [...Object.values(PreviousCheckChangeType), "percent", "%"],
    read: CriteriaFilterValues.readPreviousCheckChangeType,
  },
  rollingTime: {
    values: Object.values(RollingTime),
    names: Object.values(RollingTime),
    read: (written: unknown): string | null => {
      return RollingTimeUtil.fromValue(written);
    },
  },
};

/*
 * By field, what each way of writing a value is read as: the values
 * themselves, their other names and symbols, and what means none ("").
 */
const readings: () => JSONObject = (): JSONObject => {
  const readings: JSONObject = {};

  for (const [name, field] of Object.entries(FIELDS)) {
    const written: Array<JSONValue> = [
      ...field.names.flatMap(spellings),
      ...(name === "rollingTime" ? LENGTHS : []),
      ...MEANS_NOTHING,
    ];
    const byMeaning: Record<string, Array<JSONValue>> = {};

    for (const meaning of [...field.values, ""]) {
      byMeaning[meaning] = [];
    }

    for (const value of written) {
      const same: Array<JSONValue> = byMeaning[field.read(value) || ""]!;

      if (!same.includes(value)) {
        same.push(value);
      }
    }

    readings[name] = byMeaning;
  }

  return readings;
};

// A step that reads, and its criteria: each case below changes a part of it.
const STEP: JSONObject = { id: "step", requestType: "GET" };
const CRITERIA: JSONObject = {
  id: "criteria",
  name: 'Over "5s"',
  filterCondition: FilterCondition.All,
  filters: [
    {
      checkOn: CheckOn.ResponseTime,
      filterType: FilterType.GreaterThan,
      value: 5000,
    },
  ],
  incidents: [],
  alerts: [],
};

const stepsWith: (step: JSONObject, criteria: JSONObject) => JSONObject = (
  step: JSONObject,
  criteria: JSONObject,
): JSONObject => {
  return {
    _type: "MonitorSteps",
    value: {
      monitorStepsInstanceArray: [
        {
          _type: "MonitorStep",
          value: {
            ...STEP,
            ...step,
            monitorCriteria: {
              _type: "MonitorCriteria",
              value: {
                monitorCriteriaInstanceArray: [
                  {
                    _type: "MonitorCriteriaInstance",
                    value: { ...CRITERIA, ...criteria },
                  },
                ],
              },
            },
          },
        },
      ],
    },
  };
};

// Why a server refuses these steps, or null when it saves them.
const refusalOf: (
  monitorType: MonitorType,
  steps: JSONValue,
) => string | null = (
  monitorType: MonitorType,
  steps: JSONValue,
): string | null => {
  const written: JSONObject = JSON.parse(JSON.stringify(steps)) as JSONObject;
  let read: Array<MonitorStep> = [];

  try {
    read = MonitorSteps.fromJSON(written).data?.monitorStepsInstanceArray || [];
  } catch (err: unknown) {
    return (err as Error).message;
  }

  return (
    (monitorType === MonitorType.SyntheticMonitor
      ? SyntheticMonitorStepsUtil.getRunsNothingError(written)
      : null) ||
    MonitorStepsValuesUtil.getUnreadableValueError({
      monitorType: monitorType,
      monitorSteps: written,
    }) ||
    read
      .map((step: MonitorStep): string | null => {
        return MetricConditionNames.getValidationError({
          step: step.data,
          monitorType: monitorType,
        });
      })
      .find(Boolean) ||
    null
  );
};

const filter: (changes: JSONObject) => JSONObject = (
  changes: JSONObject,
): JSONObject => {
  return {
    ...((CRITERIA["filters"] as JSONArray)[0] as JSONObject),
    ...changes,
  };
};

// A filter that looks back over a window of this kind.
const overTime: (
  type: EvaluateOverTimeType,
  options: JSONObject,
  changes?: JSONObject,
) => JSONObject = (
  type: EvaluateOverTimeType,
  options: JSONObject,
  changes: JSONObject = {},
): JSONObject => {
  return filter({
    evaluateOverTime: true,
    evaluateOverTimeOptions: { evaluateOverTimeType: type, ...options },
    ...changes,
  });
};

const at: (value: string) => JSONObject = (value: string): JSONObject => {
  return { _type: "DateTime", value: value };
};

const hours: (value: JSONObject) => JSONObject = (
  value: JSONObject,
): JSONObject => {
  return {
    activeHours: { _type: "RestrictionTimes", value: value },
    activeHoursTimezone: "Europe/London",
  };
};

const weekly: (start: string, end: string) => JSONObject = (
  start: string,
  end: string,
): JSONObject => {
  return hours({
    restrictionType: "Weekly",
    weeklyRestrictionTimes: [
      {
        startDay: "Monday",
        startTime: at(start),
        endDay: "Monday",
        endTime: at(end),
      },
    ],
  });
};

// Filters no check reads, each of a criteria of its own.
const FILTERS: Array<JSONArray> = [
  [filter({ filterType: "Is Equal" })],
  [filter({}), filter({ checkOn: "Status Code" })],
  [filter({ checkOn: 15 })],
  [filter({ checkOn: [] })],
  [filter({ filterType: {} })],
  [filter({ filterType: "y".repeat(65) })],
  [filter({ metricMonitorOptions: { metricAggregationType: "Median" } })],
  [filter({ metricMonitorOptions: { onNoDataPolicy: "Page Me" } })],
  [filter({ evaluateOverTimeOptions: { evaluateOverTimeType: "Mode" } })],
  [filter({ evaluateOverTimeOptions: { onNoDataPolicy: "Page Me" } })],
  [filter({ evaluateOverTimeOptions: { countFilterType: "About" } })],
  [filter({ evaluateOverTimeOptions: { changeType: "Twice" } })],
  ...[
    EvaluateOverTimeType.Count,
    EvaluateOverTimeType.Percentage,
    EvaluateOverTimeType.StatusChanges,
    EvaluateOverTimeType.PreviousCheck,
  ].flatMap((type: EvaluateOverTimeType): Array<JSONArray> => {
    return [
      [overTime(type, {})],
      [overTime(type, { timeValueInMinutes: "soon" })],
      [overTime(type, { timeValueInMinutes: 10081 })],
      [overTime(type, { timeValueInMinutes: 10080 })],
      [overTime(type, { timeValueInMinutes: 30, countFilterType: "Contains" })],
      [overTime(type, { timeValueInMinutes: 30, countValue: "many" })],
      [overTime(type, { timeValueInMinutes: 30, countValue: -1 })],
      [overTime(type, { timeValueInMinutes: 30, countValue: "101" })],
      [overTime(type, { timeValueInMinutes: 30, changeValue: -1 })],
    ];
  }),
  ...[0, 100, 101, 99.9, "95", "most", null].map(
    (percentile: JSONValue): JSONArray => {
      return [
        overTime(EvaluateOverTimeType.Percentile, {
          percentile: percentile,
          timeValueInMinutes: 30,
        }),
      ];
    },
  ),
  // The answer of a DNS query and a check with no number to compare.
  ...[CheckOn.DnsRecordValue, CheckOn.IsOnline].flatMap(
    (checkOn: CheckOn): Array<JSONArray> => {
      return [FilterType.Contains, FilterType.NotEqualTo].map(
        (filterType: FilterType): JSONArray => {
          return [
            overTime(
              EvaluateOverTimeType.PreviousCheck,
              { timeValueInMinutes: 30 },
              { checkOn: checkOn, filterType: filterType },
            ),
          ];
        },
      );
    },
  ),
  // Judged only once the filter looks back.
  [filter({ evaluateOverTimeOptions: { evaluateOverTimeType: "Count" } })],
];

interface Case {
  monitorType?: MonitorType;
  step?: JSONObject;
  criteria?: JSONObject;
}

/*
 * Steps with a condition that compares what `name` names, of a monitor that
 * has the queries "a" and "B" and the formula "$ratio".
 */
const comparing: (
  monitorType: MonitorType,
  name: JSONValue,
  changes?: {
    queries?: Array<string>;
    queryLanguage?: string;
    list?: string;
    criteria?: JSONObject;
  },
) => Case = (
  monitorType: MonitorType,
  name: JSONValue,
  changes: {
    queries?: Array<string>;
    queryLanguage?: string;
    list?: string;
    criteria?: JSONObject;
  } = {},
): Case => {
  const named: (variable: string) => JSONObject = (
    variable: string,
  ): JSONObject => {
    return { metricAliasData: { metricVariable: variable } };
  };

  return {
    monitorType: monitorType,
    step: {
      [MonitorStepMetricViewConfigUtil.getMetricSubConfigKey(monitorType) ||
      ""]: {
        ...(changes.queryLanguage
          ? { queryLanguage: changes.queryLanguage }
          : {}),
        metricViewConfig: {
          queryConfigs: (changes.queries || ["a", "B"]).map(named),
          formulaConfigs: changes.queries ? [] : [named("$ratio")],
        },
      },
    },
    criteria: {
      [changes.list || "filters"]: [
        {
          checkOn: CheckOn.MetricValue,
          filterType: FilterType.GreaterThan,
          value: 5,
          metricMonitorOptions: { metricAlias: name },
        },
      ],
      ...changes.criteria,
    },
  };
};

const CASES: Array<Case> = [
  {},
  { criteria: { filterCondition: "XOR" } },
  { criteria: { filterCondition: null } },
  { criteria: { filters: null } },
  { criteria: { filters: {} } },
  { criteria: { filters: "all" } },
  { criteria: { incidents: {} } },
  { criteria: { alerts: "one" } },
  { criteria: { name: "", filterCondition: "XOR" } },
  ...FILTERS.map((filters: JSONArray): Case => {
    return { criteria: { filters: filters } };
  }),
  // The recovery condition is read as the filters are.
  { criteria: { recoveryFilters: [filter({ filterType: "under" })] } },
  {
    criteria: { recoveryFilters: [filter({})], recoveryFilterCondition: "XOR" },
  },
  { criteria: { recoveryFilters: [], recoveryFilterCondition: "XOR" } },
  {
    criteria: {
      recoveryFilters: [overTime(EvaluateOverTimeType.Count, {})],
    },
  },
  // An email is compared with no email before it.
  {
    monitorType: MonitorType.IncomingRequest,
    criteria: {
      filters: [
        overTime(
          EvaluateOverTimeType.PreviousCheck,
          { timeValueInMinutes: 30 },
          { filterType: FilterType.Contains },
        ),
      ],
    },
  },
  // Active hours that never open.
  { criteria: { activeHours: {} } },
  { criteria: hours({}) },
  { criteria: hours({ restrictionType: "None" }) },
  { criteria: hours({ restrictionType: "Daily" }) },
  { criteria: hours({ restrictionType: "Weekly" }) },
  {
    criteria: hours({
      restrictionType: "Daily",
      dayRestrictionTimes: {
        startTime: at("2026-01-05T09:00:00.000Z"),
        endTime: at("2026-01-05T09:00:00.000Z"),
      },
    }),
  },
  { criteria: weekly("2026-01-05T09:00:00.000Z", "2026-01-05T09:00:00.000Z") },
  { criteria: weekly("2026-01-05T09:00:00.000Z", "2026-01-05T17:00:00.000Z") },
  {
    criteria: {
      ...weekly("2026-01-05T09:00:00.000Z", "2026-01-05T17:00:00.000Z"),
      activeHoursTimezone: "Mars/Base",
    },
  },
  // A rolling time is read under the monitor's own type.
  {
    monitorType: MonitorType.Metrics,
    step: { metricMonitor: { rollingTime: "20 minutes" } },
  },
  {
    monitorType: MonitorType.Kubernetes,
    step: { kubernetesMonitor: { rollingTime: 15 } },
  },
  {
    monitorType: MonitorType.Kubernetes,
    step: { metricMonitor: { rollingTime: "20 minutes" } },
  },
  // The body of an API monitor.
  ...[
    '{"a": }',
    "{a: 'JSON5', /* too */}",
    '{"id": {{runId}}, "{{key}}": "{{text}}"}',
    "{{body}}",
    '{"id": {{runId}',
    '{"id": {{\n}}}',
    "{{#each items}}{{this}},{{/each}}",
    "42",
    " ",
    "plain text",
  ].map((body: string): Case => {
    return { monitorType: MonitorType.API, step: { requestBody: body } };
  }),
  {
    monitorType: MonitorType.API,
    step: { requestBody: "plain text", requestBodyFormat: "text" },
  },
  { step: { requestBody: "plain text" } },
  // A condition on a metric names a query or a formula of its step (#20119).
  ...["b", "a", "$A", " ratio ", "c", "", null, 5].map(
    (name: JSONValue): Case => {
      return comparing(MonitorType.Metrics, name);
    },
  ),
  ...Object.values(MonitorType)
    .filter((monitorType: MonitorType): boolean => {
      return Boolean(
        MonitorStepMetricViewConfigUtil.getMetricSubConfigKey(monitorType),
      );
    })
    .map((monitorType: MonitorType): Case => {
      return comparing(monitorType, "gone");
    }),
  { ...comparing(MonitorType.Metrics, "gone"), monitorType: MonitorType.Host },
  comparing(MonitorType.Metrics, "gone", { queries: [] }),
  comparing(MonitorType.Metrics, "gone", { queries: [""] }),
  comparing(MonitorType.Metrics, "gone", { queries: ["a"] }),
  comparing(MonitorType.Metrics, "gone", { queryLanguage: "PromQL" }),
  comparing(MonitorType.Metrics, "gone", { list: "recoveryFilters" }),
  comparing(MonitorType.Metrics, "gone", { criteria: { isEnabled: false } }),
  // A Synthetic step runs once for each browser and screen size it names.
  { monitorType: MonitorType.SyntheticMonitor },
  {
    monitorType: MonitorType.SyntheticMonitor,
    step: { browserTypes: ["Chromium"], screenSizeTypes: [] },
  },
  {
    monitorType: MonitorType.SyntheticMonitor,
    step: { browserTypes: ["Chromium"], screenSizeTypes: ["Desktop"] },
  },
];

// Steps that are none, and steps whose parts are none.
const SHAPES: Array<JSONValue> = [
  {},
  [],
  "steps",
  { _type: "MonitorSteps" },
  { _type: "MonitorSteps", value: {} },
  { monitorStepsInstanceArray: [] },
  { _type: "MonitorSteps", value: { monitorStepsInstanceArray: [] } },
  { _type: "MonitorSteps", value: { monitorStepsInstanceArray: [{}] } },
  {
    _type: "MonitorSteps",
    value: { monitorStepsInstanceArray: [{ _type: "MonitorStep" }] },
  },
  {
    _type: "MonitorSteps",
    value: { monitorStepsInstanceArray: [{ _type: "MonitorStep", value: {} }] },
  },
  ...[
    { _type: "MonitorCriteria" },
    { _type: "MonitorCriteria", value: {} },
    ...[
      null,
      {},
      { _type: "MonitorStep" },
      { _type: "MonitorCriteriaInstance" },
      { _type: "MonitorCriteriaInstance", value: {} },
    ].map((instance: JSONValue): JSONObject => {
      return {
        _type: "MonitorCriteria",
        value: { monitorCriteriaInstanceArray: [instance] as JSONArray },
      };
    }),
  ].map((criteria: JSONObject): JSONObject => {
    return {
      _type: "MonitorSteps",
      value: {
        monitorStepsInstanceArray: [
          { _type: "MonitorStep", value: { monitorCriteria: criteria } },
        ],
      },
    };
  }),
];

// The numbers of a window's options, as they are written and as they are saved.
const NUMBERS: Array<JSONValue> = ["30", "99.5", " 7 ", "1e3", "-1", ".5", 12];

const savedNumber: (written: JSONValue) => JSONValue = (
  written: JSONValue,
): JSONValue => {
  const read: JSONObject = CriteriaFilterValues.readFilter({
    evaluateOverTimeOptions: { countValue: written },
  });

  return (read["evaluateOverTimeOptions"] as JSONObject)[
    "countValue"
  ] as JSONValue;
};

// A request body written as a JSON value is saved as its text, which a probe sends.
const BODIES: Array<JSONValue> = [
  "plain text",
  { a: [1, { b: null }], c: {} },
  [],
  42,
  true,
  null,
];

const savedBody: (written: JSONValue) => JSONValue = (
  written: JSONValue,
): JSONValue => {
  const steps: MonitorSteps = MonitorSteps.fromJSON(
    stepsWith({ requestBody: written }, {}),
  );

  return steps.data?.monitorStepsInstanceArray[0]?.data?.requestBody ?? null;
};

/*
 * Where a step goes, and what the type a monitor's form reads it with makes
 * of it (#18166). A step that was saved is read back without being judged
 * again, so these are made with the types themselves.
 */
const ADDRESSES: Array<[ObjectType, string]> = [
  ...[
    "db.example.com",
    " db.example.com ",
    "db.example.com.",
    "_ldap._tcp.example.com",
    "db.example.com:5432",
    "probe@db.example.com",
    "probe:pass@db.example.com:22",
    "192.0.2.7",
    "2001:db8::7",
    "[2001:db8::7]",
    "[2001:db8::7]:22",
    "",
    " ",
    "my server",
    "https://example.com/",
    "db.example.com:port",
    "db.example.com/path",
    "-db",
    "2001:db8:::7",
    "a".repeat(64),
    `${"a".repeat(90)} b`,
  ].map((value: string): [ObjectType, string] => {
    return [ObjectType.Hostname, value];
  }),
  ...[
    "192.0.2.7",
    " 192.0.2.7 ",
    "2001:db8::7",
    "::ffff:192.0.2.7",
    "fe80::1%eth0",
    "10.0.0.300",
    "10.0.0",
    "10.0.0.07",
    "10.0.0.7:22",
    "[2001:db8::7]",
    "db.example.com",
    "",
  ].map((value: string): [ObjectType, string] => {
    return [ObjectType.IP, value];
  }),
  // A URL with a scheme is saved as it is written, whatever it holds.
  ...[
    "example.com",
    "example.com:8443/health?deep=1",
    "192.0.2.7",
    "[2001:db8::7]/health",
    "{{monitorSecrets.BaseUrl}}/health",
    "my server",
  ].map((value: string): [ObjectType, string] => {
    return [ObjectType.URL, value];
  }),
];

const PORTS: Array<string | number> = [
  1,
  443,
  65535,
  "443",
  " 443 ",
  "443/tcp",
  65536,
  70000,
  -1,
  "70000",
  "ssh",
  "",
];

const readAddress: (type: ObjectType, value: string) => DatabaseProperty = (
  type: ObjectType,
  value: string,
): DatabaseProperty => {
  if (type === ObjectType.URL) {
    return URL.fromStringLenient(value);
  }

  return type === ObjectType.IP ? new IP(value.trim()) : new Hostname(value);
};

// What is saved of an address or a port, or why it is refused.
const savedOrRefused: (
  written: JSONObject,
  read: () => DatabaseProperty,
) => JSONObject = (
  written: JSONObject,
  read: () => DatabaseProperty,
): JSONObject => {
  try {
    return { written: written, saved: read().toJSON(), refusal: null };
  } catch (err: unknown) {
    return { written: written, saved: null, refusal: (err as Error).message };
  }
};

const addressCases: () => Array<JSONObject> = (): Array<JSONObject> => {
  return ADDRESSES.map(([type, value]: [ObjectType, string]): JSONObject => {
    return savedOrRefused({ _type: type, value: value }, () => {
      return readAddress(type, value);
    });
  });
};

const portCases: () => Array<JSONObject> = (): Array<JSONObject> => {
  return PORTS.map((value: string | number): JSONObject => {
    return savedOrRefused({ _type: ObjectType.Port, value: value }, () => {
      return new Port(value);
    });
  });
};

const expectedFile: () => string = (): string => {
  const expected: JSONObject = {
    read: readings(),
    numbers: NUMBERS.map((written: JSONValue): JSONArray => {
      return [written, savedNumber(written)] as JSONArray;
    }),
    bodies: BODIES.map((written: JSONValue): JSONArray => {
      return [written, savedBody(written)] as JSONArray;
    }),
    addresses: addressCases(),
    ports: portCases(),
    step: STEP,
    criteria: CRITERIA,
    cases: CASES.map((written: Case): JSONObject => {
      const monitorType: MonitorType =
        written.monitorType || MonitorType.Website;

      return {
        monitorType: monitorType,
        step: written.step || {},
        criteria: written.criteria || {},
        refusal: refusalOf(
          monitorType,
          stepsWith(written.step || {}, written.criteria || {}),
        ),
      };
    }),
    shapes: SHAPES.map((steps: JSONValue): JSONObject => {
      return { steps: steps, refusal: refusalOf(MonitorType.Website, steps) };
    }),
  };

  return `${JSON.stringify(expected, null, 2)}\n`;
};

describe("RustMonitorStepsGuard", () => {
  test("the Rust server's tests hold it to what this code reads and refuses", () => {
    const expected: string = expectedFile();

    if (process.env["UPDATE_RUST_MONITOR_STEPS"] === "1") {
      fs.writeFileSync(FIXTURE_FILE, expected);
    }

    // Written again with UPDATE_RUST_MONITOR_STEPS=1 npx jest RustMonitorStepsGuard.
    expect(fs.readFileSync(FIXTURE_FILE, "utf8")).toBe(expected);
  });

  test("a monitor saved with an address or a port that is none is still opened", () => {
    const places: Array<[string, Array<JSONObject>]> = [
      ["monitorDestination", addressCases()],
      ["monitorDestinationPort", portCases()],
    ];

    for (const [key, cases] of places) {
      for (const { written, refusal } of cases) {
        if (!refusal) {
          continue;
        }

        const step: JSONObject = MonitorSteps.fromJSON(
          stepsWith({ [key]: written } as JSONObject, {}),
        ).data!.monitorStepsInstanceArray[0]!.toJSON();

        // As it was written, to be shown, and sent back as it is.
        expect((step["value"] as JSONObject)[key]).toEqual(written);
      }
    }
  });

  test("every value written as OneUptime writes it is read as itself", () => {
    for (const field of Object.values(FIELDS)) {
      for (const value of field.values) {
        expect(field.read(value)).toBe(value);
      }
    }
  });
});
