import type { CreateOverrideInput } from "../hooks/useOnCallOverrides";

/*
 * Turning "cover for me for four hours" into the request the server wants.
 *
 * The two directions are the same record with the user ids swapped, and that
 * swap is the entire risk in this feature: getting it backwards routes the
 * WRONG person's pages away, and nobody finds out until an alert goes
 * unanswered. So the swap happens exactly once, here, where it can be tested,
 * rather than inline in a submit handler.
 */

export type OverrideDirection = "cover-me" | "take-over";

/**
 * An explicit window instead of "from now for N hours" - what "Get cover"
 * on a shift card asks for. The whole shift is covered; a shift already in
 * progress is covered from now, because an override cannot start in the past.
 */
export interface OverrideWindow {
  startsAt: Date;
  endsAt: Date;
}

export interface OverrideDraft {
  direction: OverrideDirection;
  projectId: string | null;

  /* The other person - whoever the signed-in user is not. */
  counterpartUserId: string | null;

  /*
   * When true (and direction is "cover-me"), routes alerts to null so the next
   * person in rotation covers instead of a named teammate.
   */
  useRotation?: boolean;

  durationHours: number;

  /* When set, wins over `durationHours`. */
  window?: OverrideWindow | null;

  /*
   * What the override applies to: one schedule, one escalation policy, or -
   * neither - every policy in the project. Cover for a shift is for its
   * schedule (its policy, for a policy-variant shift), and somebody can
   * narrow the scope themselves; a plain "cover for me" stays project-wide
   * by default.
   */
  onCallDutyPolicyScheduleId?: string | null;
  onCallDutyPolicyId?: string | null;
}

export type BuildOverrideResult =
  | { ok: true; input: CreateOverrideInput }
  | { ok: false; reason: string };

export const DURATION_PRESETS: Array<{ label: string; hours: number }> = [
  { label: "1 hour", hours: 1 },
  { label: "2 hours", hours: 2 },
  { label: "4 hours", hours: 4 },
  { label: "8 hours", hours: 8 },
  { label: "12 hours", hours: 12 },
  { label: "24 hours", hours: 24 },
];

const THIRTY_MINUTES_MS: number = 30 * 60 * 1000;
const FOUR_HOURS_MS: number = 4 * 60 * 60 * 1000;

/**
 * Default future override window when switching to "Schedule for later":
 * starts at the next clean 30-minute boundary at least 1 hour from `now`
 * (zero seconds) and lasts 4 hours.
 */
export function createDefaultScheduledWindow(now: number): OverrideWindow {
  const minStart: number = now + 60 * 60 * 1000;
  const roundedStart: number =
    Math.ceil(minStart / THIRTY_MINUTES_MS) * THIRTY_MINUTES_MS;
  return {
    startsAt: new Date(roundedStart),
    endsAt: new Date(roundedStart + FOUR_HOURS_MS),
  };
}

export interface ScheduledWindowPreset {
  key: "tonight" | "tomorrow" | "weekend";
  label: string;
  window: OverrideWindow;
}

/**
 * Quick presets for scheduling a future override so responders don't have to
 * tap +/- buttons dozens of times for common windows.
 */
