/*
 * DetectionRuleEvaluator is the detections-as-code engine: it schedules
 * due Sigma rules, runs their compiled match query, opens deduped alerts
 * (one per rule + group-value fingerprint), writes Detection Finding rows
 * back into the events table, and records evaluator state (lastEvaluatedAt
 * / lastMatchAt / lastError) on the rule. These tests pin all of that with
 * every service boundary stubbed: scheduling honors the evaluation
 * interval, fingerprint dedupe suppresses re-alerting on still-open
 * alerts, severity resolution follows its documented precedence, findings
 * carry the Detection Finding class and rule provenance, and errors land
 * in lastError instead of killing the cron loop.
 */

/*
 * The alert creation path pulls the native isolated-vm addon through its
 * template renderer. Nothing under test here touches the sandbox, and the
 * prebuilt binary cannot always dlopen in the test environment — so stub
 * the module out before anything imports it.
 */
jest.mock("isolated-vm", () => {
  return {};
});

import DetectionRuleEvaluator, {
  DETECTION_RULES_PROJECT_WORK,
  DETECTION_RULE_RUN_LOCK_NAMESPACE,
  DetectionRuleArrivalRange,
  DetectionRuleEvaluationResult,
  getArrivalEventTimeBounds,
  getDetectionFiringKey,
  getDetectionFormerFiringKeys,
  getDetectionOverflowFiringKey,
  getDetectionRetryAt,
  getDetectionRuleDueTime,
  getNextStretch,
  getScheduledArrivalRange,
  getStretchToJudgeAgain,
  isCatchingUpAfterFailures,
  pickArrivalWindows,
} from "../../../../Server/Utils/SecurityEvent/DetectionRuleEvaluator";
import Semaphore from "../../../../Server/Infrastructure/Semaphore";
import DetectionRuleExceptions from "../../../../Server/Utils/SecurityEvent/DetectionRuleExceptions";
import { MAX_SECURITY_EVENT_FUTURE_SKEW_IN_MINUTES } from "../../../../Server/Utils/SecurityEvent/SecurityEventRow";
import SecurityProjectWork, {
  SECURITY_PROJECT_WORK_LEASE_TIMEOUT_IN_MS,
  SecurityProjectWorkLease,
} from "../../../../Server/Utils/SecurityEvent/SecurityProjectWork";
import DetectionRule from "../../../../Models/DatabaseModels/DetectionRule";
import SecurityEvent from "../../../../Models/AnalyticsModels/SecurityEvent";
import Alert from "../../../../Models/DatabaseModels/Alert";
import AlertSeverity from "../../../../Models/DatabaseModels/AlertSeverity";
import AlertService from "../../../../Server/Services/AlertService";
import AlertSeverityService from "../../../../Server/Services/AlertSeverityService";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentSeverity from "../../../../Models/DatabaseModels/IncidentSeverity";
import IncidentService from "../../../../Server/Services/IncidentService";
import IncidentSeverityService from "../../../../Server/Services/IncidentSeverityService";
import DetectionRuleService from "../../../../Server/Services/DetectionRuleService";
import DetectionRuleExceptionService from "../../../../Server/Services/DetectionRuleExceptionService";
import ApiKeyService from "../../../../Server/Services/ApiKeyService";
import ApiKey from "../../../../Models/DatabaseModels/ApiKey";
import DetectionRuleException from "../../../../Models/DatabaseModels/DetectionRuleException";
import { DetectionRuleExceptionKind } from "../../../../Types/SecurityEvent/DetectionRuleException";
import SecurityEventService, {
  DetectionArrivalWindow,
  DetectionMatchGroup,
  DetectionRunArrival,
  FindDetectionArrivalWindowsData,
  FindDetectionMatchesData,
} from "../../../../Server/Services/SecurityEventService";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "../../../../Server/Services/OpenTelemetryIngestService";
import logger from "../../../../Server/Utils/Logger";
import { MAX_CONNECTOR_ERROR_MESSAGE_LENGTH } from "../../../../Server/Utils/SecurityEvent/ConnectorErrorMessage";
import MetricSeriesFingerprint from "../../../../Utils/Metrics/MetricSeriesFingerprint";
import DetectionFingerprint, {
  DetectionFingerprintKind,
} from "../../../../Server/Utils/SecurityEvent/DetectionFingerprint";
import {
  DETECTION_EVALUATION_DELAY_IN_SECONDS,
  DETECTION_LATE_EVENT_WINDOW_IN_MINUTES,
  DETECTION_MAX_FINDINGS_PER_EVALUATION,
  DETECTION_MAX_GROUPS_PER_EVALUATION,
  DETECTION_MAX_LOOKBACK_IN_MINUTES,
  DETECTION_MAX_WINDOWS_PER_RUN,
  DETECTION_RETRY_AFTER_FAILURE_IN_MINUTES,
} from "../../../../Types/SecurityEvent/DetectionFindingConstants";
import {
  SIGMA_DEFAULT_LEVEL,
  SIGMA_LEVEL_TO_OCSF_SEVERITY,
  SigmaLevel,
} from "../../../../Types/SecurityEvent/SigmaRule";
import ObjectID from "../../../../Types/ObjectID";
import OneUptimeDate from "../../../../Types/Date";
import ServiceType from "../../../../Types/Telemetry/ServiceType";
import { JSONObject } from "../../../../Types/JSON";
import Includes from "../../../../Types/BaseDatabase/Includes";
import LIMIT_MAX from "../../../../Types/Database/LimitMax";
import { getJestSpyOn } from "../../../Spy";
import {
  buildDueRuleProjectsStatement,
  buildDueRulesOfProjectStatement,
} from "../../../../Server/Utils/SecurityEvent/SecurityProjectReads";
import {
  AnsweredProjectReads,
  answerProjectReads,
} from "../../TestingUtils/SecurityProjectReads";
import SecurityCaseIngest, {
  SecurityDetectionSignal,
} from "../../../../Server/Utils/SecurityCase/SecurityCaseIngest";
import SecurityEntityRiskRecorder from "../../../../Server/Utils/SecurityEvent/EntityRisk/SecurityEntityRiskRecorder";
import { SecurityRiskFinding } from "../../../../Server/Utils/SecurityEvent/EntityRisk/SecurityEntityRiskFindings";
import SecurityDetectionSource from "../../../../Types/SecurityCase/SecurityDetectionSource";
import {
  SecurityEntity,
  SecurityEntityType,
} from "../../../../Types/SecurityCase/SecurityEntity";
import SecurityConnections from "../../../../Server/Utils/SecurityEvent/Connections/SecurityConnections";
import {
  SecurityConnectionCertainty,
  SecurityConnectionKind,
  SecurityConnectionReason,
} from "../../../../Types/SecurityCase/SecurityConnection";
import {
  SQL,
  Statement,
} from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import {
  INCIDENT_STATE_IDS,
  idsOfAnyFilter,
  mockProjectStates,
  openStateIds,
} from "../../TestingUtils/Services/ProjectStatesHelper";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import { readStatementValues } from "../../../Helpers/StatementEcho";

type Spy = ReturnType<typeof getJestSpyOn>;

const RULE_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const DETECTIONS_SERVICE_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);

const SERVICE_METADATA: TelemetryServiceMetadata = {
  serviceName: "OneUptime Detections",
  primaryEntityId: DETECTIONS_SERVICE_ID,
  primaryEntityType: ServiceType.OpenTelemetry,
  dataRententionInDays: 15,
  serviceRetentionConfig: null,
  serviceRetentionInDays: null,
  projectRetentionConfig: null,
  projectRetentionInDays: 15,
};

function sigmaYaml(level: string): string {
  return `
title: Failed Logins
id: 99999999-9999-4999-8999-999999999999
description: Multiple failed logins detected
level: ${level}
tags:
  - attack.ta0006
  - attack.t1110
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection
`;
}

function buildRule(
  options: {
    level?: string;
    sigmaRuleYaml?: string;
    shouldCreateAlert?: boolean;
    shouldWriteDetectionFinding?: boolean;
    shouldCreateIncident?: boolean;
    shouldCreateCase?: boolean;
    alertSeverityId?: ObjectID;
    incidentSeverityId?: ObjectID;
    lastEvaluatedAt?: Date;
    evaluationIntervalInMinutes?: number;
    id?: ObjectID;
    groupByField?: string;
    distinctCountField?: string;
    matchCountThreshold?: number;
  } = {},
): DetectionRule {
  const rule: DetectionRule = new DetectionRule();
  rule._id = (options.id || RULE_ID).toString();
  rule.projectId = PROJECT_ID;
  rule.name = "Brute Force Watch";
  rule.description = "Watches for brute-force logins";
  rule.sigmaRuleYaml =
    options.sigmaRuleYaml ?? sigmaYaml(options.level || "high");
  rule.evaluationIntervalInMinutes = options.evaluationIntervalInMinutes ?? 5;
  rule.groupByField = options.groupByField ?? "principalUser";

  if (options.distinctCountField !== undefined) {
    rule.distinctCountField = options.distinctCountField;
  }

  if (options.matchCountThreshold !== undefined) {
    rule.matchCountThreshold = options.matchCountThreshold;
  }

  if (options.shouldCreateAlert !== undefined) {
    rule.shouldCreateAlert = options.shouldCreateAlert;
  }

  if (options.shouldWriteDetectionFinding !== undefined) {
    rule.shouldWriteDetectionFinding = options.shouldWriteDetectionFinding;
  }

  if (options.shouldCreateIncident !== undefined) {
    rule.shouldCreateIncident = options.shouldCreateIncident;
  }

  if (options.shouldCreateCase !== undefined) {
    rule.shouldCreateCase = options.shouldCreateCase;
  }

  if (options.alertSeverityId !== undefined) {
    rule.alertSeverityId = options.alertSeverityId;
  }

  if (options.incidentSeverityId !== undefined) {
    rule.incidentSeverityId = options.incidentSeverityId;
  }

  if (options.lastEvaluatedAt !== undefined) {
    rule.lastEvaluatedAt = options.lastEvaluatedAt;
  }

  return rule;
}

function buildSeverity(idSuffix: string, name: string): AlertSeverity {
  const severity: AlertSeverity = new AlertSeverity();
  severity._id = `33333333-3333-4333-8333-33333333${idSuffix}`;
  severity.name = name;
  return severity;
}

function buildGroup(
  groupValue: string,
  matchCount: number,
  distinctCount: number = 0,
): DetectionMatchGroup {
  return {
    groupValue,
    matchCount,
    distinctCount,
    sampleMessage: `sample event for ${groupValue || "all"}`,
    sampleObservables: [groupValue, "10.0.0.9"].filter(
      (observable: string): boolean => {
        return Boolean(observable);
      },
    ),
  };
}

function buildOpenAlert(fingerprint: string): Alert {
  const alert: Alert = new Alert();
  alert._id = "55555555-5555-4555-8555-555555555555";
  alert.seriesFingerprint = fingerprint;
  return alert;
}

function buildIncidentSeverity(
  idSuffix: string,
  name: string,
): IncidentSeverity {
  const severity: IncidentSeverity = new IncidentSeverity();
  severity._id = `66666666-6666-4666-8666-66666666${idSuffix}`;
  severity.name = name;
  return severity;
}

function buildOpenIncident(fingerprint: string): Incident {
  const incident: Incident = new Incident();
  incident._id = "77777777-7777-4777-8777-777777777777";
  incident.seriesFingerprint = fingerprint;
  return incident;
}

// A group's fingerprint: keyed in the rule's project (#11130).
function expectedFingerprint(groupValue: string): string {
  return `detection-rule:${RULE_ID.toString()}:${DetectionFingerprint.of({
    projectId: PROJECT_ID,
    kind: DetectionFingerprintKind.DetectionRule,
    value: groupValue,
  })}`;
}

// The unkeyed fingerprint the same group had before #11130.
function legacyFingerprint(groupValue: string): string {
  return `detection-rule:${RULE_ID.toString()}:${MetricSeriesFingerprint.computeFingerprint(
    {
      groupValue,
    },
  )}`;
}

interface EvaluationSpies {
  findDetectionMatches: Spy;
  findDetectionArrivalWindows: Spy;
  insertJsonRows: Spy;
  alertFindBy: Spy;
  alertCreate: Spy;
  severityFindBy: Spy;
  incidentFindBy: Spy;
  incidentCreate: Spy;
  incidentSeverityFindBy: Spy;
  updateOneById: Spy;
  telemetryServiceFromName: Spy;
}

/*
 * One window of what arrived, for a rule that counts: the one the run's
 * events fall in (SecurityEventService.findDetectionArrivalWindows). Its
 * own read is pinned in SecurityEventService's suite; here it hands the
 * run a window to read.
 */
function arrivalWindow(
  windowStart: Date,
  firstArrivedAt?: Date,
): DetectionArrivalWindow {
  return {
    windowStart,
    firstArrivedAt: firstArrivedAt || new Date(windowStart.getTime() + 1000),
  };
}

function installSpies(
  options: {
    groups?: Array<DetectionMatchGroup>;
    severities?: Array<AlertSeverity>;
    openAlerts?: Array<Alert>;
    incidentSeverities?: Array<IncidentSeverity>;
    openIncidents?: Array<Incident>;
    windows?: Array<DetectionArrivalWindow>;
  } = {},
): EvaluationSpies {
  const findDetectionMatches: Spy = getJestSpyOn(
    SecurityEventService,
    "findDetectionMatches",
  ).mockResolvedValue((options.groups || []) as never);

  const findDetectionArrivalWindows: Spy = getJestSpyOn(
    SecurityEventService,
    "findDetectionArrivalWindows",
  ).mockResolvedValue(
    (options.windows || [
      arrivalWindow(
        new Date(
          Math.floor(
            OneUptimeDate.getCurrentDate().getTime() / (5 * 60 * 1000),
          ) *
            (5 * 60 * 1000) -
            5 * 60 * 1000,
        ),
      ),
    ]) as never,
  );

  const insertJsonRows: Spy = getJestSpyOn(
    SecurityEventService,
    "insertJsonRows",
  ).mockResolvedValue(undefined as never);

  const alertFindBy: Spy = getJestSpyOn(
    AlertService,
    "findBy",
  ).mockResolvedValue((options.openAlerts || []) as never);

  const alertCreate: Spy = getJestSpyOn(
    AlertService,
    "create",
  ).mockResolvedValue(new Alert() as never);

  const severityFindBy: Spy = getJestSpyOn(
    AlertSeverityService,
    "findBy",
  ).mockResolvedValue((options.severities || []) as never);

  const incidentFindBy: Spy = getJestSpyOn(
    IncidentService,
    "findBy",
  ).mockResolvedValue((options.openIncidents || []) as never);

  const incidentCreate: Spy = getJestSpyOn(
    IncidentService,
    "create",
  ).mockResolvedValue(new Incident() as never);

  const incidentSeverityFindBy: Spy = getJestSpyOn(
    IncidentSeverityService,
    "findBy",
  ).mockResolvedValue((options.incidentSeverities || []) as never);

  const updateOneById: Spy = getJestSpyOn(
    DetectionRuleService,
    "updateOneById",
  ).mockResolvedValue(undefined as never);

  const telemetryServiceFromName: Spy = getJestSpyOn(
    OTelIngestService,
    "telemetryServiceFromName",
  ).mockResolvedValue(SERVICE_METADATA as never);

  return {
    findDetectionMatches,
    findDetectionArrivalWindows,
    insertJsonRows,
    alertFindBy,
    alertCreate,
    severityFindBy,
    incidentFindBy,
    incidentCreate,
    incidentSeverityFindBy,
    updateOneById,
    telemetryServiceFromName,
  };
}

function createdAlert(spies: EvaluationSpies, index: number): Alert {
  const call: unknown = spies.alertCreate.mock.calls[index]?.[0];
  return (call as { data: Alert }).data;
}

function createdIncident(spies: EvaluationSpies, index: number): Incident {
  const call: unknown = spies.incidentCreate.mock.calls[index]?.[0];
  return (call as { data: Incident }).data;
}

function findMatchesArg(spies: EvaluationSpies): FindDetectionMatchesData {
  return spies.findDetectionMatches.mock
    .calls[0]?.[0] as FindDetectionMatchesData;
}

// The evaluator logs expected failures; keep test output clean.
function silenceLogger(): void {
  getJestSpyOn(logger, "error").mockImplementation((() => {
    return undefined;
  }) as never);
  getJestSpyOn(logger, "warn").mockImplementation((() => {
    return undefined;
  }) as never);
}

