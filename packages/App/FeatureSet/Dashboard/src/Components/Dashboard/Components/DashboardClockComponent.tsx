import React, { FunctionComponent, ReactElement, useMemo } from "react";
import DashboardClockComponentType, {
  ClockWidgetFace,
} from "Common/Types/Dashboard/DashboardComponents/DashboardClockComponent";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import DashboardWidgetLine, {
  getWidgetPageLanguage,
} from "./DashboardWidgetLine";
import { getNumberSpacingClassName } from "./DashboardWidgetDigits";
import JSONFunctions from "Common/Types/JSONFunctions";
import {
  ClockHandAngles,
  ClockWidgetDisplay,
  CLOCK_SECONDARY_FONT_SCALE,
  fitClockDisplay,
  getClockAnalogDialSizeInPx,
  getClockDigitalFontSizeInPx,
  getClockGmtOffsetText,
  getClockHandAngles,
  getClockWidgetDisplay,
  isDaytimeAtClock,
  resolveClockFace,
} from "Common/Utils/Dashboard/ClockWidgetFormat";
import useClockTick from "Common/UI/Utils/UseClockTick";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardClockComponentType;
}

/*
 * The dial is drawn in its own 100x100 coordinate space and scaled by the
 * SVG viewBox, so every number below is a percentage of the dial and the
 * face stays proportional at any tile size.
 */
const DIAL_CENTER: number = 50;
const DIAL_RADIUS: number = 47;

interface DialTick {
  key: string;
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  isHour: boolean;
}

type GetDialTicksFunction = () => Array<DialTick>;

/*
 * 60 marks: a longer, heavier one every five minutes. Built once at module
 * load — the geometry never changes, only the hands on top of it do.
 */
const getDialTicks: GetDialTicksFunction = (): Array<DialTick> => {
  const ticks: Array<DialTick> = [];

  for (let minute: number = 0; minute < 60; minute++) {
    const isHour: boolean = minute % 5 === 0;
    const angleInRadians: number = (minute * 6 * Math.PI) / 180;
    const sin: number = Math.sin(angleInRadians);
    const cos: number = Math.cos(angleInRadians);

    const outerRadius: number = DIAL_RADIUS - 3;
    const innerRadius: number = outerRadius - (isHour ? 7 : 3);

    ticks.push({
      key: `tick-${minute}`,
      x1: DIAL_CENTER + innerRadius * sin,
      y1: DIAL_CENTER - innerRadius * cos,
      x2: DIAL_CENTER + outerRadius * sin,
      y2: DIAL_CENTER - outerRadius * cos,
      isHour: isHour,
    });
  }

  return ticks;
};

const DIAL_TICKS: Array<DialTick> = getDialTicks();

interface ClockHandProps {
  angleInDegrees: number;
  length: number;
  width: number;
  color: string;
  /** How far the hand's tail extends past the centre pin. */
  tail: number;
}

const ClockHand: FunctionComponent<ClockHandProps> = (
  props: ClockHandProps,
): ReactElement => {
  return (
    <line
      x1={DIAL_CENTER}
      y1={DIAL_CENTER + props.tail}
      x2={DIAL_CENTER}
      y2={DIAL_CENTER - props.length}
      stroke={props.color}
      strokeWidth={props.width}
      strokeLinecap="round"
      transform={`rotate(${props.angleInDegrees} ${DIAL_CENTER} ${DIAL_CENTER})`}
    />
  );
};

interface AnalogFaceProps {
  sizeInPx: number;
  angles: ClockHandAngles;
  showSeconds: boolean;
}

const AnalogFace: FunctionComponent<AnalogFaceProps> = (
  props: AnalogFaceProps,
): ReactElement => {
  return (
    <svg
      width={props.sizeInPx}
      height={props.sizeInPx}
      viewBox="0 0 100 100"
      role="presentation"
    >
      <circle
        cx={DIAL_CENTER}
        cy={DIAL_CENTER}
        r={DIAL_RADIUS}
        fill="var(--ou-surface-primary, #ffffff)"
        stroke="var(--ou-border-subtle, #e5e7eb)"
        strokeWidth={1.5}
      />

      {DIAL_TICKS.map((tick: DialTick) => {
        return (
          <line
            key={tick.key}
            x1={tick.x1}
            y1={tick.y1}
            x2={tick.x2}
            y2={tick.y2}
            stroke={
              tick.isHour
                ? "var(--ou-text-muted, #64748b)"
                : "var(--ou-border-subtle, #e5e7eb)"
            }
            strokeWidth={tick.isHour ? 2 : 1}
            strokeLinecap="round"
          />
        );
      })}

      <ClockHand
        angleInDegrees={props.angles.hourAngleInDegrees}
        length={26}
        width={5}
        tail={7}
        color="var(--ou-text-primary, #111827)"
      />
      <ClockHand
        angleInDegrees={props.angles.minuteAngleInDegrees}
        length={38}
        width={3.5}
        tail={9}
        color="var(--ou-text-primary, #111827)"
      />

      {props.showSeconds && (
        <ClockHand
          angleInDegrees={props.angles.secondAngleInDegrees}
          length={41}
          width={1.5}
          tail={11}
          color="#ef4444"
        />
      )}

      <circle
        cx={DIAL_CENTER}
        cy={DIAL_CENTER}
        r={3}
        fill="var(--ou-text-primary, #111827)"
      />
      {props.showSeconds && (
        <circle cx={DIAL_CENTER} cy={DIAL_CENTER} r={1.5} fill="#ef4444" />
      )}
    </svg>
  );
};

