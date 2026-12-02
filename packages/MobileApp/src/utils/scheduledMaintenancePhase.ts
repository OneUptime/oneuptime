import {
  findState,
  getStateOrder,
  isResolvedState,
  type ResolvedRuleState,
  type StateList,
} from "./resolvedState";

/*
 * WHERE A SCHEDULED MAINTENANCE EVENT IS IN ITS LIFE - the one rule the
 * server, the dashboard and status pages read
 * (Common/Utils/ScheduledMaintenanceStart), kept here because the app is built
 * without Common's runtime code.
 *
 * An event walks its project's list of scheduled maintenance states:
 * scheduled, ongoing, ended, completed, with any states the project added in
 * between:
 *
 *   - waiting to start (isScheduledMaintenanceWaitingToStart): Scheduled, or
 *     a state of the project's own placed after Scheduled and before Ongoing
 *     ("Confirmed");
 *   - in progress (isScheduledMaintenanceInProgress): Ongoing, or a state of
 *     the project's own placed between Ongoing and Ended ("Verifying");
 *   - over (hasScheduledMaintenanceEnded): Ended, Completed, or a state of
 *     the project's own placed after Ended ("Reviewing", "Archived");
 *   - complete (isScheduledMaintenanceComplete): Completed, or a state of the
 *     project's own placed after it ("Archived").
 *
 * Common's test suite runs this file next to
 * Common/Utils/ScheduledMaintenanceStart over thousands of generated state
 * lists (ScheduledMaintenancePhaseMobileParity), so the two cannot drift.
 */

export interface ScheduledMaintenanceRuleState extends ResolvedRuleState {
  createdAt?: Date | string | null | undefined;
  isScheduledState?: boolean | null | undefined;
  isOngoingState?: boolean | null | undefined;
  isEndedState?: boolean | null | undefined;
}

export type ScheduledMaintenanceStatePhase =
  | "not-started"
  | "in-progress"
  | "over";

type BuiltInKind = "scheduled" | "ongoing" | "ended" | "completed";

const BUILT_IN_ORDER: ReadonlyArray<BuiltInKind> = [
  "scheduled",
  "ongoing",
  "ended",
  "completed",
];

function toTimestamp(value: Date | string | null | undefined): number | null {
  if (value === null || value === undefined) {
    return null;
  }

  const time: number =
    value instanceof Date ? value.getTime() : new Date(value).getTime();

  return Number.isFinite(time) ? time : null;
}

/*
 * Top of the list first, as Common/Utils/ListOrder sorts state lists:
 * by place (unset after every set number), then older first, then by id.
 */
function compareMaintenanceStates(
  a: ScheduledMaintenanceRuleState,
  b: ScheduledMaintenanceRuleState,
): number {
  const aOrder: number | null = getStateOrder(a);
  const bOrder: number | null = getStateOrder(b);

  if (aOrder !== null && bOrder === null) {
    return -1;
  }

  if (aOrder === null && bOrder !== null) {
    return 1;
  }

  if (aOrder !== null && bOrder !== null && aOrder !== bOrder) {
    return aOrder - bOrder;
  }

  const aTime: number | null = toTimestamp(a.createdAt);
  const bTime: number | null = toTimestamp(b.createdAt);

  if (aTime !== null && bTime === null) {
    return -1;
  }

  if (aTime === null && bTime !== null) {
    return 1;
  }

  if (aTime !== null && bTime !== null && aTime !== bTime) {
    return aTime - bTime;
  }

  if (a._id === b._id) {
    return 0;
  }

  return a._id < b._id ? -1 : 1;
}

function hasBuiltInFlag(
  state: ScheduledMaintenanceRuleState,
  kind: BuiltInKind,
): boolean {
  switch (kind) {
    case "scheduled":
      return state.isScheduledState === true;
    case "ongoing":
      return state.isOngoingState === true;
    case "ended":
      return state.isEndedState === true;
    case "completed":
      /*
       * Ask ./resolvedState so the completed flag is read in one place
       * (OneResolvedRuleGuard).
       */
      return isResolvedState(undefined, state);
  }
}

function hasAnyStartedFlag(state: ScheduledMaintenanceRuleState): boolean {
  return (
    hasBuiltInFlag(state, "ongoing") ||
    hasBuiltInFlag(state, "ended") ||
    hasBuiltInFlag(state, "completed")
  );
}

