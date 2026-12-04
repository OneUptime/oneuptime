import { InstallationHealthLevel } from "Common/Types/InstallationHealth/InstallationHealth";
import {
  getInstallationHealthPeriodEnd,
  InstallationHealthDayScore,
  InstallationHealthHistoryAnswer,
  InstallationHealthHistoryPeriod,
} from "Common/Types/InstallationHealth/InstallationHealthHistory";
import {
  InstanceChange,
  InstanceChangeKind,
} from "Common/Types/InstallationHealth/InstanceChanges";

/*
 * WHERE THE HISTORY PAGE DRAWS EACH THING (#12786).
 *
 * The timeline runs from the start of the window's first day, on the left,
 * to now, on the right, in every language (FindingsTimeline draws it
 * dir="ltr"). Each thing on it is a span: where it starts and how wide it
 * is, as a share of the window.
 *
 *   - A lane per kind of finding: a finding a server lists for each probe or
 *     for each Valkey shares one lane, as does each finding whose title is
 *     the same ("Database migrations" pending, then failed). Its periods are
 *     its segments, red when they needed fixing at their worst, amber when
 *     they were a warning.
 *   - The stretches nobody knows about: before the first check kept ("not
 *     recorded yet") and where no check ran ("not checked"). Drawn grey,
 *     never as healthy.
 *   - A day's score under the lanes, its cell as wide as its day.
 *   - What changed on the server (#12800), as marks on a lane of their own
 *     above the findings: changes close enough to share a place share a
 *     mark.
 */

export interface TimelineSpan {
  // From the window's start, in percent of the window.
  startPercent: number;
  widthPercent: number;
}

export interface FindingsTimelineSegment extends TimelineSpan {
  level: InstallationHealthLevel;
  period: InstallationHealthHistoryPeriod;
  // Still open at the window's end.
  isOpen: boolean;
}

export interface FindingsTimelineLane {
  key: string;
  // The lane's English title (a finding's title), looked up when drawn.
  title: string;
  // Its worst level in the window.
  level: InstallationHealthLevel;
  isOpen: boolean;
  segments: Array<FindingsTimelineSegment>;
}

export enum FindingsTimelineQuietReason {
  NotRecorded = "notRecorded",
  NotChecked = "notChecked",
}

export interface FindingsTimelineQuiet extends TimelineSpan {
  reason: FindingsTimelineQuietReason;
}

export interface FindingsTimelineDay extends TimelineSpan {
  day: InstallationHealthDayScore;
}

/*
 * The changes at one place on the timeline, newest first, drawn in the
 * colour of the one that matters most (CHANGE_KINDS_BY_WEIGHT).
 */
export interface FindingsTimelineChangeMark {
  // From the window's start, in percent of the window.
  atPercent: number;
  kind: InstanceChangeKind;
  changes: Array<InstanceChange>;
}

export interface FindingsTimelineLayout {
  from: string;
  to: string;
  lanes: Array<FindingsTimelineLane>;
  quiet: Array<FindingsTimelineQuiet>;
  days: Array<FindingsTimelineDay>;
  changes: Array<FindingsTimelineChangeMark>;
}

/*
 * A mark's width, in percent of the window: the changes in one such step
 * share a mark, so a burst of restarts is one mark, not a smear.
 */
export const CHANGE_MARK_STEP_PERCENT: number = 0.5;

// Which change a shared mark is drawn as: the first of these it holds.
export const CHANGE_KINDS_BY_WEIGHT: ReadonlyArray<InstanceChangeKind> = [
  InstanceChangeKind.VersionChanged,
  InstanceChangeKind.MigrationsRan,
  InstanceChangeKind.SettingsChanged,
  InstanceChangeKind.ProcessStarted,
];

/*
 * The changes in the window as marks: each at its place, those in the same
 * step of CHANGE_MARK_STEP_PERCENT together, the marks from the left.
 */
