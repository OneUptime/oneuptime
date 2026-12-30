import OneUptimeDate from "Common/Types/Date";
import MaintenanceWindow from "Common/UI/Components/Graphs/MaintenanceWindow";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { formatCompactDurationInMinutes } from "../../Utils/CompactDuration";
import { SCHEDULED_MAINTENANCE_TIMING_REFRESH_INTERVAL_IN_MS } from "../../Utils/ScheduledMaintenanceTiming";
import LiveDuration from "../EventView/LiveDuration";

/*
 * WHEN A MAINTENANCE EVENT IS PLANNED FOR, as a fact of its header: from when
 * to when on the reader's clock, how long that is and, while the event is
 * under way, how much of it has gone by. The header's strip of states says
 * when it really started and ended, so the plan is all there is to say here
 * (#22021).
 */

const MILLISECONDS_PER_MINUTE: number = 60000;
// From here the bar turns amber: the window is nearly over.
const NEAR_END_FROM_PERCENT: number = 80;

export type MaintenanceWindowTone = "normal" | "near-end" | "overrunning";

export interface MaintenanceWindowProgress {
  plannedMs: number;
  elapsedMs: number;
  remainingMs: number;
  // Of the planned time: 100 for a window that is over, however long ago.
  percent: number;
  tone: MaintenanceWindowTone;
}

export const getMaintenanceWindowProgress: (params: {
  startsAt: Date;
  endsAt: Date;
  now: Date;
}) => MaintenanceWindowProgress | null = (params: {
  startsAt: Date;
  endsAt: Date;
  now: Date;
}): MaintenanceWindowProgress | null => {
  const plannedMs: number = params.endsAt.getTime() - params.startsAt.getTime();

  if (plannedMs <= 0) {
    return null;
  }

  const elapsedMs: number = Math.max(
    0,
    params.now.getTime() - params.startsAt.getTime(),
  );
  const percent: number = Math.min(
    100,
    Math.round((elapsedMs / plannedMs) * 100),
  );
  const tone: MaintenanceWindowTone =
    elapsedMs > plannedMs
      ? "overrunning"
      : percent >= NEAR_END_FROM_PERCENT
        ? "near-end"
        : "normal";

  return {
    plannedMs,
    elapsedMs,
    remainingMs: Math.max(0, plannedMs - elapsedMs),
    percent,
    tone,
  };
};

const BAR_CLASS_NAMES: Record<MaintenanceWindowTone, string> = {
  normal: "bg-indigo-500",
  "near-end": "bg-amber-500",
  overrunning: "bg-red-500",
};

export interface ComponentProps {
  startsAt: Date;
  endsAt: Date;
  // Whether the event is under way now: its bar is drawn only then.
  isOngoing?: boolean | undefined;
  // The clock to read it by; the reader's, ticking, when left out.
  now?: Date | undefined;
}

const PlannedWindowFact: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [clock, setClock] = useState<Date>(OneUptimeDate.getCurrentDate());

  // A clock of its own, so the page is not drawn again as the bar moves.
  useEffect(() => {
    if (props.now || !props.isOngoing) {
      return () => {};
    }

    const interval: ReturnType<typeof setInterval> = setInterval(() => {
      setClock(OneUptimeDate.getCurrentDate());
    }, SCHEDULED_MAINTENANCE_TIMING_REFRESH_INTERVAL_IN_MS);

    return () => {
      clearInterval(interval);
    };
  }, [props.now, props.isOngoing]);

  const now: Date = props.now || clock;
  const progress: MaintenanceWindowProgress | null = props.isOngoing
    ? getMaintenanceWindowProgress({
        startsAt: props.startsAt,
        endsAt: props.endsAt,
        now: now,
      })
    : null;

  const formatMinutes: (milliseconds: number) => string = (
    milliseconds: number,
  ): string => {
    return formatCompactDurationInMinutes(
      Math.round(milliseconds / MILLISECONDS_PER_MINUTE),
      translator.language,
    );
  };

  const getYear: (date: Date) => string = (date: Date): string => {
    return OneUptimeDate.getDateAsCustomFormattedStringInTimezone({
      date: date,
      format: "YYYY",
    });
  };
  const isThisYear: boolean =
    getYear(props.startsAt) === getYear(now) &&
    getYear(props.endsAt) === getYear(now);

  return (
    <div data-testid="scheduled-maintenance-planned-window">
      <MaintenanceWindow
        startsAt={props.startsAt}
        endsAt={props.endsAt}
        showYear={!isThisYear}
        dataTestId="scheduled-maintenance-planned-window-times"
      />
      {progress ? (
        <div
          data-testid="scheduled-maintenance-window-progress"
          data-progress-tone={progress.tone}
          className="mt-2 max-w-xs text-xs font-normal"
        >
          <div
            className="h-1.5 w-full overflow-hidden rounded-full bg-gray-100"
            role="progressbar"
            aria-label={translator.translateText("Maintenance window progress")}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={progress.percent}
          >
            <div
              data-testid="scheduled-maintenance-window-progress-fill"
              className={`h-full rounded-full transition-all ${
                BAR_CLASS_NAMES[progress.tone]
              }`}
              style={{ width: `${progress.percent}%` }}
            />
          </div>
          <div className="mt-1.5 flex flex-wrap justify-between gap-x-3 tabular-nums">
            <span className="text-gray-500">
              {translator.translateTemplate(
                "{{elapsed}} of {{planned}} elapsed",
                {
                  elapsed: formatMinutes(progress.elapsedMs),
                  planned: formatMinutes(progress.plannedMs),
                },
              )}
            </span>
            {/* That it overruns, and by how much, is the header's first line. */}
            {progress.tone !== "overrunning" && (
              <span
                data-testid="scheduled-maintenance-window-progress-left"
                className={
                  progress.tone === "near-end"
                    ? "text-amber-700"
                    : "text-gray-500"
                }
              >
                {translator.translateTemplate(
                  "{{percent}}% · {{remaining}} remaining",
                  {
                    percent: translator.formatNumber(progress.percent),
                    remaining: formatMinutes(progress.remainingMs),
                  },
                )}
              </span>
            )}
          </div>
        </div>
      ) : (
        <div className="mt-0.5 font-normal text-gray-500">
          <LiveDuration startDate={props.startsAt} endDate={props.endsAt} />
        </div>
      )}
    </div>
  );
};

export default PlannedWindowFact;