export function getScheduledWindowPresets(
  now: number,
): ScheduledWindowPreset[] {
  const base: Date = new Date(now);
  const nextCleanStart: Date = new Date(
    Math.ceil((now + THIRTY_MINUTES_MS) / THIRTY_MINUTES_MS) *
      THIRTY_MINUTES_MS,
  );
  nextCleanStart.setSeconds(0, 0);

  // Tonight: 6:00 PM today -> 8:00 AM tomorrow (or next 30m boundary if already evening).
  const tonightStart: Date = new Date(base);
  tonightStart.setHours(18, 0, 0, 0);
  const tonightEnd: Date = new Date(base);
  tonightEnd.setDate(tonightEnd.getDate() + 1);
  tonightEnd.setHours(8, 0, 0, 0);

  let effectiveTonightStart: Date = tonightStart;
  let effectiveTonightEnd: Date = tonightEnd;
  if (now >= tonightStart.getTime() - THIRTY_MINUTES_MS) {
    if (now < tonightEnd.getTime() - 60 * 60 * 1000) {
      effectiveTonightStart = nextCleanStart;
    } else {
      effectiveTonightStart = new Date(tonightStart);
      effectiveTonightStart.setDate(effectiveTonightStart.getDate() + 1);
      effectiveTonightEnd = new Date(tonightEnd);
      effectiveTonightEnd.setDate(effectiveTonightEnd.getDate() + 1);
    }
  }

  // Tomorrow 9-5: 9:00 AM -> 5:00 PM tomorrow.
  const tomorrowStart: Date = new Date(base);
  tomorrowStart.setDate(tomorrowStart.getDate() + 1);
  tomorrowStart.setHours(9, 0, 0, 0);
  const tomorrowEnd: Date = new Date(tomorrowStart);
  tomorrowEnd.setHours(17, 0, 0, 0);

  // This weekend: Saturday 9:00 AM -> Monday 9:00 AM.
  const dayOfWeek: number = base.getDay(); // 0 = Sun ... 6 = Sat
  let weekendStart: Date;
  let weekendEnd: Date;
  if (dayOfWeek === 6 || dayOfWeek === 0) {
    const daysUntilMonday: number = dayOfWeek === 6 ? 2 : 1;
    weekendEnd = new Date(base);
    weekendEnd.setDate(weekendEnd.getDate() + daysUntilMonday);
    weekendEnd.setHours(9, 0, 0, 0);

    const satNine: Date = new Date(base);
    satNine.setHours(9, 0, 0, 0);
    if (dayOfWeek === 6 && now < satNine.getTime() - THIRTY_MINUTES_MS) {
      weekendStart = satNine;
    } else if (now < weekendEnd.getTime() - 60 * 60 * 1000) {
      weekendStart = nextCleanStart;
    } else {
      // Already late Sunday night/early Monday: target next weekend.
      weekendStart = new Date(base);
      weekendStart.setDate(weekendStart.getDate() + (6 - dayOfWeek + 7));
      weekendStart.setHours(9, 0, 0, 0);
      weekendEnd = new Date(weekendStart);
      weekendEnd.setDate(weekendEnd.getDate() + 2);
      weekendEnd.setHours(9, 0, 0, 0);
    }
  } else {
    const daysUntilSaturday: number = 6 - dayOfWeek;
    weekendStart = new Date(base);
    weekendStart.setDate(weekendStart.getDate() + daysUntilSaturday);
    weekendStart.setHours(9, 0, 0, 0);
    weekendEnd = new Date(weekendStart);
    weekendEnd.setDate(weekendEnd.getDate() + 2);
    weekendEnd.setHours(9, 0, 0, 0);
  }

  return [
    {
      key: "tonight",
      label: "Tonight 6–8",
      window: { startsAt: effectiveTonightStart, endsAt: effectiveTonightEnd },
    },
    {
      key: "tomorrow",
      label: "Tomorrow 9–5",
      window: { startsAt: tomorrowStart, endsAt: tomorrowEnd },
    },
    {
      key: "weekend",
      label: "This weekend",
      window: { startsAt: weekendStart, endsAt: weekendEnd },
    },
  ];
}

/**
 * Moves a scheduled override boundary by `deltaMinutes`, keeping seconds and
 * milliseconds at zero so times stay clean and minute-granular.
 */
export function adjustScheduledDate(date: Date, deltaMinutes: number): Date {
  const next: Date = new Date(date.getTime() + deltaMinutes * 60 * 1000);
  next.setSeconds(0, 0);
  return next;
}

function resolveWindow(
  draft: OverrideDraft,
  now: number,
): { ok: true; startsAt: Date; endsAt: Date } | { ok: false; reason: string } {
  if (draft.window) {
    const start: number = draft.window.startsAt.getTime();
    const end: number = draft.window.endsAt.getTime();

    if (!Number.isFinite(start) || !Number.isFinite(end)) {
      return {
        ok: false,
        reason: "That shift's times could not be read. Try again from the web.",
      };
    }

    if (end <= now) {
      return { ok: false, reason: "That shift has already ended." };
    }

    if (end <= start) {
      return { ok: false, reason: "That shift ends before it starts." };
    }

    return {
      ok: true,
      startsAt: new Date(Math.max(start, now)),
      endsAt: new Date(end),
    };
  }

  if (!Number.isFinite(draft.durationHours) || draft.durationHours <= 0) {
    return { ok: false, reason: "Choose how long the override should last." };
  }

  return {
    ok: true,
    startsAt: new Date(now),
    endsAt: new Date(now + draft.durationHours * 60 * 60 * 1000),
  };
}

