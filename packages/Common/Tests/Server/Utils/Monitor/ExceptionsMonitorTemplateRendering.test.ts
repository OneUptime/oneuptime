/*
 * MonitorResource reaches the native isolated-vm addon through the criteria
 * evaluator's sandbox runner. Nothing here runs a sandbox, and the prebuilt
 * binary cannot always dlopen in the test environment.
 */
jest.mock("isolated-vm", () => {
  return {};
});

import Alert from "../../../../Models/DatabaseModels/Alert";
import Incident from "../../../../Models/DatabaseModels/Incident";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import ExceptionInstanceService from "../../../../Server/Services/ExceptionInstanceService";
import logger from "../../../../Server/Utils/Logger";
import DataToProcess from "../../../../Server/Utils/Monitor/DataToProcess";
import ExceptionMonitorTemplateExceptions from "../../../../Server/Utils/Monitor/ExceptionMonitorTemplateExceptions";
import MonitorResourceUtil from "../../../../Server/Utils/Monitor/MonitorResource";
import { MaxRecordTitleLength } from "../../../../Server/Utils/Monitor/MonitorRecordText";
import InBetween from "../../../../Types/BaseDatabase/InBetween";
import OneUptimeDate from "../../../../Types/Date";
import FilterCondition from "../../../../Types/Filter/FilterCondition";
import { CheckOn, FilterType } from "../../../../Types/Monitor/CriteriaFilter";
import ExceptionMonitorResponse from "../../../../Types/Monitor/ExceptionMonitor/ExceptionMonitorResponse";
import MonitorCriteria from "../../../../Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "../../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import MonitorStepExceptionMonitor, {
  MonitorStepExceptionMonitorUtil,
} from "../../../../Types/Monitor/MonitorStepExceptionMonitor";
import MonitorSteps from "../../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import FeedMarkdown from "../../../../Utils/Markdown/FeedMarkdown";
import {
  ExceptionGroupRow,
  ExceptionOccurrenceRow,
  ExceptionReads,
  mockExceptionGroupsInMemory,
} from "../../TestingUtils/ExceptionGroupsInMemory";
import {
  MonitorRecordTables,
  mockMonitorRecordTables,
} from "../../TestingUtils/MonitorRecordTables";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";

