import { describe, expect, test } from "@jest/globals";
import { selectUrgentItems, type HomeUrgentItem } from "./useHomeUrgentItems";
import type {
  AlertItem,
  AlertState,
  IncidentItem,
  IncidentState,
} from "../api/types";

const INCIDENT_STATES: IncidentState[] = [
  {
    _id: "inc-created",
    name: "Created",
    color: { r: 239, g: 68, b: 68 },
    order: 1,
    isCreatedState: true,
    isAcknowledgedState: false,
    isResolvedState: false,
  },
  {
    _id: "inc-acked",
    name: "Acknowledged",
    color: { r: 245, g: 158, b: 11 },
    order: 2,
    isCreatedState: false,
    isAcknowledgedState: true,
    isResolvedState: false,
  },
  {
    _id: "inc-resolved",
    name: "Resolved",
    color: { r: 16, g: 185, b: 129 },
    order: 3,
    isCreatedState: false,
    isAcknowledgedState: false,
    isResolvedState: true,
  },
];

const ALERT_STATES: AlertState[] = [
  {
    _id: "alert-created",
    name: "Triggered",
    color: { r: 239, g: 68, b: 68 },
    order: 1,
    isCreatedState: true,
    isAcknowledgedState: false,
    isResolvedState: false,
  },
  {
    _id: "alert-resolved",
    name: "Resolved",
    color: { r: 16, g: 185, b: 129 },
    order: 2,
    isCreatedState: false,
    isAcknowledgedState: false,
    isResolvedState: true,
  },
];

function makeIncident(overrides: {
  _id: string;
  title: string;
  stateId: string;
  stateName?: string;
  severityName?: string;
  createdAt?: string;
  number?: number;
}): IncidentItem {
  return {
    _id: overrides._id,
    title: overrides.title,
    incidentNumber: overrides.number ?? 1,
    incidentNumberWithPrefix: `INC-${overrides.number ?? 1}`,
    description: "",
    declaredAt: overrides.createdAt ?? "2026-03-03T11:00:00.000Z",
    createdAt: overrides.createdAt ?? "2026-03-03T11:00:00.000Z",
    currentIncidentState: {
      _id: overrides.stateId,
      name: overrides.stateName ?? "Created",
      color: { r: 239, g: 68, b: 68 },
    },
    incidentSeverity: {
      _id: "sev-1",
      name: overrides.severityName ?? "Critical",
      color: { r: 180, g: 35, b: 24 },
    },
    monitors: [],
    projectId: "proj-1",
  };
}

function makeAlert(overrides: {
  _id: string;
  title: string;
  stateId: string;
  severityName?: string;
  createdAt?: string;
}): AlertItem {
  return {
    _id: overrides._id,
    title: overrides.title,
    alertNumber: 7,
    alertNumberWithPrefix: "ALT-7",
    description: "",
    createdAt: overrides.createdAt ?? "2026-03-03T11:50:00.000Z",
    currentAlertState: {
      _id: overrides.stateId,
      name: "Triggered",
      color: { r: 245, g: 158, b: 11 },
    },
    alertSeverity: {
      _id: "asev-1",
      name: overrides.severityName ?? "Major",
      color: { r: 181, g: 71, b: 8 },
    },
    monitor: null,
    projectId: "proj-1",
  };
}

describe("selectUrgentItems", () => {
  test("excludes resolved items and prioritizes unacknowledged incidents, then alerts, then acknowledged items", () => {
    const result: HomeUrgentItem[] = selectUrgentItems({
      projectId: "proj-1",
      incidentStates: INCIDENT_STATES,
      alertStates: ALERT_STATES,
      incidents: [
        makeIncident({
          _id: "resolved-1",
          title: "Already fixed",
          stateId: "inc-resolved",
          stateName: "Resolved",
        }),
        makeIncident({
          _id: "acked-1",
          title: "DB replication lag",
          stateId: "inc-acked",
          stateName: "Acknowledged",
          severityName: "Critical",
          createdAt: "2026-03-03T11:59:00.000Z",
        }),
        makeIncident({
          _id: "unacked-minor",
          title: "Cache warm-up slow",
          stateId: "inc-created",
          severityName: "Minor",
          createdAt: "2026-03-03T11:55:00.000Z",
        }),
        makeIncident({
          _id: "unacked-critical",
          title: "Checkout API 500s",
          stateId: "inc-created",
          severityName: "Critical",
          createdAt: "2026-03-03T11:40:00.000Z",
          number: 42,
        }),
      ],
      alerts: [
        makeAlert({
          _id: "alert-resolved-1",
          title: "Recovered alert",
          stateId: "alert-resolved",
        }),
        makeAlert({
          _id: "alert-unacked",
          title: "High CPU on worker-3",
          stateId: "alert-created",
          severityName: "Major",
        }),
      ],
      maxItems: 3,
    });

    expect(
      result.map((r: HomeUrgentItem) => {
        return r.id;
      }),
    ).toEqual(["unacked-critical", "unacked-minor", "alert-unacked"]);
    expect(result[0]?.number).toBe("INC-42");
    expect(result[0]?.isAcknowledged).toBe(false);
  });

  test("returns empty array when every incident and alert is resolved", () => {
    const result: HomeUrgentItem[] = selectUrgentItems({
      projectId: "proj-1",
      incidentStates: INCIDENT_STATES,
      alertStates: ALERT_STATES,
      incidents: [
        makeIncident({
          _id: "r1",
          title: "Done",
          stateId: "inc-resolved",
        }),
      ],
      alerts: [
        makeAlert({
          _id: "a1",
          title: "Done alert",
          stateId: "alert-resolved",
        }),
      ],
    });

    expect(result).toEqual([]);
  });
});