function hasStartedByFlags(
  state: ScheduledMaintenanceRuleState | null | undefined,
): boolean | null {
  if (!state || typeof state !== "object") {
    return null;
  }

  if (hasAnyStartedFlag(state)) {
    return true;
  }

  if (hasBuiltInFlag(state, "scheduled")) {
    return false;
  }

  return null;
}

function isInProgressByFlags(
  state: ScheduledMaintenanceRuleState | null | undefined,
): boolean | null {
  if (!state || typeof state !== "object") {
    return null;
  }

  if (hasBuiltInFlag(state, "ongoing")) {
    return true;
  }

  if (
    hasBuiltInFlag(state, "scheduled") ||
    hasBuiltInFlag(state, "ended") ||
    hasBuiltInFlag(state, "completed")
  ) {
    return false;
  }

  return null;
}

function isWaitingByFlags(
  state: ScheduledMaintenanceRuleState | null | undefined,
): boolean | null {
  if (!state || typeof state !== "object") {
    return null;
  }

  if (hasAnyStartedFlag(state)) {
    return false;
  }

  if (hasBuiltInFlag(state, "scheduled")) {
    return true;
  }

  return null;
}

function isCompleteByFlags(
  state: ScheduledMaintenanceRuleState | null | undefined,
): boolean | null {
  if (!state || typeof state !== "object") {
    return null;
  }

  if (hasBuiltInFlag(state, "completed")) {
    return true;
  }

  if (
    hasBuiltInFlag(state, "scheduled") ||
    hasBuiltInFlag(state, "ongoing") ||
    hasBuiltInFlag(state, "ended")
  ) {
    return false;
  }

  return null;
}

function getFirstBuiltInState<T extends ScheduledMaintenanceRuleState>(
  states: StateList<T>,
  kind: BuiltInKind,
): T | undefined {
  let first: T | undefined = undefined;

  for (const state of states || []) {
    if (!state || typeof state !== "object" || !hasBuiltInFlag(state, kind)) {
      continue;
    }

    if (!first || compareMaintenanceStates(state, first) < 0) {
      first = state;
    }
  }

  return first;
}

function placeState<T extends ScheduledMaintenanceRuleState>(
  states: StateList<T>,
  state: ScheduledMaintenanceRuleState | null | undefined,
): ScheduledMaintenanceRuleState | null {
  if (!state || typeof state !== "object") {
    return null;
  }

  return findState(states, state._id) ?? state;
}

function getReachedBuiltIn<T extends ScheduledMaintenanceRuleState>(
  states: StateList<T>,
  state: ScheduledMaintenanceRuleState,
): BuiltInKind | null {
  const rowOrder: number | null = getStateOrder(state);

  if (rowOrder === null) {
    return null;
  }

  for (let index: number = BUILT_IN_ORDER.length - 1; index >= 0; index--) {
    const kind: BuiltInKind = BUILT_IN_ORDER[index]!;
    const builtIn: T | undefined = getFirstBuiltInState(states, kind);
    const builtInOrder: number | null = builtIn ? getStateOrder(builtIn) : null;

    if (builtInOrder !== null && rowOrder >= builtInOrder) {
      return kind;
    }
  }

  return null;
}

/** The project's scheduled state: the first from the top flagged scheduled. */
export function getScheduledState<T extends ScheduledMaintenanceRuleState>(
  states: StateList<T>,
): T | undefined {
  return getFirstBuiltInState(states, "scheduled");
}

/** The project's ongoing state: the first from the top flagged ongoing. */
export function getOngoingState<T extends ScheduledMaintenanceRuleState>(
  states: StateList<T>,
): T | undefined {
  return getFirstBuiltInState(states, "ongoing");
}

/** The project's ended state: the first from the top flagged ended. */
export function getEndedState<T extends ScheduledMaintenanceRuleState>(
  states: StateList<T>,
): T | undefined {
  return getFirstBuiltInState(states, "ended");
}

/** The project's completed state: the first from the top flagged completed. */
export function getCompletedState<T extends ScheduledMaintenanceRuleState>(
  states: StateList<T>,
): T | undefined {
  return getFirstBuiltInState(states, "completed");
}

/**
 * Whether an event in `state` has started: Ongoing, Ended, Completed, or any
 * custom state placed at or after Ongoing.
 */