export const getFindingsTimelineChangeMarks: (data: {
  changes: ReadonlyArray<InstanceChange>;
  from: number;
  to: number;
}) => Array<FindingsTimelineChangeMark> = (data: {
  changes: ReadonlyArray<InstanceChange>;
  from: number;
  to: number;
}): Array<FindingsTimelineChangeMark> => {
  const length: number = data.to - data.from;
  const marks: Map<number, FindingsTimelineChangeMark> = new Map<
    number,
    FindingsTimelineChangeMark
  >();

  if (length <= 0) {
    return [];
  }

  const newestFirst: Array<InstanceChange> = [...data.changes].sort(
    (left: InstanceChange, right: InstanceChange): number => {
      return Date.parse(right.at) - Date.parse(left.at);
    },
  );

  for (const change of newestFirst) {
    const time: number = Date.parse(change.at);

    if (!Number.isFinite(time) || time < data.from || time > data.to) {
      continue;
    }

    const atPercent: number = ((time - data.from) / length) * 100;
    const step: number = Math.round(atPercent / CHANGE_MARK_STEP_PERCENT);
    const mark: FindingsTimelineChangeMark | undefined = marks.get(step);

    if (!mark) {
      marks.set(step, {
        atPercent: atPercent,
        kind: change.kind,
        changes: [change],
      });
      continue;
    }

    mark.changes.push(change);

    if (
      CHANGE_KINDS_BY_WEIGHT.indexOf(change.kind) <
      CHANGE_KINDS_BY_WEIGHT.indexOf(mark.kind)
    ) {
      mark.kind = change.kind;
    }
  }

  return Array.from(marks.values()).sort(
    (
      left: FindingsTimelineChangeMark,
      right: FindingsTimelineChangeMark,
    ): number => {
      return left.atPercent - right.atPercent;
    },
  );
};

const toTime: (value: string | null | undefined) => number | null = (
  value: string | null | undefined,
): number | null => {
  if (!value) {
    return null;
  }

  const time: number = Date.parse(value);
  return Number.isFinite(time) ? time : null;
};

/*
 * A stretch of time as a span of the window, cut to the window; null when
 * it is not in it. A stretch of no length keeps its place: drawn at least a
 * few pixels wide, a check that saw a finding once still shows.
 */
export const getTimelineSpan: (data: {
  from: number;
  to: number;
  start: number;
  end: number;
}) => TimelineSpan | null = (data: {
  from: number;
  to: number;
  start: number;
  end: number;
}): TimelineSpan | null => {
  const length: number = data.to - data.from;

  if (length <= 0 || data.end < data.from || data.start > data.to) {
    return null;
  }

  const start: number = Math.max(data.from, data.start);
  const end: number = Math.max(start, Math.min(data.to, data.end));

  return {
    startPercent: ((start - data.from) / length) * 100,
    widthPercent: ((end - start) / length) * 100,
  };
};

/*
 * Where a period ends on the timeline: when it cleared; while it is open,
 * now - or, once the Workers stopped recording, its last check, since
 * nobody knows what came after.
 */
const getSegmentEnd: (data: {
  period: InstallationHealthHistoryPeriod;
  history: InstallationHealthHistoryAnswer;
  to: number;
}) => number = (data: {
  period: InstallationHealthHistoryPeriod;
  history: InstallationHealthHistoryAnswer;
  to: number;
}): number => {
  const end: number | null = toTime(
    getInstallationHealthPeriodEnd(data.period),
  );

  if (end !== null) {
    return end;
  }

  if (data.history.isRecording) {
    return data.to;
  }

  return toTime(data.period.lastSeenAt) ?? data.to;
};

