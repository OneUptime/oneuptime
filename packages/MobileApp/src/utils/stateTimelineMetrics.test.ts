import { describe, expect, test } from "@jest/globals";
import { computeResponseTimelineSummary } from "./stateTimelineMetrics";
import { makeIncidentState } from "../__tests__/testSupport";
import type { IncidentState, StateTimelineItem } from "../api/types";

const CREATED: IncidentState = makeIncidentState({
  _id: "state-created",
  name: "Created",
  isCreatedState: true,
  isAcknowledgedState: false,
  isResolvedState: false,
  order: 1,
});
const ACKED: IncidentState = makeIncidentState({
  _id: "state-acked",
  name: "Acknowledged",
  isCreatedState: false,
  isAcknowledgedState: true,
  isResolvedState: false,
  order: 2,
});
const RESOLVED: IncidentState = makeIncidentState({
  _id: "state-resolved",
  name: "Resolved",
  isCreatedState: false,
  isAcknowledgedState: false,
  isResolvedState: true,
  order: 3,
});

describe("computeResponseTimelineSummary", () => {
  test("computes MTTA and MTTR from state timeline entries", () => {
    const timeline: StateTimelineItem[] = [
      {
        _id: "t-3",
        createdAt: "2026-08-30T09:22:00.000Z",
        incidentState: {
          _id: RESOLVED._id,
          name: RESOLVED.name,
          color: RESOLVED.color,
        },
      },
      {
        _id: "t-2",
        createdAt: "2026-08-30T09:04:00.000Z",
        incidentState: { _id: ACKED._id, name: ACKED.name, color: ACKED.color },
      },
      {
        _id: "t-1",
        createdAt: "2026-08-30T09:00:00.000Z",
        incidentState: {
          _id: CREATED._id,
          name: CREATED.name,
          color: CREATED.color,
        },
      },
    ];

    expect(
      computeResponseTimelineSummary({
        startedAt: "2026-08-30T09:00:00.000Z",
        timeline,
        states: [CREATED, ACKED, RESOLVED],
      }),
    ).toEqual({
      timeToAcknowledge: "4m",
      timeToResolve: "22m",
      summaryText: "Acked in 4m · Resolved in 22m",
    });
  });

  test("returns empty object when timeline has no ack or resolve events", () => {
    expect(
      computeResponseTimelineSummary({
        startedAt: "2026-08-30T09:00:00.000Z",
        timeline: [],
        states: [CREATED, ACKED, RESOLVED],
      }),
    ).toEqual({});
  });
});