export function hasScheduledMaintenanceStarted<
  T extends ScheduledMaintenanceRuleState,
>(
  states: StateList<T>,
  state: ScheduledMaintenanceRuleState | null | undefined,
): boolean {
  const byFlags: boolean | null = hasStartedByFlags(state);

  if (byFlags !== null) {
    return byFlags;
  }

  const placed: ScheduledMaintenanceRuleState | null = placeState(
    states,
    state,
  );

  if (!placed) {
    return false;
  }

  if (hasAnyStartedFlag(placed)) {
    return true;
  }

  const reached: BuiltInKind | null = getReachedBuiltIn(states, placed);

  return (
    reached === "ongoing" || reached === "ended" || reached === "completed"
  );
}

/**
 * Whether an event in `state` is in progress: Ongoing, or a custom state
 * placed between Ongoing and Ended ("Verifying").
 */
export function isScheduledMaintenanceInProgress<
  T extends ScheduledMaintenanceRuleState,
>(
  states: StateList<T>,
  state: ScheduledMaintenanceRuleState | null | undefined,
): boolean {
  const byFlags: boolean | null = isInProgressByFlags(state);

  if (byFlags !== null) {
    return byFlags;
  }

  const placed: ScheduledMaintenanceRuleState | null = placeState(
    states,
    state,
  );

  if (!placed) {
    return false;
  }

  const byListedFlags: boolean | null = isInProgressByFlags(placed);

  if (byListedFlags !== null) {
    return byListedFlags;
  }

  return getReachedBuiltIn(states, placed) === "ongoing";
}

/**
 * Whether an event in `state` is over: Ended, Completed, or a custom state
 * placed after Ended ("Reviewing", "Archived").
 */
export function hasScheduledMaintenanceEnded<
  T extends ScheduledMaintenanceRuleState,
>(
  states: StateList<T>,
  state: ScheduledMaintenanceRuleState | null | undefined,
): boolean {
  return (
    hasScheduledMaintenanceStarted(states, state) &&
    !isScheduledMaintenanceInProgress(states, state)
  );
}

/**
 * Whether an event in `state` is waiting for its Starts At: Scheduled, or a
 * custom state placed between Scheduled and Ongoing ("Confirmed").
 */
export function isScheduledMaintenanceWaitingToStart<
  T extends ScheduledMaintenanceRuleState,
>(
  states: StateList<T>,
  state: ScheduledMaintenanceRuleState | null | undefined,
): boolean {
  const byFlags: boolean | null = isWaitingByFlags(state);

  if (byFlags !== null) {
    return byFlags;
  }

  const placed: ScheduledMaintenanceRuleState | null = placeState(
    states,
    state,
  );

  if (!placed) {
    return false;
  }

  const byListedFlags: boolean | null = isWaitingByFlags(placed);

  if (byListedFlags !== null) {
    return byListedFlags;
  }

  return getReachedBuiltIn(states, placed) === "scheduled";
}

/**
 * Whether an event in `state` is complete: Completed, or a custom state
 * placed after it ("Archived").
 */
export function isScheduledMaintenanceComplete<
  T extends ScheduledMaintenanceRuleState,
>(
  states: StateList<T>,
  state: ScheduledMaintenanceRuleState | null | undefined,
): boolean {
  const byFlags: boolean | null = isCompleteByFlags(state);

  if (byFlags !== null) {
    return byFlags;
  }

  const placed: ScheduledMaintenanceRuleState | null = placeState(
    states,
    state,
  );

  if (!placed) {
    return false;
  }

  const byListedFlags: boolean | null = isCompleteByFlags(placed);

  if (byListedFlags !== null) {
    return byListedFlags;
  }

  return getReachedBuiltIn(states, placed) === "completed";
}

/**
 * Where an event in `state` is in its life: "not-started", "in-progress", or
 * "over". Null when no state object is supplied.
 */
export function getScheduledMaintenanceStatePhase<
  T extends ScheduledMaintenanceRuleState,
>(
  states: StateList<T>,
  state: ScheduledMaintenanceRuleState | null | undefined,
): ScheduledMaintenanceStatePhase | null {
  if (!state || typeof state !== "object") {
    return null;
  }

  if (isScheduledMaintenanceInProgress(states, state)) {
    return "in-progress";
  }

  if (hasScheduledMaintenanceStarted(states, state)) {
    return "over";
  }

  return "not-started";
}
