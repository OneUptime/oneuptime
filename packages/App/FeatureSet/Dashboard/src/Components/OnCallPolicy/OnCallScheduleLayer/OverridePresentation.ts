import { formatShiftInstant } from "./LayerSummary";
import Dictionary from "Common/Types/Dictionary";
import OneUptimeDate from "Common/Types/Date";
import UserOverrideUtil, {
  OverrideEventMeta,
  UserOverrideRecord,
  UserOverrideScope,
} from "Common/Types/OnCallDutyPolicy/UserOverrideUtil";
import UserOverrideOverlap, {
  UserOverrideOverlapNote,
  UserOverrideTimes,
} from "Common/Types/OnCallDutyPolicy/UserOverrideOverlap";
import {
  SentenceOptions,
  translatePlural,
  translateTemplate,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * Every word the schedule screens use to describe a user override lives here.
 *
 * The screens answer one question — who gets paged — and an override is the
 * case where the honest answer has two names in it: the person the rotation put
 * on call, and the person their alerts are actually going to. The calendar used
 * to render only the second, in the substitute's own colour, which reads
 * exactly like an ordinary shift; a reader could not tell that a substitution
 * had happened at all, let alone whose. https://github.com/OneUptime/oneuptime
 *
 * Keeping the wording in one pure module means the block label, its tooltip,
 * the banner above the grid, the legend and the "on call right now" card cannot
 * describe the same substitution three different ways — and it means all of
 * them are testable without mounting a calendar.
 */

export interface OverrideUserDisplayInfo {
  name: string;
  email: string;
}

/*
 * The marker prefixed to an overridden block's label. A week-view column is
 * often too narrow for a name, let alone two, so the FIRST characters are the
 * only ones guaranteed to survive - which is why the cue that this block is a
 * substitution goes at the very front rather than in a trailing suffix.
 */
export const OVERRIDE_TITLE_MARKER: string = "⇄";

/*
 * The class the calendar puts on an overridden block. Defined here rather than
 * inline at the call site so the stylesheet rule
 * (.oneuptime-calendar-event--override in Common/UI/Components/Calendar/
 * Calendar.css) and the code that asks for it are greppable from each other.
 */
export const OVERRIDE_EVENT_CLASS_NAME: string =
  "oneuptime-calendar-event--override";

// Shown on the label/legend when a user has no name or email loaded.
export const UNKNOWN_USER_LABEL: string = translationKey("Unknown user");

/*
 * Who covers an override that names nobody: the rotation. The same words the
 * Add User Override form's "Who covers?" shows while nobody is picked.
 */
export const NEXT_IN_ROTATION_LABEL: string = translationKey(
  "Next person in the rotation",
);

export function getUserDisplayName(
  info: OverrideUserDisplayInfo | undefined,
): string {
  if (!info) {
    return translateTemplate(UNKNOWN_USER_LABEL);
  }
  return info.name || info.email || translateTemplate(UNKNOWN_USER_LABEL);
}

// "Alice Scheduled (alice@example.com)" when both are known.
export function formatUserLabel(
  info: OverrideUserDisplayInfo | undefined,
): string {
  if (!info) {
    return translateTemplate(UNKNOWN_USER_LABEL);
  }
  if (info.name && info.email) {
    return `${info.name} (${info.email})`;
  }
  return info.name || info.email || translateTemplate(UNKNOWN_USER_LABEL);
}

/*
 * Whether an override is for the schedule on screen alone, for one policy, or
 * for every policy.
 *
 * This is the difference the user themselves chose when they created it: from
 * the schedule (this schedule only, unless they said otherwise), from a
 * single policy's own User Overrides page, or from the project's On-Call >
 * Schedules > User Overrides page (global). A screen that shows the
 * substitution without the scope leaves the reader unable to answer "will
 * this cover the page I actually care about?", which for a policy-scoped
 * override is frequently no - or "does this change anything but this
 * schedule?", which for one on a policy or on every policy is frequently
 * yes (issue #16273).
 */
export interface OverrideScopeDescription {
  kind: UserOverrideScope;
  // Short enough for a pill: "This schedule", "Only for Database On-Call".
  label: string;
  // Which other schedules it changes, for a list: "No other schedule".
  reach: string;
  // A full sentence for tooltips and help text.
  detail: string;
}

export function describeOverrideScope(data: {
  onCallDutyPolicyId?: string | null | undefined;
  onCallDutyPolicyScheduleId?: string | null | undefined;
  policyName?: string | undefined;
}): OverrideScopeDescription {
  const kind: UserOverrideScope = UserOverrideUtil.getScope(data);

  // The schedule screens show no override of another schedule: it is this one.
  if (kind === UserOverrideScope.Schedule) {
    return {
      kind: kind,
      label: translateTemplate("This schedule"),
      reach: translateTemplate("No other schedule"),
      detail: translateTemplate(
        "This override is for this schedule only: it applies whichever on-call policy escalates here, and changes nothing else.",
      ),
    };
  }

  if (kind === UserOverrideScope.Global) {
    return {
      kind: kind,
      label: translateTemplate("All policies"),
      reach: translateTemplate("Every schedule and policy"),
      detail: translateTemplate(
        "This is a global override, so it applies to every on-call policy and every schedule.",
      ),
    };
  }

  /*
   * The name is fetched alongside the override, but a policy the viewer cannot
   * read (or one deleted between the two reads) leaves it blank. Say
   * "policy-scoped" rather than inventing a name or, worse, falling back to
   * "global" - claiming wider coverage than exists is the one error here that
   * could send somebody to bed expecting a page that never comes.
   */
  const reach: string = translateTemplate("Every schedule it uses");

  if (!data.policyName) {
    return {
      kind: kind,
      label: translateTemplate("Policy override"),
      reach: reach,
      detail: translateTemplate(
        "This override is scoped to one on-call policy, so it only re-routes alerts escalating through that policy.",
      ),
    };
  }

  return {
    kind: kind,
    label: translateTemplate("Only for {{policy}}", {
      policy: data.policyName,
    }),
    reach: reach,
    detail: translateTemplate(
      "This override is scoped to the {{policy}} policy, so it only re-routes alerts escalating through {{policy}}.",
      { policy: data.policyName },
    ),
  };
}

/*
 * The label painted on an overridden calendar block.
 *
 * The substitute comes first because the block's primary job is still "who is
 * on call in this slot", and that is them. What follows says whose slot it is.
 */
export function formatOverrideEventTitle(data: {
  substituteName: string;
  originalName: string;
}): string {
  // The marker stays in front whatever the language, so it survives a narrow column.
  return `${OVERRIDE_TITLE_MARKER} ${translateTemplate(
    "{{substitute}} (covering {{original}})",
    { substitute: data.substituteName, original: data.originalName },
  )}`;
}

/*
 * A hover text's line with an arrow from one value to the next: "Override:
 * {{original}} → {{substitute}}", "{{start}} → {{end}}". Each value is set
 * apart from the sentence (SentenceOptions' setsValuesApart), so the arrow
 * is the sentence's own and points the way its language reads: "←" in
 * Arabic and Persian. Filled in as they were, the values carried the arrow
 * with them - drawn from the left between two Latin names or two English
 * dates, from the right between two Persian names - and whichever way a
 * translation wrote it, it pointed back for some readers (#7610). A hover
 * text is only drawn, so the isolates' marks reach no record.
 */
const ARROW_BETWEEN_VALUES: SentenceOptions = { setsValuesApart: true };

/*
 * The hover text for an overridden block. Multi-line on purpose: this is where
 * a reader goes when the block itself is too narrow to have told them anything,
 * so it repeats the whole substitution rather than assuming the label was read.
 *
 * A skip says why it is this person: nobody was named, so the turn went to
 * the next person in the rotation who is not away.
 */
export function buildOverrideEventTooltip(data: {
  substituteName: string;
  originalName: string;
  overrideStartsAt: Date;
  overrideEndsAt: Date;
  scope: OverrideScopeDescription;
  timezone?: string | undefined;
  isSkip?: boolean | undefined;
}): string {
  if (data.isSkip) {
    return [
      translateTemplate("Skipped: {{original}} is away", {
        original: data.originalName,
      }),
      translateTemplate(
        "{{substitute}} is next in the rotation, so this turn is theirs.",
        { substitute: data.substituteName },
      ),
      translateTemplate(
        "Away: {{start}} → {{end}}",
        {
          start: formatShiftInstant(data.overrideStartsAt, data.timezone),
          end: formatShiftInstant(data.overrideEndsAt, data.timezone),
        },
        ARROW_BETWEEN_VALUES,
      ),
      data.scope.detail,
    ].join("\n");
  }

  return [
    translateTemplate(
      "Override: {{original}} → {{substitute}}",
      {
        original: data.originalName,
        substitute: data.substituteName,
      },
      ARROW_BETWEEN_VALUES,
    ),
    translateTemplate(
      "Alerts that would page {{original}} go to {{substitute}}.",
      { original: data.originalName, substitute: data.substituteName },
    ),
    translateTemplate(
      "Override window: {{start}} → {{end}}",
      {
        start: formatShiftInstant(data.overrideStartsAt, data.timezone),
        end: formatShiftInstant(data.overrideEndsAt, data.timezone),
      },
      ARROW_BETWEEN_VALUES,
    ),
    data.scope.detail,
  ].join("\n");
}

// The label for a block with nobody substituted in - an ordinary shift.
export function buildPlainEventTooltip(data: {
  userLabel: string;
  start: Date;
  end: Date;
  timezone?: string | undefined;
}): string {
  return [
    translateTemplate("On call: {{user}}", { user: data.userLabel }),
    translateTemplate(
      "{{start}} → {{end}}",
      {
        start: formatShiftInstant(data.start, data.timezone),
        end: formatShiftInstant(data.end, data.timezone),
      },
      ARROW_BETWEEN_VALUES,
    ),
  ].join("\n");
}

/*
 * One row of the "Active overrides" panel: the whole substitution stated once,
 * in the order the reader asks it - who was overridden, who is being paged
 * instead, for how long, and under what scope.
 */
export interface OverrideSummaryRow {
  key: string;
  /*
   * The override's id, for its Edit (issue #7631); "" for a record read
   * without one.
   */
  overrideId: string;
  /*
   * The one policy or the one schedule it is for, each "" when it is not:
   * both are for a global override, and who may edit it differs.
   */
  onCallDutyPolicyId: string;
  onCallDutyPolicyScheduleId: string;
  /*
   * Saved before overlaps were refused (issue #7630): the other override of
   * the same person in its scope that it overlaps, and which of the two is
   * used there. Absent for most rows.
   */
  overlapNote?: UserOverrideOverlapNote<UserOverrideTimes> | undefined;
  originalUserId: string;
  originalName: string;
  // "" for a skip: nobody is named, the next person in the rotation covers.
  substituteUserId: string;
  substituteName: string;
  // True when nobody is named to cover: the person is skipped.
  isSkip: boolean;
  startsAt: Date;
  endsAt: Date;
  scope: OverrideScopeDescription;
  // True when the override is in force at the instant the panel was built.
  isActiveNow: boolean;
}

/*
 * Turn the fetched override records into panel rows, newest-starting first
 * among the ones already running.
 *
 * Records whose window has entirely passed are dropped: the panel sits above a
 * calendar the reader can navigate into the past, but its claim is about what
 * is in force, and listing a finished substitution there would read as one that
 * still applies.
 */
export function buildOverrideSummaryRows(data: {
  records: Array<UserOverrideRecord | UserOverrideTimes>;
  userInfoById: Dictionary<OverrideUserDisplayInfo>;
  policyNameById: Dictionary<string>;
  now: Date;
}): Array<OverrideSummaryRow> {
  const rows: Array<OverrideSummaryRow> = [];

  // Two of one person in one scope that overlap: saved before the rule.
  const overlapNotes: Map<
    string,
    UserOverrideOverlapNote<UserOverrideTimes>
  > = UserOverrideOverlap.getOverlapNotes(
    data.records as Array<UserOverrideTimes>,
    data.now,
  );

  for (const record of data.records) {
    if (OneUptimeDate.isOnOrBefore(record.endsAt, data.now)) {
      continue;
    }

    const policyId: string = record.onCallDutyPolicyId || "";
    const scheduleId: string = record.onCallDutyPolicyScheduleId || "";
    const substituteUserId: string = record.routeAlertsToUserId || "";
    const overrideId: string = (record as UserOverrideTimes).id || "";

    rows.push({
      key: `${record.overrideUserId}-${substituteUserId || "rotation"}-${record.startsAt.getTime()}-${record.endsAt.getTime()}-${scheduleId || policyId}`,
      overrideId: overrideId,
      onCallDutyPolicyId: policyId,
      onCallDutyPolicyScheduleId: scheduleId,
      overlapNote: overrideId
        ? overlapNotes.get(overrideId.toLowerCase())
        : undefined,
      originalUserId: record.overrideUserId,
      originalName: getUserDisplayName(
        data.userInfoById[record.overrideUserId],
      ),
      substituteUserId: substituteUserId,
      substituteName: substituteUserId
        ? getUserDisplayName(data.userInfoById[substituteUserId])
        : translateTemplate(NEXT_IN_ROTATION_LABEL),
      isSkip: !substituteUserId,
      startsAt: record.startsAt,
      endsAt: record.endsAt,
      scope: describeOverrideScope({
        onCallDutyPolicyId: record.onCallDutyPolicyId,
        onCallDutyPolicyScheduleId: record.onCallDutyPolicyScheduleId,
        ...(policyId && data.policyNameById[policyId]
          ? { policyName: data.policyNameById[policyId]! }
          : {}),
      }),
      isActiveNow:
        OneUptimeDate.isOnOrBefore(record.startsAt, data.now) &&
        OneUptimeDate.isAfter(record.endsAt, data.now),
    });
  }

  /*
   * In force first, then by start. A reader scanning this panel during an
   * incident wants the substitution that is live right now, not the one booked
   * for next month, and sorting by start alone would bury it under any override
   * that happens to have started earlier.
   */
  return rows.sort((a: OverrideSummaryRow, b: OverrideSummaryRow) => {
    if (a.isActiveNow !== b.isActiveNow) {
      return a.isActiveNow ? -1 : 1;
    }
    return a.startsAt.getTime() - b.startsAt.getTime();
  });
}

/*
 * "Covering Alice Scheduled" / "Covering Alice Scheduled and 2 others" for the
 * calendar legend, where one substitute can stand in for several people and the
 * chip has room for roughly one name.
 */
export function describeSubstituteCoverage(data: {
  substituteUserId: string;
  records: Array<UserOverrideRecord>;
  userInfoById: Dictionary<OverrideUserDisplayInfo>;
}): string {
  const names: Array<string> = [];
  const seen: Set<string> = new Set<string>();

  for (const record of data.records) {
    if (record.routeAlertsToUserId !== data.substituteUserId) {
      continue;
    }
    if (seen.has(record.overrideUserId)) {
      continue;
    }
    seen.add(record.overrideUserId);
    names.push(getUserDisplayName(data.userInfoById[record.overrideUserId]));
  }

  if (names.length === 0) {
    // A substitute with no record behind them should not exist; say the least.
    return translateTemplate("Covering");
  }

  if (names.length === 1) {
    return translateTemplate("Covering {{name}}", { name: names[0]! });
  }

  if (names.length === 2) {
    return translateTemplate("Covering {{first}} and {{second}}", {
      first: names[0]!,
      second: names[1]!,
    });
  }

  return translatePlural(
    {
      one: "Covering {{name}} and {{count}} other",
      other: "Covering {{name}} and {{count}} others",
    },
    names.length - 1,
    { name: names[0]! },
  );
}

/*
 * The one-line explanation shown beside the "on call right now" name and on
 * each upcoming hand-off: who this person is standing in for.
 */
export function describeShiftOverride(data: {
  override: OverrideEventMeta;
  userInfoById: Dictionary<OverrideUserDisplayInfo>;
  policyNameById: Dictionary<string>;
}): {
  originalName: string;
  scope: OverrideScopeDescription;
  // "Covering for Alice Scheduled"
  coveringLabel: string;
  /*
   * Nobody was named to cover: the person is skipped, and this one is next
   * in the rotation.
   */
  isSkip: boolean;
} {
  const originalName: string = getUserDisplayName(
    data.userInfoById[data.override.originalUserId],
  );

  const policyId: string = data.override.onCallDutyPolicyId || "";

  const scope: OverrideScopeDescription = describeOverrideScope({
    onCallDutyPolicyId: data.override.onCallDutyPolicyId,
    onCallDutyPolicyScheduleId: data.override.onCallDutyPolicyScheduleId,
    ...(policyId && data.policyNameById[policyId]
      ? { policyName: data.policyNameById[policyId]! }
      : {}),
  });

  return {
    originalName,
    scope,
    coveringLabel: translateTemplate("Covering for {{name}}", {
      name: originalName,
    }),
    isSkip: data.override.isSkip === true,
  };
}
