import {
  ALERT_STATE_IDS,
  INCIDENT_STATE_IDS,
} from "../TestingUtils/Services/ProjectStatesHelper";
import WorkspaceSummaryWindowWorld, {
  idOf,
  micros,
  Named,
  OTHER_PROJECT_ID,
} from "./WorkspaceSummaryWindowWorld";

/*
 * A month of a project's incidents, alerts and episodes for a workspace
 * summary (#12328): severities and states in a mix, acknowledged and
 * resolved by people (or by no one), labels, monitors with labels of their
 * own, owners and linked hosts - and records created in the same
 * millisecond, and the very same microsecond, which a summary read a page
 * at a time must neither lose nor read twice. One record before the window
 * and one of another project, which no summary counts.
 */

export const CRITICAL: Named = { id: idOf(9001), name: "Critical" };
export const MAJOR: Named = { id: idOf(9002), name: "Major" };
export const MINOR: Named = { id: idOf(9003), name: "Minor" };

export const LABEL_ONE: string = idOf(9101);
export const LABEL_TWO: string = idOf(9102);
export const MONITOR_LABEL_ONE: string = idOf(9111);
export const MONITOR_LABEL_TWO: string = idOf(9112);

export const CHECKOUT: Named = { id: idOf(9201), name: "Checkout API" };
export const PAYMENTS: Named = { id: idOf(9202), name: "Payments" };
export const SEARCH: Named = { id: idOf(9203), name: "Search" };

export const WEB_HOST: Named = { id: idOf(9301), name: "web-01" };
export const DB_HOST: Named = { id: idOf(9302), name: "db-01" };
// A host named as a monitor is: its name is printed once.
export const SEARCH_HOST: Named = { id: idOf(9303), name: "Search" };

export const ADA: string = idOf(9401);
export const BO: string = idOf(9402);

function minutesAfter(microsecond: number, minutes: number): Date {
  return new Date(Math.floor(microsecond / 1000) + minutes * 60 * 1000);
}