describe("DetectionRuleEvaluator", () => {
  beforeEach(() => {
    silenceLogger();
    /*
     * The project's states: an open detection is in a state above its
     * resolved state (Common/Utils/ResolvedState).
     */
    mockProjectStates();
    /*
     * Every rule opens security cases unless switched off; the case side
     * has its own suite (SecurityCaseIngest), so here it only records.
     */
    getJestSpyOn(SecurityCaseIngest, "recordDetections").mockResolvedValue({
      casesOpened: 0,
      detectionsAdded: 0,
      detectionsRepeated: 0,
    } as never);
    // So is entity risk (SecurityEntityRiskRecorder has its own suite).
    getJestSpyOn(SecurityEntityRiskRecorder, "record").mockResolvedValue({
      entitiesUpdated: 0,
      riskCasesRaised: 0,
    } as never);
    /*
     * No rule skips anything unless a test says so ("a rule's exceptions",
     * below); DetectionRuleExceptions has its own suite.
     */
    getJestSpyOn(DetectionRuleExceptionService, "findAllBy").mockResolvedValue(
      [] as never,
    );
    // Nor does any exception name one of the project's API keys (#10630).
    getJestSpyOn(ApiKeyService, "findAllBy").mockResolvedValue([] as never);
    /*
     * What a match's entities name in OneUptime - the records its alert is
     * linked to - has its own suites (SecurityConnections,
     * SecurityEventAlertingLinks): here it names nothing unless a test says.
     */
    getJestSpyOn(SecurityConnections, "readEntityLinks").mockResolvedValue(
      [] as never,
    );
    /*
     * A turn runs each rule under its own lock (Valkey), held here as
     * always free; "a turn runs each rule under its own lock" pins it.
     */
    getJestSpyOn(Semaphore, "lock").mockResolvedValue({} as never);
    getJestSpyOn(Semaphore, "release").mockResolvedValue(undefined as never);
    /*
     * A turn reads the project's due rules in one statement (#12382,
     * "reads only the project's due rules" below): here, the rules a test
     * stubbed, which the turn keeps to the due ones.
     */
    getJestSpyOn(
      DetectionRuleEvaluator,
      "readDueRulesOfProject",
    ).mockImplementation((async () => {
      return (
        ((await DetectionRuleService.findBy({} as never)) as unknown as
          | Array<DetectionRule>
          | undefined) || []
      );
    }) as never);
    /*
     * ...and reads the rule again under it: the rules the turn read, as a
     * test stubbed them.
     */
    getJestSpyOn(DetectionRuleService, "findOneById").mockImplementation(
      (async (args: { id: ObjectID }) => {
        const rules: Array<DetectionRule> =
          ((await DetectionRuleService.findBy({} as never)) as unknown as
            | Array<DetectionRule>
            | undefined) || [];

        return (
          rules.find((rule: DetectionRule): boolean => {
            return rule.id?.toString() === args.id.toString();
          }) || null
        );
      }) as never,
    );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * #5303's follow-up: a rule's alert or incident is about what its group
   * names - the user, host or address its case holds - and is linked to the
   * records those name exactly, so OneUptime AI can investigate and fix
   * them there.
   */
  describe("what a match's alert and incident are linked to", () => {
    const HOST_ID: string = "88888888-8888-4888-8888-888888888888";

    function linksToHost(): Spy {
      return getJestSpyOn(
        SecurityConnections,
        "readEntityLinks",
      ).mockResolvedValue([
        {
          kind: SecurityConnectionKind.Host,
          id: HOST_ID,
          name: "web-1",
          certainty: SecurityConnectionCertainty.Exact,
          matches: [
            {
              entity: { type: SecurityEntityType.Host, value: "web-1" },
              certainty: SecurityConnectionCertainty.Exact,
              reason: SecurityConnectionReason.HostName,
              matchedValue: "web-1",
            },
          ],
        },
      ] as never);
    }

    test("getMatchGroupEntities: the group's value, typed by the rule's Group By Field, then its sample observables", () => {
      const rule: DetectionRule = buildRule({ groupByField: "principalHost" });

      expect(
        DetectionRuleEvaluator.getMatchGroupEntities({
          rule,
          matchGroup: buildGroup("web-1", 3),
        }),
      ).toEqual([
        { type: SecurityEntityType.Host, value: "web-1" },
        { type: SecurityEntityType.IpAddress, value: "10.0.0.9" },
      ]);
    });

    test("getMatchGroupEntities: a correlation's group-by values, each typed by its own field", () => {
      const rule: DetectionRule = buildRule({ groupByField: "" });
      const group: DetectionMatchGroup = {
        ...buildGroup("alice|web-1", 2),
        sampleObservables: [],
        groupFields: [
          { field: "principalUser", value: "alice" },
          { field: "targetHost", value: "web-1" },
        ],
      };

      expect(
        DetectionRuleEvaluator.getMatchGroupEntities({
          rule,
          matchGroup: group,
        }),
      ).toEqual([
        { type: SecurityEntityType.User, value: "alice" },
        { type: SecurityEntityType.Host, value: "web-1" },
      ]);
    });

    test("a rule with no Group By Field names its observables only", () => {
      const rule: DetectionRule = buildRule({ groupByField: "" });

      expect(
        DetectionRuleEvaluator.getMatchGroupEntities({
          rule,
          matchGroup: { ...buildGroup("", 4), sampleObservables: ["10.0.0.9"] },
        }),
      ).toEqual([{ type: SecurityEntityType.IpAddress, value: "10.0.0.9" }]);
    });

    test("an alert is linked to the host its group names, read in the run's window", async () => {
      const now: Date = new Date("2026-09-18T12:00:30.000Z");
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        now as never,
      );

      const links: Spy = linksToHost();
      const rule: DetectionRule = buildRule({
        groupByField: "principalHost",
        shouldWriteDetectionFinding: false,
      });
      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("web-1", 3)],
        severities: [buildSeverity("0001", "Default")],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.alertsCreated).toBe(1);

      const alert: Alert = createdAlert(spies, 0);
      expect(
        (alert.hosts || []).map((host: { id?: ObjectID | null }) => {
          return host.id?.toString();
        }),
      ).toEqual([HOST_ID]);

      const asked: {
        projectId: ObjectID;
        entities: Array<SecurityEntity>;
        window: { start: Date; end: Date };
      } = links.mock.calls[0]![0] as never;

      expect(asked.projectId.toString()).toBe(PROJECT_ID.toString());
      expect(asked.entities).toEqual([
        { type: SecurityEntityType.Host, value: "web-1" },
        { type: SecurityEntityType.IpAddress, value: "10.0.0.9" },
      ]);
      /*
       * The window the matched events cover: from where the run's
       * arrivals start - the run judged what arrived since the rule's
       * last - to where it judged up to.
       */
      const range: DetectionRuleArrivalRange = getScheduledArrivalRange({
        now,
        evaluationIntervalInMinutes: rule.evaluationIntervalInMinutes,
      });

      expect(asked.window).toEqual({
        start: range.arrivedAfter,
        end: range.arrivedUntil,
      });
      expect(spies.findDetectionMatches).toHaveBeenCalledTimes(1);
    });

    test("the window reaches back to when the earliest late event it matched happened", async () => {
      const now: Date = new Date("2026-09-18T12:00:30.000Z");
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        now as never,
      );

      const links: Spy = linksToHost();
      const rule: DetectionRule = buildRule({
        groupByField: "principalHost",
        shouldWriteDetectionFinding: false,
      });
      // A span read when it ended: it happened twenty minutes before it arrived.
      const happened: Date = new Date("2026-09-18T11:38:00.000Z");

      installSpies({
        groups: [{ ...buildGroup("web-1", 3), firstSeenAt: happened }],
        severities: [buildSeverity("0001", "Default")],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      const asked: { window: { start: Date; end: Date } } = links.mock
        .calls[0]![0] as never;

      expect(asked.window).toEqual({
        start: happened,
        end: getScheduledArrivalRange({
          now,
          evaluationIntervalInMinutes: rule.evaluationIntervalInMinutes,
        }).arrivedUntil,
      });
    });

    test("an incident is linked the same way, and the alert and the incident of one group name the same host", async () => {
      linksToHost();
      const rule: DetectionRule = buildRule({
        groupByField: "principalHost",
        shouldCreateIncident: true,
        shouldWriteDetectionFinding: false,
      });
      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("web-1", 3)],
        severities: [buildSeverity("0001", "Default")],
        incidentSeverities: [buildIncidentSeverity("0001", "Default")],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      const incident: Incident = createdIncident(spies, 0);
      expect(
        (incident.hosts || []).map((host: { id?: ObjectID | null }) => {
          return host.id?.toString();
        }),
      ).toEqual([HOST_ID]);
      expect(
        (createdAlert(spies, 0).hosts || []).map(
          (host: { id?: ObjectID | null }) => {
            return host.id?.toString();
          },
        ),
      ).toEqual([HOST_ID]);
      // Never a monitor: an incident on a monitor changes its status.
      expect(incident.monitors).toBeUndefined();
    });

    test("a group whose alert is still open is not read for, and opens nothing", async () => {
      const links: Spy = linksToHost();
      const rule: DetectionRule = buildRule({
        groupByField: "principalHost",
        shouldWriteDetectionFinding: false,
      });
      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("web-1", 3)],
        severities: [buildSeverity("0001", "Default")],
        openAlerts: [buildOpenAlert(expectedFingerprint("web-1"))],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      expect(spies.alertCreate).not.toHaveBeenCalled();
      expect(links).not.toHaveBeenCalled();
    });

    test("the alert and the case are about the same entities", async () => {
      const links: Spy = linksToHost();
      const recorded: Spy = getJestSpyOn(
        SecurityCaseIngest,
        "recordDetections",
      ).mockResolvedValue({
        casesOpened: 1,
        detectionsAdded: 1,
        detectionsRepeated: 0,
      } as never);
      const rule: DetectionRule = buildRule({
        groupByField: "principalHost",
        shouldWriteDetectionFinding: false,
      });
      installSpies({
        groups: [buildGroup("web-1", 3)],
        severities: [buildSeverity("0001", "Default")],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      const signal: SecurityDetectionSignal = (
        recorded.mock.calls[0]![0] as Array<SecurityDetectionSignal>
      )[0]!;
      expect(
        (links.mock.calls[0]![0] as { entities: Array<SecurityEntity> })
          .entities,
      ).toEqual(signal.entities);
    });
  });

  describe("a project's turn: scheduling", () => {
    test("skips rules whose lastEvaluatedAt + interval is in the future and evaluates due ones, the longest overdue first", async () => {
      const now: Date = OneUptimeDate.getCurrentDate();

      const dueRule: DetectionRule = buildRule({
        id: new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1"),
        lastEvaluatedAt: OneUptimeDate.addRemoveMinutes(now, -10),
        evaluationIntervalInMinutes: 5,
      });

      const notDueRule: DetectionRule = buildRule({
        id: new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2"),
        lastEvaluatedAt: now,
        evaluationIntervalInMinutes: 60,
      });

      const neverEvaluatedRule: DetectionRule = buildRule({
        id: new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa3"),
        evaluationIntervalInMinutes: 5,
      });

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        dueRule,
        notDueRule,
        neverEvaluatedRule,
      ] as never);

      const stubResult: DetectionRuleEvaluationResult = {
        ruleId: "stub",
        matchedGroups: 0,
        totalMatches: 0,
        alertsCreated: 0,
        incidentsCreated: 0,
        findingsWritten: 0,
        casesOpened: 0,
        overflowGroups: 0,
        exceptionsApplied: 0,
        error: null,
      };

      const evaluateRuleSpy: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockResolvedValue(stubResult as never);

      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);

      const evaluatedRuleIds: Array<string> = evaluateRuleSpy.mock.calls.map(
        (call: Array<unknown>): string => {
          return (call[0] as DetectionRule).id!.toString();
        },
      );

      // A rule that never ran is the most overdue: it goes first.
      expect(evaluatedRuleIds).toEqual([
        neverEvaluatedRule.id!.toString(),
        dueRule.id!.toString(),
      ]);
    });

    test("records lastError on the rule when evaluateRule throws", async () => {
      const rule: DetectionRule = buildRule();

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        rule,
      ] as never);

      const spies: EvaluationSpies = installSpies();
      spies.findDetectionMatches.mockRejectedValue(
        new Error("clickhouse exploded") as never,
      );

      await expect(
        DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID),
      ).resolves.toBeUndefined();

      expect(spies.updateOneById).toHaveBeenCalledTimes(1);

      const updateArg: { id: ObjectID; data: JSONObject } = spies.updateOneById
        .mock.calls[0]?.[0] as { id: ObjectID; data: JSONObject };

      expect(updateArg.id.toString()).toBe(RULE_ID.toString());
      expect(updateArg.data["lastError"]).toBe("clickhouse exploded");
      /*
       * And the rule stays where it was: the next run judges the same
       * events again (#10337). A failed run used to move it to the moment
       * it failed, so its window - and two minutes more - were never read.
       */
      expect(
        Object.prototype.hasOwnProperty.call(updateArg.data, "lastEvaluatedAt"),
      ).toBe(false);
    });

    test("reads only the project's due rules, in one statement, and none of their YAML (#12382)", async () => {
      getJestSpyOn(
        DetectionRuleEvaluator,
        "readDueRulesOfProject",
      ).mockRestore();
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        new Date("2026-12-03T10:00:30.000Z"),
      );
      const clock: Date = new Date(
        new Date("2026-12-03T10:00:30.000Z").getTime() -
          DETECTION_EVALUATION_DELAY_IN_SECONDS * 1000,
      );
      const lastEvaluatedAt: Date = OneUptimeDate.addRemoveMinutes(clock, -6);
      // The statement's rows: the due rules alone, as Postgres answers them.
      const query: Mock<
        (sql: string, params: Array<unknown>) => Promise<unknown>
      > = jest.fn(async (): Promise<unknown> => {
        return [
          {
            _id: RULE_ID.toString(),
            evaluationIntervalInMinutes: 5,
            lastEvaluatedAt,
            evaluatingUntil: null,
            lastFailedAt: null,
          },
        ];
      });

      getJestSpyOn(DetectionRuleService, "getRepository").mockReturnValue({
        manager: { query },
      } as never);
      // The rule as its run reads it again, under its lock.
      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        buildRule({ lastEvaluatedAt, evaluationIntervalInMinutes: 5 }),
      ] as never);

      const evaluateRuleSpy: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockResolvedValue({} as never);

      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);

      const expected: ReturnType<typeof buildDueRulesOfProjectStatement> =
        buildDueRulesOfProjectStatement(PROJECT_ID, clock);

      expect(query).toHaveBeenCalledTimes(1);
      expect(query.mock.calls[0]).toEqual([expected.sql, expected.params]);
      // The due check is the cron's; a real-time rule checks events as they arrive, and is never due.
      expect(expected.sql).toContain(
        buildDueRuleProjectsStatement(clock).sql.split("\nWHERE ")[1]!,
      );
      expect(expected.sql).not.toMatch(/sigmaRuleYaml|description/);
      expect(
        evaluateRuleSpy.mock.calls.map((call: Array<unknown>): string => {
          return (call[0] as DetectionRule).id!.toString();
        }),
      ).toEqual([RULE_ID.toString()]);
    });

    test("a rule the statement names that is not due after all is left alone", async () => {
      getJestSpyOn(
        DetectionRuleEvaluator,
        "readDueRulesOfProject",
      ).mockRestore();
      const now: Date = OneUptimeDate.getCurrentDate();

      getJestSpyOn(DetectionRuleService, "getRepository").mockReturnValue({
        manager: {
          query: async () => {
            return [
              {
                _id: RULE_ID.toString(),
                evaluationIntervalInMinutes: "60",
                lastEvaluatedAt: now.toISOString(),
                evaluatingUntil: null,
                lastFailedAt: null,
              },
              { _id: "not-an-id" },
            ];
          },
        },
      } as never);

      const evaluateRuleSpy: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockResolvedValue({} as never);

      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);

      expect(evaluateRuleSpy).not.toHaveBeenCalled();
    });

    function threeRulesToEvaluate(): Spy {
      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        buildRule({ id: new ObjectID("abababab-abab-4aba-8aba-ababababab01") }),
        buildRule({ id: new ObjectID("abababab-abab-4aba-8aba-ababababab02") }),
        buildRule({ id: new ObjectID("abababab-abab-4aba-8aba-ababababab03") }),
      ] as never);

      return getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockResolvedValue({} as never);
    }

    test("a turn that runs out of time leaves the rest for the next one", async () => {
      const evaluateRuleSpy: Spy = threeRulesToEvaluate();
      let checks: number = 0;

      const lease: SecurityProjectWorkLease = {
        hasTimeLeft: (): boolean => {
          checks++;
          return checks <= 1;
        },
        keep: async (): Promise<boolean> => {
          return true;
        },
      };

      await DetectionRuleEvaluator.evaluateDueRulesForProject(
        PROJECT_ID,
        lease,
      );

      // The two left over are still due, and resume from their own lastEvaluatedAt.
      expect(evaluateRuleSpy).toHaveBeenCalledTimes(1);
    });

    test("a turn that loses its project's lease stops after the rule in hand", async () => {
      const evaluateRuleSpy: Spy = threeRulesToEvaluate();
      let keeps: number = 0;

      const lease: SecurityProjectWorkLease = {
        hasTimeLeft: (): boolean => {
          return true;
        },
        keep: async (): Promise<boolean> => {
          keeps++;
          return keeps < 2;
        },
      };

      await DetectionRuleEvaluator.evaluateDueRulesForProject(
        PROJECT_ID,
        lease,
      );

      // Another worker may hold the project now: two rules, then it lets go.
      expect(evaluateRuleSpy).toHaveBeenCalledTimes(2);
      expect(keeps).toBe(2);
    });
  });

  /*
   * The cron's half: one statement asks Postgres for the projects with a
   * scheduled rule due - every enabled rule in the instance, not the first
   * 10,000 - and a turn is queued for each. It evaluates nothing itself.
   * SecurityProjectReadsPostgres.test.ts runs the statement against the due
   * check it mirrors (getDetectionRuleDueTime).
   */
  describe("enqueueProjectsWithDueRules", () => {
    const WALL_CLOCK: Date = new Date("2026-12-03T10:00:00.000Z");

    function queuedProjectIds(enqueue: Spy): Array<string> {
      return (enqueue.mock.calls[0]?.[1] as Array<ObjectID>).map(
        (projectId: ObjectID): string => {
          return projectId.toString();
        },
      );
    }

    test("puts in line the projects one statement says have a scheduled rule due, on the clock rules are due by - the due check in SQL (#12148)", async () => {
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        WALL_CLOCK as never,
      );
      const reads: AnsweredProjectReads = answerProjectReads(
        DetectionRuleService,
        [
          { projectId: PROJECT_ID.toString() },
          { projectId: "99999999-9999-4999-8999-999999999999" },
        ],
      );
      const enqueue: Spy = getJestSpyOn(
        SecurityProjectWork,
        "enqueueProjects",
      ).mockResolvedValue(2 as never);
      const evaluateRuleSpy: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      );

      await expect(
        DetectionRuleEvaluator.enqueueProjectsWithDueRules(),
      ).resolves.toBe(2);

      const ruleClock: Date = new Date(
        WALL_CLOCK.getTime() - DETECTION_EVALUATION_DELAY_IN_SECONDS * 1000,
      );

      expect(reads.statements).toEqual([
        buildDueRuleProjectsStatement(ruleClock),
      ]);
      // The clock rules are due by, and the back-off of a failing rule (#10490).
      expect(reads.statements[0]!.params).toEqual([
        ruleClock.toISOString(),
        DETECTION_RETRY_AFTER_FAILURE_IN_MINUTES,
        DETECTION_EVALUATION_DELAY_IN_SECONDS,
      ]);
      expect(reads.statements[0]!.sql).toContain(`"isRealTime" = false`);
      expect(enqueue).toHaveBeenCalledTimes(1);
      expect(enqueue.mock.calls[0]?.[0]).toBe(DETECTION_RULES_PROJECT_WORK);
      expect(queuedProjectIds(enqueue)).toEqual([
        PROJECT_ID.toString(),
        "99999999-9999-4999-8999-999999999999",
      ]);
      expect(evaluateRuleSpy).not.toHaveBeenCalled();
    });

    test("reads every project with a rule due in the instance, past the first 10,000, in one statement", async () => {
      const rows: Array<Record<string, unknown>> = Array.from(
        { length: LIMIT_MAX + 1 },
        (_value: unknown, index: number): Record<string, unknown> => {
          return {
            projectId: `00000000-0000-4000-8000-${String(index).padStart(12, "0")}`,
          };
        },
      );
      const reads: AnsweredProjectReads = answerProjectReads(
        DetectionRuleService,
        rows,
      );
      const enqueue: Spy = getJestSpyOn(
        SecurityProjectWork,
        "enqueueProjects",
      ).mockResolvedValue(1 as never);

      await DetectionRuleEvaluator.enqueueProjectsWithDueRules();

      expect(reads.statements).toHaveLength(1);
      expect(reads.statements[0]!.sql).not.toMatch(/\bLIMIT\b|\bOFFSET\b/i);
      // The cron once stopped at LIMIT_MAX rules: the last project was never evaluated.
      expect(queuedProjectIds(enqueue)).toHaveLength(LIMIT_MAX + 1);
      expect(queuedProjectIds(enqueue)[LIMIT_MAX]).toBe(
        rows[LIMIT_MAX]!["projectId"],
      );
    });
  });

  describe("evaluateRule alert creation and dedupe", () => {
    test("creates one alert per matched group and skips groups with a still-open fingerprint", async () => {
      const rule: DetectionRule = buildRule({
        shouldWriteDetectionFinding: false,
      });

      const severity: AlertSeverity = buildSeverity("0001", "Default");

      const spies: EvaluationSpies = installSpies({
        groups: [
          buildGroup("alice", 3),
          buildGroup("bob", 1),
          buildGroup("carol", 0), // zero-count groups are not matches
        ],
        severities: [severity],
        // bob already has an open alert with the same fingerprint.
        openAlerts: [buildOpenAlert(expectedFingerprint("bob"))],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.matchedGroups).toBe(2);
      expect(result.totalMatches).toBe(4);
      expect(result.alertsCreated).toBe(1);
      expect(result.findingsWritten).toBe(0);
      expect(result.error).toBeNull();
      expect(result.ruleId).toBe(RULE_ID.toString());

      expect(spies.alertCreate).toHaveBeenCalledTimes(1);

      const alert: Alert = createdAlert(spies, 0);

      expect(alert.projectId?.toString()).toBe(PROJECT_ID.toString());
      expect(alert.title).toContain("Brute Force Watch");
      expect(alert.title).toContain("alice");
      expect(alert.seriesFingerprint).toBe(expectedFingerprint("alice"));
      expect(alert.seriesFingerprint).toContain(
        `detection-rule:${RULE_ID.toString()}:`,
      );
      expect(alert.isCreatedAutomatically).toBe(true);
      expect(alert.alertSeverityId?.toString()).toBe(severity.id!.toString());

      // shouldWriteDetectionFinding=false skips the finding write entirely.
      expect(spies.insertJsonRows).not.toHaveBeenCalled();
      expect(spies.telemetryServiceFromName).not.toHaveBeenCalled();
    });

    test("an alert still open under the unkeyed fingerprint from before #11130 is its group's: nothing opens twice", async () => {
      const rule: DetectionRule = buildRule({
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 3), buildGroup("bob", 1)],
        severities: [buildSeverity("0001", "Default")],
        // bob's alert was opened before the fingerprint was keyed.
        openAlerts: [buildOpenAlert(legacyFingerprint("bob"))],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.alertsCreated).toBe(1);
      expect(createdAlert(spies, 0).seriesFingerprint).toBe(
        expectedFingerprint("alice"),
      );

      // The lookup asked for each group's fingerprint, and the one it had before.
      const query: JSONObject = (
        spies.alertFindBy.mock.calls[0]![0] as JSONObject
      )["query"] as JSONObject;

      expect(
        [...(query["seriesFingerprint"] as Includes).values].sort(),
      ).toEqual(
        [
          expectedFingerprint("alice"),
          legacyFingerprint("alice"),
          expectedFingerprint("bob"),
          legacyFingerprint("bob"),
        ].sort(),
      );
    });

    test("a fingerprint is never the unkeyed SHA-256 of what it groups on, and differs in every project", async () => {
      const rule: DetectionRule = buildRule({
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice@example.com", 3)],
        severities: [buildSeverity("0001", "Default")],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      const fingerprint: string = createdAlert(spies, 0).seriesFingerprint!;

      expect(fingerprint).not.toBe(legacyFingerprint("alice@example.com"));
      expect(fingerprint).not.toContain(
        MetricSeriesFingerprint.computeFingerprint({
          groupValue: "alice@example.com",
        }),
      );
      const inAnotherProject: DetectionRule = buildRule();

      inAnotherProject.projectId = new ObjectID(
        "22222222-2222-4222-8222-2222222222c9",
      );

      expect(
        DetectionRuleEvaluator.buildFingerprints(
          inAnotherProject,
          "alice@example.com",
        ).fingerprint,
      ).not.toBe(fingerprint);
    });

    test("shouldCreateAlert=false skips alert creation but still returns match counts", async () => {
      const rule: DetectionRule = buildRule({
        shouldCreateAlert: false,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 2)],
        severities: [buildSeverity("0001", "Default")],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.matchedGroups).toBe(1);
      expect(result.alertsCreated).toBe(0);
      expect(spies.alertCreate).not.toHaveBeenCalled();
      expect(spies.alertFindBy).not.toHaveBeenCalled();
      expect(spies.severityFindBy).not.toHaveBeenCalled();
    });

    test("rejects when the rule is missing its YAML", async () => {
      const rule: DetectionRule = new DetectionRule();
      rule._id = RULE_ID.toString();
      rule.projectId = PROJECT_ID;

      installSpies();

      await expect(DetectionRuleEvaluator.evaluateRule(rule)).rejects.toThrow(
        "Detection rule is missing id, projectId, or YAML.",
      );
    });
  });

  describe("severity resolution precedence", () => {
    async function resolveSeverityFor(options: {
      level: string;
      severities: Array<AlertSeverity>;
      explicitSeverityId?: ObjectID;
    }): Promise<EvaluationSpies> {
      const rule: DetectionRule = buildRule({
        level: options.level,
        shouldWriteDetectionFinding: false,
        ...(options.explicitSeverityId
          ? { alertSeverityId: options.explicitSeverityId }
          : {}),
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 2)],
        severities: options.severities,
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      return spies;
    }

    test("an explicit rule severity that belongs to the project wins over a name match", async () => {
      const high: AlertSeverity = buildSeverity("0001", "High");
      const low: AlertSeverity = buildSeverity("0002", "Low");

      // Level high would name-match "High" — the explicit choice must win.
      const spies: EvaluationSpies = await resolveSeverityFor({
        level: "high",
        severities: [high, low],
        explicitSeverityId: low.id!,
      });

      expect(createdAlert(spies, 0).alertSeverityId?.toString()).toBe(
        low.id!.toString(),
      );
    });

    test("an explicit severity from another project is ignored and falls through", async () => {
      const first: AlertSeverity = buildSeverity("0001", "P1");
      const second: AlertSeverity = buildSeverity("0002", "P2");

      const spies: EvaluationSpies = await resolveSeverityFor({
        level: "high",
        severities: [first, second],
        explicitSeverityId: new ObjectID(
          "66666666-6666-4666-8666-666666666666",
        ),
      });

      // No name match for "high" → severe level falls back to first-by-order.
      expect(createdAlert(spies, 0).alertSeverityId?.toString()).toBe(
        first.id!.toString(),
      );
    });

    test("a project severity whose name matches the Sigma level is chosen", async () => {
      const first: AlertSeverity = buildSeverity("0001", "P1");
      const high: AlertSeverity = buildSeverity("0002", "High");
      const last: AlertSeverity = buildSeverity("0003", "P3");

      const spies: EvaluationSpies = await resolveSeverityFor({
        level: "high",
        severities: [first, high, last],
      });

      expect(createdAlert(spies, 0).alertSeverityId?.toString()).toBe(
        high.id!.toString(),
      );
    });

    test("critical with no name match falls back to the most severe (first by order)", async () => {
      const first: AlertSeverity = buildSeverity("0001", "P1");
      const last: AlertSeverity = buildSeverity("0002", "P2");

      const spies: EvaluationSpies = await resolveSeverityFor({
        level: "critical",
        severities: [first, last],
      });

      expect(createdAlert(spies, 0).alertSeverityId?.toString()).toBe(
        first.id!.toString(),
      );
    });

    test("low with no name match falls back to the least severe (last by order)", async () => {
      const first: AlertSeverity = buildSeverity("0001", "P1");
      const last: AlertSeverity = buildSeverity("0002", "P2");

      const spies: EvaluationSpies = await resolveSeverityFor({
        level: "low",
        severities: [first, last],
      });

      expect(createdAlert(spies, 0).alertSeverityId?.toString()).toBe(
        last.id!.toString(),
      );
    });

    test("informational with no name match falls back to the least severe", async () => {
      const first: AlertSeverity = buildSeverity("0001", "P1");
      const last: AlertSeverity = buildSeverity("0002", "P2");

      const spies: EvaluationSpies = await resolveSeverityFor({
        level: "informational",
        severities: [first, last],
      });

      expect(createdAlert(spies, 0).alertSeverityId?.toString()).toBe(
        last.id!.toString(),
      );
    });

    test("a project with no severities creates no alerts and warns", async () => {
      const rule: DetectionRule = buildRule({
        level: "high",
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 2)],
        severities: [],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.alertsCreated).toBe(0);
      expect(spies.alertCreate).not.toHaveBeenCalled();
      expect(logger.warn).toHaveBeenCalled();
    });
  });

  describe("detection finding rows", () => {
    test("writes one Detection Finding row per matched group with rule provenance", async () => {
      const rule: DetectionRule = buildRule({
        level: "high",
        shouldCreateAlert: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 3)],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.findingsWritten).toBe(1);
      expect(result.alertsCreated).toBe(0);

      expect(spies.telemetryServiceFromName).toHaveBeenCalledWith({
        serviceName: "OneUptime Detections",
        projectId: PROJECT_ID,
      });

      expect(spies.insertJsonRows).toHaveBeenCalledTimes(1);

      const rows: Array<JSONObject> = spies.insertJsonRows.mock
        .calls[0]?.[0] as Array<JSONObject>;

      expect(rows).toHaveLength(1);

      const row: JSONObject = rows[0]!;

      expect(row["classUid"]).toBe(2004);
      expect(row["className"]).toBe("Detection Finding");
      expect(row["ruleId"]).toBe(RULE_ID.toString());
      expect(row["ruleName"]).toBe("Brute Force Watch");
      expect(row["observables"]).toContain("alice");
      expect(row["message"]).toContain("Brute Force Watch");
      expect(row["message"]).toContain("alice");
      expect(row["projectId"]).toBe(PROJECT_ID.toString());
      expect(row["primaryEntityId"]).toBe(DETECTIONS_SERVICE_ID.toString());
      expect(row["severityName"]).toBe("High");
      expect(row["mitreTactics"]).toEqual(["TA0006"]);
      expect(row["mitreTechniques"]).toEqual(["T1110"]);
      expect(row["eventUid"]).toContain(`detection:${RULE_ID.toString()}:`);

      const attributes: JSONObject = row["attributes"] as JSONObject;

      expect(attributes["oneuptime.detection.rule_id"]).toBe(
        RULE_ID.toString(),
      );
      expect(attributes["oneuptime.detection.match_count"]).toBe("3");
      expect(attributes["oneuptime.detection.group_value"]).toBe("alice");
    });
  });

  describe("incident creation", () => {
    /*
     * The gate is === true, the OPPOSITE of the alert path's !== false.
     * Incidents are the heavy machinery (on-call, SLAs, status pages) and
     * the column defaults to false — so unset must read as off. These
     * three tests pin the whole truth table.
     */
    test("does not open incidents when shouldCreateIncident is unset", async () => {
      const rule: DetectionRule = buildRule({
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 3)],
        severities: [buildSeverity("0001", "Default")],
        incidentSeverities: [buildIncidentSeverity("0001", "Default")],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(spies.incidentCreate).not.toHaveBeenCalled();
      expect(spies.incidentSeverityFindBy).not.toHaveBeenCalled();
      expect(result.incidentsCreated).toBe(0);
      // The alert path is untouched by the incident gate.
      expect(spies.alertCreate).toHaveBeenCalledTimes(1);
    });

    test("does not open incidents when shouldCreateIncident is explicitly false", async () => {
      const rule: DetectionRule = buildRule({
        shouldCreateIncident: false,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 3)],
        severities: [buildSeverity("0001", "Default")],
        incidentSeverities: [buildIncidentSeverity("0001", "Default")],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      expect(spies.incidentCreate).not.toHaveBeenCalled();
    });

    test("opens one incident per matched group when opted in", async () => {
      const rule: DetectionRule = buildRule({
        shouldCreateIncident: true,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 3), buildGroup("bob", 1)],
        severities: [buildSeverity("0001", "Default")],
        incidentSeverities: [buildIncidentSeverity("0001", "Default")],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.incidentsCreated).toBe(2);
      expect(spies.incidentCreate).toHaveBeenCalledTimes(2);

      const first: Incident = createdIncident(spies, 0);

      expect(first.projectId?.toString()).toBe(PROJECT_ID.toString());
      expect(first.title).toBe("[Detection] Brute Force Watch — alice");
      expect(first.description).toContain(
        "Detection rule matched 3 security events",
      );
      expect(first.description).toContain("Watches for brute-force logins");
      expect(first.seriesFingerprint).toBe(expectedFingerprint("alice"));
      expect(first.isCreatedAutomatically).toBe(true);
      expect(first.rootCause).toBe(
        'Sigma detection rule "Brute Force Watch" matched security events.',
      );
      /*
       * Detection incidents carry no monitors — monitor-driven
       * auto-resolve must never touch them; the fingerprint dedupe is
       * what keeps a still-firing rule from stacking incidents.
       */
      expect(first.monitors).toBeUndefined();

      const createProps: unknown = spies.incidentCreate.mock.calls[0]?.[0];
      expect((createProps as { props: JSONObject }).props).toEqual({
        isRoot: true,
      });
    });

    test("incidents open even when the rule does not create alerts", async () => {
      const rule: DetectionRule = buildRule({
        shouldCreateAlert: false,
        shouldCreateIncident: true,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 3)],
        incidentSeverities: [buildIncidentSeverity("0001", "Default")],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(spies.alertCreate).not.toHaveBeenCalled();
      expect(result.alertsCreated).toBe(0);
      expect(result.incidentsCreated).toBe(1);
    });

    test("alert and incident for the same group share one fingerprint and one summary", async () => {
      const rule: DetectionRule = buildRule({
        shouldCreateIncident: true,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 3)],
        severities: [buildSeverity("0001", "Default")],
        incidentSeverities: [buildIncidentSeverity("0001", "Default")],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      const alert: Alert = createdAlert(spies, 0);
      const incident: Incident = createdIncident(spies, 0);

      expect(incident.seriesFingerprint).toBe(alert.seriesFingerprint);
      expect(incident.title).toBe(alert.title);
      expect(incident.description).toBe(alert.description);
    });

    test("dedupes against unresolved incidents by fingerprint", async () => {
      const rule: DetectionRule = buildRule({
        shouldCreateIncident: true,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 3), buildGroup("bob", 1)],
        severities: [buildSeverity("0001", "Default")],
        incidentSeverities: [buildIncidentSeverity("0001", "Default")],
        openIncidents: [buildOpenIncident(expectedFingerprint("alice"))],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      // alice is already open; only bob gets a new incident.
      expect(result.incidentsCreated).toBe(1);
      expect(createdIncident(spies, 0).seriesFingerprint).toBe(
        expectedFingerprint("bob"),
      );

      /*
       * And the dedupe query is scoped to UNRESOLVED incidents carrying
       * THIS rule's candidate fingerprints — resolved incidents must be
       * allowed to re-open, and a project-wide scan would age still-open
       * detections out of the LIMIT_PER_PROJECT window and re-fire them.
       */
      const findByArg: JSONObject = spies.incidentFindBy.mock
        .calls[0]?.[0] as JSONObject;
      const query: JSONObject = findByArg["query"] as JSONObject;
      expect(query["projectId"]).toEqual(PROJECT_ID);
      // Each group's fingerprint, and the unkeyed one it had before #11130.
      expect(query["seriesFingerprint"]).toEqual(
        new Includes([
          expectedFingerprint("alice"),
          legacyFingerprint("alice"),
          expectedFingerprint("bob"),
          legacyFingerprint("bob"),
        ]),
      );
      // Unresolved: in a state above the project's resolved state.
      expect(idsOfAnyFilter(query["currentIncidentStateId"])).toEqual(
        openStateIds(INCIDENT_STATE_IDS),
      );
      expect(Object.keys(query).sort()).toEqual(
        ["currentIncidentStateId", "projectId", "seriesFingerprint"].sort(),
      );
    });

    test("an incident still open under the unkeyed fingerprint from before #11130 is its group's: nothing is declared twice", async () => {
      const rule: DetectionRule = buildRule({
        shouldCreateIncident: true,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 3), buildGroup("bob", 1)],
        severities: [buildSeverity("0001", "Default")],
        incidentSeverities: [buildIncidentSeverity("0001", "Default")],
        openIncidents: [buildOpenIncident(legacyFingerprint("alice"))],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.incidentsCreated).toBe(1);
      expect(createdIncident(spies, 0).seriesFingerprint).toBe(
        expectedFingerprint("bob"),
      );
    });

    test("an incident fingerprint already open does NOT suppress the alert", async () => {
      /*
       * The two dedupe sets are independent: an open incident for a group
       * says nothing about whether an alert is open for it.
       */
      const rule: DetectionRule = buildRule({
        shouldCreateIncident: true,
        shouldWriteDetectionFinding: false,
      });

      installSpies({
        groups: [buildGroup("alice", 3)],
        severities: [buildSeverity("0001", "Default")],
        incidentSeverities: [buildIncidentSeverity("0001", "Default")],
        openIncidents: [buildOpenIncident(expectedFingerprint("alice"))],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.incidentsCreated).toBe(0);
      expect(result.alertsCreated).toBe(1);
    });

    test("one failing incident create logs and continues; the rest still open", async () => {
      const rule: DetectionRule = buildRule({
        shouldCreateIncident: true,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 3), buildGroup("bob", 1)],
        severities: [buildSeverity("0001", "Default")],
        incidentSeverities: [buildIncidentSeverity("0001", "Default")],
      });

      /*
       * First create throws the way IncidentService.onBeforeCreate does
       * when a project has no "created" incident state — the one failure
       * mode that cannot be pre-checked.
       */
      spies.incidentCreate
        .mockRejectedValueOnce(
          new Error("Created incident state not found for this project"),
        )
        .mockResolvedValue(new Incident() as never);

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.incidentsCreated).toBe(1);
      expect(result.error).toBeNull();
      expect(spies.incidentCreate).toHaveBeenCalledTimes(2);
    });
  });

  describe("incident severity resolution", () => {
    test("uses the rule's explicit incident severity when it belongs to the project", async () => {
      const explicit: IncidentSeverity = buildIncidentSeverity("0002", "SEV-2");

      const rule: DetectionRule = buildRule({
        shouldCreateIncident: true,
        shouldWriteDetectionFinding: false,
        incidentSeverityId: new ObjectID(explicit._id!),
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 1)],
        severities: [buildSeverity("0001", "Default")],
        incidentSeverities: [
          buildIncidentSeverity("0001", "SEV-1"),
          explicit,
          buildIncidentSeverity("0003", "SEV-3"),
        ],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      expect(createdIncident(spies, 0).incidentSeverityId?.toString()).toBe(
        explicit._id,
      );
    });

    test("an explicit id not in the project falls through to the level name match", async () => {
      const rule: DetectionRule = buildRule({
        level: "high",
        shouldCreateIncident: true,
        shouldWriteDetectionFinding: false,
        incidentSeverityId: new ObjectID(
          "99999999-0000-4000-8000-000000000000",
        ),
      });

      const named: IncidentSeverity = buildIncidentSeverity("0002", "High");

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 1)],
        severities: [buildSeverity("0001", "Default")],
        incidentSeverities: [buildIncidentSeverity("0001", "SEV-1"), named],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      expect(createdIncident(spies, 0).incidentSeverityId?.toString()).toBe(
        named._id,
      );
    });

    test("critical maps to the most severe (first) incident severity by rank", async () => {
      const rule: DetectionRule = buildRule({
        level: "critical",
        shouldCreateIncident: true,
        shouldWriteDetectionFinding: false,
      });

      const first: IncidentSeverity = buildIncidentSeverity("0001", "SEV-1");

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 1)],
        severities: [buildSeverity("0001", "Default")],
        incidentSeverities: [first, buildIncidentSeverity("0002", "SEV-2")],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      expect(createdIncident(spies, 0).incidentSeverityId?.toString()).toBe(
        first._id,
      );
    });

    test("low maps to the least severe (last) incident severity by rank", async () => {
      const rule: DetectionRule = buildRule({
        level: "low",
        shouldCreateIncident: true,
        shouldWriteDetectionFinding: false,
      });

      const last: IncidentSeverity = buildIncidentSeverity("0003", "SEV-3");

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 1)],
        severities: [buildSeverity("0001", "Default")],
        incidentSeverities: [
          buildIncidentSeverity("0001", "SEV-1"),
          buildIncidentSeverity("0002", "SEV-2"),
          last,
        ],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      expect(createdIncident(spies, 0).incidentSeverityId?.toString()).toBe(
        last._id,
      );
    });

    test("a project with no incident severities skips incidents but keeps alerts", async () => {
      const rule: DetectionRule = buildRule({
        shouldCreateIncident: true,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 1)],
        severities: [buildSeverity("0001", "Default")],
        incidentSeverities: [],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.incidentsCreated).toBe(0);
      expect(spies.incidentCreate).not.toHaveBeenCalled();
      expect(result.alertsCreated).toBe(1);
      expect(result.error).toBeNull();
    });
  });

  describe("a project's turn: field selection", () => {
    /*
     * What a due rule's run reads of it, under its lock: everything it
     * runs on. The turn itself reads only when each rule is due (#12382).
     */
    async function selectOfARun(): Promise<JSONObject> {
      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        buildRule(),
      ] as never);
      getJestSpyOn(DetectionRuleEvaluator, "evaluateRule").mockResolvedValue(
        {} as never,
      );

      const findOneById: Spy = getJestSpyOn(
        DetectionRuleService,
        "findOneById",
      );

      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);

      expect(findOneById).toHaveBeenCalledTimes(1);

      return (findOneById.mock.calls[0]?.[0] as { select: JSONObject }).select;
    }

    test("selects the incident columns so opted-in rules do not read as off", async () => {
      /*
       * The gate is === true, so a rule fetched WITHOUT
       * shouldCreateIncident in the select silently never opens
       * incidents — this is the drift that would break the feature
       * without failing anything else.
       */
      const select: JSONObject = await selectOfARun();

      expect(select["shouldCreateIncident"]).toBe(true);
      expect(select["incidentSeverityId"]).toBe(true);
      expect(select["shouldCreateAlert"]).toBe(true);
      expect(select["alertSeverityId"]).toBe(true);
    });

    test("selects the distinct-count columns so thresholds do not silently read as 1", async () => {
      /*
       * Same drift as the incident columns: a rule fetched WITHOUT
       * matchCountThreshold in the select falls back to the
       * fire-on-any-match default, and one fetched without
       * distinctCountField silently thresholds the raw count instead of
       * the distinct count — neither failure trips any other assertion.
       */
      const select: JSONObject = await selectOfARun();

      expect(select["distinctCountField"]).toBe(true);
      expect(select["matchCountThreshold"]).toBe(true);
    });

    test("selects the rule's own Risk Points so they never silently read as its level's", async () => {
      const select: JSONObject = await selectOfARun();

      expect(select["riskScore"]).toBe(true);
    });
  });

  describe("rule bookkeeping", () => {
    test("updates lastEvaluatedAt, lastMatchAt and clears lastError on matches", async () => {
      const rule: DetectionRule = buildRule({
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 2)],
        severities: [buildSeverity("0001", "Default")],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      // The stretch is marked before its matches do anything, then recorded (#10489).
      expect(spies.updateOneById).toHaveBeenCalledTimes(2);

      const mark: { id: ObjectID; data: JSONObject } = spies.updateOneById.mock
        .calls[0]?.[0] as { id: ObjectID; data: JSONObject };
      const updateArg: { id: ObjectID; data: JSONObject } = spies.updateOneById
        .mock.calls[1]?.[0] as { id: ObjectID; data: JSONObject };

      expect(mark.id.toString()).toBe(RULE_ID.toString());
      expect(Object.keys(mark.data).sort()).toEqual([
        "evaluatingUntil",
        "lastEvaluatedAt",
      ]);
      expect(mark.data["evaluatingUntil"]).toBeInstanceOf(Date);

      expect(updateArg.id.toString()).toBe(RULE_ID.toString());
      expect(updateArg.data["lastEvaluatedAt"]).toBeInstanceOf(Date);
      expect(updateArg.data["lastMatchAt"]).toBeInstanceOf(Date);
      expect(updateArg.data["lastError"]).toBeNull();
      // Recorded where the mark said the stretch judged up to, and the mark is gone.
      expect(updateArg.data["lastEvaluatedAt"]).toEqual(
        mark.data["evaluatingUntil"],
      );
      expect(updateArg.data["evaluatingUntil"]).toBeNull();
    });

    test("does not stamp lastMatchAt when nothing matched", async () => {
      const rule: DetectionRule = buildRule({
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 0)],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.matchedGroups).toBe(0);
      expect(result.alertsCreated).toBe(0);
      expect(spies.alertCreate).not.toHaveBeenCalled();
      expect(spies.insertJsonRows).not.toHaveBeenCalled();

      const updateArg: { id: ObjectID; data: JSONObject } = spies.updateOneById
        .mock.calls[0]?.[0] as { id: ObjectID; data: JSONObject };

      expect(updateArg.data["lastEvaluatedAt"]).toBeInstanceOf(Date);
      expect(updateArg.data["lastError"]).toBeNull();
      expect(
        Object.prototype.hasOwnProperty.call(updateArg.data, "lastMatchAt"),
      ).toBe(false);
    });
  });

  describe("what a scheduled run judges", () => {
    /*
     * The Detection Rules guide tells customers exactly which events a run
     * sees: what ARRIVED since the rule's last run, up to two minutes ago,
     * whenever it happened - up to a day before it arrived (#10337). The
     * first run judges one interval's arrivals, later runs go on where the
     * one before stopped, and a gap is caught up at most
     * DETECTION_MAX_LOOKBACK_IN_MINUTES back. Pinned here so the guide and
     * the engine cannot drift apart.
     */
    const NOW: Date = new Date("2026-09-18T12:00:30.500Z");

    function freezeNow(): void {
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        NOW as never,
      );
    }

    // Two minutes behind the clock, on the second, as createdAt keeps it.
    const READ_UNTIL: Date = new Date("2026-09-18T11:58:30.000Z");

    // The arrivals a rule that fires on each match ANDs into its read, as written to ClickHouse.
    function arrivalRangeOf(args: FindDetectionMatchesData): {
      after: unknown;
      until: unknown;
    } {
      const query: string = args.whereFragment.query;
      const after: RegExpMatchArray | null = query.match(
        /createdAt > \{(p\d+):DateTime\}/,
      );
      const until: RegExpMatchArray | null = query.match(
        /createdAt <= \{(p\d+):DateTime\}/,
      );

      return {
        after: after ? args.whereFragment.query_params[after[1]!] : undefined,
        until: until ? args.whereFragment.query_params[until[1]!] : undefined,
      };
    }

    function asWritten(date: Date): string {
      return OneUptimeDate.toClickhouseDateTime(date);
    }

    test("a run judges what arrived up to two minutes behind the clock, on the second", async () => {
      freezeNow();

      const spies: EvaluationSpies = installSpies();

      await DetectionRuleEvaluator.evaluateRule(buildRule());

      expect(DETECTION_EVALUATION_DELAY_IN_SECONDS).toBe(120);
      expect(arrivalRangeOf(findMatchesArg(spies)).until).toBe(
        asWritten(READ_UNTIL),
      );
    });

    test("the first run judges one evaluation interval of arrivals", async () => {
      freezeNow();

      const spies: EvaluationSpies = installSpies();

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({ evaluationIntervalInMinutes: 10 }),
      );

      expect(arrivalRangeOf(findMatchesArg(spies))).toEqual({
        after: asWritten(OneUptimeDate.addRemoveMinutes(READ_UNTIL, -10)),
        until: asWritten(READ_UNTIL),
      });
    });

    test("a later run goes on exactly where the previous one stopped", async () => {
      freezeNow();

      const lastEvaluatedAt: Date = new Date("2026-09-18T11:23:30.000Z");
      const spies: EvaluationSpies = installSpies();

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({ evaluationIntervalInMinutes: 10, lastEvaluatedAt }),
      );

      expect(arrivalRangeOf(findMatchesArg(spies)).after).toBe(
        asWritten(lastEvaluatedAt),
      );
    });

    test("a gap longer than the lookback cap is caught up only that far", async () => {
      freezeNow();

      const spies: EvaluationSpies = installSpies();

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({
          lastEvaluatedAt: OneUptimeDate.addRemoveMinutes(NOW, -3 * 24 * 60),
        }),
      );

      expect(arrivalRangeOf(findMatchesArg(spies)).after).toBe(
        asWritten(
          OneUptimeDate.addRemoveMinutes(
            READ_UNTIL,
            -DETECTION_MAX_LOOKBACK_IN_MINUTES,
          ),
        ),
      );
      expect(DETECTION_MAX_LOOKBACK_IN_MINUTES).toBe(24 * 60);
    });

    test("whenever they happened: the read reaches a day before what arrived, and as far ahead as a source's clock may run", async () => {
      freezeNow();

      const lastEvaluatedAt: Date = new Date("2026-09-18T11:48:30.000Z");
      const spies: EvaluationSpies = installSpies();

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({ evaluationIntervalInMinutes: 10, lastEvaluatedAt }),
      );

      const args: FindDetectionMatchesData = findMatchesArg(spies);

      expect(args.startTime.getTime()).toBe(
        OneUptimeDate.addRemoveMinutes(
          lastEvaluatedAt,
          -DETECTION_LATE_EVENT_WINDOW_IN_MINUTES,
        ).getTime(),
      );
      expect(args.endTime.getTime()).toBe(
        OneUptimeDate.addRemoveMinutes(
          READ_UNTIL,
          MAX_SECURITY_EVENT_FUTURE_SKEW_IN_MINUTES + 1,
        ).getTime(),
      );
      expect(DETECTION_LATE_EVENT_WINDOW_IN_MINUTES).toBe(24 * 60);

      // Each event within a day of when it happened, held to itself.
      const late: RegExpMatchArray | null = args.whereFragment.query.match(
        /time >= createdAt - toIntervalSecond\(\{(p\d+):Int32\}\)/,
      );

      expect(late).not.toBeNull();
      expect(args.whereFragment.query_params[late![1]!]).toBe(24 * 60 * 60);
      // Its matches cover events from when the earliest of them happened.
      expect(args.readFirstSeen).toBe(true);
      expect(args.arrival).toBeUndefined();
    });

    test("a rule is due on the clock it reads by, so its runs stay as long as its interval", async () => {
      freezeNow();

      const evaluate: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockResolvedValue({} as never);

      // Last read up to five minutes before READ_UNTIL: exactly due.
      const dueRule: DetectionRule = buildRule({
        id: new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaab01"),
        evaluationIntervalInMinutes: 5,
        lastEvaluatedAt: OneUptimeDate.addRemoveMinutes(
          OneUptimeDate.addRemoveSeconds(
            NOW,
            -DETECTION_EVALUATION_DELAY_IN_SECONDS,
          ),
          -5,
        ),
      });

      // Last read up to four minutes before: due in a minute, not now.
      const notYetDue: DetectionRule = buildRule({
        id: new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaab02"),
        evaluationIntervalInMinutes: 5,
        lastEvaluatedAt: OneUptimeDate.addRemoveMinutes(READ_UNTIL, -4),
      });

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        dueRule,
        notYetDue,
      ] as never);

      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);

      const evaluated: Array<string> = evaluate.mock.calls.map(
        (call: Array<unknown>): string => {
          return (call[0] as DetectionRule).id!.toString();
        },
      );

      expect(evaluated).toEqual([dueRule.id!.toString()]);
    });

    test("the next run starts where this one ended", async () => {
      freezeNow();

      const spies: EvaluationSpies = installSpies();

      await DetectionRuleEvaluator.evaluateRule(buildRule());

      const updateArg: { data: JSONObject } = spies.updateOneById.mock
        .calls[0]?.[0] as { data: JSONObject };

      expect((updateArg.data["lastEvaluatedAt"] as Date).getTime()).toBe(
        READ_UNTIL.getTime(),
      );
      expect(arrivalRangeOf(findMatchesArg(spies)).until).toBe(
        asWritten(updateArg.data["lastEvaluatedAt"] as Date),
      );
    });

    test("a run with nothing new to judge reads nothing and leaves the rule where it is", async () => {
      freezeNow();

      const spies: EvaluationSpies = installSpies();

      // Its last run already reached past where this one would read up to.
      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(
          buildRule({ lastEvaluatedAt: NOW }),
        );

      expect(result.matchedGroups).toBe(0);
      expect(spies.findDetectionMatches).not.toHaveBeenCalled();
      expect(spies.findDetectionArrivalWindows).not.toHaveBeenCalled();
      expect(spies.updateOneById).not.toHaveBeenCalled();
    });

    test("one group more than a run records is asked for, so it can tell when there were more", async () => {
      const spies: EvaluationSpies = installSpies();

      await DetectionRuleEvaluator.evaluateRule(buildRule());

      expect(findMatchesArg(spies).maxGroups).toBe(
        DETECTION_MAX_FINDINGS_PER_EVALUATION + 1,
      );
      expect(DETECTION_MAX_FINDINGS_PER_EVALUATION).toBe(10000);
      expect(DETECTION_MAX_GROUPS_PER_EVALUATION).toBe(100);
    });
  });

  /*
   * A rule that counts - a threshold above 1, a distinct count - reads the
   * windows of its interval on the clock that hold what arrived, each as it
   * stood when the run's last event arrived, and fires a group the run's
   * events brought to the count: at most once a window, however its events
   * arrived (#10337). What the reads say to ClickHouse is pinned in
   * SecurityEventService's suite; here, which reads a run makes.
   */
  describe("what a scheduled run of a rule that counts reads", () => {
    const NOW: Date = new Date("2026-09-18T12:00:30.500Z");
    const READ_UNTIL: Date = new Date("2026-09-18T11:58:30.000Z");
    const LAST_RUN: Date = new Date("2026-09-18T11:48:30.000Z");

    function freezeNow(): void {
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        NOW as never,
      );
    }

    function countingRule(): DetectionRule {
      return buildRule({
        matchCountThreshold: 3,
        evaluationIntervalInMinutes: 5,
        lastEvaluatedAt: LAST_RUN,
        shouldWriteDetectionFinding: false,
      });
    }

    function windowsArg(
      spies: EvaluationSpies,
      call: number = 0,
    ): FindDetectionArrivalWindowsData {
      return spies.findDetectionArrivalWindows.mock.calls[
        call
      ]?.[0] as FindDetectionArrivalWindowsData;
    }

    function matchesArgs(
      spies: EvaluationSpies,
    ): Array<FindDetectionMatchesData> {
      return spies.findDetectionMatches.mock.calls.map(
        (call: Array<unknown>): FindDetectionMatchesData => {
          return call[0] as FindDetectionMatchesData;
        },
      );
    }

    function cursorWrites(spies: EvaluationSpies): Array<number> {
      return spies.updateOneById.mock.calls
        .map((call: Array<unknown>): unknown => {
          return (call[0] as { data: JSONObject }).data["lastEvaluatedAt"];
        })
        .filter((value: unknown): boolean => {
          return value instanceof Date;
        })
        .map((value: unknown): number => {
          return (value as Date).getTime();
        });
    }

    // Windows whose first events arrived a second apart, from the first second after the last run.
    function windowsArrivingOneASecond(
      count: number,
    ): Array<DetectionArrivalWindow> {
      return Array.from({ length: count }, (_: unknown, index: number) => {
        return arrivalWindow(
          new Date(Date.UTC(2026, 8, 18, 10, 0) + index * 5 * 60 * 1000),
          new Date(LAST_RUN.getTime() + (index + 1) * 1000),
        );
      });
    }

    test("each window of its interval that holds what arrived, as it stood when the run's last event arrived", async () => {
      freezeNow();

      const spies: EvaluationSpies = installSpies({
        windows: [
          // A late event's window, then the one the run's on-time events fill.
          arrivalWindow(new Date("2026-09-18T11:15:00.000Z")),
          arrivalWindow(new Date("2026-09-18T11:50:00.000Z")),
        ],
      });

      await DetectionRuleEvaluator.evaluateRule(countingRule());

      const windows: FindDetectionArrivalWindowsData = windowsArg(spies);

      expect(spies.findDetectionArrivalWindows).toHaveBeenCalledTimes(1);
      expect(windows.projectId.toString()).toBe(PROJECT_ID.toString());
      expect(windows.arrivedAfter.getTime()).toBe(LAST_RUN.getTime());
      expect(windows.arrivedUntil.getTime()).toBe(READ_UNTIL.getTime());
      expect(windows.happenedAfter.getTime()).toBe(
        OneUptimeDate.addRemoveMinutes(
          LAST_RUN,
          -DETECTION_LATE_EVENT_WINDOW_IN_MINUTES,
        ).getTime(),
      );
      expect(windows.windowInMinutes).toBe(5);
      expect(windows.limit).toBe(DETECTION_MAX_WINDOWS_PER_RUN + 1);
      expect(windows.whereFragment).toBeInstanceOf(Statement);

      expect(
        matchesArgs(spies).map((args: FindDetectionMatchesData) => {
          return {
            from: args.startTime.toISOString(),
            until: args.endTime.toISOString(),
            arrival: args.arrival,
          };
        }),
      ).toEqual([
        {
          from: "2026-09-18T11:15:00.000Z",
          until: "2026-09-18T11:20:00.000Z",
          arrival: {
            kind: "run",
            arrivedAfter: LAST_RUN,
            arrivedUntil: READ_UNTIL,
            candidateStartTime: new Date("2026-09-18T11:15:00.000Z"),
            candidateEndTime: new Date("2026-09-18T11:20:00.000Z"),
          } satisfies DetectionRunArrival,
        },
        {
          from: "2026-09-18T11:50:00.000Z",
          until: "2026-09-18T11:55:00.000Z",
          arrival: {
            kind: "run",
            arrivedAfter: LAST_RUN,
            arrivedUntil: READ_UNTIL,
            candidateStartTime: new Date("2026-09-18T11:50:00.000Z"),
            candidateEndTime: new Date("2026-09-18T11:55:00.000Z"),
          } satisfies DetectionRunArrival,
        },
      ]);

      // One run: where it got to, recorded once.
      expect(cursorWrites(spies)).toEqual([READ_UNTIL.getTime()]);
    });

    test("no window holds what arrived: nothing is counted, and the run still records where it got to", async () => {
      freezeNow();

      const spies: EvaluationSpies = installSpies({ windows: [] });

      await DetectionRuleEvaluator.evaluateRule(countingRule());

      expect(spies.findDetectionMatches).not.toHaveBeenCalled();
      expect(cursorWrites(spies)).toEqual([READ_UNTIL.getTime()]);
    });

    test("a distinct count reads windows too, even at a threshold of 1", async () => {
      freezeNow();

      const spies: EvaluationSpies = installSpies();

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({
          distinctCountField: "principalIp",
          lastEvaluatedAt: LAST_RUN,
          shouldWriteDetectionFinding: false,
        }),
      );

      expect(spies.findDetectionArrivalWindows).toHaveBeenCalledTimes(1);
      expect(findMatchesArg(spies).arrival?.kind).toBe("run");
    });

    test("only a rule that fires on each match reads the arrivals alone, with no window", async () => {
      freezeNow();

      const spies: EvaluationSpies = installSpies();

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({ lastEvaluatedAt: LAST_RUN }),
      );

      expect(spies.findDetectionArrivalWindows).not.toHaveBeenCalled();
      expect(findMatchesArg(spies).arrival).toBeUndefined();
    });

    test("arrivals that fill more windows than one run reads are judged up to where they fill that many, and the next run goes on from there", async () => {
      freezeNow();

      const spies: EvaluationSpies = installSpies();
      const thirteen: Array<DetectionArrivalWindow> = windowsArrivingOneASecond(
        DETECTION_MAX_WINDOWS_PER_RUN + 1,
      );

      spies.findDetectionArrivalWindows
        .mockResolvedValueOnce(thirteen as never)
        .mockResolvedValueOnce([thirteen[12]!] as never);

      await DetectionRuleEvaluator.evaluateRule(countingRule());

      // Up to the second before the first window left out started to arrive.
      const firstStretchEnd: number =
        thirteen[12]!.firstArrivedAt.getTime() - 1000;

      expect(cursorWrites(spies)).toEqual([
        firstStretchEnd,
        READ_UNTIL.getTime(),
      ]);
      expect(windowsArg(spies, 1).arrivedAfter.getTime()).toBe(firstStretchEnd);
      // Twelve windows, then the one left out.
      expect(spies.findDetectionMatches).toHaveBeenCalledTimes(
        DETECTION_MAX_WINDOWS_PER_RUN + 1,
      );
      expect(
        matchesArgs(spies)
          .slice(0, DETECTION_MAX_WINDOWS_PER_RUN)
          .every((args: FindDetectionMatchesData): boolean => {
            return (
              args.arrival?.kind === "run" &&
              args.arrival.arrivedUntil.getTime() === firstStretchEnd
            );
          }),
      ).toBe(true);
    });

    test("a turn out of time stops after the stretch it judged, and records it", async () => {
      freezeNow();

      const spies: EvaluationSpies = installSpies({
        windows: windowsArrivingOneASecond(DETECTION_MAX_WINDOWS_PER_RUN + 1),
      });

      await DetectionRuleEvaluator.evaluateRule(countingRule(), {
        hasTimeLeft: (): boolean => {
          return false;
        },
      });

      expect(spies.findDetectionArrivalWindows).toHaveBeenCalledTimes(1);
      expect(cursorWrites(spies)).toEqual([LAST_RUN.getTime() + 12 * 1000]);
    });

    test("when the run's first second alone fills more windows than a run reads, that second is judged whole", async () => {
      freezeNow();

      const spies: EvaluationSpies = installSpies();
      const firstSecond: Date = new Date(LAST_RUN.getTime() + 1000);
      const fifteen: Array<DetectionArrivalWindow> = Array.from(
        { length: 15 },
        (_: unknown, index: number): DetectionArrivalWindow => {
          return arrivalWindow(
            new Date(Date.UTC(2026, 8, 18, 9, 0) + index * 5 * 60 * 1000),
            firstSecond,
          );
        },
      );

      spies.findDetectionArrivalWindows
        .mockResolvedValueOnce(
          fifteen.slice(0, DETECTION_MAX_WINDOWS_PER_RUN + 1) as never,
        )
        .mockResolvedValueOnce(fifteen as never)
        .mockResolvedValue([] as never);

      await DetectionRuleEvaluator.evaluateRule(countingRule(), {
        hasTimeLeft: (): boolean => {
          return false;
        },
      });

      // The second read: that one second, without the run's limit.
      expect(windowsArg(spies, 1).arrivedAfter.getTime()).toBe(
        LAST_RUN.getTime(),
      );
      expect(windowsArg(spies, 1).arrivedUntil.getTime()).toBe(
        firstSecond.getTime(),
      );
      expect(windowsArg(spies, 1).limit).toBeGreaterThan(15);
      expect(spies.findDetectionMatches).toHaveBeenCalledTimes(15);
      expect(cursorWrites(spies)).toEqual([firstSecond.getTime()]);
    });
  });

  describe("the arrivals a run judges, and the windows it reads", () => {
    const NOW: Date = new Date("2026-09-18T12:00:30.500Z");
    const READ_UNTIL: Date = new Date("2026-09-18T11:58:30.000Z");

    test("getScheduledArrivalRange: from the last run, on the second, to two minutes ago", () => {
      expect(
        getScheduledArrivalRange({
          now: NOW,
          lastEvaluatedAt: new Date("2026-09-18T11:57:29.999Z"),
          evaluationIntervalInMinutes: 1,
        }),
      ).toEqual({
        arrivedAfter: new Date("2026-09-18T11:57:29.000Z"),
        arrivedUntil: READ_UNTIL,
      });
    });

    test("getScheduledArrivalRange: a rule that never ran, or holds no usable time, judges its last interval", () => {
      for (const lastEvaluatedAt of [undefined, null, new Date("not a time")]) {
        expect(
          getScheduledArrivalRange({
            now: NOW,
            lastEvaluatedAt,
            evaluationIntervalInMinutes: 15,
          }),
        ).toEqual({
          arrivedAfter: OneUptimeDate.addRemoveMinutes(READ_UNTIL, -15),
          arrivedUntil: READ_UNTIL,
        });
      }

      // An interval left out, or under a minute, is a minute.
      expect(
        getScheduledArrivalRange({ now: NOW, evaluationIntervalInMinutes: 0 })
          .arrivedAfter,
      ).toEqual(OneUptimeDate.addRemoveMinutes(READ_UNTIL, -1));
    });

    test("getScheduledArrivalRange: a day back at most", () => {
      expect(
        getScheduledArrivalRange({
          now: NOW,
          lastEvaluatedAt: new Date("2026-08-01T00:00:00.000Z"),
          evaluationIntervalInMinutes: 5,
        }).arrivedAfter,
      ).toEqual(
        OneUptimeDate.addRemoveMinutes(
          READ_UNTIL,
          -DETECTION_MAX_LOOKBACK_IN_MINUTES,
        ),
      );
    });

    test("getArrivalEventTimeBounds: a day before the first arrival, an hour and a minute past the last", () => {
      expect(
        getArrivalEventTimeBounds({
          arrivedAfter: new Date("2026-09-18T11:57:00.000Z"),
          arrivedUntil: READ_UNTIL,
        }),
      ).toEqual({
        happenedAfter: new Date("2026-09-17T11:57:00.000Z"),
        happenedBefore: new Date("2026-09-18T12:59:30.000Z"),
      });
    });

    test("pickArrivalWindows: every window, by when it starts, when there are no more than a run reads", () => {
      const range: DetectionRuleArrivalRange = {
        arrivedAfter: new Date("2026-09-18T11:50:00.000Z"),
        arrivedUntil: READ_UNTIL,
      };
      const late: DetectionArrivalWindow = arrivalWindow(
        new Date("2026-09-18T09:00:00.000Z"),
        new Date("2026-09-18T11:55:00.000Z"),
      );
      const onTime: DetectionArrivalWindow = arrivalWindow(
        new Date("2026-09-18T11:50:00.000Z"),
        new Date("2026-09-18T11:50:01.000Z"),
      );

      expect(
        pickArrivalWindows({ windows: [onTime, late], range, maxWindows: 12 }),
      ).toEqual({
        judgedUntil: READ_UNTIL,
        windows: [late, onTime],
        readFirstSecond: false,
      });
    });

    test("pickArrivalWindows: past the limit, up to the second before the first window left out started to arrive", () => {
      const range: DetectionRuleArrivalRange = {
        arrivedAfter: new Date("2026-09-18T11:50:00.000Z"),
        arrivedUntil: READ_UNTIL,
      };
      const windows: Array<DetectionArrivalWindow> = [0, 1, 2].map(
        (index: number): DetectionArrivalWindow => {
          return arrivalWindow(
            new Date(Date.UTC(2026, 8, 18, 11, 0) + index * 60 * 1000),
            new Date(Date.UTC(2026, 8, 18, 11, 51 + index)),
          );
        },
      );

      expect(pickArrivalWindows({ windows, range, maxWindows: 2 })).toEqual({
        judgedUntil: new Date("2026-09-18T11:52:59.000Z"),
        windows: windows.slice(0, 2),
        readFirstSecond: false,
      });
    });

    test("pickArrivalWindows: when the first window left out started to arrive in the run's first second, that second is read again whole", () => {
      const range: DetectionRuleArrivalRange = {
        arrivedAfter: new Date("2026-09-18T11:50:00.000Z"),
        arrivedUntil: READ_UNTIL,
      };
      const windows: Array<DetectionArrivalWindow> = [0, 1, 2].map(
        (index: number): DetectionArrivalWindow => {
          return arrivalWindow(
            new Date(Date.UTC(2026, 8, 18, 11, 0) + index * 60 * 1000),
            new Date("2026-09-18T11:50:01.000Z"),
          );
        },
      );

      expect(pickArrivalWindows({ windows, range, maxWindows: 2 })).toEqual({
        judgedUntil: new Date("2026-09-18T11:50:01.000Z"),
        windows: [],
        readFirstSecond: true,
      });
    });
  });

  /*
   * Two turns of a project can overlap - one whose lease ran out while a
   * rule was still running, a job BullMQ started again - and each rule's
   * run takes a lock of its own, so they never judge the same events at
   * once; under it the rule is read again, so a run that finished since the
   * turn read it is not repeated.
   */
  describe("a turn runs each rule under its own lock", () => {
    const NOW: Date = new Date("2026-09-18T12:00:30.500Z");

    function freezeNow(): void {
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        NOW as never,
      );
    }

    function dueRule(id: string): DetectionRule {
      return buildRule({
        id: new ObjectID(id),
        evaluationIntervalInMinutes: 5,
        lastEvaluatedAt: OneUptimeDate.addRemoveMinutes(NOW, -30),
      });
    }

    test("the lock is the rule's own, held as long as a project's lease, and given back", async () => {
      freezeNow();

      const rule: DetectionRule = dueRule(RULE_ID.toString());

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        rule,
      ] as never);

      const lock: Spy = getJestSpyOn(Semaphore, "lock").mockResolvedValue({
        held: true,
      } as never);
      const release: Spy = getJestSpyOn(Semaphore, "release").mockResolvedValue(
        undefined as never,
      );
      const evaluate: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockResolvedValue({} as never);

      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);

      expect(lock).toHaveBeenCalledTimes(1);

      const asked: JSONObject = lock.mock.calls[0]![0] as JSONObject;

      expect(asked["namespace"]).toBe(DETECTION_RULE_RUN_LOCK_NAMESPACE);
      expect(asked["key"]).toBe(RULE_ID.toString());
      expect(asked["lockTimeout"]).toBe(
        SECURITY_PROJECT_WORK_LEASE_TIMEOUT_IN_MS,
      );
      // Taken once: a rule another run holds waits for the next turn.
      expect(asked["acquireAttemptsLimit"]).toBe(1);
      expect(typeof asked["onLockLost"]).toBe("function");
      expect(evaluate).toHaveBeenCalledTimes(1);
      expect(release).toHaveBeenCalledWith({ held: true });
    });

    test("a rule another run holds is left for the next turn, and the turn goes on", async () => {
      freezeNow();

      const held: DetectionRule = dueRule(
        "aeaeaeae-aeae-4aea-8aea-aeaeaeaeae01",
      );
      const free: DetectionRule = dueRule(
        "aeaeaeae-aeae-4aea-8aea-aeaeaeaeae02",
      );

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        held,
        free,
      ] as never);

      getJestSpyOn(Semaphore, "lock").mockImplementation((async (data: {
        key: string;
      }) => {
        if (data.key === held.id!.toString()) {
          throw new Error("The lock is held.");
        }

        return {};
      }) as never);
      const release: Spy = getJestSpyOn(Semaphore, "release").mockResolvedValue(
        undefined as never,
      );
      const evaluate: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockResolvedValue({} as never);

      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);

      expect(
        evaluate.mock.calls.map((call: Array<unknown>): string => {
          return (call[0] as DetectionRule).id!.toString();
        }),
      ).toEqual([free.id!.toString()]);
      // Only the lock it took is given back.
      expect(release).toHaveBeenCalledTimes(1);
    });

    test("the rule is read again under the lock: a run that finished since the turn read it is not repeated", async () => {
      freezeNow();

      const stale: DetectionRule = dueRule(RULE_ID.toString());
      const current: DetectionRule = buildRule({
        evaluationIntervalInMinutes: 5,
        // Another turn ran it a moment ago.
        lastEvaluatedAt: OneUptimeDate.addRemoveSeconds(
          NOW,
          -DETECTION_EVALUATION_DELAY_IN_SECONDS,
        ),
      });

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        stale,
      ] as never);
      const findOne: Spy = getJestSpyOn(
        DetectionRuleService,
        "findOneById",
      ).mockResolvedValue(current as never);
      const evaluate: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockResolvedValue({} as never);

      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);

      expect(findOne).toHaveBeenCalledTimes(1);
      expect(
        (findOne.mock.calls[0]![0] as { id: ObjectID }).id.toString(),
      ).toBe(RULE_ID.toString());
      expect(evaluate).not.toHaveBeenCalled();
    });

    test("a rule turned off, moved to real time or deleted since the turn read it is left alone", async () => {
      freezeNow();

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        dueRule(RULE_ID.toString()),
      ] as never);

      const evaluate: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockResolvedValue({} as never);

      const turnedOff: DetectionRule = dueRule(RULE_ID.toString());
      turnedOff.isEnabled = false;
      const realTime: DetectionRule = dueRule(RULE_ID.toString());
      realTime.isRealTime = true;

      for (const current of [turnedOff, realTime, null]) {
        getJestSpyOn(DetectionRuleService, "findOneById").mockResolvedValue(
          current as never,
        );

        await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);
      }

      expect(evaluate).not.toHaveBeenCalled();
    });

    test("a rule that cannot be read again is left to the next turn, and the turn goes on", async () => {
      freezeNow();

      const unreadable: DetectionRule = dueRule(
        "afafafaf-afaf-4faf-8faf-afafafafaf01",
      );
      const readable: DetectionRule = dueRule(
        "afafafaf-afaf-4faf-8faf-afafafafaf02",
      );

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        unreadable,
        readable,
      ] as never);
      getJestSpyOn(DetectionRuleService, "findOneById").mockImplementation(
        (async (args: { id: ObjectID }) => {
          if (args.id.toString() === unreadable.id!.toString()) {
            throw new Error("Postgres is restarting.");
          }

          return readable;
        }) as never,
      );
      const release: Spy = getJestSpyOn(Semaphore, "release").mockResolvedValue(
        undefined as never,
      );
      const evaluate: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockResolvedValue({} as never);

      await expect(
        DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID),
      ).resolves.toBeUndefined();

      expect(
        evaluate.mock.calls.map((call: Array<unknown>): string => {
          return (call[0] as DetectionRule).id!.toString();
        }),
      ).toEqual([readable.id!.toString()]);
      expect(release).toHaveBeenCalledTimes(2);
    });

    test("a run whose lock is lost stops after the stretch it is judging, and records it", async () => {
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        NOW as never,
      );

      const lastRun: Date = new Date("2026-09-18T11:48:30.000Z");
      const rule: DetectionRule = buildRule({
        matchCountThreshold: 3,
        evaluationIntervalInMinutes: 5,
        lastEvaluatedAt: lastRun,
        shouldWriteDetectionFinding: false,
      });

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        rule,
      ] as never);

      let loseLock: (() => void) | null = null;

      getJestSpyOn(Semaphore, "lock").mockImplementation((async (data: {
        onLockLost: () => void;
      }) => {
        loseLock = data.onLockLost;
        return {};
      }) as never);

      const spies: EvaluationSpies = installSpies({
        windows: Array.from(
          { length: DETECTION_MAX_WINDOWS_PER_RUN + 1 },
          (_: unknown, index: number): DetectionArrivalWindow => {
            return arrivalWindow(
              new Date(Date.UTC(2026, 8, 18, 10, 0) + index * 5 * 60 * 1000),
              new Date(lastRun.getTime() + (index + 1) * 1000),
            );
          },
        ),
      });

      spies.findDetectionMatches.mockImplementation((async () => {
        loseLock?.();
        return [];
      }) as never);

      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);

      const written: Array<unknown> = spies.updateOneById.mock.calls
        .map((call: Array<unknown>): unknown => {
          return (call[0] as { data: JSONObject }).data["lastEvaluatedAt"];
        })
        .filter((value: unknown): boolean => {
          return value instanceof Date;
        });

      expect(written).toEqual([new Date(lastRun.getTime() + 12 * 1000)]);
      expect(spies.findDetectionArrivalWindows).toHaveBeenCalledTimes(1);
    });

    test("the lock is given back however the run ends", async () => {
      freezeNow();

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        dueRule(RULE_ID.toString()),
      ] as never);

      const release: Spy = getJestSpyOn(Semaphore, "release").mockResolvedValue(
        undefined as never,
      );
      installSpies();
      getJestSpyOn(DetectionRuleEvaluator, "evaluateRule").mockRejectedValue(
        new Error("clickhouse exploded") as never,
      );

      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);

      expect(release).toHaveBeenCalledTimes(1);
    });
  });

  describe("finding severity follows the Sigma level", () => {
    test.each(Object.values(SigmaLevel))(
      "a %s rule writes findings at the mapped OCSF severity",
      async (level: SigmaLevel) => {
        const spies: EvaluationSpies = installSpies({
          groups: [buildGroup("alice", 1)],
        });

        await DetectionRuleEvaluator.evaluateRule(
          buildRule({ level, shouldCreateAlert: false }),
        );

        const rows: Array<JSONObject> = spies.insertJsonRows.mock
          .calls[0]?.[0] as Array<JSONObject>;

        expect(rows[0]?.["severityName"]).toBe(
          SIGMA_LEVEL_TO_OCSF_SEVERITY[level],
        );
      },
    );

    test("an unrecognized level writes findings at the default level's severity", async () => {
      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 1)],
      });

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({ level: "apocalyptic", shouldCreateAlert: false }),
      );

      const rows: Array<JSONObject> = spies.insertJsonRows.mock
        .calls[0]?.[0] as Array<JSONObject>;

      expect(rows[0]?.["severityName"]).toBe(
        SIGMA_LEVEL_TO_OCSF_SEVERITY[SIGMA_DEFAULT_LEVEL],
      );
    });
  });

  describe("distinct count and match count threshold", () => {
    /*
     * matchCountThreshold holds a rule back until a group reaches N
     * events, and distinctCountField switches what N counts: raw
     * matches, or uniqExact of one field. The ClickHouse HAVING clause
     * already enforces the threshold server-side, but the evaluator
     * re-filters so the firing contract does not depend on which side
     * built the rows — these tests pin that in-process filter plus the
     * exact query contract handed to SecurityEventService.
     */
    test("threshold on the raw count path: only groups at/above it fire and totalMatches sums firing groups only", async () => {
      const rule: DetectionRule = buildRule({
        matchCountThreshold: 3,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [
          buildGroup("alice", 5),
          buildGroup("bob", 2), // below threshold — must not fire
          buildGroup("carol", 3), // exactly at threshold — fires
        ],
        severities: [buildSeverity("0001", "Default")],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.matchedGroups).toBe(2);
      // 5 + 3; bob's 2 sub-threshold events are not "matches" at all.
      expect(result.totalMatches).toBe(8);
      expect(result.alertsCreated).toBe(2);

      const alertFingerprints: Array<string | undefined> = [
        createdAlert(spies, 0).seriesFingerprint,
        createdAlert(spies, 1).seriesFingerprint,
      ];

      expect(alertFingerprints).toContain(expectedFingerprint("alice"));
      expect(alertFingerprints).toContain(expectedFingerprint("carol"));
      expect(alertFingerprints).not.toContain(expectedFingerprint("bob"));
    });

    test("an unset threshold behaves as 1 — pre-threshold rules keep firing on any match", async () => {
      const rule: DetectionRule = buildRule({
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 1)],
        severities: [buildSeverity("0001", "Default")],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.matchedGroups).toBe(1);
      expect(result.alertsCreated).toBe(1);
      expect(findMatchesArg(spies).minMatchCount).toBe(1);
    });

    test("a threshold of 0 behaves as 1, not as fire-on-nothing", async () => {
      const rule: DetectionRule = buildRule({
        matchCountThreshold: 0,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 1)],
        severities: [buildSeverity("0001", "Default")],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.matchedGroups).toBe(1);
      expect(result.alertsCreated).toBe(1);
      // The clamp happens before the query, not just in the re-filter.
      expect(findMatchesArg(spies).minMatchCount).toBe(1);
    });

    test("a distinct-count rule fires on distinctCount, not matchCount", async () => {
      const rule: DetectionRule = buildRule({
        distinctCountField: "principalIp",
        matchCountThreshold: 5,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [
          // 50 raw matches from only 2 IPs — noisy, not distributed.
          buildGroup("alice", 50, 2),
          // 6 raw matches from 5 IPs — under on raw count, fires on distinct.
          buildGroup("bob", 6, 5),
        ],
        severities: [buildSeverity("0001", "Default")],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.matchedGroups).toBe(1);
      expect(result.totalMatches).toBe(6);
      expect(result.alertsCreated).toBe(1);
      expect(createdAlert(spies, 0).seriesFingerprint).toBe(
        expectedFingerprint("bob"),
      );
    });

    test("a group with zero matches never fires even when distinctCount clears the threshold", async () => {
      const rule: DetectionRule = buildRule({
        distinctCountField: "principalIp",
        matchCountThreshold: 5,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        // Nonsense a buggy query could emit: distinct 7 over 0 rows.
        groups: [buildGroup("alice", 0, 7)],
        severities: [buildSeverity("0001", "Default")],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.matchedGroups).toBe(0);
      expect(result.totalMatches).toBe(0);
      expect(spies.alertCreate).not.toHaveBeenCalled();
    });

    test("a plain rule queries with a null distinct expression, its threshold, and the existing group contract", async () => {
      const rule: DetectionRule = buildRule({
        matchCountThreshold: 4,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies();

      await DetectionRuleEvaluator.evaluateRule(rule);

      const args: FindDetectionMatchesData = findMatchesArg(spies);

      expect(args.projectId.toString()).toBe(PROJECT_ID.toString());
      expect(args.minMatchCount).toBe(4);
      expect(args.distinctCountExpression).toBeNull();
      // groupByField still compiles to an expression; maxGroups is intact.
      expect(args.groupByExpression).toBeInstanceOf(Statement);
      expect(args.maxGroups).toBe(DETECTION_MAX_FINDINGS_PER_EVALUATION + 1);
    });

    test("a distinct-count rule queries with a compiled Statement for the distinct field", async () => {
      const rule: DetectionRule = buildRule({
        distinctCountField: "principalIp",
        matchCountThreshold: 5,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies();

      await DetectionRuleEvaluator.evaluateRule(rule);

      const args: FindDetectionMatchesData = findMatchesArg(spies);

      expect(args.distinctCountExpression).toBeInstanceOf(Statement);
      expect(args.minMatchCount).toBe(5);
      expect(args.groupByExpression).toBeInstanceOf(Statement);
    });

    test("a distinct rule's alert description explains the distinct count and threshold", async () => {
      const rule: DetectionRule = buildRule({
        distinctCountField: "principalIp",
        matchCountThreshold: 5,
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 6, 5)],
        severities: [buildSeverity("0001", "Default")],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      expect(createdAlert(spies, 0).description).toContain(
        "5 distinct principalIp values across these events (rule threshold: 5).",
      );
    });

    test("a plain rule's alert description never says distinct", async () => {
      const rule: DetectionRule = buildRule({
        shouldWriteDetectionFinding: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 6)],
        severities: [buildSeverity("0001", "Default")],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      expect(createdAlert(spies, 0).description).not.toContain("distinct");
    });

    test("a distinct rule's findings carry the distinct-count attribute and message suffix", async () => {
      const rule: DetectionRule = buildRule({
        distinctCountField: "principalIp",
        matchCountThreshold: 5,
        shouldCreateAlert: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 6, 5)],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      const row: JSONObject = (
        spies.insertJsonRows.mock.calls[0]?.[0] as Array<JSONObject>
      )[0]!;

      expect(
        (row["attributes"] as JSONObject)["oneuptime.detection.distinct_count"],
      ).toBe("5");
      expect(row["message"]).toContain("(6 events, 5 distinct principalIp)");
    });

    test("a plain rule's findings carry no distinct-count attribute or message suffix", async () => {
      const rule: DetectionRule = buildRule({
        shouldCreateAlert: false,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 6)],
      });

      await DetectionRuleEvaluator.evaluateRule(rule);

      const row: JSONObject = (
        spies.insertJsonRows.mock.calls[0]?.[0] as Array<JSONObject>
      )[0]!;

      /*
       * Absent, not "0": consumers filter on attribute presence, and a
       * plain rule has no distinct semantics to report.
       */
      expect(
        Object.prototype.hasOwnProperty.call(
          row["attributes"] as JSONObject,
          "oneuptime.detection.distinct_count",
        ),
      ).toBe(false);
      expect(row["message"]).not.toContain("distinct");
    });

    test("flagship: distinct usernames per source IP — one qualifying group, one alert, one finding", async () => {
      /*
       * The scenario the feature was built for: password spraying.
       * Group by attacker IP, count distinct usernames tried, fire at 5.
       * One IP hammered a single account 40 times (lockout noise, not a
       * spray); another tried 6 accounts across 9 events.
       */
      const rule: DetectionRule = buildRule({
        groupByField: "principalIp",
        distinctCountField: "principalUser",
        matchCountThreshold: 5,
      });

      const spies: EvaluationSpies = installSpies({
        groups: [
          buildGroup("203.0.113.7", 9, 6),
          buildGroup("198.51.100.4", 40, 1),
        ],
        severities: [buildSeverity("0001", "High")],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(rule);

      expect(result.matchedGroups).toBe(1);
      expect(result.totalMatches).toBe(9);
      expect(result.alertsCreated).toBe(1);
      expect(result.findingsWritten).toBe(1);
      expect(result.error).toBeNull();

      // The query was built from the rule's three knobs.
      const args: FindDetectionMatchesData = findMatchesArg(spies);
      expect(args.groupByExpression).toBeInstanceOf(Statement);
      expect(args.distinctCountExpression).toBeInstanceOf(Statement);
      expect(args.minMatchCount).toBe(5);

      const alert: Alert = createdAlert(spies, 0);

      expect(alert.title).toContain("203.0.113.7");
      expect(alert.seriesFingerprint).toBe(expectedFingerprint("203.0.113.7"));
      expect(alert.description).toContain(
        "6 distinct principalUser values across these events (rule threshold: 5).",
      );

      const rows: Array<JSONObject> = spies.insertJsonRows.mock
        .calls[0]?.[0] as Array<JSONObject>;

      expect(rows).toHaveLength(1);

      const row: JSONObject = rows[0]!;
      const attributes: JSONObject = row["attributes"] as JSONObject;

      expect(attributes["oneuptime.detection.group_value"]).toBe("203.0.113.7");
      expect(attributes["oneuptime.detection.match_count"]).toBe("9");
      expect(attributes["oneuptime.detection.distinct_count"]).toBe("6");
      expect(row["message"]).toContain(
        "Detection: Brute Force Watch — 203.0.113.7 (9 events, 6 distinct principalUser)",
      );
    });
  });

  /*
   * The failure-bookkeeping regression, detection-rule side.
   *
   * When evaluateRule throws, the loop records the failure back onto the
   * row — lastEvaluatedAt, so the rule is known to have been attempted,
   * and lastError, so somebody can see why. That write used to run bare
   * inside the catch block, and it had two ways to throw:
   *
   *   - lastError was declared TableColumnType.LongText, i.e. varchar(500),
   *     and DatabaseService.checkMaxLengthOfFields rejects anything longer
   *     with a BadDataException. A ClickHouse exception echoes the entire
   *     compiled query back, so realistic evaluator errors blew straight
   *     past 500 characters.
   *   - ordinary database trouble — a dropped connection, a deadlock — did
   *     the same thing for a different reason.
   *
   * Either throw escaped the catch block AND the for-loop around it, so
   * nothing was stamped and every remaining rule in that tick went
   * unevaluated. For a security product that means detections silently
   * stop firing, and the two columns meant to explain it are exactly the
   * ones the failure prevented from being written: the row still reads
   * lastEvaluatedAt = null, lastError = null, forever.
   *
   * The fix routes the write through ConnectorErrorMessage.recordFailure
   * with a clamped message. These tests pin both halves.
   */
  describe("a project's turn: guarded failure bookkeeping", () => {
    interface RecordedRuleWrite {
      ruleId: string;
      lastError: unknown;
      lastEvaluatedAt: unknown;
    }

    function recordedWrites(spies: EvaluationSpies): Array<RecordedRuleWrite> {
      return spies.updateOneById.mock.calls.map(
        (call: Array<unknown>): RecordedRuleWrite => {
          const arg: { id: ObjectID; data: JSONObject } = call[0] as {
            id: ObjectID;
            data: JSONObject;
          };

          return {
            ruleId: arg.id.toString(),
            lastError: arg.data["lastError"],
            lastEvaluatedAt: arg.data["lastEvaluatedAt"],
          };
        },
      );
    }

    /*
     * A real-shaped ClickHouse exception: the server echoes the whole
     * compiled query back inside the message. This is the realistic long
     * error on the detection side — the compiled Sigma WHERE clause is one
     * OR-fragment per selection value, so a broad rule produces a query far
     * longer than any varchar(500) will hold.
     */
    function buildClickhouseQueryEchoError(): Error {
      const predicates: Array<string> = [];

      for (let index: number = 0; index < 40; index++) {
        predicates.push(`className = {p${index + 2}:String}`);
      }

      const compiledQuery: string =
        "SELECT groupValue, count(*) AS matchCount FROM oneuptime.SecurityEvent " +
        "WHERE projectId = {p0:String} AND time >= {p1:DateTime64} AND (" +
        predicates.join(" OR ") +
        ") GROUP BY groupValue HAVING matchCount >= {p99:UInt64} " +
        "ORDER BY matchCount DESC LIMIT 100";

      return new Error(
        `Code: 47. DB::Exception: Missing columns: 'principalUsr' while processing query: ${compiledQuery} (UNKNOWN_IDENTIFIER) (version 24.3.1.1)`,
      );
    }

    test("a rule whose error echoes the whole compiled query still gets stamped, clamped", async () => {
      const rule: DetectionRule = buildRule();

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        rule,
      ] as never);

      const spies: EvaluationSpies = installSpies();
      const clickhouseError: Error = buildClickhouseQueryEchoError();

      /*
       * The fixture is only meaningful while it actually overflows — if the
       * query echo ever shrinks below the clamp this test would pass for
       * the wrong reason, so assert the premise.
       */
      expect(clickhouseError.message.length).toBeGreaterThan(
        MAX_CONNECTOR_ERROR_MESSAGE_LENGTH,
      );

      spies.findDetectionMatches.mockRejectedValue(clickhouseError as never);

      // Pre-fix this rejected: the varchar(500) write threw out of the loop.
      await expect(
        DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID),
      ).resolves.toBeUndefined();

      expect(spies.updateOneById).toHaveBeenCalledTimes(1);

      const write: RecordedRuleWrite = recordedWrites(spies)[0]!;

      expect(write.ruleId).toBe(RULE_ID.toString());

      /*
       * The heart of it: pre-fix the full ~1200-character message went to
       * the column verbatim and the write was rejected before it ever
       * reached the database.
       */
      const storedError: string = write.lastError as string;

      expect(typeof storedError).toBe("string");
      expect(storedError.length).toBeLessThanOrEqual(
        MAX_CONNECTOR_ERROR_MESSAGE_LENGTH,
      );
      // The kept prefix is the diagnostic half — the head of the message.
      expect(storedError.startsWith("Code: 47. DB::Exception:")).toBe(true);
      // And it says it was cut, so nobody chases a cause that was trimmed off.
      expect(storedError.endsWith("... (truncated)")).toBe(true);

      /*
       * The error is what the rule's row says now: its status reads Run
       * Failed, so a rule that never got through a run no longer looks
       * like one nobody enabled. And the rule stays where it was - its
       * lastEvaluatedAt untouched - so the next run judges the events this
       * one could not (#10337).
       */
      expect(write.lastEvaluatedAt).toBeUndefined();
    });

    test("one rule whose bookkeeping write rejects does not stop the rules after it", async () => {
      /*
       * The blast radius, and the reason this is worth a test of its own:
       * pre-fix a single rule whose lastError would not store aborted the
       * whole tick, so every rule queued behind it in that project stopped
       * being evaluated — every minute, indefinitely, with nothing logged
       * against the rules that were skipped and nothing written to their
       * rows. The quietest possible failure mode for a security product.
       */
      const firstRule: DetectionRule = buildRule({
        id: new ObjectID("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb1"),
      });
      const secondRule: DetectionRule = buildRule({
        id: new ObjectID("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb2"),
      });
      const thirdRule: DetectionRule = buildRule({
        id: new ObjectID("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb3"),
      });

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        firstRule,
        secondRule,
        thirdRule,
      ] as never);

      const spies: EvaluationSpies = installSpies();

      const evaluateRuleSpy: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockRejectedValue(new Error("clickhouse read timed out") as never);

      /*
       * Only the FIRST recovery write fails — exactly the shape of the
       * original outage, where one row's oversized error poisoned the tick
       * for every row behind it.
       */
      spies.updateOneById
        .mockRejectedValueOnce(
          new Error("String is longer than maximum length of 500 characters"),
        )
        .mockResolvedValue(undefined as never);

      await expect(
        DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID),
      ).resolves.toBeUndefined();

      const evaluatedRuleIds: Array<string> = evaluateRuleSpy.mock.calls.map(
        (call: Array<unknown>): string => {
          return (call[0] as DetectionRule).id!.toString();
        },
      );

      // All three attempted, in order — pre-fix this was just the first.
      expect(evaluatedRuleIds).toEqual([
        firstRule.id!.toString(),
        secondRule.id!.toString(),
        thirdRule.id!.toString(),
      ]);

      const writes: Array<RecordedRuleWrite> = recordedWrites(spies);

      expect(writes).toHaveLength(3);
      expect(
        writes.map((write: RecordedRuleWrite): string => {
          return write.ruleId;
        }),
      ).toEqual([
        firstRule.id!.toString(),
        secondRule.id!.toString(),
        thirdRule.id!.toString(),
      ]);

      // The two rules behind the poisoned one did get their errors recorded, and keep their place.
      for (const write of writes.slice(1)) {
        expect(write.lastError).toBe("clickhouse read timed out");
        expect(write.lastEvaluatedAt).toBeUndefined();
      }
    });

    test("a bookkeeping write that throws synchronously is survived too", async () => {
      /*
       * Not every failure arrives as a rejected promise: a validation guard
       * or a torn-down connection pool can throw before the write ever goes
       * async. Pre-fix that escaped the catch block just the same, so the
       * guard has to cover it — recordFailure awaits inside try/catch,
       * which catches both.
       */
      const firstRule: DetectionRule = buildRule({
        id: new ObjectID("cccccccc-cccc-4ccc-8ccc-ccccccccccc1"),
      });
      const secondRule: DetectionRule = buildRule({
        id: new ObjectID("cccccccc-cccc-4ccc-8ccc-ccccccccccc2"),
      });

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        firstRule,
        secondRule,
      ] as never);

      const spies: EvaluationSpies = installSpies();

      const evaluateRuleSpy: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockRejectedValue(new Error("sigma compile failed") as never);

      let updateCallCount: number = 0;

      spies.updateOneById.mockImplementation((() => {
        updateCallCount++;

        if (updateCallCount === 1) {
          throw new Error("Connection pool has been destroyed.");
        }

        return Promise.resolve(undefined);
      }) as never);

      await expect(
        DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID),
      ).resolves.toBeUndefined();

      expect(evaluateRuleSpy).toHaveBeenCalledTimes(2);
      expect(updateCallCount).toBe(2);

      const secondWrite: RecordedRuleWrite = recordedWrites(spies)[1]!;

      expect(secondWrite.ruleId).toBe(secondRule.id!.toString());
      expect(secondWrite.lastError).toBe("sigma compile failed");
    });

    test("the interval gate is untouched: only due rules are evaluated and only they are stamped", async () => {
      /*
       * The guard wraps the catch block's write, nothing else — scheduling
       * must be exactly as it was. Pinned alongside the failure tests
       * because a guard that swallowed too much, or that moved the write
       * outside the `if (rule.id)` check, would show up here as a not-due
       * rule acquiring a lastError it never earned.
       */
      const now: Date = OneUptimeDate.getCurrentDate();

      const pastDueRule: DetectionRule = buildRule({
        id: new ObjectID("dddddddd-dddd-4ddd-8ddd-ddddddddddd1"),
        lastEvaluatedAt: OneUptimeDate.addRemoveMinutes(now, -30),
        evaluationIntervalInMinutes: 5,
      });

      const insideIntervalRule: DetectionRule = buildRule({
        id: new ObjectID("dddddddd-dddd-4ddd-8ddd-ddddddddddd2"),
        lastEvaluatedAt: now,
        evaluationIntervalInMinutes: 60,
      });

      const neverEvaluatedRule: DetectionRule = buildRule({
        id: new ObjectID("dddddddd-dddd-4ddd-8ddd-ddddddddddd3"),
        evaluationIntervalInMinutes: 60,
      });

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        pastDueRule,
        insideIntervalRule,
        neverEvaluatedRule,
      ] as never);

      const spies: EvaluationSpies = installSpies();

      const evaluateRuleSpy: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockRejectedValue(buildClickhouseQueryEchoError() as never);

      await expect(
        DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID),
      ).resolves.toBeUndefined();

      const evaluatedRuleIds: Array<string> = evaluateRuleSpy.mock.calls.map(
        (call: Array<unknown>): string => {
          return (call[0] as DetectionRule).id!.toString();
        },
      );

      /*
       * lastEvaluatedAt = null is "always due", not "never due" — a rule
       * saved a second ago must run on the very next tick rather than
       * waiting out an interval it has no baseline for. It is the most
       * overdue, so it goes first.
       */
      expect(evaluatedRuleIds).toEqual([
        neverEvaluatedRule.id!.toString(),
        pastDueRule.id!.toString(),
      ]);

      const stampedRuleIds: Array<string> = recordedWrites(spies).map(
        (write: RecordedRuleWrite): string => {
          return write.ruleId;
        },
      );

      // The rule still inside its interval is neither run nor written to.
      expect(stampedRuleIds).toEqual([
        neverEvaluatedRule.id!.toString(),
        pastDueRule.id!.toString(),
      ]);
      expect(stampedRuleIds).not.toContain(insideIntervalRule.id!.toString());
    });

    test("a rule that recovers has its stored error cleared on the next tick", async () => {
      /*
       * The round trip the dashboard's Last Error column depends on: a
       * failing tick stores a clamped message, and the next successful
       * evaluation sets it back to null. Without the clear, a rule that
       * recovered would keep displaying a stale error indefinitely and
       * read as still broken.
       */
      const rule: DetectionRule = buildRule({
        shouldWriteDetectionFinding: false,
      });

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        rule,
      ] as never);

      const spies: EvaluationSpies = installSpies();

      spies.findDetectionMatches
        .mockRejectedValueOnce(buildClickhouseQueryEchoError() as never)
        .mockResolvedValue([] as never);

      // Tick one: ClickHouse is unhappy.
      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);
      // Tick two: it recovers.
      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);

      const writes: Array<RecordedRuleWrite> = recordedWrites(spies);

      expect(writes).toHaveLength(2);

      expect(typeof writes[0]!.lastError).toBe("string");
      expect((writes[0]!.lastError as string).length).toBeLessThanOrEqual(
        MAX_CONNECTOR_ERROR_MESSAGE_LENGTH,
      );

      // Explicitly null, not merely absent — the column has to be cleared.
      expect(writes[1]!.lastError).toBeNull();
      expect(writes[1]!.lastEvaluatedAt).toBeInstanceOf(Date);
    });
  });

  /*
   * A noisy rule used to stop at DETECTION_MAX_GROUPS_PER_EVALUATION groups
   * and drop the rest without a word. Now every group up to
   * DETECTION_MAX_FINDINGS_PER_EVALUATION is a Detection Finding, the ones
   * with the highest counts open alerts and cases of their own, and the
   * rest share one case about the rule - whose Last Error says how many
   * groups there were and what to change.
   */
  describe("a run that matches more groups than it opens cases for", () => {
    const OVERFLOW_FINGERPRINT: string = `detection-rule:${RULE_ID.toString()}:overflow`;

    // Highest count first, as the match query orders them.
    function manyGroups(count: number): Array<DetectionMatchGroup> {
      const groups: Array<DetectionMatchGroup> = [];

      for (let index: number = 0; index < count; index++) {
        groups.push(buildGroup(`user-${index}`, count - index + 1));
      }

      return groups;
    }

    function recordCases(): Spy {
      return getJestSpyOn(
        SecurityCaseIngest,
        "recordDetections",
      ).mockResolvedValue({
        casesOpened: 1,
        detectionsAdded: 1,
        detectionsRepeated: 0,
      } as never);
    }

    function recordedSignals(record: Spy): Array<SecurityDetectionSignal> {
      return record.mock.calls[0]?.[0] as Array<SecurityDetectionSignal>;
    }

    // What the run recorded once it was done: the write that takes the stretch's mark off.
    function storedLastError(spies: EvaluationSpies): unknown {
      const recorded: Array<JSONObject> = spies.updateOneById.mock.calls
        .map((call: Array<unknown>): JSONObject => {
          return (call[0] as { data: JSONObject }).data;
        })
        .filter((data: JSONObject): boolean => {
          return data["evaluatingUntil"] === null;
        });

      return recorded[recorded.length - 1]?.["lastError"];
    }

    test("every group is a finding; the top ones open alerts and cases, the rest share one case", async () => {
      const groups: Array<DetectionMatchGroup> = manyGroups(
        DETECTION_MAX_GROUPS_PER_EVALUATION + 50,
      );
      const spies: EvaluationSpies = installSpies({
        groups,
        severities: [buildSeverity("0001", "High")],
      });
      const record: Spy = recordCases();

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(buildRule());

      expect(result.matchedGroups).toBe(150);
      expect(result.overflowGroups).toBe(50);
      expect(result.findingsWritten).toBe(150);
      expect(result.alertsCreated).toBe(DETECTION_MAX_GROUPS_PER_EVALUATION);
      expect(spies.alertCreate).toHaveBeenCalledTimes(
        DETECTION_MAX_GROUPS_PER_EVALUATION,
      );

      const signals: Array<SecurityDetectionSignal> = recordedSignals(record);

      // One per group with a case of its own, and one about the rule.
      expect(signals).toHaveLength(DETECTION_MAX_GROUPS_PER_EVALUATION + 1);

      const overflow: SecurityDetectionSignal = signals[signals.length - 1]!;
      let overflowEvents: number = 0;

      for (const group of groups.slice(DETECTION_MAX_GROUPS_PER_EVALUATION)) {
        overflowEvents += group.matchCount;
      }

      expect(overflow.fingerprint).toBe(OVERFLOW_FINGERPRINT);
      // It is about the rule, not an entity: nothing for a playbook to contain.
      expect(overflow.entities).toEqual([]);
      expect(overflow.groupValue).toBeUndefined();
      expect(overflow.eventCount).toBe(overflowEvents);
      expect(overflow.title).toBe(
        "Brute Force Watch — more matches than one run opens cases for",
      );
      expect(overflow.description).toContain("`user-100`");
      // A group with a case of its own is not among the rest.
      expect(overflow.description).not.toContain("`user-99`");

      expect(storedLastError(spies)).toBe(
        "This run matched 150 groups. Alerts, incidents and cases opened for the 100 with the most matches; every one of them is a Detection Finding. Raise the Match Count Threshold, or group by a coarser field.",
      );
    });

    test("past what a run reads, findings stop at the cap and Last Error says there were more", async () => {
      const spies: EvaluationSpies = installSpies({
        groups: manyGroups(DETECTION_MAX_FINDINGS_PER_EVALUATION + 1),
      });
      recordCases();

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(
          buildRule({ shouldCreateAlert: false }),
        );

      expect(result.matchedGroups).toBe(DETECTION_MAX_FINDINGS_PER_EVALUATION);
      expect(result.findingsWritten).toBe(
        DETECTION_MAX_FINDINGS_PER_EVALUATION,
      );

      // Written a thousand rows at a time, not in one insert of ten thousand.
      expect(spies.insertJsonRows).toHaveBeenCalledTimes(10);

      for (const call of spies.insertJsonRows.mock.calls) {
        expect((call[0] as Array<JSONObject>).length).toBe(1000);
      }

      expect(storedLastError(spies)).toBe(
        "This run matched more than 10,000 groups. Alerts, incidents and cases opened for the 100 with the most matches; the 10,000 with the most matches are Detection Findings, and the rest were not recorded. Raise the Match Count Threshold, or group by a coarser field.",
      );
    });

    test("a rule that writes no findings says the rest were not recorded", async () => {
      const spies: EvaluationSpies = installSpies({
        groups: manyGroups(DETECTION_MAX_GROUPS_PER_EVALUATION + 1),
      });
      recordCases();

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({
          shouldCreateAlert: false,
          shouldWriteDetectionFinding: false,
        }),
      );

      expect(spies.insertJsonRows).not.toHaveBeenCalled();
      expect(storedLastError(spies)).toBe(
        "This run matched 101 groups. Alerts, incidents and cases opened for the 100 with the most matches; the rest were not recorded, because Write Detection Finding on Match is off. Raise the Match Count Threshold, or group by a coarser field.",
      );
    });

    test("a rule that opens no cases still says so in Last Error, and opens no case about it", async () => {
      const spies: EvaluationSpies = installSpies({
        groups: manyGroups(DETECTION_MAX_GROUPS_PER_EVALUATION + 1),
      });
      const record: Spy = recordCases();

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({ shouldCreateAlert: false, shouldCreateCase: false }),
      );

      expect(record).not.toHaveBeenCalled();
      expect(String(storedLastError(spies))).toContain(
        "This run matched 101 groups.",
      );
    });

    test("exactly as many groups as a run opens cases for is no overflow", async () => {
      const spies: EvaluationSpies = installSpies({
        groups: manyGroups(DETECTION_MAX_GROUPS_PER_EVALUATION),
      });
      const record: Spy = recordCases();

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(
          buildRule({ shouldCreateAlert: false }),
        );

      expect(result.overflowGroups).toBe(0);

      const fingerprints: Array<string> = recordedSignals(record).map(
        (signal: SecurityDetectionSignal): string => {
          return signal.fingerprint;
        },
      );

      expect(fingerprints).toHaveLength(DETECTION_MAX_GROUPS_PER_EVALUATION);
      expect(fingerprints).not.toContain(OVERFLOW_FINGERPRINT);
      // Explicitly null, so an overflow on an earlier run is cleared.
      expect(storedLastError(spies)).toBeNull();
    });

    test("a setup test never opens the case about the rule, nor touches the rule", async () => {
      const spies: EvaluationSpies = installSpies({
        groups: manyGroups(DETECTION_MAX_GROUPS_PER_EVALUATION + 5),
      });
      const record: Spy = recordCases();

      await DetectionRuleEvaluator.evaluateRule(buildRule(), {
        setupTest: {
          restrictTo: SQL`1 = 1`,
          startTime: new Date("2026-10-19T11:50:00.000Z"),
          endTime: new Date("2026-10-19T12:01:00.000Z"),
        },
      });

      const signals: Array<SecurityDetectionSignal> = recordedSignals(record);

      expect(signals).toHaveLength(DETECTION_MAX_GROUPS_PER_EVALUATION);
      expect(
        signals.some((signal: SecurityDetectionSignal): boolean => {
          return signal.fingerprint === OVERFLOW_FINGERPRINT;
        }),
      ).toBe(false);
      expect(spies.updateOneById).not.toHaveBeenCalled();
    });
  });

  /*
   * The setup test (SecuritySetup.runTest) sends simulated sign-in failures
   * through the real engine. The rule reads only the test's own events,
   * over the test's window, and its matches open a case - marked as the
   * test's, so only playbooks that stay inside OneUptime run on it - and
   * nothing else: no alert, no incident, no finding, and the rule's own
   * schedule untouched.
   */
  describe("a setup test", () => {
    const TEST_START: Date = new Date("2026-10-19T11:50:00.000Z");
    const TEST_END: Date = new Date("2026-10-19T12:01:00.000Z");
    const RESTRICT_TO: Statement = SQL`productName = ${{
      type: TableColumnType.Text,
      value: "OneUptime setup test",
    }}`;

    function setupTestGroup(): DetectionMatchGroup {
      return {
        groupValue: "203.0.113.77",
        matchCount: 12,
        distinctCount: 0,
        sampleMessage: "Simulated failed sign-in",
        sampleObservables: ["203.0.113.77", "setup-test-user"],
      };
    }

    test("reads only the test's events, over the test's window", async () => {
      const spies: EvaluationSpies = installSpies();

      await DetectionRuleEvaluator.evaluateRule(buildRule(), {
        setupTest: {
          restrictTo: RESTRICT_TO,
          startTime: TEST_START,
          endTime: TEST_END,
        },
      });

      const args: FindDetectionMatchesData = findMatchesArg(spies);

      expect(args.startTime).toEqual(TEST_START);
      expect(args.endTime).toEqual(TEST_END);
      expect(args.whereFragment.query).toContain(") AND (productName = ");
      expect(readStatementValues(args.whereFragment)).toContain(
        "OneUptime setup test",
      );
    });

    test("its matches open a case marked as the test's, and nothing else", async () => {
      const spies: EvaluationSpies = installSpies({
        groups: [setupTestGroup()],
        severities: [buildSeverity("0001", "High")],
        incidentSeverities: [buildIncidentSeverity("0001", "High")],
      });
      const record: Spy = getJestSpyOn(
        SecurityCaseIngest,
        "recordDetections",
      ).mockResolvedValue({
        casesOpened: 1,
        detectionsAdded: 1,
        detectionsRepeated: 0,
      } as never);

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(
          buildRule({
            shouldCreateAlert: true,
            shouldCreateIncident: true,
            shouldWriteDetectionFinding: true,
          }),
          {
            setupTest: {
              restrictTo: RESTRICT_TO,
              startTime: TEST_START,
              endTime: TEST_END,
            },
          },
        );

      expect(result.casesOpened).toBe(1);
      expect(result.alertsCreated).toBe(0);
      expect(result.incidentsCreated).toBe(0);
      expect(result.findingsWritten).toBe(0);
      expect(spies.alertCreate).not.toHaveBeenCalled();
      expect(spies.incidentCreate).not.toHaveBeenCalled();
      expect(spies.insertJsonRows).not.toHaveBeenCalled();

      const signals: Array<SecurityDetectionSignal> = record.mock
        .calls[0]![0] as Array<SecurityDetectionSignal>;

      expect(signals).toHaveLength(1);
      expect(signals[0]!.isSetupTest).toBe(true);
      expect(signals[0]!.groupValue).toBe("203.0.113.77");

      // The rule's own schedule is left as it was.
      expect(spies.updateOneById).not.toHaveBeenCalled();
    });

    test("opens the case even for a rule told not to open cases", async () => {
      installSpies({ groups: [setupTestGroup()] });
      const record: Spy = getJestSpyOn(
        SecurityCaseIngest,
        "recordDetections",
      ).mockResolvedValue({
        casesOpened: 1,
        detectionsAdded: 1,
        detectionsRepeated: 0,
      } as never);

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({ shouldCreateCase: false }),
        {
          setupTest: {
            restrictTo: RESTRICT_TO,
            startTime: TEST_START,
            endTime: TEST_END,
          },
        },
      );

      expect(record).toHaveBeenCalledTimes(1);
    });

    test("a real run's signals are never marked as a test's", async () => {
      installSpies({ groups: [setupTestGroup()] });
      const record: Spy = getJestSpyOn(
        SecurityCaseIngest,
        "recordDetections",
      ).mockResolvedValue({
        casesOpened: 1,
        detectionsAdded: 1,
        detectionsRepeated: 0,
      } as never);

      await DetectionRuleEvaluator.evaluateRule(buildRule());

      const signals: Array<SecurityDetectionSignal> = record.mock
        .calls[0]![0] as Array<SecurityDetectionSignal>;

      expect(signals[0]!.isSetupTest).toBeUndefined();
    });

    test("adds no risk: a test, nothing else is told of it", async () => {
      installSpies({ groups: [setupTestGroup()] });
      const risk: Spy = getJestSpyOn(SecurityEntityRiskRecorder, "record");

      await DetectionRuleEvaluator.evaluateRule(buildRule(), {
        setupTest: {
          restrictTo: RESTRICT_TO,
          startTime: TEST_START,
          endTime: TEST_END,
        },
      });

      expect(risk).not.toHaveBeenCalled();
    });
  });

  /*
   * Every group a run opens adds to the risk of the entity it is about
   * (SecurityEntityRiskRecorder): after the run's cases, whether the rule
   * opens cases or not, at the rule's own Risk Points or its level's.
   */
  describe("entity risk", () => {
    function riskFindings(risk: Spy): Array<SecurityRiskFinding> {
      return risk.mock.calls[0]?.[0] as Array<SecurityRiskFinding>;
    }

    test("each group's entity, at the level's points, after the run's cases", async () => {
      installSpies({
        groups: [buildGroup("alice", 3), buildGroup("bob", 1)],
        severities: [buildSeverity("0001", "High")],
      });

      const order: Array<string> = [];

      getJestSpyOn(SecurityCaseIngest, "recordDetections").mockImplementation(
        async () => {
          order.push("cases");
          return {
            casesOpened: 2,
            detectionsAdded: 2,
            detectionsRepeated: 0,
          } as never;
        },
      );

      const risk: Spy = getJestSpyOn(
        SecurityEntityRiskRecorder,
        "record",
      ).mockImplementation(async () => {
        order.push("risk");
        return { entitiesUpdated: 2, riskCasesRaised: 0 } as never;
      });

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({ level: "high", shouldWriteDetectionFinding: false }),
      );

      expect(order).toEqual(["cases", "risk"]);

      const findings: Array<SecurityRiskFinding> = riskFindings(risk);

      expect(findings).toHaveLength(2);
      expect(findings[0]).toMatchObject({
        source: SecurityDetectionSource.DetectionRule,
        sourceKey: `rule:${RULE_ID.toString()}`,
        sourceName: "Brute Force Watch",
        points: 50,
        entities: [{ type: SecurityEntityType.User, value: "alice" }],
        mitreTactics: ["TA0006"],
        mitreTechniques: ["T1110"],
      });
      expect(findings[0]!.projectId.toString()).toBe(PROJECT_ID.toString());
      expect(findings[0]!.detectionRuleId?.toString()).toBe(RULE_ID.toString());
    });

    test("a rule that opens no cases still adds risk, at its own Risk Points", async () => {
      installSpies({ groups: [buildGroup("alice", 3)] });

      const rule: DetectionRule = buildRule({
        shouldCreateCase: false,
        shouldCreateAlert: false,
        shouldWriteDetectionFinding: false,
      });
      rule.riskScore = 15;

      const cases: Spy = getJestSpyOn(SecurityCaseIngest, "recordDetections");
      const risk: Spy = getJestSpyOn(SecurityEntityRiskRecorder, "record");

      await DetectionRuleEvaluator.evaluateRule(rule);

      expect(cases).not.toHaveBeenCalled();
      expect(riskFindings(risk)[0]).toMatchObject({ points: 15 });
    });

    test("a rule whose Risk Points are 0 adds none", async () => {
      installSpies({ groups: [buildGroup("alice", 3)] });

      const rule: DetectionRule = buildRule({
        shouldWriteDetectionFinding: false,
      });
      rule.riskScore = 0;

      const risk: Spy = getJestSpyOn(SecurityEntityRiskRecorder, "record");

      await DetectionRuleEvaluator.evaluateRule(rule);

      expect(riskFindings(risk)).toEqual([]);
    });

    test("only the groups the run opens add risk, not its overflow", async () => {
      const groups: Array<DetectionMatchGroup> = [];

      for (
        let index: number = 0;
        index < DETECTION_MAX_GROUPS_PER_EVALUATION + 7;
        index++
      ) {
        groups.push(
          buildGroup(
            `user-${index}`,
            DETECTION_MAX_GROUPS_PER_EVALUATION + 7 - index,
          ),
        );
      }

      installSpies({ groups });

      const risk: Spy = getJestSpyOn(SecurityEntityRiskRecorder, "record");

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({
          shouldCreateAlert: false,
          shouldWriteDetectionFinding: false,
        }),
      );

      expect(riskFindings(risk)).toHaveLength(
        DETECTION_MAX_GROUPS_PER_EVALUATION,
      );
    });

    test("a run that matched nothing adds nothing", async () => {
      installSpies({ groups: [] });

      const risk: Spy = getJestSpyOn(SecurityEntityRiskRecorder, "record");

      await DetectionRuleEvaluator.evaluateRule(buildRule());

      expect(risk).not.toHaveBeenCalled();
    });
  });

  /*
   * A rule's exceptions (DetectionRuleExceptions): what it skips is left out
   * of what its runs read, before anything is counted. A turn reads the due
   * rules' exceptions once, and runs each rule with its own; a setup test
   * reads none.
   */
  describe("a rule's exceptions", () => {
    const RULE_A: ObjectID = new ObjectID(
      "acacacac-acac-4cac-8cac-acacacacac01",
    );
    const RULE_B: ObjectID = new ObjectID(
      "acacacac-acac-4cac-8cac-acacacacac02",
    );

    function exception(data: {
      id: string;
      ruleId: ObjectID;
      kind: DetectionRuleExceptionKind;
      entityType?: SecurityEntityType;
      fieldName?: string;
      value?: string;
      startsAt?: Date;
      endsAt?: Date;
      expiresAt?: Date;
    }): DetectionRuleException {
      const row: DetectionRuleException = new DetectionRuleException();
      row._id = data.id;
      row.projectId = PROJECT_ID;
      row.detectionRuleId = data.ruleId;
      row.kind = data.kind;

      if (data.entityType) {
        row.entityType = data.entityType;
      }

      if (data.fieldName) {
        row.fieldName = data.fieldName;
      }

      if (data.value) {
        row.value = data.value;
      }

      if (data.startsAt) {
        row.startsAt = data.startsAt;
      }

      if (data.endsAt) {
        row.endsAt = data.endsAt;
      }

      if (data.expiresAt) {
        row.expiresAt = data.expiresAt;
      }

      return row;
    }

    function aliceForRuleA(): DetectionRuleException {
      return exception({
        id: "edededed-eded-4ded-8ded-ededededed01",
        ruleId: RULE_A,
        kind: DetectionRuleExceptionKind.Entity,
        entityType: SecurityEntityType.User,
        value: "alice",
      });
    }

    function stubFindAll(rows: Array<DetectionRuleException>): Spy {
      return getJestSpyOn(
        DetectionRuleExceptionService,
        "findAllBy",
      ).mockResolvedValue(rows as never);
    }

    test("a turn reads its due rules' exceptions once, and runs each rule with its own", async () => {
      const now: Date = OneUptimeDate.getCurrentDate();

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        buildRule({ id: RULE_A }),
        buildRule({ id: RULE_B }),
      ] as never);

      const findAll: Spy = stubFindAll([
        aliceForRuleA(),
        // Expired: kept on the list, and skips nothing.
        exception({
          id: "edededed-eded-4ded-8ded-ededededed02",
          ruleId: RULE_A,
          kind: DetectionRuleExceptionKind.Entity,
          entityType: SecurityEntityType.Host,
          value: "web-01",
          expiresAt: OneUptimeDate.addRemoveMinutes(now, -5),
        }),
        exception({
          id: "edededed-eded-4ded-8ded-ededededed03",
          ruleId: RULE_B,
          kind: DetectionRuleExceptionKind.Value,
          fieldName: "processName",
          value: "backup.exe",
        }),
      ]);

      const evaluateRuleSpy: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockResolvedValue({} as never);

      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);

      expect(findAll).toHaveBeenCalledTimes(1);

      const query: JSONObject = (
        findAll.mock.calls[0]![0] as { query: JSONObject }
      ).query;

      expect(query["projectId"]).toBe(PROJECT_ID);
      expect(
        (query["detectionRuleId"] as Includes).values.map(
          (value: unknown): string => {
            return String(value);
          },
        ),
      ).toEqual([RULE_A.toString(), RULE_B.toString()]);

      const exceptionsByRule: Record<string, Array<string>> = {};

      for (const call of evaluateRuleSpy.mock.calls) {
        const rule: DetectionRule = call[0] as DetectionRule;
        const options: { exceptions: Array<DetectionRuleException> } =
          call[1] as { exceptions: Array<DetectionRuleException> };

        exceptionsByRule[rule.id!.toString()] = options.exceptions.map(
          (row: DetectionRuleException): string => {
            return row.value || "";
          },
        );
      }

      expect(exceptionsByRule).toEqual({
        [RULE_A.toString()]: ["alice"],
        [RULE_B.toString()]: ["backup.exe"],
      });
    });

    test("a turn with no rule due reads no exceptions", async () => {
      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        buildRule({
          id: RULE_A,
          lastEvaluatedAt: OneUptimeDate.getCurrentDate(),
          evaluationIntervalInMinutes: 60,
        }),
      ] as never);

      const findAll: Spy = stubFindAll([aliceForRuleA()]);

      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);

      expect(findAll).not.toHaveBeenCalled();
    });

    test("a turn whose exceptions cannot be read runs no rule blind to them", async () => {
      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        buildRule({ id: RULE_A }),
      ] as never);

      getJestSpyOn(
        DetectionRuleExceptionService,
        "findAllBy",
      ).mockRejectedValue(new Error("postgres is away") as never);

      const evaluateRuleSpy: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockResolvedValue({} as never);

      await expect(
        DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID),
      ).rejects.toThrow("postgres is away");

      expect(evaluateRuleSpy).not.toHaveBeenCalled();
    });

    test("a run leaves out what its exceptions skip, ANDed into the rule's own read", async () => {
      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("bob", 3)],
      });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(buildRule({ id: RULE_A }), {
          exceptions: [aliceForRuleA()],
        });

      const whereFragment: Statement = findMatchesArg(spies).whereFragment;

      // The rule's own condition, AND NOT (the exception's match).
      expect(whereFragment.query).toContain(") AND (NOT ((");
      expect(whereFragment.query).toContain("lowerUTF8(principalUser) = ");
      expect(whereFragment.query).toContain("lowerUTF8(targetUser) = ");
      expect(whereFragment.query).toContain("arrayExists(");
      expect(readStatementValues(whereFragment)).toContain("alice");

      expect(result.exceptionsApplied).toBe(1);
      expect(result.matchedGroups).toBe(1);
    });

    test("a run reads its rule's exceptions itself when none are handed over", async () => {
      const findAll: Spy = stubFindAll([aliceForRuleA()]);
      const spies: EvaluationSpies = installSpies({ groups: [] });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(buildRule({ id: RULE_A }));

      expect(findAll).toHaveBeenCalledTimes(1);

      const query: JSONObject = (
        findAll.mock.calls[0]![0] as { query: JSONObject }
      ).query;

      expect(
        (query["detectionRuleId"] as Includes).values.map(
          (value: unknown): string => {
            return String(value);
          },
        ),
      ).toEqual([RULE_A.toString()]);
      expect(findMatchesArg(spies).whereFragment.query).toContain("NOT ((");
      expect(result.exceptionsApplied).toBe(1);
    });

    test("an exception that names an API key by its name still skips the key, now named by its id (#10630)", async () => {
      const keyId: string = "0192f1a0-0000-7000-8000-00000000f001";
      const apiKey: ApiKey = new ApiKey();
      apiKey._id = keyId;
      apiKey.name = "terraform";

      stubFindAll([
        exception({
          id: "edededed-eded-4ded-8ded-ededededed09",
          ruleId: RULE_A,
          kind: DetectionRuleExceptionKind.Entity,
          entityType: SecurityEntityType.User,
          value: "terraform",
        }),
      ]);
      const findKeys: Spy = getJestSpyOn(
        ApiKeyService,
        "findAllBy",
      ).mockResolvedValue([apiKey] as never);
      const spies: EvaluationSpies = installSpies({ groups: [] });

      await DetectionRuleEvaluator.evaluateRule(buildRule({ id: RULE_A }));

      expect(findKeys).toHaveBeenCalledTimes(1);

      const whereFragment: Statement = findMatchesArg(spies).whereFragment;

      // The name, as events stored before #10630 hold it, and the key's principal.
      expect(whereFragment.query).toContain("lowerUTF8(principalUser) = ");
      expect(whereFragment.query).toContain("lowerUTF8(principalUser) IN ");
      expect(readStatementValues(whereFragment)).toContain("terraform");
      expect(readStatementValues(whereFragment)).toContainEqual([
        `api-key:${keyId}`,
      ]);
    });

    test("a rule with no exception reads exactly what it always read", async () => {
      const spies: EvaluationSpies = installSpies({ groups: [] });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(buildRule({ id: RULE_A }), {
          exceptions: [],
        });

      expect(findMatchesArg(spies).whereFragment.query).not.toContain("NOT");
      expect(result.exceptionsApplied).toBe(0);
    });

    test("a setup test reads no exceptions, and none hides the test's events", async () => {
      const findAll: Spy = stubFindAll([aliceForRuleA()]);
      const spies: EvaluationSpies = installSpies({ groups: [] });

      const result: DetectionRuleEvaluationResult =
        await DetectionRuleEvaluator.evaluateRule(buildRule({ id: RULE_A }), {
          exceptions: [aliceForRuleA()],
          setupTest: {
            restrictTo: SQL`productName = ${{
              type: TableColumnType.Text,
              value: "OneUptime setup test",
            }}`,
            startTime: new Date("2026-10-19T11:50:00.000Z"),
            endTime: new Date("2026-10-19T12:01:00.000Z"),
          },
        });

      expect(findAll).not.toHaveBeenCalled();

      const whereFragment: Statement = findMatchesArg(spies).whereFragment;

      expect(whereFragment.query).not.toContain("NOT");
      expect(readStatementValues(whereFragment)).toContain(
        "OneUptime setup test",
      );
      expect(readStatementValues(whereFragment)).not.toContain("alice");
      expect(result.exceptionsApplied).toBe(0);
    });
  });

  /*
   * EXACTLY ONCE (#10489). A run records where it got to only once it has
   * done what its matches ask, so a worker that stops in between leaves the
   * rule where it was. A stretch that found matches is marked on the rule
   * first (evaluatingUntil), so the next run judges exactly that stretch
   * again, and every firing is named by its stretch, its window and its
   * group: its Detection Finding is written under its name, once, and its
   * case detection and its risk are handed the name, which their own sides
   * take once (SecurityCaseIngest, SecurityEntityRiskScore).
   */
  describe("a run judged again after its worker stopped", () => {
    const NOW: Date = new Date("2026-09-18T12:00:30.500Z");
    const LAST_RUN: Date = new Date("2026-09-18T11:50:00.000Z");
    const MARKED_UNTIL: Date = new Date("2026-09-18T11:55:00.000Z");
    // Two minutes behind the clock, on the second.
    const READ_UNTIL: Date = new Date("2026-09-18T11:58:30.000Z");

    function freezeNow(): void {
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        NOW as never,
      );
    }

    // The arrivals each read of a rule that fires on each match judged, in order.
    function judgedStretches(
      spies: EvaluationSpies,
    ): Array<{ after: unknown; until: unknown }> {
      return spies.findDetectionMatches.mock.calls.map(
        (call: Array<unknown>): { after: unknown; until: unknown } => {
          const args: FindDetectionMatchesData =
            call[0] as FindDetectionMatchesData;
          const query: string = args.whereFragment.query;
          const after: RegExpMatchArray | null = query.match(
            /createdAt > \{(p\d+):DateTime\}/,
          );
          const until: RegExpMatchArray | null = query.match(
            /createdAt <= \{(p\d+):DateTime\}/,
          );

          return {
            after: after ? args.whereFragment.query_params[after[1]!] : null,
            until: until ? args.whereFragment.query_params[until[1]!] : null,
          };
        },
      );
    }

    function ruleWrites(spies: EvaluationSpies): Array<JSONObject> {
      return spies.updateOneById.mock.calls.map(
        (call: Array<unknown>): JSONObject => {
          return (call[0] as { data: JSONObject }).data;
        },
      );
    }

    function writtenFindingUids(spies: EvaluationSpies): Array<string> {
      return spies.insertJsonRows.mock.calls
        .flatMap((call: Array<unknown>): Array<JSONObject> => {
          return call[0] as Array<JSONObject>;
        })
        .map((row: JSONObject): string => {
          return String(row["eventUid"]);
        });
    }

    function handedSignals(): Array<SecurityDetectionSignal> {
      return (
        SecurityCaseIngest.recordDetections as unknown as Spy
      ).mock.calls.flatMap((call: Array<unknown>) => {
        return call[0] as Array<SecurityDetectionSignal>;
      });
    }

    function handedRisk(): Array<SecurityRiskFinding> {
      return (
        SecurityEntityRiskRecorder.record as unknown as Spy
      ).mock.calls.flatMap((call: Array<unknown>) => {
        return call[0] as Array<SecurityRiskFinding>;
      });
    }

    test("a firing is named by its stretch, its window and its group, the same every time", () => {
      const stretchStart: Date = LAST_RUN;
      const windowStart: Date = new Date("2026-09-18T11:45:00.000Z");
      const alice: string = getDetectionFiringKey({
        projectId: PROJECT_ID,
        stretchStart,
        groupValue: "alice",
      });

      expect(alice).toBe(
        getDetectionFiringKey({
          projectId: PROJECT_ID,
          stretchStart,
          groupValue: "alice",
        }),
      );
      // The group's fingerprint keyed in the project (#11130).
      expect(alice).toBe(
        `run:${stretchStart.getTime()}:each:${DetectionFingerprint.of({ projectId: PROJECT_ID, kind: DetectionFingerprintKind.DetectionRule, value: "alice" })}`,
      );
      // The name it had before, matched so a firing taken under it is taken.
      expect(
        getDetectionFormerFiringKeys({
          projectId: PROJECT_ID,
          stretchStart,
          groupValue: "alice",
        }),
      ).toEqual([
        `run:${stretchStart.getTime()}:each:${MetricSeriesFingerprint.computeFingerprint({ groupValue: "alice" })}`,
      ]);
      // A group of nothing was never fingerprinted by anything: its name never changed.
      expect(
        getDetectionFormerFiringKeys({
          projectId: PROJECT_ID,
          stretchStart,
          groupValue: "",
        }),
      ).toEqual([]);
      expect(
        getDetectionFiringKey({
          projectId: PROJECT_ID,
          stretchStart,
          groupValue: "",
        }),
      ).toBe(
        `run:${stretchStart.getTime()}:each:${MetricSeriesFingerprint.computeFingerprint({ groupValue: "" })}`,
      );
      // Another project names the same firing otherwise.
      expect(
        getDetectionFiringKey({
          projectId: new ObjectID("22222222-2222-4222-8222-2222222222c9"),
          stretchStart,
          groupValue: "alice",
        }),
      ).not.toBe(alice);
      // Another group, another stretch, a window: another firing.
      expect(
        new Set([
          alice,
          getDetectionFiringKey({
            projectId: PROJECT_ID,
            stretchStart,
            groupValue: "bob",
          }),
          getDetectionFiringKey({
            projectId: PROJECT_ID,
            stretchStart: MARKED_UNTIL,
            groupValue: "alice",
          }),
          getDetectionFiringKey({
            projectId: PROJECT_ID,
            stretchStart,
            windowStart,
            groupValue: "alice",
          }),
          getDetectionOverflowFiringKey({ stretchStart }),
          getDetectionOverflowFiringKey({ stretchStart, windowStart }),
        ]).size,
      ).toBe(6);
      // Short enough to keep a few dozen of on a detection.
      expect(alice.length).toBeLessThan(60);
    });

    test("getStretchToJudgeAgain: the marked stretch, on whole seconds, or none", () => {
      expect(
        getStretchToJudgeAgain({
          lastEvaluatedAt: LAST_RUN,
          evaluatingUntil: new Date(MARKED_UNTIL.getTime() + 400),
        }),
      ).toEqual({ arrivedAfter: LAST_RUN, arrivedUntil: MARKED_UNTIL });
      expect(getStretchToJudgeAgain({ lastEvaluatedAt: LAST_RUN })).toBeNull();
      expect(
        getStretchToJudgeAgain({ evaluatingUntil: MARKED_UNTIL }),
      ).toBeNull();
      // A mark at or before where the rule got to is one a run recorded past.
      expect(
        getStretchToJudgeAgain({
          lastEvaluatedAt: MARKED_UNTIL,
          evaluatingUntil: MARKED_UNTIL,
        }),
      ).toBeNull();
      expect(
        getStretchToJudgeAgain({
          lastEvaluatedAt: MARKED_UNTIL,
          evaluatingUntil: LAST_RUN,
        }),
      ).toBeNull();
    });

    test("a stretch that found matches is marked - where it starts, how far it judged - before any of them does anything", async () => {
      freezeNow();
      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 2)],
        severities: [buildSeverity("0001", "High")],
      });

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({ lastEvaluatedAt: LAST_RUN }),
      );

      const writes: Array<JSONObject> = ruleWrites(spies);

      expect(writes).toHaveLength(2);
      expect(writes[0]).toEqual({
        lastEvaluatedAt: LAST_RUN,
        evaluatingUntil: READ_UNTIL,
      });
      expect(writes[1]!["lastEvaluatedAt"]).toEqual(READ_UNTIL);
      expect(writes[1]!["evaluatingUntil"]).toBeNull();

      // The mark first; its alert, finding, case and risk after it; the record last.
      const markedAt: number = spies.updateOneById.mock.invocationCallOrder[0]!;
      const recordedAt: number =
        spies.updateOneById.mock.invocationCallOrder[1]!;

      for (const effect of [
        spies.alertCreate,
        spies.insertJsonRows,
        SecurityCaseIngest.recordDetections as unknown as Spy,
        SecurityEntityRiskRecorder.record as unknown as Spy,
      ]) {
        expect(effect.mock.invocationCallOrder[0]!).toBeGreaterThan(markedAt);
        expect(effect.mock.invocationCallOrder[0]!).toBeLessThan(recordedAt);
      }
    });

    test("a stretch that found nothing is never marked: it does nothing a second pass could repeat", async () => {
      freezeNow();
      const spies: EvaluationSpies = installSpies({ groups: [] });

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({ lastEvaluatedAt: LAST_RUN }),
      );

      const writes: Array<JSONObject> = ruleWrites(spies);

      expect(writes).toHaveLength(1);
      expect(writes[0]!["lastEvaluatedAt"]).toEqual(READ_UNTIL);
      expect(writes[0]!["evaluatingUntil"]).toBeNull();
    });

    test("each firing's finding, case detection and risk carry its name", async () => {
      freezeNow();
      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 2), buildGroup("bob", 1)],
        severities: [buildSeverity("0001", "High")],
      });

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({ lastEvaluatedAt: LAST_RUN }),
      );

      const aliceKey: string = getDetectionFiringKey({
        projectId: PROJECT_ID,
        stretchStart: LAST_RUN,
        groupValue: "alice",
      });
      const bobKey: string = getDetectionFiringKey({
        projectId: PROJECT_ID,
        stretchStart: LAST_RUN,
        groupValue: "bob",
      });

      expect(writtenFindingUids(spies).sort()).toEqual(
        [
          `detection:${RULE_ID.toString()}:${expectedFingerprint("alice")}:${aliceKey}`,
          `detection:${RULE_ID.toString()}:${expectedFingerprint("bob")}:${bobKey}`,
        ].sort(),
      );

      const signals: Array<SecurityDetectionSignal> = handedSignals();

      expect(
        signals.map((signal: SecurityDetectionSignal): unknown => {
          return [signal.groupValue, signal.firingKey];
        }),
      ).toEqual([
        ["alice", aliceKey],
        ["bob", bobKey],
      ]);
      // Each case detection points at its own finding, under the same name.
      expect(signals[0]!.eventUid).toContain(aliceKey);

      expect(
        handedRisk()
          .map((finding: SecurityRiskFinding): unknown => {
            return finding.firingKey;
          })
          .sort(),
      ).toEqual([aliceKey, bobKey].sort());
    });

    test("a rule left marked is judged again on exactly the marked stretch first, then goes on, and the mark goes", async () => {
      freezeNow();
      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 2)],
        severities: [buildSeverity("0001", "High")],
      });
      getJestSpyOn(SecurityEventService, "findBy").mockResolvedValue(
        [] as never,
      );

      const rule: DetectionRule = buildRule({ lastEvaluatedAt: LAST_RUN });
      rule.evaluatingUntil = MARKED_UNTIL;

      await DetectionRuleEvaluator.evaluateRule(rule);

      // The marked stretch exactly, though the clock moved on; then the rest.
      expect(judgedStretches(spies)).toEqual([
        {
          after: OneUptimeDate.toClickhouseDateTime(LAST_RUN),
          until: OneUptimeDate.toClickhouseDateTime(MARKED_UNTIL),
        },
        {
          after: OneUptimeDate.toClickhouseDateTime(MARKED_UNTIL),
          until: OneUptimeDate.toClickhouseDateTime(READ_UNTIL),
        },
      ]);

      const writes: Array<JSONObject> = ruleWrites(spies);

      // The marked stretch is not marked again; it is recorded, and the mark goes.
      expect(writes[0]).toMatchObject({
        lastEvaluatedAt: MARKED_UNTIL,
        evaluatingUntil: null,
      });
      // The stretch after it is a new one: marked, then recorded.
      expect(writes[1]).toEqual({
        lastEvaluatedAt: MARKED_UNTIL,
        evaluatingUntil: READ_UNTIL,
      });
      expect(writes[2]).toMatchObject({
        lastEvaluatedAt: READ_UNTIL,
        evaluatingUntil: null,
      });

      // The marked stretch's firing has the name its first pass gave it.
      expect(handedSignals()[0]!.firingKey).toBe(
        getDetectionFiringKey({
          projectId: PROJECT_ID,
          stretchStart: LAST_RUN,
          groupValue: "alice",
        }),
      );
      expect(handedSignals()[1]!.firingKey).toBe(
        getDetectionFiringKey({
          projectId: PROJECT_ID,
          stretchStart: MARKED_UNTIL,
          groupValue: "alice",
        }),
      );
    });

    test("judged again, a stretch looks for the findings its first pass wrote and writes only the ones it does not find", async () => {
      freezeNow();
      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 2), buildGroup("bob", 1)],
        severities: [buildSeverity("0001", "High")],
      });
      const aliceUid: string = `detection:${RULE_ID.toString()}:${expectedFingerprint("alice")}:${getDetectionFiringKey({ projectId: PROJECT_ID, stretchStart: LAST_RUN, groupValue: "alice" })}`;
      const lookedFor: Spy = getJestSpyOn(
        SecurityEventService,
        "findBy",
      ).mockImplementation((async () => {
        const written: SecurityEvent = new SecurityEvent();
        written.eventUid = aliceUid;
        return [written];
      }) as never);

      const rule: DetectionRule = buildRule({
        lastEvaluatedAt: LAST_RUN,
        evaluationIntervalInMinutes: 5,
      });
      rule.evaluatingUntil = MARKED_UNTIL;
      // Nothing more arrives after the marked stretch.
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        new Date(MARKED_UNTIL.getTime() + 2 * 60 * 1000) as never,
      );

      await DetectionRuleEvaluator.evaluateRule(rule);

      // One read for the stretch's findings, by their names, from where it started.
      expect(lookedFor).toHaveBeenCalledTimes(1);
      const query: JSONObject = (
        lookedFor.mock.calls[0]![0] as { query: JSONObject }
      ).query;
      expect((query["eventUid"] as Includes).values).toContain(aliceUid);
      expect(query["projectId"]).toEqual(PROJECT_ID);

      // Alice's finding was written by the first pass: only Bob's is.
      expect(writtenFindingUids(spies)).toEqual([
        `detection:${RULE_ID.toString()}:${expectedFingerprint("bob")}:${getDetectionFiringKey({ projectId: PROJECT_ID, stretchStart: LAST_RUN, groupValue: "bob" })}`,
      ]);
      // Alice's case detection still points at it.
      expect(
        handedSignals().find((signal: SecurityDetectionSignal): boolean => {
          return signal.groupValue === "alice";
        })!.eventUid,
      ).toBe(aliceUid);
    });

    test("judged again across #11130, a finding its first pass wrote under the unkeyed id is found, never written twice, and its case detection points at it", async () => {
      freezeNow();
      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 2), buildGroup("bob", 1)],
        severities: [buildSeverity("0001", "High")],
      });
      const formerFiringKey: string = getDetectionFormerFiringKeys({
        projectId: PROJECT_ID,
        stretchStart: LAST_RUN,
        groupValue: "alice",
      })[0]!;
      const formerAliceUid: string = `detection:${RULE_ID.toString()}:${legacyFingerprint("alice")}:${formerFiringKey}`;
      const lookedFor: Spy = getJestSpyOn(
        SecurityEventService,
        "findBy",
      ).mockImplementation((async () => {
        const written: SecurityEvent = new SecurityEvent();
        written.eventUid = formerAliceUid;
        return [written];
      }) as never);

      const rule: DetectionRule = buildRule({
        lastEvaluatedAt: LAST_RUN,
        evaluationIntervalInMinutes: 5,
      });
      rule.evaluatingUntil = MARKED_UNTIL;
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        new Date(MARKED_UNTIL.getTime() + 2 * 60 * 1000) as never,
      );

      await DetectionRuleEvaluator.evaluateRule(rule);

      // Looked for under both names.
      const query: JSONObject = (
        lookedFor.mock.calls[0]![0] as { query: JSONObject }
      ).query;
      expect((query["eventUid"] as Includes).values).toEqual(
        expect.arrayContaining([
          formerAliceUid,
          `detection:${RULE_ID.toString()}:${expectedFingerprint("alice")}:${getDetectionFiringKey({ projectId: PROJECT_ID, stretchStart: LAST_RUN, groupValue: "alice" })}`,
        ]),
      );
      // Only Bob's finding is written, under the keyed id.
      expect(writtenFindingUids(spies)).toEqual([
        `detection:${RULE_ID.toString()}:${expectedFingerprint("bob")}:${getDetectionFiringKey({ projectId: PROJECT_ID, stretchStart: LAST_RUN, groupValue: "bob" })}`,
      ]);

      const alice: SecurityDetectionSignal = handedSignals().find(
        (signal: SecurityDetectionSignal): boolean => {
          return signal.groupValue === "alice";
        },
      )!;

      expect(alice.eventUid).toBe(formerAliceUid);
      // Its case detection is matched by both fingerprints and both firing names.
      expect(alice.fingerprint).toBe(expectedFingerprint("alice"));
      expect(alice.formerFingerprints).toEqual([legacyFingerprint("alice")]);
      expect(alice.formerFiringKeys).toEqual([formerFiringKey]);
    });

    test("a first pass never looks for findings: its firings are new", async () => {
      freezeNow();
      installSpies({
        groups: [buildGroup("alice", 2)],
        severities: [buildSeverity("0001", "High")],
      });
      const lookedFor: Spy = getJestSpyOn(SecurityEventService, "findBy");

      await DetectionRuleEvaluator.evaluateRule(
        buildRule({ lastEvaluatedAt: LAST_RUN }),
      );

      expect(lookedFor).not.toHaveBeenCalled();
    });

    test("a rule that counts names each firing by its window too, and its marked stretch reads its windows again over exactly that stretch", async () => {
      freezeNow();
      const windowStart: Date = new Date("2026-09-18T11:50:00.000Z");
      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 5)],
        severities: [buildSeverity("0001", "High")],
        windows: [
          arrivalWindow(windowStart, new Date(LAST_RUN.getTime() + 60000)),
        ],
      });
      getJestSpyOn(SecurityEventService, "findBy").mockResolvedValue(
        [] as never,
      );

      const rule: DetectionRule = buildRule({
        lastEvaluatedAt: LAST_RUN,
        matchCountThreshold: 5,
      });
      rule.evaluatingUntil = MARKED_UNTIL;

      await DetectionRuleEvaluator.evaluateRule(rule);

      const windowReads: Array<{ arrivedAfter: Date; arrivedUntil: Date }> =
        spies.findDetectionArrivalWindows.mock.calls.map(
          (call: Array<unknown>) => {
            return call[0] as { arrivedAfter: Date; arrivedUntil: Date };
          },
        );

      expect(windowReads[0]!.arrivedAfter).toEqual(LAST_RUN);
      expect(windowReads[0]!.arrivedUntil).toEqual(MARKED_UNTIL);
      expect(handedSignals()[0]!.firingKey).toBe(
        getDetectionFiringKey({
          projectId: PROJECT_ID,
          stretchStart: LAST_RUN,
          windowStart,
          groupValue: "alice",
        }),
      );
    });

    test("a setup test names no firing and marks nothing", async () => {
      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 2)],
      });

      await DetectionRuleEvaluator.evaluateRule(buildRule(), {
        setupTest: {
          restrictTo: SQL`1`,
          startTime: new Date("2026-09-18T11:00:00.000Z"),
          endTime: new Date("2026-09-18T12:00:00.000Z"),
        },
      });

      expect(ruleWrites(spies)).toHaveLength(0);
      expect(
        handedSignals().every((signal: SecurityDetectionSignal): boolean => {
          return signal.firingKey === undefined;
        }),
      ).toBe(true);
    });

    test("a real-time run names no firing: a write's events are judged once as they arrive", async () => {
      const spies: EvaluationSpies = installSpies({
        groups: [buildGroup("alice", 2)],
        severities: [buildSeverity("0001", "High")],
      });

      await DetectionRuleEvaluator.evaluateRealTime(buildRule(), {
        restrictTo: SQL`1`,
        startTime: new Date("2026-09-18T11:00:00.000Z"),
        endTime: new Date("2026-09-18T12:00:00.000Z"),
        candidates: [
          {
            id: "0192f1a0-0000-7000-8000-000000000001",
            time: "2026-09-18T11:30:00.000Z",
          } as never,
        ],
      });

      expect(
        ruleWrites(spies).some((data: JSONObject): boolean => {
          return data["evaluatingUntil"] !== undefined;
        }),
      ).toBe(false);
      expect(handedSignals()[0]!.firingKey).toBeUndefined();
      expect(
        writtenFindingUids(spies)[0]!.endsWith(
          getDetectionFiringKey({
            projectId: PROJECT_ID,
            stretchStart: new Date("2026-09-18T11:00:00.000Z"),
            groupValue: "alice",
          }),
        ),
      ).toBe(false);
    });
  });

  /*
   * BACKING OFF (#10490). A rule whose run fails stays where it was, so the
   * next run judges the same events and nothing is lost (#10337) - but it
   * was then tried every minute, and each try read a longer stretch. Now it
   * says when it failed (lastFailedAt) and is tried again at its next
   * interval, or within the hour when its interval is longer; and the run
   * that works judges everything since its last good run, however long it
   * failed, a day at a time, so a failure never skips an event.
   */
  describe("a rule whose runs keep failing", () => {
    const FAILED_AT: Date = new Date("2026-09-18T10:00:00.000Z");
    const MINUTE: number = 60 * 1000;
    const DELAY: number = DETECTION_EVALUATION_DELAY_IN_SECONDS * 1000;

    test("is tried again at its next interval, or within the hour when that is longer", () => {
      expect(DETECTION_RETRY_AFTER_FAILURE_IN_MINUTES).toBe(60);

      for (const [interval, minutes] of [
        [1, 1],
        [5, 5],
        [30, 30],
        [60, 60],
        [120, 60],
        [1440, 60],
      ] as Array<[number, number]>) {
        expect(
          getDetectionRetryAt({
            lastFailedAt: FAILED_AT,
            evaluationIntervalInMinutes: interval,
          }),
        ).toEqual(new Date(FAILED_AT.getTime() + minutes * MINUTE));
      }

      // A rule whose last run worked has no retry.
      expect(
        getDetectionRetryAt({ evaluationIntervalInMinutes: 60 }),
      ).toBeNull();
      expect(
        getDetectionRetryAt({ lastFailedAt: new Date("never") }),
      ).toBeNull();
    });

    test("is due no sooner than its retry, on the clock rules are due by", () => {
      // Its last good run a day and an hour before: due by its interval an hour ago, and it failed.
      const lastEvaluatedAt: Date = new Date(
        FAILED_AT.getTime() - 25 * 60 * MINUTE,
      );

      // Its interval passed long ago; the retry, an hour after it failed, is what it waits for.
      expect(
        getDetectionRuleDueTime({
          lastEvaluatedAt,
          lastFailedAt: FAILED_AT,
          evaluationIntervalInMinutes: 1440,
        }),
      ).toBe(FAILED_AT.getTime() + 60 * MINUTE - DELAY);

      // A one-minute rule is tried every minute still.
      expect(
        getDetectionRuleDueTime({
          lastEvaluatedAt,
          lastFailedAt: FAILED_AT,
          evaluationIntervalInMinutes: 1,
        }),
      ).toBe(FAILED_AT.getTime() + MINUTE - DELAY);

      // A rule whose last run worked is due one interval after it, as always.
      expect(
        getDetectionRuleDueTime({
          lastEvaluatedAt,
          evaluationIntervalInMinutes: 30,
        }),
      ).toBe(lastEvaluatedAt.getTime() + 30 * MINUTE);
      expect(getDetectionRuleDueTime({})).toBe(0);

      // Its next interval, when that comes after the retry.
      const justRan: Date = new Date(FAILED_AT.getTime() - MINUTE);

      expect(
        getDetectionRuleDueTime({
          lastEvaluatedAt: justRan,
          lastFailedAt: FAILED_AT,
          evaluationIntervalInMinutes: 90,
        }),
      ).toBe(justRan.getTime() + 90 * MINUTE);
    });

    test("is catching up while its failures are recent: within the day it is tried at least hourly", () => {
      expect(
        isCatchingUpAfterFailures({
          now: new Date(FAILED_AT.getTime() + 30 * MINUTE),
          lastFailedAt: FAILED_AT,
        }),
      ).toBe(true);
      expect(
        isCatchingUpAfterFailures({
          now: new Date(
            FAILED_AT.getTime() + DETECTION_MAX_LOOKBACK_IN_MINUTES * MINUTE,
          ),
          lastFailedAt: FAILED_AT,
        }),
      ).toBe(true);
      // Failed days ago and not tried since: a rule that was off, or workers that were down.
      expect(
        isCatchingUpAfterFailures({
          now: new Date(
            FAILED_AT.getTime() +
              (DETECTION_MAX_LOOKBACK_IN_MINUTES + 1) * MINUTE,
          ),
          lastFailedAt: FAILED_AT,
        }),
      ).toBe(false);
      expect(isCatchingUpAfterFailures({ now: FAILED_AT })).toBe(false);
      expect(
        isCatchingUpAfterFailures({
          now: FAILED_AT,
          lastFailedAt: new Date(FAILED_AT.getTime() + MINUTE),
        }),
      ).toBe(false);
    });

    test("catching up, it judges everything since its last good run, past the day a rule otherwise reads back", () => {
      const now: Date = new Date(FAILED_AT.getTime() + 10 * MINUTE);
      const lastGoodRun: Date = new Date(now.getTime() - 3 * 24 * 60 * MINUTE);

      expect(
        getScheduledArrivalRange({
          now,
          lastEvaluatedAt: lastGoodRun,
          evaluationIntervalInMinutes: 60,
          lastFailedAt: FAILED_AT,
        }).arrivedAfter,
      ).toEqual(lastGoodRun);

      // A failure from before it was turned off: a day back at most, as before.
      expect(
        getScheduledArrivalRange({
          now,
          lastEvaluatedAt: lastGoodRun,
          evaluationIntervalInMinutes: 60,
          lastFailedAt: new Date(now.getTime() - 2 * 24 * 60 * MINUTE),
        }).arrivedAfter,
      ).toEqual(
        new Date(
          Math.floor((now.getTime() - DELAY) / 1000) * 1000 -
            DETECTION_MAX_LOOKBACK_IN_MINUTES * MINUTE,
        ),
      );
    });

    test("getNextStretch: a day of arrivals at most", () => {
      const start: Date = new Date("2026-09-15T10:00:00.000Z");
      const end: Date = new Date("2026-09-18T11:30:00.000Z");

      expect(getNextStretch(start, end)).toEqual({
        arrivedAfter: start,
        arrivedUntil: new Date(
          start.getTime() + DETECTION_MAX_LOOKBACK_IN_MINUTES * MINUTE,
        ),
      });

      const near: Date = new Date(start.getTime() + 5 * MINUTE);

      expect(getNextStretch(start, near)).toEqual({
        arrivedAfter: start,
        arrivedUntil: near,
      });
    });

    test("a run that fails says when, beside why, and leaves the rule where it was", async () => {
      const now: Date = new Date("2026-09-18T12:00:30.500Z");
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        now as never,
      );
      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        buildRule({ lastEvaluatedAt: new Date("2026-09-18T11:00:00.000Z") }),
      ] as never);

      const spies: EvaluationSpies = installSpies();
      spies.findDetectionMatches.mockRejectedValue(
        new Error("Timeout exceeded") as never,
      );

      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);

      const written: JSONObject = (
        spies.updateOneById.mock.calls[0]?.[0] as { data: JSONObject }
      ).data;

      expect(written["lastError"]).toBe("Timeout exceeded");
      expect(written["lastFailedAt"]).toEqual(now);
      expect(
        Object.prototype.hasOwnProperty.call(written, "lastEvaluatedAt"),
      ).toBe(false);
    });

    test("a run that works clears it: the rule is due on its interval again", async () => {
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        new Date("2026-09-18T12:00:30.500Z") as never,
      );
      const spies: EvaluationSpies = installSpies({ groups: [] });
      const rule: DetectionRule = buildRule({
        lastEvaluatedAt: new Date("2026-09-18T11:00:00.000Z"),
      });
      rule.lastFailedAt = new Date("2026-09-18T11:30:00.000Z");

      await DetectionRuleEvaluator.evaluateRule(rule);

      const recorded: JSONObject = (
        spies.updateOneById.mock.calls[0]?.[0] as { data: JSONObject }
      ).data;

      expect(recorded["lastFailedAt"]).toBeNull();
      expect(recorded["lastError"]).toBeNull();
    });

    test("a turn leaves a failing rule alone until its retry, then runs it", async () => {
      const failedAt: Date = new Date("2026-09-18T11:00:00.000Z");
      const rule: DetectionRule = buildRule({
        // Its last good run more than a day before: its interval came due, and it failed.
        lastEvaluatedAt: new Date("2026-09-17T08:00:00.000Z"),
        evaluationIntervalInMinutes: 1440,
      });
      rule.lastFailedAt = failedAt;

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        rule,
      ] as never);
      const evaluateRule: Spy = getJestSpyOn(
        DetectionRuleEvaluator,
        "evaluateRule",
      ).mockResolvedValue({ ruleId: RULE_ID.toString() } as never);
      const clock: Spy = getJestSpyOn(OneUptimeDate, "getCurrentDate");

      // Half an hour after it failed: not yet, though it used to be tried every minute.
      clock.mockReturnValue(
        new Date(failedAt.getTime() + 30 * MINUTE) as never,
      );
      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);
      expect(evaluateRule).not.toHaveBeenCalled();

      // An hour after it failed: tried again.
      clock.mockReturnValue(
        new Date(failedAt.getTime() + 60 * MINUTE) as never,
      );
      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);
      expect(evaluateRule).toHaveBeenCalledTimes(1);
    });

    /*
     * The cron's statement holds the retry too: Postgres answers "not yet"
     * half an hour after the failure and "due" an hour after it, as
     * getDetectionRuleDueTime does (SecurityProjectReadsPostgres.test.ts).
     */
    test("the cron asks for a failing rule only once its retry is due", async () => {
      const failedAt: Date = new Date("2026-09-18T11:00:00.000Z");
      const reads: AnsweredProjectReads = answerProjectReads(
        DetectionRuleService,
        [],
      );
      getJestSpyOn(SecurityProjectWork, "enqueueProjects").mockResolvedValue(
        0 as never,
      );
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        new Date(failedAt.getTime() + 30 * MINUTE) as never,
      );

      await DetectionRuleEvaluator.enqueueProjectsWithDueRules();

      expect(reads.statements[0]!.sql).toContain(
        `"lastFailedAt" + LEAST(GREATEST(1, COALESCE(NULLIF("evaluationIntervalInMinutes", 0), 1)), $2::integer) * interval '1 minute' - $3::integer * interval '1 second'`,
      );
      expect(reads.statements[0]!.params).toEqual([
        new Date(
          failedAt.getTime() +
            30 * MINUTE -
            DETECTION_EVALUATION_DELAY_IN_SECONDS * 1000,
        ).toISOString(),
        DETECTION_RETRY_AFTER_FAILURE_IN_MINUTES,
        DETECTION_EVALUATION_DELAY_IN_SECONDS,
      ]);
    });

    test("catching up after days of failures, a run judges them a day at a time and records each", async () => {
      const now: Date = new Date("2026-09-18T12:00:30.500Z");
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        now as never,
      );
      const spies: EvaluationSpies = installSpies({ groups: [] });
      const lastGoodRun: Date = new Date("2026-09-15T23:00:00.000Z");
      const rule: DetectionRule = buildRule({
        lastEvaluatedAt: lastGoodRun,
        evaluationIntervalInMinutes: 60,
      });
      rule.lastFailedAt = new Date(now.getTime() - 61 * MINUTE);

      await DetectionRuleEvaluator.evaluateRule(rule);

      const cursors: Array<unknown> = spies.updateOneById.mock.calls.map(
        (call: Array<unknown>): unknown => {
          return (call[0] as { data: JSONObject }).data["lastEvaluatedAt"];
        },
      );

      expect(cursors).toEqual([
        new Date("2026-09-16T23:00:00.000Z"),
        new Date("2026-09-17T23:00:00.000Z"),
        new Date("2026-09-18T11:58:30.000Z"),
      ]);
    });

    test("a turn reads its rules' exceptions back to the oldest stretch one of them catches up from", async () => {
      const now: Date = new Date("2026-09-18T12:00:30.500Z");
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        now as never,
      );
      const lastGoodRun: Date = new Date("2026-09-15T23:00:00.000Z");
      const rule: DetectionRule = buildRule({
        lastEvaluatedAt: lastGoodRun,
        evaluationIntervalInMinutes: 60,
      });
      rule.lastFailedAt = new Date(now.getTime() - 61 * MINUTE);

      getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
        rule,
      ] as never);
      installSpies({ groups: [] });
      const loadForProject: Spy = getJestSpyOn(
        DetectionRuleExceptions,
        "loadForProject",
      ).mockResolvedValue(new Map() as never);

      await DetectionRuleEvaluator.evaluateDueRulesForProject(PROJECT_ID);

      const read: { from: Date } = loadForProject.mock.calls[0]?.[0] as {
        from: Date;
      };

      // A day before the first arrival it judges: the events it judges may have happened then.
      expect(read.from).toEqual(
        getArrivalEventTimeBounds({
          arrivedAfter: lastGoodRun,
          arrivedUntil: now,
        }).happenedAfter,
      );
    });
  });
});
