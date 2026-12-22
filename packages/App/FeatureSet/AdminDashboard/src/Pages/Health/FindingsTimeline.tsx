import {
  FindingsDayTone,
  FindingsTimelineChangeMark,
  FindingsTimelineDay,
  FindingsTimelineLane,
  FindingsTimelineLayout,
  FindingsTimelineQuiet,
  FindingsTimelineQuietReason,
  FindingsTimelineSegment,
  getFindingsDayTone,
  TimelineSpan,
} from "./FindingsTimelineLayout";
import {
  formatHistoryMoment,
  getHistoryPeriodSentence,
} from "./FindingsHistoryData";
import {
  getInstanceChangeSentence,
  INSTANCE_CHANGE_COPY,
} from "./InstanceChangeWords";
import OneUptimeDate from "Common/Types/Date";
import { InstallationHealthLevel } from "Common/Types/InstallationHealth/InstallationHealth";
import {
  InstanceChange,
  InstanceChangeKind,
} from "Common/Types/InstallationHealth/InstanceChanges";
import { translationKey } from "Common/Types/Translator";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import { writeReaderDay } from "Common/UI/Utils/ReaderMoments";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { CSSProperties, FunctionComponent, ReactElement } from "react";

/*
 * THE LAST 30 DAYS OF WHAT NEEDED ATTENTION, AS A TIMELINE (#12786).
 *
 * One lane per kind of finding, red while it needed fixing and amber while
 * it was a warning; grey where no check ran, so a quiet stretch is never
 * read as a healthy one. Under the lanes, each day's score: the share of
 * its 5-minute checks that found nothing to fix. The axis names its first
 * and its last day.
 *
 * Time runs from the left in every language (dir="ltr", ReadingDirection's
 * TIME_CHARTS); the lanes' names sit where the reader's language starts a
 * line. Each period is listed in words under the timeline, so nothing here
 * is only said on hover.
 *
 * Above the lanes, what changed on the server (#12800): a mark for each
 * process that started, each version change, each save of server settings
 * and each migration run, its words on hover and to a screen reader. Those
 * of the 2 hours before a finding began are also said under it, in the
 * list.
 */

export const FINDINGS_TIMELINE_COPY: {
  neededFixing: string;
  warning: string;
  notChecked: string;
  notRecorded: string;
  dailyScore: string;
  dayScore: { one: string; other: string };
  dayNotChecked: string;
  // The changes on the server (#12800), by the kind a mark is drawn as.
  versionChanged: string;
  migrationsRan: string;
  settingsChanged: string;
  processStarted: string;
} = {
  neededFixing: translationKey("Needed fixing"),
  warning: translationKey("Warning"),
  notChecked: translationKey("Not checked"),
  notRecorded: translationKey("Not recorded yet"),
  dailyScore: translationKey("Daily score"),
  dayScore: {
    one: "{{day}}: {{percent}}% of 1 check found nothing to fix.",
    other: "{{day}}: {{percent}}% of {{count}} checks found nothing to fix.",
  },
  dayNotChecked: translationKey("{{day}}: not checked."),
  versionChanged: translationKey("Version changed"),
  migrationsRan: translationKey("Migrations ran"),
  settingsChanged: translationKey("Settings changed"),
  processStarted: translationKey("Process started"),
};

const LEVEL_CLASS_NAMES: Record<InstallationHealthLevel, string> = {
  [InstallationHealthLevel.Fix]: "bg-red-500",
  [InstallationHealthLevel.Warn]: "bg-amber-400",
  /*
   * Info (#12885) opens no period (planInstallationHealthPeriodChanges), so
   * the record draws none: calm, as its row on the Health page, if one came.
   */
  [InstallationHealthLevel.Info]: "bg-blue-400",
};

const QUIET_CLASS_NAMES: Record<FindingsTimelineQuietReason, string> = {
  [FindingsTimelineQuietReason.NotChecked]: "bg-gray-300",
  [FindingsTimelineQuietReason.NotRecorded]: "bg-gray-100",
};

const CHANGE_CLASS_NAMES: Record<InstanceChangeKind, string> = {
  [InstanceChangeKind.VersionChanged]: "bg-indigo-600",
  [InstanceChangeKind.MigrationsRan]: "bg-violet-500",
  [InstanceChangeKind.SettingsChanged]: "bg-sky-500",
  [InstanceChangeKind.ProcessStarted]: "bg-gray-400",
};

const CHANGE_LEGEND: Array<{ kind: InstanceChangeKind; text: string }> = [
  {
    kind: InstanceChangeKind.VersionChanged,
    text: FINDINGS_TIMELINE_COPY.versionChanged,
  },
  {
    kind: InstanceChangeKind.MigrationsRan,
    text: FINDINGS_TIMELINE_COPY.migrationsRan,
  },
  {
    kind: InstanceChangeKind.SettingsChanged,
    text: FINDINGS_TIMELINE_COPY.settingsChanged,
  },
  {
    kind: InstanceChangeKind.ProcessStarted,
    text: FINDINGS_TIMELINE_COPY.processStarted,
  },
];

// The most changes a mark's words name; the rest are counted.
const CHANGES_NAMED_PER_MARK: number = 5;