export function fillWorld(world: WorkspaceSummaryWindowWorld): void {
  world.monitorLabelIds.set(CHECKOUT.id, [MONITOR_LABEL_ONE]);
  world.monitorLabelIds.set(PAYMENTS.id, []);
  world.monitorLabelIds.set(SEARCH.id, [MONITOR_LABEL_TWO]);

  const I: typeof INCIDENT_STATE_IDS = INCIDENT_STATE_IDS;

  // Three incidents in one millisecond; two of them in one microsecond.
  const tie: number = micros("2026-11-20T10:00:00.000Z");

  world.incidents = [
    {
      id: idOf(101),
      createdAtMicros: tie + 100,
      title: "Checkout errors",
      description: "Card payments fail",
      number: 101,
      severity: CRITICAL,
      stateId: I.resolved,
      declaredAt: minutesAfter(tie, -2),
      labelIds: [LABEL_ONE],
      monitors: [CHECKOUT],
      hosts: [WEB_HOST],
      ownerIds: [ADA],
    },
    {
      id: idOf(102),
      createdAtMicros: tie + 900,
      title: "Search slow",
      number: 102,
      severity: MINOR,
      stateId: I.created,
      monitors: [SEARCH],
    },
    {
      id: idOf(103),
      createdAtMicros: tie + 900,
      title: "Payments timeouts",
      number: 103,
      severity: CRITICAL,
      stateId: I.acknowledged,
      monitors: [PAYMENTS],
      ownerIds: [BO],
    },
    {
      id: idOf(104),
      createdAtMicros: micros("2026-11-18T08:30:00.000Z", 250),
      title: "Payments and search down",
      number: 104,
      severity: MAJOR,
      stateId: I.acknowledged,
      labelIds: [LABEL_TWO],
      monitors: [PAYMENTS, SEARCH],
      hosts: [SEARCH_HOST],
      ownerIds: [BO],
    },
    {
      id: idOf(105),
      createdAtMicros: micros("2026-11-15T23:59:59.999Z", 999),
      title: "Search errors",
      number: 105,
      severity: MINOR,
      stateId: I.created,
      monitors: [SEARCH],
    },
    {
      id: idOf(106),
      createdAtMicros: micros("2026-11-10T06:00:00.000Z"),
      title: "Disk full",
      number: 106,
      stateId: I.closed,
    },
    {
      id: idOf(107),
      createdAtMicros: micros("2026-11-02T12:00:00.000Z", 1),
      title: "Database failover",
      number: 107,
      severity: MAJOR,
      stateId: I.resolved,
      hosts: [DB_HOST, WEB_HOST],
      ownerIds: [ADA],
    },
    // Before the window.
    {
      id: idOf(108),
      createdAtMicros: micros("2026-10-31T23:59:59.999Z", 999),
      title: "Last month",
      number: 108,
      severity: CRITICAL,
      stateId: I.resolved,
    },
    // Another project's.
    {
      id: idOf(109),
      projectId: OTHER_PROJECT_ID,
      createdAtMicros: micros("2026-11-12T00:00:00.000Z"),
      title: "Elsewhere",
      number: 109,
      severity: CRITICAL,
      stateId: I.created,
    },
  ];

  world.incidentTimeline = [
    { recordId: idOf(101), stateId: I.created, at: minutesAfter(tie, 0) },
    {
      recordId: idOf(101),
      stateId: I.acknowledged,
      at: minutesAfter(tie, 5),
      byName: "Ada Lovelace",
    },
    {
      recordId: idOf(101),
      stateId: I.resolved,
      at: minutesAfter(tie, 95),
      byName: "Bo Diddley",
    },
    { recordId: idOf(102), stateId: I.created, at: minutesAfter(tie, 0) },
    { recordId: idOf(103), stateId: I.created, at: minutesAfter(tie, 0) },
    {
      recordId: idOf(103),
      stateId: I.acknowledged,
      at: minutesAfter(tie, 12),
      byEmail: "oncall@example.com",
    },
    {
      recordId: idOf(104),
      stateId: I.created,
      at: minutesAfter(micros("2026-11-18T08:30:00.000Z"), 0),
    },
    {
      recordId: idOf(104),
      stateId: I.acknowledged,
      at: minutesAfter(micros("2026-11-18T08:30:00.000Z"), 61),
      byName: "Bo Diddley",
    },
    {
      recordId: idOf(105),
      stateId: I.created,
      at: minutesAfter(micros("2026-11-15T23:59:59.999Z"), 0),
    },
    {
      recordId: idOf(106),
      stateId: I.created,
      at: minutesAfter(micros("2026-11-10T06:00:00.000Z"), 0),
    },
    // Closed without being acknowledged first: acknowledged as it closed.
    {
      recordId: idOf(106),
      stateId: I.closed,
      at: minutesAfter(micros("2026-11-10T06:00:00.000Z"), 3 * 60 + 7),
      byName: "Cy Twombly",
    },
    {
      recordId: idOf(107),
      stateId: I.created,
      at: minutesAfter(micros("2026-11-02T12:00:00.000Z"), 0),
    },
    {
      recordId: idOf(107),
      stateId: I.resolved,
      at: minutesAfter(micros("2026-11-02T12:00:00.000Z"), 2 * 24 * 60 + 30),
      byName: "Ada Lovelace",
    },
  ];

  const A: typeof ALERT_STATE_IDS = ALERT_STATE_IDS;
  const alertTie: number = micros("2026-11-21T07:15:30.500Z");

  world.alerts = [
    {
      id: idOf(201),
      createdAtMicros: alertTie,
      title: "CPU high",
      number: 201,
      severity: MAJOR,
      stateId: A.resolved,
      labelIds: [LABEL_ONE],
      monitors: [CHECKOUT],
      hosts: [WEB_HOST],
      ownerIds: [ADA],
    },
    {
      id: idOf(202),
      createdAtMicros: alertTie,
      title: "Memory high",
      number: 202,
      severity: MAJOR,
      stateId: A.created,
      monitors: [CHECKOUT],
    },
    {
      id: idOf(203),
      createdAtMicros: alertTie + 1,
      title: "Latency high",
      number: 203,
      severity: CRITICAL,
      stateId: A.acknowledged,
      monitors: [SEARCH],
      ownerIds: [BO],
    },
    {
      id: idOf(204),
      createdAtMicros: micros("2026-11-11T11:11:11.111Z", 111),
      title: "Queue backlog",
      number: 204,
      stateId: A.closed,
      monitors: [PAYMENTS],
      hosts: [DB_HOST],
    },
    {
      id: idOf(205),
      createdAtMicros: micros("2026-11-03T00:00:00.000Z"),
      title: "Certificate expiring",
      number: 205,
      severity: MINOR,
      stateId: A.created,
      labelIds: [LABEL_TWO],
    },
    {
      id: idOf(206),
      createdAtMicros: micros("2026-10-15T00:00:00.000Z"),
      title: "Old alert",
      number: 206,
      severity: CRITICAL,
      stateId: A.resolved,
    },
  ];

  world.alertTimeline = [
    { recordId: idOf(201), stateId: A.created, at: minutesAfter(alertTie, 0) },
    {
      recordId: idOf(201),
      stateId: A.acknowledged,
      at: minutesAfter(alertTie, 3),
      byName: "Ada Lovelace",
    },
    {
      recordId: idOf(201),
      stateId: A.resolved,
      at: minutesAfter(alertTie, 20),
      byName: "Ada Lovelace",
    },
    { recordId: idOf(202), stateId: A.created, at: minutesAfter(alertTie, 0) },
    { recordId: idOf(203), stateId: A.created, at: minutesAfter(alertTie, 0) },
    {
      recordId: idOf(203),
      stateId: A.acknowledged,
      at: minutesAfter(alertTie, 1),
      byName: "Bo Diddley",
    },
    {
      recordId: idOf(204),
      stateId: A.created,
      at: minutesAfter(micros("2026-11-11T11:11:11.111Z"), 0),
    },
    {
      recordId: idOf(204),
      stateId: A.closed,
      at: minutesAfter(micros("2026-11-11T11:11:11.111Z"), 47),
    },
  ];

  world.incidentEpisodes = [
    {
      id: idOf(301),
      createdAtMicros: micros("2026-11-19T01:00:00.000Z", 5),
      title: "Checkout outage",
      severity: CRITICAL,
      stateId: I.resolved,
      resolvedAt: new Date("2026-11-19T03:30:00.000Z"),
      labelIds: [LABEL_ONE],
      ownerIds: [ADA],
    },
    {
      id: idOf(302),
      createdAtMicros: micros("2026-11-19T01:00:00.000Z", 5),
      title: "Search degradation",
      severity: MINOR,
      stateId: I.created,
    },
    {
      id: idOf(303),
      createdAtMicros: micros("2026-11-04T09:00:00.000Z"),
      title: "Payments incidents",
      severity: MAJOR,
      stateId: I.closed,
      resolvedAt: new Date("2026-11-05T09:10:00.000Z"),
    },
  ];

  world.alertEpisodes = [
    {
      id: idOf(401),
      createdAtMicros: micros("2026-11-22T22:22:22.222Z"),
      title: "CPU storm",
      severity: MAJOR,
      stateId: A.acknowledged,
      labelIds: [LABEL_TWO],
    },
    {
      id: idOf(402),
      createdAtMicros: micros("2026-11-12T00:00:00.000Z", 7),
      title: "Disk alerts",
      stateId: A.resolved,
      resolvedAt: new Date("2026-11-12T00:45:00.000Z"),
      ownerIds: [BO],
    },
    {
      id: idOf(403),
      createdAtMicros: micros("2026-11-12T00:00:00.000Z", 7),
      title: "Network alerts",
      severity: CRITICAL,
      stateId: A.resolved,
      resolvedAt: new Date("2026-11-12T00:05:00.000Z"),
    },
  ];
}
