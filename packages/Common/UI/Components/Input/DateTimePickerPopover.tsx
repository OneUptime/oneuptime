import OneUptimeDate from "../../../Types/Date";
import IconProp from "../../../Types/Icon/IconProp";
import {
  getReadingDirection,
  RIGHT_TO_LEFT,
} from "../../../Types/ReadingDirection";
import { formatCompactDuration } from "../../../Utils/Milliseconds";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import Button, { ButtonSize, ButtonStyleType } from "../Button/Button";
import Icon from "../Icon/Icon";
import LayeredPopover from "../Tooltip/LayeredPopover";
import {
  CalendarDayCell,
  HourOption,
  MINUTE_STEP_OPTIONS,
  MinuteStep,
  MonthNameOption,
  WallClockDateTime,
  WeekdayHeader,
  buildCalendarMonthGrid,
  formatAccessibleDayLabel,
  formatLocalizedInteger,
  formatMonthYearHeading,
  formatPaddedClockUnit,
  formatSelectedPreview,
  formatWallClockForInput,
  getCurrentWallClock,
  getHourOptions,
  getInitialMinuteStep,
  getLocalizedMonthNames,
  getLocalizedWeekdayHeaders,
  getMinuteOptions,
  getSecondOptions,
  getWeekStartDay,
  hour12To24,
  hour24To12,
  parsePastedDateInput,
  parseWallClockFromDisplayValue,
  shiftCalendarDay,
  shiftCalendarMonth,
  wallClockToIsoString,
} from "./DateTimePickerUtil";
import "./DateTimePicker.css";
import React, {
  FunctionComponent,
  ReactElement,
  RefObject,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";

/*
 * Re-exported so LazyDateTimePicker loads the popover, parser, and styles in a
 * single on-demand chunk without adding them to Input's static import graph.
 */
export {
  formatWallClockForInput,
  parsePastedDateInput,
  parseWallClockFromDisplayValue,
  wallClockToIsoString,
};

export type DateTimePickerCloseReason = "dismiss" | "commit";

export interface DateTimePickerPopoverProps {
  id: string;
  anchorRef: RefObject<HTMLElement | null>;
  ownerRef: RefObject<HTMLElement | null>;
  includeTime: boolean;
  includeSeconds: boolean;
  selected: WallClockDateTime | null;
  onSelect: (next: WallClockDateTime) => void;
  onClear: () => void;
  onClose: (reason?: DateTimePickerCloseReason) => void;
  autoFocusCalendar?: boolean | undefined;
  dataTestId?: string | undefined;
}

const MINUTE_STEP_LABELS: Readonly<Record<MinuteStep, string>> = {
  15: "Every 15 minutes",
  5: "Every 5 minutes",
  1: "Every minute",
};

const DateTimePickerPopover: FunctionComponent<DateTimePickerPopoverProps> = (
  props: DateTimePickerPopoverProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const language: string = translator.language;

  const [use12HourFormat, setUse12HourFormat] = useState<boolean>(
    (): boolean => {
      return OneUptimeDate.getUserPrefers12HourFormat();
    },
  );

  useEffect((): void => {
    setUse12HourFormat(OneUptimeDate.getUserPrefers12HourFormat());
  }, []);

  const today: WallClockDateTime = useMemo((): WallClockDateTime => {
    return getCurrentWallClock(props.includeSeconds);
  }, [props.includeSeconds]);

  const initialAnchor: { year: number; month: number; day: number } =
    props.selected || today;

  const [viewYear, setViewYear] = useState<number>(initialAnchor.year);
  const [viewMonth, setViewMonth] = useState<number>(initialAnchor.month);
  const [isMonthYearView, setIsMonthYearView] = useState<boolean>(false);
  const [focusedDate, setFocusedDate] = useState<{
    year: number;
    month: number;
    day: number;
  }>({
    year: initialAnchor.year,
    month: initialAnchor.month,
    day: initialAnchor.day,
  });
  const [minuteStep, setMinuteStep] = useState<MinuteStep>((): MinuteStep => {
    return getInitialMinuteStep(props.selected);
  });

  const hourListRef: React.MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  const minuteListRef: React.MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  const secondListRef: React.MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  const dayButtonRefs: React.MutableRefObject<
    Record<string, HTMLButtonElement | null>
  > = useRef<Record<string, HTMLButtonElement | null>>({});

  /*
   * When opened via keyboard (Alt+ArrowDown, F4, or keyboard-activating the
   * calendar button), move focus into the active day button once LayeredPopover
   * has placed the dialog so keyboard users inside a Modal can immediately
   * navigate dates and Tab through the time controls.
   */
  useEffect((): (() => void) | void => {
    if (!props.autoFocusCalendar) {
      return;
    }

    const key: string = `${String(initialAnchor.year).padStart(4, "0")}-${String(initialAnchor.month + 1).padStart(2, "0")}-${String(initialAnchor.day).padStart(2, "0")}`;
    const frameId: number = requestAnimationFrame((): void => {
      dayButtonRefs.current[key]?.focus({ preventScroll: true });
    });

    return (): void => {
      cancelAnimationFrame(frameId);
    };
  }, []);

  // Sync viewed month when an external value changes while open (e.g. typing or Now).
  useEffect((): void => {
    if (!props.selected) {
      return;
    }

    setViewYear(props.selected.year);
    setViewMonth(props.selected.month);
    setFocusedDate({
      year: props.selected.year,
      month: props.selected.month,
      day: props.selected.day,
    });
  }, [props.selected?.year, props.selected?.month, props.selected?.day]);

  const weekStartsOn: 0 | 1 = useMemo((): 0 | 1 => {
    return getWeekStartDay(language);
  }, [language]);

  const weekdayHeaders: Array<WeekdayHeader> =
    useMemo((): Array<WeekdayHeader> => {
      return getLocalizedWeekdayHeaders(language, weekStartsOn);
    }, [language, weekStartsOn]);

  const monthNames: Array<MonthNameOption> =
    useMemo((): Array<MonthNameOption> => {
      return getLocalizedMonthNames(language);
    }, [language]);

  const calendarCells: Array<CalendarDayCell> =
    useMemo((): Array<CalendarDayCell> => {
      return buildCalendarMonthGrid({
        viewYear,
        viewMonth,
        selected: props.selected,
        today,
        weekStartsOn,
      });
    }, [viewYear, viewMonth, props.selected, today, weekStartsOn]);

  const hourOptions: Array<HourOption> = useMemo((): Array<HourOption> => {
    return getHourOptions(use12HourFormat, language);
  }, [use12HourFormat, language]);

  const minuteOptions: Array<number> = useMemo((): Array<number> => {
    return getMinuteOptions(minuteStep);
  }, [minuteStep]);

  const secondOptions: Array<number> = useMemo((): Array<number> => {
    return props.includeSeconds ? getSecondOptions() : [];
  }, [props.includeSeconds]);

  // Center the selected time option inside its scroll column without scrolling the page.
  useEffect((): (() => void) | void => {
    if (!props.includeTime) {
      return;
    }

    const centerSelected: (container: HTMLDivElement | null) => void = (
      container: HTMLDivElement | null,
    ): void => {
      if (!container) {
        return;
      }

      const active: HTMLElement | null = container.querySelector<HTMLElement>(
        '[aria-selected="true"]',
      );

      if (!active) {
        return;
      }

      const targetScrollTop: number = Math.max(
        0,
        active.offsetTop - (container.clientHeight - active.clientHeight) / 2,
      );
      container.scrollTop = targetScrollTop;
    };

    const runScroll: () => void = (): void => {
      centerSelected(hourListRef.current);
      centerSelected(minuteListRef.current);
      centerSelected(secondListRef.current);
    };

    runScroll();
    const frameId: number = requestAnimationFrame(runScroll);
    return (): void => {
      cancelAnimationFrame(frameId);
    };
  }, [
    props.includeTime,
    minuteStep,
    props.selected?.hours,
    props.selected?.minutes,
    props.selected?.seconds,
  ]);

  const currentHours24: number = props.selected ? props.selected.hours : 0;
  const currentMinutes: number = props.selected ? props.selected.minutes : 0;
  const currentSeconds: number = props.selected ? props.selected.seconds : 0;
  const { hour12: currentHour12, isPM: currentIsPM } =
    hour24To12(currentHours24);

  const ensureDateBase: () => WallClockDateTime = (): WallClockDateTime => {
    if (props.selected) {
      return props.selected;
    }

    const now: WallClockDateTime = getCurrentWallClock(props.includeSeconds);
    return {
      year: now.year,
      month: now.month,
      day: now.day,
      hours: 0,
      minutes: 0,
      seconds: 0,
    };
  };

  const handleSelectDay: (cell: CalendarDayCell) => void = (
    cell: CalendarDayCell,
  ): void => {
    const base: WallClockDateTime = props.selected || {
      year: cell.year,
      month: cell.month,
      day: cell.day,
      hours: 0,
      minutes: 0,
      seconds: 0,
    };

    const next: WallClockDateTime = {
      ...base,
      year: cell.year,
      month: cell.month,
      day: cell.day,
      seconds: props.includeSeconds ? base.seconds : 0,
    };

    setViewYear(cell.year);
    setViewMonth(cell.month);
    setFocusedDate({ year: cell.year, month: cell.month, day: cell.day });
    props.onSelect(next);

    // Date-only selection is complete once a day is picked.
    if (!props.includeTime) {
      props.onClose("commit");
    }
  };

  const handleSelectHour: (hourValue: number) => void = (
    hourValue: number,
  ): void => {
    const base: WallClockDateTime = ensureDateBase();
    const nextHours24: number = use12HourFormat
      ? hour12To24(hourValue, currentIsPM)
      : hourValue;

    props.onSelect({
      ...base,
      hours: nextHours24,
      seconds: props.includeSeconds ? base.seconds : 0,
    });
  };

  const handleSelectMinute: (minuteValue: number) => void = (
    minuteValue: number,
  ): void => {
    const base: WallClockDateTime = ensureDateBase();

    props.onSelect({
      ...base,
      minutes: minuteValue,
      seconds: props.includeSeconds ? base.seconds : 0,
    });
  };

  const handleSelectSecond: (secondValue: number) => void = (
    secondValue: number,
  ): void => {
    const base: WallClockDateTime = ensureDateBase();

    props.onSelect({
      ...base,
      seconds: secondValue,
    });
  };

  const handleSelectPeriod: (nextIsPM: boolean) => void = (
    nextIsPM: boolean,
  ): void => {
    const base: WallClockDateTime = ensureDateBase();
    const nextHours24: number = hour12To24(currentHour12, nextIsPM);

    props.onSelect({
      ...base,
      hours: nextHours24,
      seconds: props.includeSeconds ? base.seconds : 0,
    });
  };

  const handleStepMonth: (delta: number) => void = (delta: number): void => {
    const shifted: { year: number; month: number; day: number } =
      shiftCalendarMonth({ year: viewYear, month: viewMonth, day: 1 }, delta);
    setViewYear(shifted.year);
    setViewMonth(shifted.month);
  };

  const handleSelectNowOrToday: () => void = (): void => {
    const now: WallClockDateTime = getCurrentWallClock(props.includeSeconds);
    const next: WallClockDateTime = props.includeTime
      ? now
      : {
          year: now.year,
          month: now.month,
          day: now.day,
          hours: 0,
          minutes: 0,
          seconds: 0,
        };

    setViewYear(next.year);
    setViewMonth(next.month);
    setFocusedDate({ year: next.year, month: next.month, day: next.day });
    setIsMonthYearView(false);
    if (props.includeTime && next.minutes % minuteStep !== 0) {
      setMinuteStep(getInitialMinuteStep(next));
    }
    props.onSelect(next);

    if (!props.includeTime) {
      props.onClose("commit");
    }
  };

  const isRightToLeft: boolean =
    getReadingDirection(language) === RIGHT_TO_LEFT;

  const focusDay: (target: {
    year: number;
    month: number;
    day: number;
  }) => void = (target: { year: number; month: number; day: number }): void => {
    setViewYear(target.year);
    setViewMonth(target.month);
    setFocusedDate(target);

    const key: string = `${String(target.year).padStart(4, "0")}-${String(target.month + 1).padStart(2, "0")}-${String(target.day).padStart(2, "0")}`;
    requestAnimationFrame((): void => {
      dayButtonRefs.current[key]?.focus();
    });
  };

  const handleCalendarGridKeyDown: (
    event: React.KeyboardEvent<HTMLButtonElement>,
    cell: CalendarDayCell,
  ) => void = (
    event: React.KeyboardEvent<HTMLButtonElement>,
    cell: CalendarDayCell,
  ): void => {
    const current: { year: number; month: number; day: number } = {
      year: cell.year,
      month: cell.month,
      day: cell.day,
    };

    switch (event.key) {
      case "ArrowLeft":
        event.preventDefault();
        focusDay(shiftCalendarDay(current, isRightToLeft ? 1 : -1));
        break;
      case "ArrowRight":
        event.preventDefault();
        focusDay(shiftCalendarDay(current, isRightToLeft ? -1 : 1));
        break;
      case "ArrowUp":
        event.preventDefault();
        focusDay(shiftCalendarDay(current, -7));
        break;
      case "ArrowDown":
        event.preventDefault();
        focusDay(shiftCalendarDay(current, 7));
        break;
      case "PageUp":
        event.preventDefault();
        focusDay(shiftCalendarMonth(current, event.shiftKey ? -12 : -1));
        break;
      case "PageDown":
        event.preventDefault();
        focusDay(shiftCalendarMonth(current, event.shiftKey ? 12 : 1));
        break;
      case "Home": {
        event.preventDefault();
        const weekday: number = new Date(
          Date.UTC(cell.year, cell.month, cell.day),
        ).getUTCDay();
        const offset: number = (weekday - weekStartsOn + 7) % 7;
        focusDay(shiftCalendarDay(current, -offset));
        break;
      }
      case "End": {
        event.preventDefault();
        const weekday: number = new Date(
          Date.UTC(cell.year, cell.month, cell.day),
        ).getUTCDay();
        const offset: number = 6 - ((weekday - weekStartsOn + 7) % 7);
        focusDay(shiftCalendarDay(current, offset));
        break;
      }
      default:
        break;
    }
  };

  const monthYearHeading: string = useMemo((): string => {
    return formatMonthYearHeading({
      year: viewYear,
      month: viewMonth,
      language,
    });
  }, [viewYear, viewMonth, language]);

  const selectedPreview: string = useMemo((): string => {
    if (!props.selected) {
      return "";
    }

    return formatSelectedPreview({
      parts: props.selected,
      includeTime: props.includeTime,
      includeSeconds: props.includeSeconds,
      use12HourFormat,
      language,
    });
  }, [
    props.selected,
    props.includeTime,
    props.includeSeconds,
    use12HourFormat,
    language,
  ]);

  const testIdPrefix: string = props.dataTestId
    ? `${props.dataTestId}-picker`
    : "date-time-picker";

  const dialogLabel: string =
    translator.translateText(
      props.includeTime ? "Select date and time" : "Date",
    ) || (props.includeTime ? "Select date and time" : "Date");

  // Split the 42 day cells into 6 rows of 7 for semantic grid markup.
  const weeks: Array<Array<CalendarDayCell>> = useMemo((): Array<
    Array<CalendarDayCell>
  > => {
    const rows: Array<Array<CalendarDayCell>> = [];
    for (let rowIndex: number = 0; rowIndex < 6; rowIndex += 1) {
      rows.push(calendarCells.slice(rowIndex * 7, rowIndex * 7 + 7));
    }
    return rows;
  }, [calendarCells]);

  return (
    <LayeredPopover
      anchorRef={props.anchorRef}
      ownerRef={props.ownerRef}
      onClose={(): void => {
        props.onClose("dismiss");
      }}
      align="end"
      side="bottom"
      gap={6}
      dataTestId={`${testIdPrefix}-popover`}
    >
      <div
        id={props.id}
        role="dialog"
        aria-label={dialogLabel}
        data-testid={`${testIdPrefix}-dialog`}
        className="oneuptime-dtp-popover max-w-[calc(100vw-1rem)] overflow-hidden rounded-xl border border-gray-200 bg-white shadow-xl ring-1 ring-black/5"
      >
        <div
          className={
            props.includeTime ? "flex flex-col sm:flex-row" : "flex flex-col"
          }
        >
          {/* Calendar pane */}
          <div className="w-full p-3.5 sm:w-[272px]">
            {/* Month / Year header */}
            <div className="mb-3 flex items-center justify-between gap-1">
              <button
                type="button"
                data-testid={`${testIdPrefix}-prev-month`}
                aria-label={translator.translateText(
                  isMonthYearView ? "Previous year" : "Previous month",
                )}
                onClick={(): void => {
                  if (isMonthYearView) {
                    setViewYear((y: number): number => {
                      return Math.max(1, y - 1);
                    });
                  } else {
                    handleStepMonth(-1);
                  }
                }}
                className="flex h-8 w-8 items-center justify-center rounded-lg text-gray-600 transition-colors hover:bg-gray-100 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:h-11 [@media(pointer:coarse)]:w-11"
              >
                <span aria-hidden="true">
                  <Icon icon={IconProp.ChevronLeft} className="h-4 w-4" />
                </span>
              </button>

              <button
                type="button"
                data-testid={`${testIdPrefix}-month-year-toggle`}
                aria-expanded={isMonthYearView}
                onClick={(): void => {
                  setIsMonthYearView((open: boolean): boolean => {
                    return !open;
                  });
                }}
                className="flex items-center gap-1 rounded-lg px-2.5 py-1 text-sm font-semibold text-gray-900 transition-colors hover:bg-gray-100 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11"
              >
                <span>
                  {isMonthYearView
                    ? formatLocalizedInteger(viewYear, language)
                    : monthYearHeading}
                </span>
                <span
                  aria-hidden="true"
                  className={`transition-transform ${isMonthYearView ? "rotate-180" : ""}`}
                >
                  <Icon
                    icon={IconProp.ChevronDown}
                    className="h-3.5 w-3.5 text-gray-500"
                  />
                </span>
              </button>

              <button
                type="button"
                data-testid={`${testIdPrefix}-next-month`}
                aria-label={translator.translateText(
                  isMonthYearView ? "Next year" : "Next month",
                )}
                onClick={(): void => {
                  if (isMonthYearView) {
                    setViewYear((y: number): number => {
                      return Math.min(9999, y + 1);
                    });
                  } else {
                    handleStepMonth(1);
                  }
                }}
                className="flex h-8 w-8 items-center justify-center rounded-lg text-gray-600 transition-colors hover:bg-gray-100 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:h-11 [@media(pointer:coarse)]:w-11"
              >
                <span aria-hidden="true">
                  <Icon icon={IconProp.ChevronRight} className="h-4 w-4" />
                </span>
              </button>
            </div>

            {isMonthYearView ? (
              <div
                data-testid={`${testIdPrefix}-month-grid`}
                className="grid grid-cols-3 gap-1.5 py-1"
              >
                {monthNames.map((month: MonthNameOption): ReactElement => {
                  const isActiveMonth: boolean = month.index === viewMonth;
                  return (
                    <button
                      key={month.index}
                      type="button"
                      data-testid={`${testIdPrefix}-month-${month.index}`}
                      aria-pressed={isActiveMonth}
                      onClick={(): void => {
                        setViewMonth(month.index);
                        setIsMonthYearView(false);
                      }}
                      className={`rounded-lg px-2 py-2.5 text-xs font-medium transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11 ${
                        isActiveMonth
                          ? "bg-indigo-600 font-semibold text-white shadow-sm"
                          : "text-gray-700 hover:bg-gray-100 hover:text-gray-900"
                      }`}
                    >
                      {month.short}
                    </button>
                  );
                })}
              </div>
            ) : (
              <div role="grid" aria-label={monthYearHeading}>
                {/* Weekday headers */}
                <div role="row" className="mb-1 grid grid-cols-7">
                  {weekdayHeaders.map(
                    (header: WeekdayHeader, index: number): ReactElement => {
                      return (
                        <div
                          key={index}
                          role="columnheader"
                          aria-label={header.long}
                          className="py-1 text-center text-xs font-medium text-gray-500"
                        >
                          {header.short}
                        </div>
                      );
                    },
                  )}
                </div>

                {/* Day grid: 6 fixed rows so height stays steady across months */}
                <div className="space-y-0.5">
                  {weeks.map(
                    (
                      week: Array<CalendarDayCell>,
                      weekIndex: number,
                    ): ReactElement => {
                      return (
                        <div
                          key={weekIndex}
                          role="row"
                          className="grid grid-cols-7"
                        >
                          {week.map((cell: CalendarDayCell): ReactElement => {
                            const isFocusedTarget: boolean =
                              cell.year === focusedDate.year &&
                              cell.month === focusedDate.month &&
                              cell.day === focusedDate.day;

                            const dayClass: string = cell.isSelected
                              ? "bg-indigo-600 font-semibold text-white shadow-sm hover:bg-indigo-700"
                              : cell.isToday
                                ? "bg-indigo-50 font-semibold text-indigo-700 ring-1 ring-inset ring-indigo-300 hover:bg-indigo-100"
                                : cell.isCurrentMonth
                                  ? "font-medium text-gray-900 hover:bg-gray-100"
                                  : "font-normal text-gray-500 hover:bg-gray-100";

                            return (
                              <div
                                key={cell.key}
                                role="gridcell"
                                aria-selected={cell.isSelected}
                                className="flex items-center justify-center"
                              >
                                <button
                                  ref={(
                                    node: HTMLButtonElement | null,
                                  ): void => {
                                    dayButtonRefs.current[cell.key] = node;
                                  }}
                                  type="button"
                                  tabIndex={isFocusedTarget ? 0 : -1}
                                  data-testid={`${testIdPrefix}-day-${cell.key}`}
                                  aria-label={formatAccessibleDayLabel({
                                    year: cell.year,
                                    month: cell.month,
                                    day: cell.day,
                                    language,
                                  })}
                                  aria-pressed={cell.isSelected}
                                  aria-current={
                                    cell.isToday ? "date" : undefined
                                  }
                                  onClick={(): void => {
                                    handleSelectDay(cell);
                                  }}
                                  onKeyDown={(
                                    event: React.KeyboardEvent<HTMLButtonElement>,
                                  ): void => {
                                    handleCalendarGridKeyDown(event, cell);
                                  }}
                                  className={`flex h-8 w-8 items-center justify-center rounded-lg text-xs tabular-nums transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:h-10 [@media(pointer:coarse)]:w-10 ${dayClass}`}
                                >
                                  {formatLocalizedInteger(cell.day, language)}
                                </button>
                              </div>
                            );
                          })}
                        </div>
                      );
                    },
                  )}
                </div>
              </div>
            )}
          </div>

          {/* Time pane (for datetime-local) */}
          {props.includeTime && (
            <div
              className={`oneuptime-dtp-time-pane flex w-full flex-col border-t border-gray-200 bg-gray-50/60 p-3.5 sm:border-s sm:border-t-0 ${
                props.includeSeconds ? "sm:w-[296px]" : "sm:w-[252px]"
              }`}
            >
              {/* Time header + minute step selector */}
              <div className="mb-3 flex items-center justify-between gap-2">
                <div className="flex items-center gap-1.5 text-xs font-semibold text-gray-700">
                  <span aria-hidden="true">
                    <Icon
                      icon={IconProp.Clock}
                      className="h-3.5 w-3.5 text-gray-500"
                    />
                  </span>
                  <span>{translator.translateText("Time")}</span>
                </div>

                <div
                  role="group"
                  aria-label={translator.translateText("Step")}
                  data-testid={`${testIdPrefix}-minute-step-group`}
                  className="oneuptime-dtp-step-group inline-flex items-center gap-0.5 rounded-lg border border-gray-200 bg-gray-100 p-0.5"
                >
                  {MINUTE_STEP_OPTIONS.map((step: MinuteStep): ReactElement => {
                    const isActiveStep: boolean = minuteStep === step;
                    const compactLabel: string = formatCompactDuration(
                      translator,
                      { minutes: step },
                    );
                    const fullLabel: string =
                      translator.translateText(MINUTE_STEP_LABELS[step]) ||
                      MINUTE_STEP_LABELS[step];

                    return (
                      <button
                        key={step}
                        type="button"
                        data-testid={`${testIdPrefix}-minute-step-${step}`}
                        aria-label={fullLabel}
                        aria-pressed={isActiveStep}
                        title={fullLabel}
                        onClick={(): void => {
                          setMinuteStep(step);
                        }}
                        className={`rounded-md px-2 py-0.5 text-xs transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-9 ${
                          isActiveStep
                            ? "oneuptime-dtp-step-active bg-white font-semibold text-indigo-700 shadow-sm"
                            : "font-medium text-gray-600 hover:text-gray-900"
                        }`}
                      >
                        {compactLabel}
                      </button>
                    );
                  })}
                </div>
              </div>

              {/* Scrollable columns: hours then minutes left-to-right in every language */}
              <div className="flex items-stretch gap-2">
                <div dir="ltr" className="flex flex-1 items-stretch gap-1.5">
                  {/* Hours column */}
                  <div className="flex min-w-[54px] flex-1 flex-col">
                    <div className="pb-1.5 text-center text-xs font-medium text-gray-500">
                      {translator.translateText("Hour")}
                    </div>
                    <div
                      ref={hourListRef}
                      role="listbox"
                      aria-label={translator.translateText("Hours")}
                      data-testid={`${testIdPrefix}-hours-column`}
                      className="oneuptime-dtp-scroll relative h-[136px] space-y-1 overflow-y-auto pe-0.5 sm:h-[196px]"
                    >
                      {hourOptions.map((option: HourOption): ReactElement => {
                        const isSelectedHour: boolean = Boolean(
                          props.selected &&
                            (use12HourFormat
                              ? currentHour12 === option.value
                              : currentHours24 === option.value),
                        );

                        return (
                          <button
                            key={option.value}
                            type="button"
                            role="option"
                            aria-selected={isSelectedHour}
                            data-testid={`${testIdPrefix}-hour-${option.value}`}
                            onClick={(): void => {
                              handleSelectHour(option.value);
                            }}
                            className={`w-full rounded-md py-1.5 text-center text-xs tabular-nums transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-10 ${
                              isSelectedHour
                                ? "bg-indigo-600 font-semibold text-white shadow-sm"
                                : "font-medium text-gray-700 hover:bg-gray-200/70 hover:text-gray-900"
                            }`}
                          >
                            {option.label}
                          </button>
                        );
                      })}
                    </div>
                  </div>

                  {/* Minutes column */}
                  <div className="flex min-w-[54px] flex-1 flex-col">
                    <div className="pb-1.5 text-center text-xs font-medium text-gray-500">
                      {translator.translateText("Minute")}
                    </div>
                    <div
                      ref={minuteListRef}
                      role="listbox"
                      aria-label={translator.translateText("Minutes")}
                      data-testid={`${testIdPrefix}-minutes-column`}
                      className="oneuptime-dtp-scroll relative h-[136px] space-y-1 overflow-y-auto pe-0.5 sm:h-[196px]"
                    >
                      {minuteOptions.map((minute: number): ReactElement => {
                        const isSelectedMinute: boolean = Boolean(
                          props.selected && currentMinutes === minute,
                        );

                        return (
                          <button
                            key={minute}
                            type="button"
                            role="option"
                            aria-selected={isSelectedMinute}
                            data-testid={`${testIdPrefix}-minute-${minute}`}
                            onClick={(): void => {
                              handleSelectMinute(minute);
                            }}
                            className={`w-full rounded-md py-1.5 text-center text-xs tabular-nums transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-10 ${
                              isSelectedMinute
                                ? "bg-indigo-600 font-semibold text-white shadow-sm"
                                : "font-medium text-gray-700 hover:bg-gray-200/70 hover:text-gray-900"
                            }`}
                          >
                            {formatPaddedClockUnit(minute, language)}
                          </button>
                        );
                      })}
                    </div>
                  </div>

                  {/* Seconds column (only when telemetry time range opts in) */}
                  {props.includeSeconds && (
                    <div className="flex min-w-[54px] flex-1 flex-col">
                      <div className="pb-1.5 text-center text-xs font-medium text-gray-500">
                        {translator.translateText("Second")}
                      </div>
                      <div
                        ref={secondListRef}
                        role="listbox"
                        aria-label={translator.translateText("Seconds")}
                        data-testid={`${testIdPrefix}-seconds-column`}
                        className="oneuptime-dtp-scroll relative h-[136px] space-y-1 overflow-y-auto pe-0.5 sm:h-[196px]"
                      >
                        {secondOptions.map((second: number): ReactElement => {
                          const isSelectedSecond: boolean = Boolean(
                            props.selected && currentSeconds === second,
                          );

                          return (
                            <button
                              key={second}
                              type="button"
                              role="option"
                              aria-selected={isSelectedSecond}
                              data-testid={`${testIdPrefix}-second-${second}`}
                              onClick={(): void => {
                                handleSelectSecond(second);
                              }}
                              className={`w-full rounded-md py-1.5 text-center text-xs tabular-nums transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-10 ${
                                isSelectedSecond
                                  ? "bg-indigo-600 font-semibold text-white shadow-sm"
                                  : "font-medium text-gray-700 hover:bg-gray-200/70 hover:text-gray-900"
                              }`}
                            >
                              {formatPaddedClockUnit(second, language)}
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  )}
                </div>

                {/* AM / PM toggle (only in 12-hour clock mode) */}
                {use12HourFormat && (
                  <div className="flex w-[48px] flex-col">
                    <div
                      aria-hidden="true"
                      className="pb-1.5 text-center text-xs font-medium text-gray-500"
                    >
                      &nbsp;
                    </div>
                    <div
                      role="group"
                      aria-label={translator.translateText("AM or PM")}
                      data-testid={`${testIdPrefix}-period-group`}
                      className="flex flex-col gap-1.5"
                    >
                      <button
                        type="button"
                        data-testid={`${testIdPrefix}-period-am`}
                        aria-pressed={Boolean(props.selected && !currentIsPM)}
                        onClick={(): void => {
                          handleSelectPeriod(false);
                        }}
                        className={`rounded-lg border py-2 text-center text-xs font-semibold transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11 ${
                          props.selected && !currentIsPM
                            ? "border-indigo-600 bg-indigo-600 text-white shadow-sm"
                            : "border-gray-200 bg-white text-gray-700 hover:bg-gray-100 hover:text-gray-900"
                        }`}
                      >
                        {translator.translateText("AM")}
                      </button>
                      <button
                        type="button"
                        data-testid={`${testIdPrefix}-period-pm`}
                        aria-pressed={Boolean(props.selected && currentIsPM)}
                        onClick={(): void => {
                          handleSelectPeriod(true);
                        }}
                        className={`rounded-lg border py-2 text-center text-xs font-semibold transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11 ${
                          props.selected && currentIsPM
                            ? "border-indigo-600 bg-indigo-600 text-white shadow-sm"
                            : "border-gray-200 bg-white text-gray-700 hover:bg-gray-100 hover:text-gray-900"
                        }`}
                      >
                        {translator.translateText("PM")}
                      </button>
                    </div>
                  </div>
                )}
              </div>
            </div>
          )}
        </div>

        {/* Footer bar */}
        <div className="oneuptime-dtp-footer flex flex-wrap items-center justify-between gap-2 border-t border-gray-200 bg-gray-50/80 px-3.5 py-2.5">
          <div className="flex items-center gap-1">
            <button
              type="button"
              data-testid={`${testIdPrefix}-now-button`}
              onClick={handleSelectNowOrToday}
              className="rounded-md px-2.5 py-1 text-xs font-medium text-indigo-700 transition-colors hover:bg-indigo-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-10"
            >
              {translator.translateText(props.includeTime ? "Now" : "Today")}
            </button>

            {props.selected && (
              <button
                type="button"
                data-testid={`${testIdPrefix}-clear-button`}
                onClick={(): void => {
                  props.onClear();
                }}
                className="rounded-md px-2.5 py-1 text-xs font-medium text-gray-600 transition-colors hover:bg-gray-200/70 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-10"
              >
                {translator.translateText("Clear")}
              </button>
            )}
          </div>

          <div className="flex items-center gap-2.5">
            {selectedPreview && (
              <span
                data-testid={`${testIdPrefix}-preview`}
                className="text-xs font-medium text-gray-600 tabular-nums"
              >
                {selectedPreview}
              </span>
            )}
            <Button
              title="Done"
              buttonStyle={ButtonStyleType.PRIMARY}
              buttonSize={ButtonSize.Small}
              dataTestId={`${testIdPrefix}-done-button`}
              onClick={(): void => {
                props.onClose("commit");
              }}
            />
          </div>
        </div>
      </div>
    </LayeredPopover>
  );
};

export default DateTimePickerPopover;