/*
 * AN EXCEPTIONS MONITOR'S INCIDENT AND ALERT NAME THEIR EXCEPTIONS (#12517),
 * end to end: a check's answer, as the telemetry monitor worker gives it and
 * registers what it counted beside it, goes into
 * MonitorResourceUtil.monitorResource - the real criteria evaluator and the
 * real incident and alert creators - and the incident and the alert are
 * opened with their title, description and remediation notes rendered from
 * the exceptions the check found. The exception groups and their
 * occurrences are in memory (ExceptionGroupsInMemory).
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12517000-1111-4111-8111-111111111111",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "12517000-2222-4222-8222-222222222222",
);
const ONLINE_STATUS_ID: ObjectID = new ObjectID(
  "12517000-3333-4333-8333-333333333333",
);
const OFFLINE_STATUS_ID: ObjectID = new ObjectID(
  "12517000-4444-4444-8444-444444444444",
);
const INCIDENT_SEVERITY_ID: ObjectID = new ObjectID(
  "12517000-5555-4555-8555-555555555555",
);
const ALERT_SEVERITY_ID: ObjectID = new ObjectID(
  "12517000-6666-4666-8666-666666666666",
);
const CHECKOUT_SERVICE_ID: ObjectID = new ObjectID(
  "12517000-7777-4777-8777-777777777777",
);

const START: Date = new Date("2026-12-03T10:00:00.000Z");
const DASHBOARD: string = "https://oneuptime.example.com/dashboard";
const EXCEPTION_ID: string = "12517000-aaaa-4aaa-8aaa-000000000001";
const EXCEPTION_URL: string = `${DASHBOARD}/${PROJECT_ID.toString()}/exceptions/${EXCEPTION_ID}`;

const STACK_TRACE: string = [
  "TypeError: Cannot read properties of undefined (reading 'id')",
  "    at Cart.total (/app/src/cart.js:42:17)",
  "    at async Checkout.submit (/app/src/checkout.js:88:5)",
].join("\n");

interface RecordTemplate {
  title: string;
  description: string;
  remediationNotes?: string | undefined;
}

// What a team writes for an incident about new exceptions.
const INCIDENT_TEMPLATE: RecordTemplate = {
  title:
    "New {{exceptions[0].type}} in {{exceptions[0].serviceName}}: {{exceptions[0].message}}",
  description: [
    "{{monitorName}} counted {{exceptionCount}} exceptions.",
    "{{#each exceptions}}",
    "- **{{type}}** in {{serviceName}} ({{environment}}), {{occurrenceCount}} times: {{message}} [Open]({{url}})",
    "{{/each}}",
  ].join("\n"),
  remediationNotes: [
    "Start from the stack trace:",
    "",
    "```",
    "{{exceptions[0].stackTrace}}",
    "```",
  ].join("\n"),
};

const ALERT_TEMPLATE: RecordTemplate = {
  title: "{{exceptions[0].type}}: {{exceptions[0].message}}",
  description: "{{exceptions[0].url}}",
};

let groups: Array<ExceptionGroupRow>;
let occurrences: Array<ExceptionOccurrenceRow>;
let reads: ExceptionReads;
let tables: MonitorRecordTables;
let monitorUnderTest: Monitor;

function exceptionConfig(): MonitorStepExceptionMonitor {
  return {
    ...MonitorStepExceptionMonitorUtil.getDefault(),
    telemetryServiceIds: [CHECKOUT_SERVICE_ID],
    environments: ["production"],
    lastXSecondsOfExceptions: 300,
  };
}

function criteria(data: {
  checkOn: CheckOn;
  incident?: RecordTemplate | undefined;
  alert?: RecordTemplate | undefined;
}): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();

  instance.data = {
    id: "new-exceptions",
    name: "New exceptions in checkout",
    description: "",
    monitorStatusId: OFFLINE_STATUS_ID,
    filterCondition: FilterCondition.Any,
    filters: [
      { checkOn: data.checkOn, filterType: FilterType.GreaterThan, value: 0 },
    ],
    incidents: data.incident
      ? [
          {
            id: "new-exceptions-incident",
            ...data.incident,
            incidentSeverityId: INCIDENT_SEVERITY_ID,
            autoResolveIncident: true,
            onCallPolicyIds: [],
          },
        ]
      : [],
    alerts: data.alert
      ? [
          {
            id: "new-exceptions-alert",
            ...data.alert,
            alertSeverityId: ALERT_SEVERITY_ID,
            autoResolveAlert: true,
            onCallPolicyIds: [],
          },
        ]
      : [],
    changeMonitorStatus: true,
    createIncidents: Boolean(data.incident),
    createAlerts: Boolean(data.alert),
    isEnabled: true,
  };

  return instance;
}

function watch(step: MonitorStep): void {
  const monitorSteps: MonitorSteps = new MonitorSteps();
  monitorSteps.data = {
    monitorStepsInstanceArray: [step],
    defaultMonitorStatusId: ONLINE_STATUS_ID,
  };

  monitorUnderTest = new Monitor();
  monitorUnderTest.id = MONITOR_ID;
  monitorUnderTest.projectId = PROJECT_ID;
  monitorUnderTest.name = "Checkout exceptions";
  monitorUnderTest.monitorType = MonitorType.Exceptions;
  monitorUnderTest.monitorSteps = monitorSteps;
  monitorUnderTest.currentMonitorStatusId = ONLINE_STATUS_ID;

  tables = mockMonitorRecordTables({
    getMonitor: (): Monitor => {
      return monitorUnderTest;
    },
    projectId: PROJECT_ID,
    incidentSeverityId: INCIDENT_SEVERITY_ID,
    alertSeverityId: ALERT_SEVERITY_ID,
  });
}

function watchCriteria(instance: MonitorCriteriaInstance): void {
  const step: MonitorStep = new MonitorStep();
  step.setExceptionMonitor(exceptionConfig());

  const monitorCriteria: MonitorCriteria = new MonitorCriteria();
  monitorCriteria.data = { monitorCriteriaInstanceArray: [instance] };
  step.data!.monitorCriteria = monitorCriteria;

  watch(step);
}

/*
 * One check of the monitor, five minutes after the last: its answer, and
 * what it counted registered beside it, as MonitorTelemetryMonitor's
 * monitorException does - then evaluated.
 */
async function check(measures: {
  exceptionCount: number;
  newExceptionCount?: number | undefined;
}): Promise<ExceptionMonitorResponse> {
  jest.setSystemTime(
    OneUptimeDate.addRemoveMinutes(OneUptimeDate.getCurrentDate(), 5),
  );

  const evaluateUntil: Date = OneUptimeDate.getCurrentDate();
  const answer: ExceptionMonitorResponse = {
    projectId: PROJECT_ID,
    monitorId: MONITOR_ID,
    exceptionQuery: {},
    ...measures,
  };

  ExceptionMonitorTemplateExceptions.register(answer, {
    projectId: PROJECT_ID,
    config: exceptionConfig(),
    countQuery: {
      projectId: PROJECT_ID,
      time: new InBetween(
        OneUptimeDate.addRemoveMinutes(evaluateUntil, -5),
        evaluateUntil,
      ),
    },
    evaluateUntil,
  });

  await MonitorResourceUtil.monitorResource(answer as unknown as DataToProcess);

  return answer;
}