export const getFindingsTimelineLayout: (
  history: InstallationHealthHistoryAnswer,
) => FindingsTimelineLayout = (
  history: InstallationHealthHistoryAnswer,
): FindingsTimelineLayout => {
  const from: number = Date.parse(history.from);
  const to: number = Date.parse(history.to);
  const lanesByTitle: Map<
    string,
    FindingsTimelineLane & { lastAt: number; hasFix: boolean }
  > = new Map();

  for (const period of history.periods) {
    const end: number = getSegmentEnd({
      period: period,
      history: history,
      to: to,
    });
    const span: TimelineSpan | null = getTimelineSpan({
      from: from,
      to: to,
      start: Date.parse(period.openedAt),
      end: end,
    });

    if (!span) {
      continue;
    }

    const isOpen: boolean = !getInstallationHealthPeriodEnd(period);
    const title: string = period.worstFinding.title || period.kind;
    const lane: FindingsTimelineLane & { lastAt: number; hasFix: boolean } =
      lanesByTitle.get(title) || {
        key: period.kind,
        title: title,
        level: InstallationHealthLevel.Warn,
        isOpen: false,
        segments: [],
        lastAt: 0,
        hasFix: false,
      };

    lane.segments.push({
      ...span,
      level: period.level,
      period: period,
      isOpen: isOpen,
    });
    lane.isOpen = lane.isOpen || isOpen;
    lane.hasFix = lane.hasFix || period.level === InstallationHealthLevel.Fix;
    lane.level = lane.hasFix
      ? InstallationHealthLevel.Fix
      : InstallationHealthLevel.Warn;
    lane.lastAt = Math.max(lane.lastAt, end);
    lanesByTitle.set(title, lane);
  }

  /*
   * What is there now first, then what needed fixing, then the most recent:
   * the lane the reader came for is at the top.
   */
  const lanes: Array<FindingsTimelineLane> = Array.from(lanesByTitle.values())
    .sort(
      (
        left: FindingsTimelineLane & { lastAt: number; hasFix: boolean },
        right: FindingsTimelineLane & { lastAt: number; hasFix: boolean },
      ): number => {
        if (left.isOpen !== right.isOpen) {
          return left.isOpen ? -1 : 1;
        }

        if (left.hasFix !== right.hasFix) {
          return left.hasFix ? -1 : 1;
        }

        return right.lastAt - left.lastAt;
      },
    )
    .map(
      (
        lane: FindingsTimelineLane & { lastAt: number; hasFix: boolean },
      ): FindingsTimelineLane => {
        // Oldest first, as the timeline reads.
        const segments: Array<FindingsTimelineSegment> = [
          ...lane.segments,
        ].sort(
          (
            left: FindingsTimelineSegment,
            right: FindingsTimelineSegment,
          ): number => {
            return left.startPercent - right.startPercent;
          },
        );

        return {
          key: lane.key,
          title: lane.title,
          level: lane.level,
          isOpen: lane.isOpen,
          segments: segments,
        };
      },
    );

  const quiet: Array<FindingsTimelineQuiet> = [];
  const firstCheckAt: number | null = toTime(history.firstCheckAt);
  const notRecorded: TimelineSpan | null = getTimelineSpan({
    from: from,
    to: to,
    start: from,
    end: firstCheckAt === null ? to : firstCheckAt,
  });

  if (notRecorded && notRecorded.widthPercent > 0) {
    quiet.push({
      ...notRecorded,
      reason: FindingsTimelineQuietReason.NotRecorded,
    });
  }

  for (const gap of history.gaps) {
    const span: TimelineSpan | null = getTimelineSpan({
      from: from,
      to: to,
      start: Date.parse(gap.from),
      end: Date.parse(gap.to),
    });

    if (span && span.widthPercent > 0) {
      quiet.push({ ...span, reason: FindingsTimelineQuietReason.NotChecked });
    }
  }

  const days: Array<FindingsTimelineDay> = [];

  history.days.forEach(
    (day: InstallationHealthDayScore, index: number): void => {
      const next: InstallationHealthDayScore | undefined =
        history.days[index + 1];
      const span: TimelineSpan | null = getTimelineSpan({
        from: from,
        to: to,
        start: Date.parse(day.startsAt),
        end: next ? Date.parse(next.startsAt) : to,
      });

      if (span) {
        days.push({ ...span, day: day });
      }
    },
  );

  return {
    from: history.from,
    to: history.to,
    lanes: lanes,
    quiet: quiet,
    days: days,
    changes: getFindingsTimelineChangeMarks({
      changes: history.changes,
      from: from,
      to: to,
    }),
  };
};

/*
 * A day's score as a colour, from the share of its checks that found
 * nothing to fix: green when none did, amber when some did for at most a
 * twentieth of the day (about an hour), red past that. Grey: not checked.
 */
export enum FindingsDayTone {
  None = "none",
  Good = "good",
  Some = "some",
  Bad = "bad",
}

export const FINDINGS_DAY_SCORE_RED_BELOW_PERCENT: number = 95;

export const getFindingsDayTone: (
  scorePercent: number | null,
) => FindingsDayTone = (scorePercent: number | null): FindingsDayTone => {
  if (scorePercent === null) {
    return FindingsDayTone.None;
  }

  if (scorePercent >= 100) {
    return FindingsDayTone.Good;
  }

  return scorePercent >= FINDINGS_DAY_SCORE_RED_BELOW_PERCENT
    ? FindingsDayTone.Some
    : FindingsDayTone.Bad;
};