export function buildOverrideRequest(
  draft: OverrideDraft,
  currentUserId: string | null,
  now: number,
): BuildOverrideResult {
  if (!currentUserId) {
    return {
      ok: false,
      reason:
        "We could not identify your account on this device. Sign out and sign in again.",
    };
  }

  if (!draft.projectId) {
    return {
      ok: false,
      reason: "Choose the project this override applies to.",
    };
  }

  const isRotationSkip: boolean =
    draft.direction === "cover-me" && Boolean(draft.useRotation);

  if (!isRotationSkip) {
    if (!draft.counterpartUserId) {
      return { ok: false, reason: "Choose a teammate." };
    }

    if (draft.counterpartUserId === currentUserId) {
      /*
       * The server rejects this too, but only after a round trip. Catching it
       * here means the user finds out while their thumb is still on the picker.
       */
      return {
        ok: false,
        reason: "Pick somebody other than yourself to route pages to.",
      };
    }
  }

  const window:
    | { ok: true; startsAt: Date; endsAt: Date }
    | { ok: false; reason: string } = resolveWindow(draft, now);

  if (!window.ok) {
    return { ok: false, reason: window.reason };
  }

  const overrideUserId: string =
    draft.direction === "cover-me"
      ? currentUserId
      : (draft.counterpartUserId as string);

  const routeAlertsToUserId: string | null = isRotationSkip
    ? null
    : draft.direction === "cover-me"
      ? (draft.counterpartUserId as string)
      : currentUserId;

  const input: CreateOverrideInput = {
    projectId: draft.projectId,
    overrideUserId,
    routeAlertsToUserId,
    startsAt: window.startsAt,
    endsAt: window.endsAt,
  };

  // One or the other: the server refuses an override that names both.
  if (draft.onCallDutyPolicyScheduleId) {
    input.onCallDutyPolicyScheduleId = draft.onCallDutyPolicyScheduleId;
  } else if (draft.onCallDutyPolicyId) {
    input.onCallDutyPolicyId = draft.onCallDutyPolicyId;
  }

  return { ok: true, input };
}

/**
 * The one-line preview shown above the submit button, so the responder reads
 * back what they are about to do before they do it.
 *
 * With a `windowLabel` (a prefilled shift) the sentence names the window
 * instead of a duration: "for the next 4 hours" would be a lie about a shift
 * that starts on Thursday.
 */
export function describeOverride(
  direction: OverrideDirection,
  counterpartName: string,
  durationHours: number,
  windowLabel?: string | null,
  useRotation: boolean = false,
): string {
  if (windowLabel) {
    if (direction === "cover-me") {
      if (useRotation) {
        return `Your on-call turns go to the next person in the rotation ${windowLabel}.`;
      }
      return `Your on-call pages go to ${counterpartName} ${windowLabel}.`;
    }

    return `${counterpartName}'s on-call pages come to you ${windowLabel}.`;
  }

  const durationLabel: string =
    durationHours === 1 ? "1 hour" : `${durationHours} hours`;

  if (direction === "cover-me") {
    if (useRotation) {
      return `Your on-call turns go to the next person in the rotation for the next ${durationLabel}.`;
    }
    return `Your on-call pages go to ${counterpartName} for the next ${durationLabel}.`;
  }

  return `${counterpartName}'s on-call pages come to you for the next ${durationLabel}.`;
}

/**
 * The line under the preview for cover arranged on some policies only -
 * someone whose permission covers only some policies - naming them:
 * "Only on Payments.", "Only on Payments and Checkout.", "Only on Payments,
 * Checkout and Platform." Pages from any other policy still reach whoever
 * they reached before.
 */
export function describePolicyScope(policyNames: string[]): string {
  if (policyNames.length <= 1) {
    return `Only on ${policyNames[0] ?? "this policy"}.`;
  }

  const last: string = policyNames[policyNames.length - 1]!;

  return `Only on ${policyNames.slice(0, -1).join(", ")} and ${last}.`;
}