const DAY_TONE_CLASS_NAMES: Record<FindingsDayTone, string> = {
  [FindingsDayTone.None]: "bg-gray-200",
  [FindingsDayTone.Good]: "bg-green-500",
  [FindingsDayTone.Some]: "bg-amber-400",
  [FindingsDayTone.Bad]: "bg-red-500",
};

/*
 * The lanes' names: as wide on every row, so the tracks line up, and
 * wrapped, never cut off: a phone shows no tooltip.
 */
const LANE_NAME_CLASS_NAME: string =
  "w-28 flex-shrink-0 break-words text-sm text-gray-700 sm:w-48";

// A span's place on its track; a period of one check is still a mark.
const getSpanStyle: (span: TimelineSpan) => CSSProperties = (
  span: TimelineSpan,
): CSSProperties => {
  return {
    left: `${span.startPercent}%`,
    width: `${span.widthPercent}%`,
    minWidth: "3px",
  };
};

const Legend: FunctionComponent<{
  translator: Translator;
  // The kinds of change the timeline marks: each gets a key.
  changeKinds: Array<InstanceChangeKind>;
}> = (props: {
  translator: Translator;
  changeKinds: Array<InstanceChangeKind>;
}): ReactElement => {
  const items: Array<{ className: string; text: string }> = [
    {
      className: LEVEL_CLASS_NAMES[InstallationHealthLevel.Fix],
      text: FINDINGS_TIMELINE_COPY.neededFixing,
    },
    {
      className: LEVEL_CLASS_NAMES[InstallationHealthLevel.Warn],
      text: FINDINGS_TIMELINE_COPY.warning,
    },
    {
      className: QUIET_CLASS_NAMES[FindingsTimelineQuietReason.NotChecked],
      text: FINDINGS_TIMELINE_COPY.notChecked,
    },
    {
      className: QUIET_CLASS_NAMES[FindingsTimelineQuietReason.NotRecorded],
      text: FINDINGS_TIMELINE_COPY.notRecorded,
    },
    ...CHANGE_LEGEND.filter(
      (item: { kind: InstanceChangeKind; text: string }): boolean => {
        return props.changeKinds.includes(item.kind);
      },
    ).map(
      (item: {
        kind: InstanceChangeKind;
        text: string;
      }): { className: string; text: string } => {
        return { className: CHANGE_CLASS_NAMES[item.kind], text: item.text };
      },
    ),
  ];

  return (
    <ul
      className="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-gray-600"
      data-testid="findings-timeline-legend"
    >
      {items.map((item: { className: string; text: string }): ReactElement => {
        return (
          <li key={item.text} className="flex items-center gap-1.5">
            <span
              aria-hidden="true"
              className={`h-2.5 w-2.5 rounded-sm ${item.className}`}
            />
            {props.translator.translateTemplate(item.text)}
          </li>
        );
      })}
    </ul>
  );
};

// The stretches nobody knows about, under a lane's segments.
const QuietSpans: FunctionComponent<{
  quiet: Array<FindingsTimelineQuiet>;
}> = (props: { quiet: Array<FindingsTimelineQuiet> }): ReactElement => {
  return (
    <>
      {props.quiet.map(
        (quiet: FindingsTimelineQuiet, index: number): ReactElement => {
          return (
            <span
              key={`${quiet.reason}-${index}`}
              className={`absolute inset-y-0 ${QUIET_CLASS_NAMES[quiet.reason]}`}
              style={getSpanStyle(quiet)}
              data-quiet={quiet.reason}
            />
          );
        },
      )}
    </>
  );
};

// A mark's words: each change it holds, with when, newest first.
const getChangeMarkWords: (data: {
  mark: FindingsTimelineChangeMark;
  translator: Translator;
}) => string = (data: {
  mark: FindingsTimelineChangeMark;
  translator: Translator;
}): string => {
  const named: Array<string> = data.mark.changes
    .slice(0, CHANGES_NAMED_PER_MARK)
    .map((change: InstanceChange): string => {
      return data.translator.translateTemplate(INSTANCE_CHANGE_COPY.changeAt, {
        time: formatHistoryMoment(change.at),
        change: getInstanceChangeSentence({
          change: change,
          translator: data.translator,
        }),
      });
    });
  const more: number = data.mark.changes.length - named.length;

  if (more > 0) {
    named.push(
      data.translator.translatePlural(INSTANCE_CHANGE_COPY.moreChanges, more),
    );
  }

  return named.join(" ");
};

