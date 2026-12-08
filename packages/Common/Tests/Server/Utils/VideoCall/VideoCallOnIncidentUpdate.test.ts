import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { EventFieldSet } from "../../../../Server/Utils/EventFieldChange";
import IncidentStateTimeline from "../../../../Models/DatabaseModels/IncidentStateTimeline";
import IncidentService from "../../../../Server/Services/IncidentService";
import IncidentStateTimelineService from "../../../../Server/Services/IncidentStateTimelineService";
import WaitingRunsOnRecordChange from "../../../../Server/Utils/OnCall/WaitingRunsOnRecordChange";
import VideoCallRuleExecutor from "../../../../Server/Utils/VideoCall/VideoCallRuleExecutor";
import ObjectID from "../../../../Types/ObjectID";

const PROJECT_ID: ObjectID = new ObjectID(
  "b2000000-0000-4000-8000-000000000001",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "b2000000-0000-4000-8000-000000000002",
);
const ACKNOWLEDGED_STATE_ID: ObjectID = new ObjectID(
  "b2000000-0000-4000-8000-000000000011",
);
const RESOLVED_STATE_ID: ObjectID = new ObjectID(
  "b2000000-0000-4000-8000-000000000012",
);

async function flushMicrotasks(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 0);
  });
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Auto-starting video calls when an ongoing incident escalates or updates", () => {
  describe("IncidentService.startVideoCallsIfOngoing", () => {
    test("starts matching video calls when the incident is still open", async () => {
      jest
        .spyOn(IncidentService, "isIncidentResolved")
        .mockResolvedValue(false);
      const startSpy: SpyInstance<
        typeof VideoCallRuleExecutor.startCallsForIncident
      > = jest
        .spyOn(VideoCallRuleExecutor, "startCallsForIncident")
        .mockResolvedValue(undefined);

      await IncidentService.startVideoCallsIfOngoing({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
      });

      expect(startSpy).toHaveBeenCalledTimes(1);
      expect(startSpy).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
      });
    });

    test("skips video call execution when the incident is already resolved", async () => {
      jest.spyOn(IncidentService, "isIncidentResolved").mockResolvedValue(true);
      const startSpy: SpyInstance<
        typeof VideoCallRuleExecutor.startCallsForIncident
      > = jest
        .spyOn(VideoCallRuleExecutor, "startCallsForIncident")
        .mockResolvedValue(undefined);

      await IncidentService.startVideoCallsIfOngoing({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
      });

      expect(startSpy).not.toHaveBeenCalled();
    });

    test("swallows video call execution failures without throwing", async () => {
      jest
        .spyOn(IncidentService, "isIncidentResolved")
        .mockResolvedValue(false);
      jest
        .spyOn(VideoCallRuleExecutor, "startCallsForIncident")
        .mockRejectedValue(new Error("Microsoft Graph unavailable"));

      await expect(
        IncidentService.startVideoCallsIfOngoing({
          projectId: PROJECT_ID,
          incidentId: INCIDENT_ID,
        }),
      ).resolves.toBeUndefined();
    });
  });

  describe("WaitingRunsOnRecordChange.isRuleInputChanged gating", () => {
    const NO_FIELD_CHANGES: EventFieldSet = {
      labels: false,
      textColumns: [],
      enableReminders: false,
    };

    test("treats severity, labels, title, description, and monitor changes as rule inputs", () => {
      expect(
        WaitingRunsOnRecordChange.isRuleInputChanged({
          isSeverityChanged: true,
          fieldChanges: NO_FIELD_CHANGES,
          isMonitorChanged: false,
        }),
      ).toBe(true);
      expect(
        WaitingRunsOnRecordChange.isRuleInputChanged({
          isSeverityChanged: false,
          fieldChanges: {
            labels: true,
            textColumns: [],
            enableReminders: false,
          },
          isMonitorChanged: false,
        }),
      ).toBe(true);
      expect(
        WaitingRunsOnRecordChange.isRuleInputChanged({
          isSeverityChanged: false,
          fieldChanges: {
            labels: false,
            textColumns: ["title"],
            enableReminders: false,
          },
          isMonitorChanged: false,
        }),
      ).toBe(true);
      expect(
        WaitingRunsOnRecordChange.isRuleInputChanged({
          isSeverityChanged: false,
          fieldChanges: NO_FIELD_CHANGES,
          isMonitorChanged: true,
        }),
      ).toBe(true);
    });

    test("does NOT treat updates to what the rules do not read (the reminders switch, the root cause, remediation notes) as rule input changes", () => {
      expect(
        WaitingRunsOnRecordChange.isRuleInputChanged({
          isSeverityChanged: false,
          fieldChanges: {
            labels: false,
            textColumns: ["rootCause", "remediationNotes"],
            enableReminders: true,
          },
          isMonitorChanged: false,
        }),
      ).toBe(false);
    });
  });

  describe("IncidentStateTimelineService.startVideoCallsOnStateTransition", () => {
    test("triggers VideoCallRuleExecutor when a live transition moves an incident to a non-resolved state", async () => {
      const startSpy: SpyInstance<
        typeof VideoCallRuleExecutor.startCallsForIncident
      > = jest
        .spyOn(VideoCallRuleExecutor, "startCallsForIncident")
        .mockResolvedValue(undefined);

      const createdItem: IncidentStateTimeline = new IncidentStateTimeline(
        ObjectID.generate(),
      );
      createdItem.projectId = PROJECT_ID;
      createdItem.incidentId = INCIDENT_ID;
      createdItem.incidentStateId = ACKNOWLEDGED_STATE_ID;

      IncidentStateTimelineService.startVideoCallsOnStateTransition({
        createdItem,
        hasPreviousStatusTimeline: true,
        isResolved: false,
      });

      await flushMicrotasks();

      expect(startSpy).toHaveBeenCalledTimes(1);
      expect(startSpy).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
      });
    });

    test("does NOT trigger VideoCallRuleExecutor when transitioning to a Resolved state", async () => {
      const startSpy: SpyInstance<
        typeof VideoCallRuleExecutor.startCallsForIncident
      > = jest
        .spyOn(VideoCallRuleExecutor, "startCallsForIncident")
        .mockResolvedValue(undefined);

      const createdItem: IncidentStateTimeline = new IncidentStateTimeline(
        ObjectID.generate(),
      );
      createdItem.projectId = PROJECT_ID;
      createdItem.incidentId = INCIDENT_ID;
      createdItem.incidentStateId = RESOLVED_STATE_ID;

      IncidentStateTimelineService.startVideoCallsOnStateTransition({
        createdItem,
        hasPreviousStatusTimeline: true,
        isResolved: true,
      });

      await flushMicrotasks();

      expect(startSpy).not.toHaveBeenCalled();
    });

    test("does NOT trigger VideoCallRuleExecutor for initial creation (no previous timeline) or historical closed entries (endsAt set)", async () => {
      const startSpy: SpyInstance<
        typeof VideoCallRuleExecutor.startCallsForIncident
      > = jest
        .spyOn(VideoCallRuleExecutor, "startCallsForIncident")
        .mockResolvedValue(undefined);

      const initialItem: IncidentStateTimeline = new IncidentStateTimeline(
        ObjectID.generate(),
      );
      initialItem.projectId = PROJECT_ID;
      initialItem.incidentId = INCIDENT_ID;
      initialItem.incidentStateId = ACKNOWLEDGED_STATE_ID;

      IncidentStateTimelineService.startVideoCallsOnStateTransition({
        createdItem: initialItem,
        hasPreviousStatusTimeline: false,
        isResolved: false,
      });

      const historicalItem: IncidentStateTimeline = new IncidentStateTimeline(
        ObjectID.generate(),
      );
      historicalItem.projectId = PROJECT_ID;
      historicalItem.incidentId = INCIDENT_ID;
      historicalItem.incidentStateId = ACKNOWLEDGED_STATE_ID;
      historicalItem.endsAt = new Date("2026-12-08T09:00:00.000Z");

      IncidentStateTimelineService.startVideoCallsOnStateTransition({
        createdItem: historicalItem,
        hasPreviousStatusTimeline: true,
        isResolved: false,
      });

      await flushMicrotasks();

      expect(startSpy).not.toHaveBeenCalled();
    });

    test("swallows rejected VideoCallRuleExecutor promises on state transition", async () => {
      jest
        .spyOn(VideoCallRuleExecutor, "startCallsForIncident")
        .mockRejectedValue(new Error("Teams meeting creation failed"));

      const createdItem: IncidentStateTimeline = new IncidentStateTimeline(
        ObjectID.generate(),
      );
      createdItem.projectId = PROJECT_ID;
      createdItem.incidentId = INCIDENT_ID;
      createdItem.incidentStateId = ACKNOWLEDGED_STATE_ID;

      expect(() => {
        IncidentStateTimelineService.startVideoCallsOnStateTransition({
          createdItem,
          hasPreviousStatusTimeline: true,
          isResolved: false,
        });
      }).not.toThrow();

      await flushMicrotasks();
    });
  });
});