// A new TypeError in checkout, seen three times in the next check's window.
function newTypeError(overrides: Partial<ExceptionGroupRow> = {}): void {
  const checkEnds: Date = OneUptimeDate.addRemoveMinutes(START, 5);

  groups = [
    {
      id: EXCEPTION_ID,
      projectId: PROJECT_ID,
      fingerprint: "fp-type-error",
      exceptionType: "TypeError",
      message: "Cannot read properties of undefined (reading 'id')",
      stackTrace: STACK_TRACE,
      environment: "production",
      serviceId: CHECKOUT_SERVICE_ID,
      firstSeenAt: OneUptimeDate.addRemoveMinutes(checkEnds, -2),
      ...overrides,
    },
  ];
  occurrences = [1, 2, 3].map((minutesAgo: number) => {
    return {
      projectId: PROJECT_ID,
      fingerprint: "fp-type-error",
      environment: "production",
      minutesAgo,
    };
  });
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(START);

  groups = [];
  occurrences = [];
});

function mockExceptionsRead(): void {
  reads = mockExceptionGroupsInMemory({
    groups: (): Array<ExceptionGroupRow> => {
      return groups;
    },
    occurrences: (): Array<ExceptionOccurrenceRow> => {
      return occurrences;
    },
    until: OneUptimeDate.addRemoveMinutes(START, 5),
    dashboardUrl: DASHBOARD,
    serviceNames: new Map([[CHECKOUT_SERVICE_ID.toString(), "checkout-api"]]),
  });
}

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("an Exceptions monitor's incident and alert, from a check to their words", () => {
  it("names the new exception in the incident's title, description and remediation notes, and in the alert", async () => {
    watchCriteria(
      criteria({
        checkOn: CheckOn.NewExceptionCount,
        incident: INCIDENT_TEMPLATE,
        alert: ALERT_TEMPLATE,
      }),
    );
    mockExceptionsRead();
    newTypeError();

    await check({ exceptionCount: 3, newExceptionCount: 1 });

    expect(tables.incidents).toHaveLength(1);
    expect(tables.alerts).toHaveLength(1);

    const incident: Incident = tables.incidents[0]!;
    const alert: Alert = tables.alerts[0]!;

    expect(incident.title).toBe(
      "New TypeError in checkout-api: Cannot read properties of undefined (reading 'id')",
    );
    expect(FeedMarkdown.withoutInvisibleBreaks(incident.description)).toBe(
      [
        "Checkout exceptions counted 3 exceptions.",
        "",
        `- **TypeError** in checkout-api (production), 3 times: Cannot read properties of undefined (reading 'id') [Open](${EXCEPTION_URL})`,
        "",
      ].join("\n"),
    );
    expect(FeedMarkdown.withoutInvisibleBreaks(incident.remediationNotes)).toBe(
      ["Start from the stack trace:", "", "```", STACK_TRACE, "```"].join("\n"),
    );

    expect(alert.title).toBe(
      "TypeError: Cannot read properties of undefined (reading 'id')",
    );
    expect(alert.description).toBe(EXCEPTION_URL);

    // The monitor went offline, as the criteria says.
    expect(monitorUnderTest.currentMonitorStatusId?.toString()).toBe(
      OFFLINE_STATUS_ID.toString(),
    );

    /*
     * Read once for both records: the new groups, their occurrences in the
     * window, and what the listed one says - all of the monitor's project.
     */
    expect(reads.counts).toHaveLength(1);
    expect(reads.groupFinds).toHaveLength(2);
    expect(reads.counts[0]!.query["projectId"]).toBe(PROJECT_ID);
  });

  it("reads nothing more for the next checks while the incident stays open", async () => {
    watchCriteria(
      criteria({
        checkOn: CheckOn.NewExceptionCount,
        incident: INCIDENT_TEMPLATE,
      }),
    );
    mockExceptionsRead();
    newTypeError();

    await check({ exceptionCount: 3, newExceptionCount: 1 });
    await check({ exceptionCount: 2, newExceptionCount: 1 });

    expect(tables.incidents).toHaveLength(1);
    expect(reads.counts).toHaveLength(1);
  });

  it("lists the exceptions a plain count found, the most occurrences first", async () => {
    watchCriteria(
      criteria({
        checkOn: CheckOn.ExceptionCount,
        incident: {
          title:
            "{{exceptionCount}} exceptions, most of all {{exceptions[0].type}}",
          description:
            "{{#each exceptions}}{{occurrenceCount}}× {{type}}: {{message}}\n{{/each}}",
        },
      }),
    );
    mockExceptionsRead();
    newTypeError({ firstSeenAt: undefined });
    groups.push({
      id: "12517000-aaaa-4aaa-8aaa-000000000002",
      projectId: PROJECT_ID,
      fingerprint: "fp-timeout",
      exceptionType: "TimeoutError",
      message: "upstream timed out",
      stackTrace: "",
      environment: "production",
      serviceId: CHECKOUT_SERVICE_ID,
    });
    occurrences.push(
      ...[1, 1, 1, 2, 2].map((minutesAgo: number) => {
        return {
          projectId: PROJECT_ID,
          fingerprint: "fp-timeout",
          environment: "production",
          minutesAgo,
        };
      }),
    );

    await check({ exceptionCount: 8 });

    expect(tables.incidents[0]!.title).toBe(
      "8 exceptions, most of all TimeoutError",
    );
    expect(
      FeedMarkdown.withoutInvisibleBreaks(tables.incidents[0]!.description),
    ).toBe(
      "5× TimeoutError: upstream timed out\n3× TypeError: Cannot read properties of undefined (reading 'id')\n",
    );
  });

  it("keeps a monitor whose templates never name them as it was: same words, nothing more read", async () => {
    // The criteria every new Exceptions monitor starts with.
    const step: MonitorStep = MonitorStep.getDefaultMonitorStep({
      monitorType: MonitorType.Exceptions,
      monitorName: "Checkout exceptions",
      onlineMonitorStatusId: ONLINE_STATUS_ID,
      offlineMonitorStatusId: OFFLINE_STATUS_ID,
      defaultIncidentSeverityId: INCIDENT_SEVERITY_ID,
      defaultAlertSeverityId: ALERT_SEVERITY_ID,
    });
    step.setExceptionMonitor(exceptionConfig());
    watch(step);
    mockExceptionsRead();
    newTypeError();

    await check({ exceptionCount: 3 });

    expect(tables.incidents).toHaveLength(1);
    expect(tables.incidents[0]!.title).toBe(
      "Checkout exceptions has exceptions",
    );
    expect(tables.incidents[0]!.description).toBe(
      "Checkout exceptions has active exceptions.",
    );
    expect(reads.counts).toEqual([]);
    expect(reads.groupFinds).toEqual([]);
    expect(reads.fingerprintLookups).toEqual([]);
  });

  it("still opens the incident when the exceptions cannot be read: a loop writes nothing, a position stays as written", async () => {
    watchCriteria(
      criteria({
        checkOn: CheckOn.NewExceptionCount,
        incident: INCIDENT_TEMPLATE,
      }),
    );
    mockExceptionsRead();
    newTypeError();

    jest
      .spyOn(ExceptionInstanceService, "countPerFingerprint")
      .mockRejectedValue(new Error("Timeout exceeded: elapsed 15.0 seconds"));

    await check({ exceptionCount: 3, newExceptionCount: 1 });

    expect(tables.incidents).toHaveLength(1);
    expect(tables.incidents[0]!.title).toBe(
      "New {{exceptions[0].type}} in {{exceptions[0].serviceName}}: {{exceptions[0].message}}",
    );
    expect(tables.incidents[0]!.description).toBe(
      "Checkout exceptions counted 3 exceptions.\n",
    );
    expect(logger.error).toHaveBeenCalledWith(
      "Could not read the exceptions an Exceptions monitor's incident or alert names; it is opened without them.",
      { projectId: PROJECT_ID.toString() },
    );
  });

  it("opens the incident, its title cut to what the record keeps, however long the exceptions' texts", async () => {
    watchCriteria(
      criteria({
        checkOn: CheckOn.NewExceptionCount,
        incident: {
          title:
            "{{exceptions[0].message}} | {{exceptions[0].stackTrace}} | {{exceptions[0].message}} | {{exceptions[0].stackTrace}}",
          description: "{{exceptions[0].message}}",
        },
      }),
    );
    mockExceptionsRead();
    newTypeError({
      message: `Validation failed: ${"field is required; ".repeat(100)}`,
      stackTrace: `Error: Validation failed\n${"    at validate (/app/src/validate.js:1:1)\n".repeat(80)}`,
    });

    await check({ exceptionCount: 3, newExceptionCount: 1 });

    expect(tables.incidents).toHaveLength(1);

    const title: string = tables.incidents[0]!.title!;

    expect(title.length).toBe(MaxRecordTitleLength);
    expect(title.endsWith("...")).toBe(true);
    expect(title).not.toContain("\n");
    // The description quotes the message bounded, not cut to a title's line.
    expect(
      FeedMarkdown.withoutInvisibleBreaks(tables.incidents[0]!.description)
        .length,
    ).toBe(1000);
  });
});