// The lane of what changed on the server, above the findings.
const ChangesLane: FunctionComponent<{
  marks: Array<FindingsTimelineChangeMark>;
  translator: Translator;
}> = (props: {
  marks: Array<FindingsTimelineChangeMark>;
  translator: Translator;
}): ReactElement => {
  return (
    <div
      className="flex items-center gap-3"
      data-testid="findings-timeline-changes"
    >
      <span className={LANE_NAME_CLASS_NAME}>
        {props.translator.translateTemplate(INSTANCE_CHANGE_COPY.changes)}
      </span>
      <div dir="ltr" className="relative h-4 min-w-0 flex-1">
        {props.marks.map((mark: FindingsTimelineChangeMark): ReactElement => {
          const words: string = getChangeMarkWords({
            mark: mark,
            translator: props.translator,
          });

          return (
            <Tooltip
              key={`${mark.kind}-${mark.atPercent}`}
              text={words}
              isTextTranslated={true}
            >
              <span
                role="img"
                tabIndex={0}
                aria-label={words}
                className={`absolute inset-y-0 w-1 -translate-x-1/2 rounded-sm ${CHANGE_CLASS_NAMES[mark.kind]}`}
                style={{ left: `${mark.atPercent}%` }}
                data-testid="findings-timeline-change"
                data-kind={mark.kind}
                data-count={String(mark.changes.length)}
              />
            </Tooltip>
          );
        })}
      </div>
    </div>
  );
};

export interface ComponentProps {
  layout: FindingsTimelineLayout;
  now: Date;
}

const FindingsTimeline: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const layout: FindingsTimelineLayout = props.layout;

  return (
    <div className="space-y-3" data-testid="findings-timeline">
      <Legend
        translator={translator}
        changeKinds={layout.changes.map(
          (mark: FindingsTimelineChangeMark): InstanceChangeKind => {
            return mark.kind;
          },
        )}
      />
      <div className="space-y-2">
        {layout.changes.length > 0 ? (
          <ChangesLane marks={layout.changes} translator={translator} />
        ) : (
          <></>
        )}
        {layout.lanes.map((lane: FindingsTimelineLane): ReactElement => {
          const title: string = translator.translateTemplate(lane.title);

          return (
            <div
              key={`${lane.key}-${lane.title}`}
              className="flex items-center gap-3"
              data-testid="findings-timeline-lane"
              data-lane={lane.key}
              data-level={lane.level}
            >
              <span className={LANE_NAME_CLASS_NAME}>{title}</span>
              {/*
               * Drawn for the eye only: each of its periods is listed in
               * words below.
               */}
              <div
                dir="ltr"
                aria-hidden="true"
                className="relative h-4 min-w-0 flex-1 overflow-hidden rounded bg-gray-50"
              >
                <QuietSpans quiet={layout.quiet} />
                {lane.segments.map(
                  (
                    segment: FindingsTimelineSegment,
                    index: number,
                  ): ReactElement => {
                    return (
                      <Tooltip
                        key={`${segment.period.findingKey}-${index}`}
                        text={getHistoryPeriodSentence({
                          period: segment.period,
                          now: props.now,
                          translator: translator,
                        })}
                        isTextTranslated={true}
                      >
                        <span
                          className={`absolute inset-y-0 rounded-sm ${LEVEL_CLASS_NAMES[segment.level]}`}
                          style={getSpanStyle(segment)}
                          data-testid="findings-timeline-segment"
                          data-level={segment.level}
                        />
                      </Tooltip>
                    );
                  },
                )}
              </div>
            </div>
          );
        })}
      </div>
      <div
        className="flex items-center gap-3"
        data-testid="findings-timeline-days"
      >
        <span className={LANE_NAME_CLASS_NAME}>
          {translator.translateTemplate(FINDINGS_TIMELINE_COPY.dailyScore)}
        </span>
        <div dir="ltr" className="relative h-4 min-w-0 flex-1">
          {layout.days.map((cell: FindingsTimelineDay): ReactElement => {
            const day: string = writeReaderDay(
              OneUptimeDate.fromString(cell.day.startsAt),
            );
            const words: string =
              cell.day.scorePercent === null
                ? translator.translateTemplate(
                    FINDINGS_TIMELINE_COPY.dayNotChecked,
                    { day: day },
                  )
                : translator.translatePlural(
                    FINDINGS_TIMELINE_COPY.dayScore,
                    cell.day.checkCount,
                    {
                      day: day,
                      percent: translator.formatNumber(cell.day.scorePercent),
                    },
                  );

            return (
              <Tooltip
                key={cell.day.startsAt}
                text={words}
                isTextTranslated={true}
              >
                <span
                  role="img"
                  tabIndex={0}
                  aria-label={words}
                  className={`absolute inset-y-0 rounded-sm border border-white ${DAY_TONE_CLASS_NAMES[getFindingsDayTone(cell.day.scorePercent)]}`}
                  style={getSpanStyle(cell)}
                  data-testid="findings-timeline-day"
                  data-score={
                    cell.day.scorePercent === null
                      ? ""
                      : String(cell.day.scorePercent)
                  }
                />
              </Tooltip>
            );
          })}
        </div>
      </div>
      <div className="flex items-center gap-3">
        <span className={LANE_NAME_CLASS_NAME} />
        {/* The axis names the window's first day and its last, today. */}
        <div
          dir="ltr"
          className="flex min-w-0 flex-1 justify-between text-xs text-gray-500"
          data-testid="findings-timeline-axis"
        >
          <span>{writeReaderDay(OneUptimeDate.fromString(layout.from))}</span>
          <span>{writeReaderDay(OneUptimeDate.fromString(layout.to))}</span>
        </div>
      </div>
    </div>
  );
};

export default FindingsTimeline;