/*
 * A sun or a moon, sized to the caption row. The whole reason to pin another
 * team's timezone to a wall dashboard is to know at a glance whether paging
 * them right now means waking someone up, so the glyph carries real meaning
 * rather than decoration.
 */
const DayNightGlyph: FunctionComponent<{ isDaytime: boolean }> = (props: {
  isDaytime: boolean;
}): ReactElement => {
  if (props.isDaytime) {
    return (
      <svg
        width="11"
        height="11"
        viewBox="0 0 24 24"
        fill="none"
        stroke="#f59e0b"
        strokeWidth="2"
        strokeLinecap="round"
        aria-hidden="true"
      >
        <circle cx="12" cy="12" r="4" />
        <path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4" />
      </svg>
    );
  }

  return (
    <svg
      width="11"
      height="11"
      viewBox="0 0 24 24"
      fill="none"
      stroke="#6366f1"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z" />
    </svg>
  );
};

// The digital face's time (with its seconds), its AM/PM and its date.
export const CLOCK_TIME_TEST_ID: string = "dashboard-clock-time";
export const CLOCK_MERIDIEM_TEST_ID: string = "dashboard-clock-meridiem";
export const CLOCK_DATE_TEST_ID: string = "dashboard-clock-date";

const DashboardClockComponentElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const showSeconds: boolean = Boolean(props.component.arguments.showSeconds);

  /*
   * Drift-free and resynced when the tab comes back to the foreground — see
   * useClockTick for why a plain setInterval is not good enough here.
   */
  const now: Date = useClockTick(showSeconds);

  /*
   * The date and the AM/PM in the reader's language, its digits too
   * (#7093). A public dashboard's page is English whatever its visitor's
   * browser speaks, and so is its clock (getWidgetPageLanguage).
   */
  const language: string = getWidgetPageLanguage(translator.language);

  const display: ClockWidgetDisplay = useMemo(() => {
    return getClockWidgetDisplay({
      date: now,
      timezone: props.component.arguments.timezone,
      label: props.component.arguments.label,
      hourFormat: props.component.arguments.hourFormat,
      showSeconds: showSeconds,
      showDate: props.component.arguments.showDate,
      showTimezoneAbbreviation:
        props.component.arguments.showTimezoneAbbreviation,
      language: language,
    });
  }, [
    now,
    language,
    showSeconds,
    props.component.arguments.timezone,
    props.component.arguments.label,
    props.component.arguments.hourFormat,
    props.component.arguments.showDate,
    props.component.arguments.showTimezoneAbbreviation,
  ]);

  const clockFace: ClockWidgetFace = resolveClockFace(
    props.component.arguments.clockFace,
  );
  const isAnalog: boolean = clockFace === ClockWidgetFace.Analog;

  // The same clock with the lines this tile has room for (issue #22008).
  const fitted: ClockWidgetDisplay = fitClockDisplay({
    display: display,
    clockFace: clockFace,
    widthInPx: props.dashboardComponentWidthInPx,
    heightInPx: props.dashboardComponentHeightInPx,
    isEditMode: props.isEditMode,
  });

  const isDaytime: boolean = isDaytimeAtClock({
    date: now,
    timezone: display.timezone,
  });

  /*
   * The caption is the place someone named or the zone's city: English on
   * an Arabic board as often as not, so it is read its way and cut at its
   * own end - the board's way cut off the start that names the place.
   */
  const captionRow: ReactElement = (
    <div className="flex min-w-0 max-w-full items-center justify-center gap-1">
      <DayNightGlyph isDaytime={isDaytime} />
      <DashboardWidgetLine
        as="span"
        text={display.label}
        className="text-[11px] font-medium text-gray-400 uppercase tracking-wider truncate"
        title={`${display.label} — ${display.timezone} (${getClockGmtOffsetText(
          {
            date: now,
            timezone: display.timezone,
          },
        )})`}
      />
    </div>
  );

  const secondaryRows: ReactElement = (
    <>
      {fitted.dateText ? (
        <div
          className="text-xs text-gray-500 text-center truncate max-w-full"
          data-testid={CLOCK_DATE_TEST_ID}
        >
          {fitted.dateText}
        </div>
      ) : (
        <></>
      )}
      {fitted.zoneAbbreviation ? (
        <div className="text-xs text-gray-500 text-center tabular-nums truncate max-w-full">
          {fitted.zoneAbbreviation}
        </div>
      ) : (
        <></>
      )}
      {fitted.isFallbackTimezone ? (
        <div className="text-xs text-amber-500 text-center truncate max-w-full">
          {translator.translateText("Unknown timezone — showing yours")}
        </div>
      ) : (
        <></>
      )}
    </>
  );

  if (isAnalog) {
    const dialSizeInPx: number = getClockAnalogDialSizeInPx({
      widthInPx: props.dashboardComponentWidthInPx,
      heightInPx: props.dashboardComponentHeightInPx,
      display: fitted,
      isEditMode: props.isEditMode,
    });

    const angles: ClockHandAngles = getClockHandAngles({
      date: now,
      timezone: display.timezone,
    });

    // In a tile too short for a line under the dial, the place is beside it.
    return (
      <div
        className={`w-full h-full flex items-center justify-center overflow-hidden ${
          fitted.label ? "flex-col gap-1" : "gap-2"
        }`}
      >
        {captionRow}
        <AnalogFace
          sizeInPx={dialSizeInPx}
          angles={angles}
          showSeconds={showSeconds}
        />
        {secondaryRows}
      </div>
    );
  }

  const timeFontPx: number = getClockDigitalFontSizeInPx({
    widthInPx: props.dashboardComponentWidthInPx,
    heightInPx: props.dashboardComponentHeightInPx,
    display: fitted,
    isEditMode: props.isEditMode,
  });

  const secondaryFontPx: number = timeFontPx * CLOCK_SECONDARY_FONT_SCALE;

  return (
    <div className="w-full h-full flex flex-col items-center justify-center gap-1 overflow-hidden">
      {/* While the board is edited, a short clock's place is in its drag bar. */}
      {fitted.label ? captionRow : <></>}

      <div
        className="flex items-baseline justify-center font-bold text-gray-900 tabular-nums whitespace-nowrap"
        style={{
          fontSize: `${timeFontPx}px`,
          lineHeight: 1.05,
          letterSpacing: "-0.03em",
        }}
      >
        {display.meridiem && display.isMeridiemFirst ? (
          <span
            className="text-gray-500 font-medium tracking-normal"
            data-testid={CLOCK_MERIDIEM_TEST_ID}
            style={{
              fontSize: `${secondaryFontPx}px`,
              marginInlineEnd: "0.25em",
            }}
          >
            {display.meridiem}
          </span>
        ) : (
          <></>
        )}
        {/*
         * The time and its seconds read left to right on every board: on
         * an Arabic or Persian one the row runs from the right, and drew
         * the seconds before the hour ("07: 9:05"). The meridiem keeps
         * the board's side of them ("ب.ظ." to the left of a Persian time).
         */}
        <span dir="ltr" data-testid={CLOCK_TIME_TEST_ID}>
          {/*
           * Persian's hours and minutes take each digit's own width
           * (getNumberSpacingClassName): "۱۱:۲۹", not "۱ ۱:۲ ۹". They change
           * once a minute; the seconds, which tick, keep digits of one
           * width so the line does not shift every second.
           */}
          <span className={getNumberSpacingClassName(display.time)}>
            {display.time}
          </span>
          {display.seconds ? (
            <span
              className="text-gray-500 font-medium"
              style={{ fontSize: `${secondaryFontPx}px` }}
            >
              :{display.seconds}
            </span>
          ) : (
            <></>
          )}
        </span>
        {display.meridiem && !display.isMeridiemFirst ? (
          <span
            className="text-gray-500 font-medium tracking-normal"
            data-testid={CLOCK_MERIDIEM_TEST_ID}
            style={{
              fontSize: `${secondaryFontPx}px`,
              marginInlineStart: "0.25em",
            }}
          >
            {display.meridiem}
          </span>
        ) : (
          <></>
        )}
      </div>

      {secondaryRows}
    </div>
  );
};

function arePropsEqual(prev: ComponentProps, next: ComponentProps): boolean {
  /*
   * refreshTick is deliberately NOT compared: the clock keeps its own time
   * and re-renders on its own tick, so a dashboard-wide refresh has nothing
   * to tell it.
   */
  if (
    prev.componentId.toString() !== next.componentId.toString() ||
    prev.isEditMode !== next.isEditMode ||
    prev.isSelected !== next.isSelected ||
    prev.dashboardComponentWidthInPx !== next.dashboardComponentWidthInPx ||
    prev.dashboardComponentHeightInPx !== next.dashboardComponentHeightInPx
  ) {
    return false;
  }

  return JSONFunctions.deepEqual(
    prev.component.arguments,
    next.component.arguments,
  );
}

export default React.memo(DashboardClockComponentElement, arePropsEqual);
