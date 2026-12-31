import OneUptimeDate from "Common/Types/Date";
import DayBars, {
  DAY_BAR_CLASS_NAME,
  DayBarsColumn,
  getDayBarStyle,
} from "Common/UI/Components/Graphs/DayBars";
import { DailyUptimeEntry } from "Common/Utils/NetworkSite/SiteUptimeUtil";
import React, { FunctionComponent, ReactElement } from "react";
import { ComposedValue, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { figureInSentence } from "../ResourcePart/SentenceDigits";

export interface ComponentProps {
  entries: Array<DailyUptimeEntry>;
  // Below this, a day is drawn as bad rather than merely imperfect.
  goodThresholdPercent?: number | undefined;
}

const DEFAULT_GOOD_THRESHOLD_PERCENT: number = 99.9;

const GAP_IN_PX: number = 3;

/*
 * One bar per 24-hour slice, oldest on the left.
 *
 * This exists because a 30-day average cannot show a bad day. A full day of
 * outage inside a 30-day window costs 3.3 points, so a site that was dark
 * for a whole Tuesday still reports 96.7% for the month — a number that
 * looks like a rounding artifact rather than a day-long outage. The strip
 * puts the same data on an axis where one bad day is one bad bar.
 *
 * Four states, deliberately distinguished:
 *   - measured and healthy (green)
 *   - measured and degraded / down (amber / red by depth)
 *   - fully inside a maintenance window (striped amber — there was nothing
 *     left to measure, which is not the same as a perfect day)
 *   - before the site's timeline begins (hollow — we were not watching)
 */
const SiteDailyUptimeStrip: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const goodThreshold: number =
    props.goodThresholdPercent ?? DEFAULT_GOOD_THRESHOLD_PERCENT;

  if (props.entries.length === 0) {
    return <></>;
  }

  type ToneFunction = (entry: DailyUptimeEntry) => string;

  const toneClass: ToneFunction = (entry: DailyUptimeEntry): string => {
    if (entry.isFullyMaintained) {
      return "bg-amber-200";
    }
    if (!entry.hasTimelineCoverage || entry.uptimePercent === null) {
      return "border border-dashed border-gray-300 bg-white";
    }
    if (entry.uptimePercent >= goodThreshold) {
      return "bg-emerald-500";
    }
    if (entry.uptimePercent >= 95) {
      return "bg-amber-400";
    }
    return "bg-red-500";
  };

  type LabelFunction = (entry: DailyUptimeEntry) => string;

  const tooltipFor: LabelFunction = (entry: DailyUptimeEntry): string => {
    const day: string = OneUptimeDate.getDateAsLocalFormattedString(
      entry.dayStart,
      true,
    );

    if (entry.isFullyMaintained) {
      return translator.translateTemplate(
        "{{day}} — entirely inside a scheduled maintenance window; not counted.",
        { day: day },
      );
    }

    if (!entry.hasTimelineCoverage || entry.uptimePercent === null) {
      return translator.translateTemplate("{{day}} — no rollup history yet.", {
        day: day,
      });
    }

    // Without a percent sign: the sentence has its language's own.
    const uptime: ComposedValue = figureInSentence(entry.uptimePercent, {
      decimals: 2,
    });

    return entry.maintenanceInMs > 0
      ? translator.translateTemplate(
          "{{day}} — {{uptime}}% uptime ({{minutes}} min of maintenance excluded)",
          {
            day: day,
            uptime: uptime,
            minutes: figureInSentence(entry.maintenanceInMs / 60000, {
              decimals: 0,
            }),
          },
        )
      : translator.translateTemplate("{{day}} — {{uptime}}% uptime", {
          day: day,
          uptime: uptime,
        });
  };

  return (
    <DayBarsColumn
      barCount={props.entries.length}
      gapInPx={GAP_IN_PX}
      dir="ltr"
      data-testid="site-daily-uptime-strip"
    >
      <DayBars
        barCount={props.entries.length}
        gapInPx={GAP_IN_PX}
        className="flex items-end gap-[3px]"
      >
        {props.entries.map(
          (entry: DailyUptimeEntry, index: number): ReactElement => {
            return (
              <div
                key={index}
                title={tooltipFor(entry)}
                className={`${DAY_BAR_CLASS_NAME} h-8 flex-1 rounded-sm ${toneClass(entry)}`}
                style={getDayBarStyle(index)}
              />
            );
          },
        )}
      </DayBars>
      <div className="mt-2 flex items-center justify-between text-xs text-gray-500">
        <span dir="auto">
          {OneUptimeDate.getDateAsLocalFormattedString(
            props.entries[0]!.dayStart,
            true,
          )}
        </span>
        <span>{translator.translateText("Today")}</span>
      </div>
    </DayBarsColumn>
  );
};

export default SiteDailyUptimeStrip;
