import { describe, expect, test } from "@jest/globals";
import {
  getCompletedState,
  getEndedState,
  getOngoingState,
  getScheduledMaintenanceStatePhase,
  getScheduledState,
  hasScheduledMaintenanceEnded,
  hasScheduledMaintenanceStarted,
  isScheduledMaintenanceComplete,
  isScheduledMaintenanceInProgress,
  isScheduledMaintenanceWaitingToStart,
  type ScheduledMaintenanceRuleState,
} from "./scheduledMaintenancePhase";

const DRAFT: ScheduledMaintenanceRuleState = { _id: "draft", order: 0 };
const SCHEDULED: ScheduledMaintenanceRuleState = {
  _id: "scheduled",
  order: 1,
  isScheduledState: true,
};
const CONFIRMED: ScheduledMaintenanceRuleState = { _id: "confirmed", order: 2 };
const ONGOING: ScheduledMaintenanceRuleState = {
  _id: "ongoing",
  order: 3,
  isOngoingState: true,
};
const VERIFYING: ScheduledMaintenanceRuleState = { _id: "verifying", order: 4 };
const ENDED: ScheduledMaintenanceRuleState = {
  _id: "ended",
  order: 5,
  isEndedState: true,
};
const REVIEWING: ScheduledMaintenanceRuleState = { _id: "reviewing", order: 6 };
const COMPLETED: ScheduledMaintenanceRuleState = {
  _id: "completed",
  order: 7,
  isResolvedState: true,
};
const ARCHIVED: ScheduledMaintenanceRuleState = { _id: "archived", order: 8 };

const FULL_LIST: ScheduledMaintenanceRuleState[] = [
  DRAFT,
  SCHEDULED,
  CONFIRMED,
  ONGOING,
  VERIFYING,
  ENDED,
  REVIEWING,
  COMPLETED,
  ARCHIVED,
];

describe("scheduledMaintenancePhase", () => {
  test("places built-in and custom intermediate states into the right lifecycle phase", () => {
    expect(getScheduledMaintenanceStatePhase(FULL_LIST, DRAFT)).toBe(
      "not-started",
    );
    expect(isScheduledMaintenanceWaitingToStart(FULL_LIST, DRAFT)).toBe(false);

    expect(getScheduledMaintenanceStatePhase(FULL_LIST, SCHEDULED)).toBe(
      "not-started",
    );
    expect(isScheduledMaintenanceWaitingToStart(FULL_LIST, SCHEDULED)).toBe(
      true,
    );

    expect(getScheduledMaintenanceStatePhase(FULL_LIST, CONFIRMED)).toBe(
      "not-started",
    );
    expect(isScheduledMaintenanceWaitingToStart(FULL_LIST, CONFIRMED)).toBe(
      true,
    );
    expect(hasScheduledMaintenanceStarted(FULL_LIST, CONFIRMED)).toBe(false);

    expect(getScheduledMaintenanceStatePhase(FULL_LIST, ONGOING)).toBe(
      "in-progress",
    );
    expect(isScheduledMaintenanceInProgress(FULL_LIST, ONGOING)).toBe(true);

    expect(getScheduledMaintenanceStatePhase(FULL_LIST, VERIFYING)).toBe(
      "in-progress",
    );
    expect(isScheduledMaintenanceInProgress(FULL_LIST, VERIFYING)).toBe(true);
    expect(hasScheduledMaintenanceEnded(FULL_LIST, VERIFYING)).toBe(false);

    expect(getScheduledMaintenanceStatePhase(FULL_LIST, ENDED)).toBe("over");
    expect(hasScheduledMaintenanceEnded(FULL_LIST, ENDED)).toBe(true);
    expect(isScheduledMaintenanceComplete(FULL_LIST, ENDED)).toBe(false);

    expect(getScheduledMaintenanceStatePhase(FULL_LIST, REVIEWING)).toBe(
      "over",
    );
    expect(hasScheduledMaintenanceEnded(FULL_LIST, REVIEWING)).toBe(true);
    expect(isScheduledMaintenanceComplete(FULL_LIST, REVIEWING)).toBe(false);

    expect(getScheduledMaintenanceStatePhase(FULL_LIST, COMPLETED)).toBe(
      "over",
    );
    expect(isScheduledMaintenanceComplete(FULL_LIST, COMPLETED)).toBe(true);

    expect(getScheduledMaintenanceStatePhase(FULL_LIST, ARCHIVED)).toBe("over");
    expect(hasScheduledMaintenanceEnded(FULL_LIST, ARCHIVED)).toBe(true);
    expect(isScheduledMaintenanceComplete(FULL_LIST, ARCHIVED)).toBe(true);
  });

  test("picks the top-most built-in state by order regardless of array order", () => {
    const unsorted: ScheduledMaintenanceRuleState[] = [
      { _id: "ended-b", order: 6, isEndedState: true },
      { _id: "completed-b", order: 9, isResolvedState: true },
      { _id: "ongoing-b", order: 4, isOngoingState: true },
      { _id: "scheduled-b", order: 2, isScheduledState: true },
      { _id: "scheduled-a", order: 1, isScheduledState: true },
      { _id: "ongoing-a", order: 3, isOngoingState: true },
      { _id: "ended-a", order: 5, isEndedState: true },
      { _id: "completed-a", order: 7, isResolvedState: true },
    ];

    expect(getScheduledState(unsorted)?._id).toBe("scheduled-a");
    expect(getOngoingState(unsorted)?._id).toBe("ongoing-a");
    expect(getEndedState(unsorted)?._id).toBe("ended-a");
    expect(getCompletedState(unsorted)?._id).toBe("completed-a");
  });

  test("returns null phase for missing state", () => {
    expect(getScheduledMaintenanceStatePhase(FULL_LIST, undefined)).toBeNull();
    expect(getScheduledMaintenanceStatePhase(FULL_LIST, null)).toBeNull();
  });
});
