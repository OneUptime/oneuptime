import ActiveOverridesCard from "./ActiveOverridesCard";
import CalendarShiftTitle from "./CalendarShiftTitle";
import { getCoverageWindowEnd } from "./CoverageWindow";
import FinalScheduleSummary from "./FinalScheduleSummary";
import OnCallHoursSuggestion, {
  OnCallHoursSuggestionProps,
} from "./OnCallHoursSuggestion";
import PersonColors, {
  PersonColorRequest,
  getOverridePeople,
  getSchedulePeople,
} from "./LayerUserColors";
import PersonColorScope, { useExtendedPersonColors } from "./PersonColorScope";
import ScheduleOverrideFormModal from "../UserOverrides/ScheduleOverrideFormModal";
import UserOverrideFormModal, {
  UserOverrideEditTarget,
} from "../UserOverrides/UserOverrideFormModal";
import useScheduleOverrideScopes, {
  ScheduleOverrideScopes,
} from "../UserOverrides/UseScheduleOverrideScopes";
import {
  OVERRIDE_EVENT_CLASS_NAME,
  OverrideSummaryRow,
  buildOverrideEventTooltip,
  buildOverrideSummaryRows,
  buildPlainEventTooltip,
  describeOverrideScope,
  describeSubstituteCoverage,
  formatUserLabel,
  getUserDisplayName,
} from "./OverridePresentation";
import TimezoneSelectButton from "./TimezoneSelectButton";
import {
  HolidaysByCalendar,
  getHolidaysOfLayer,
} from "../HolidayCalendar/UseHolidayCalendars";
import { SCHEDULE_FINAL_SCHEDULE_DESCRIPTION } from "./ScheduleOverviewCopy";
import CalendarEvent from "Common/Types/Calendar/CalendarEvent";
import OneUptimeDate from "Common/Types/Date";
import TimezoneAlias from "Common/Types/TimezoneAlias";
import IconProp from "Common/Types/Icon/IconProp";
import Dictionary from "Common/Types/Dictionary";
import { LayerProps } from "Common/Types/OnCallDutyPolicy/Layer";
import ScheduleResolution from "Common/Types/OnCallDutyPolicy/ScheduleResolution";
import { getPagedTimezone } from "Common/Types/OnCallDutyPolicy/ScheduleTimezone";
import ScheduleOnCallHours, {
  OnCallHoursWindow,
} from "Common/Types/OnCallDutyPolicy/ScheduleOnCallHours";
import ScheduleShiftUtil, {
  CoverageGap,
  OnCallShift,
  ScheduleCoverageState,
  ScheduleCoverageStatus,
} from "Common/Types/OnCallDutyPolicy/ScheduleShiftUtil";
import ScheduleTimelineLayout from "Common/Types/OnCallDutyPolicy/ScheduleTimelineLayout";
import ShiftSeamUtil from "Common/Types/OnCallDutyPolicy/ShiftSeamUtil";
import UserOverrideUtil, {
  OverrideEventMeta,
  UserOverrideContext,
  UserOverrideRecord,
} from "Common/Types/OnCallDutyPolicy/UserOverrideUtil";
import StartAndEndTime from "Common/Types/Time/StartAndEndTime";
import { VoidFunction } from "Common/Types/FunctionTypes";
import ObjectID from "Common/Types/ObjectID";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Calendar, {
  DefaultCalendarView,
} from "Common/UI/Components/Calendar/Calendar";
import FieldLabelElement from "Common/UI/Components/Forms/Fields/FieldLabel";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import LayeredPopover from "Common/UI/Components/Tooltip/LayeredPopover";
import OnCallDutyPolicyScheduleLayer from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import User from "Common/Models/DatabaseModels/User";
import {
  PolicyContextState,
  ScheduleOverrideResolution,
  notifyScheduleUserOverridesChanged,
  useScheduleUserOverrides,
} from "./ScheduleOverrides";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { joinList } from "Common/UI/Utils/ListSeparator";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import useTranslator from "Common/UI/Utils/UseTranslator";

/*
 * How often the preview re-reads the wall clock. Everything on this screen is
 * anchored to "now" — who is on call, which gap contains this instant, how much
 * of a shift is left — so a value captured once at mount slowly turns into a
 * lie. A dashboard left open through a hand-off (or through the start of a
 * coverage gap) would otherwise keep showing the person who WAS on call.
 */
const NOW_REFRESH_INTERVAL_MS: number = 30 * 1000;

/*
 * How far past each edge of the visible range the grid's shifts are computed.
 * Shifts computed only for the visible range were cut at its edges, so the
 * week's first block "started" at 12:00 AM and its last "ended" at 11:59 PM,
 * showing hand-offs that do not happen. With a day of margin, a shift that
 * crosses an edge is labelled as continuing. Only the visible part is drawn.
 */
const CALENDAR_EDGE_MARGIN_DAYS: number = 1;

// Uncovered stretches shorter than this would be invisible hairlines on the grid.
const CALENDAR_MINIMUM_GAP_SECONDS: number = 60;

/*
 * The view the schedule's calendar opens on: a week where the preview has
 * room for seven readable columns, a day where it has not. A week in a
 * phone's 300 pixels drew seven columns of 40, every name broken into a
 * letter a line down its block ("N / i / n / a") - and beside the side menu
 * at 768 pixels the card gives the grid 430 pixels, hardly more than a
 * phone ("Bob / Riv / era"), while the window is a tablet's. So the room is
 * the preview's own width, read before it is first drawn: a week from 560
 * pixels (columns of some 70, a name on two lines at most); only where no
 * width can be read (nothing laid out yet, a test's DOM) the window's, a
 * day under 640. The reader can still switch to Week, Month or Agenda; this
 * is only where it opens.
 */
export const FINAL_SCHEDULE_WEEK_VIEW_MIN_WIDTH_IN_PX: number = 560;

export const FINAL_SCHEDULE_DAY_VIEW_BELOW_WIDTH_IN_PX: number = 640;

export const getFinalScheduleCalendarView: (data: {
  previewWidth?: number | undefined;
  windowWidth?: number | undefined;
}) => DefaultCalendarView = (data: {
  previewWidth?: number | undefined;
  windowWidth?: number | undefined;
}): DefaultCalendarView => {
  if (data.previewWidth !== undefined && data.previewWidth > 0) {
    return data.previewWidth < FINAL_SCHEDULE_WEEK_VIEW_MIN_WIDTH_IN_PX
      ? DefaultCalendarView.Day
      : DefaultCalendarView.Week;
  }

  return data.windowWidth !== undefined &&
    data.windowWidth < FINAL_SCHEDULE_DAY_VIEW_BELOW_WIDTH_IN_PX
    ? DefaultCalendarView.Day
    : DefaultCalendarView.Week;
};

/*
 * The "View as" row: the control, then the note that says which zone the
 * times are in - beside it where they both fit, under it where they do not
 * (the note is one wrapping item, never squeezed into a narrow column beside
 * the control). "View as" itself never breaks: beside the side menu it read
 * "View / as". Only the words keep to one line, and the control may still
 * narrow to the row: it holds the timezone dialog too, drawn in place, and
 * for the moment before the dialog is styled its words sit in the row - a
 * no-wrap around them, or a control that may not shrink, stretched the page
 * to three phone screens wide.
 */
export const VIEW_AS_ROW_CLASS_NAME: string =
  "mt-5 flex flex-wrap items-center gap-x-4 gap-y-2";

export const VIEW_AS_CONTROL_CLASS_NAME: string =
  "flex min-w-0 max-w-full items-center gap-2";

export const VIEW_AS_LABEL_CLASS_NAME: string =
  "whitespace-nowrap text-xs font-medium text-gray-500";

// Wrapped "pretty": no last line of one word ("... actually paged / in.").
export const VIEW_AS_NOTE_CLASS_NAME: string =
  "min-w-0 text-pretty text-xs text-gray-500";

export interface ComponentProps {
  layers: Array<OnCallDutyPolicyScheduleLayer>;
  allLayerUsers: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>>;
  showFieldLabel?: boolean;
  id?: string | undefined;
  /*
   * The schedule's IANA timezone, when it has one. The shifts are worked out
   * in the zone it pages in (getPagedTimezone), so they are the ones the
   * server pages people by.
   */
  timezone?: string | undefined;
  /*
   * The schedule being previewed. Used to discover which on-call policy (if
   * exactly one) escalates to it, so the preview applies the same set of user
   * overrides the server does: its own, and those of the one policy that pages
   * it. Omit it and the preview falls back to global overrides only.
   */
  onCallDutyPolicyScheduleId?: ObjectID | undefined;
  /*
   * Changed by the page when it knows the overrides changed (somebody was
   * just skipped on the layers above), so they are read again at once.
   */
  overridesRefreshKey?: number | undefined;
  /*
   * Where the reader may add an override from this schedule, on a page that
   * asks for itself as well (the layers): the server is then asked once.
   */
  overrideScopes?: ScheduleOverrideScopes | undefined;
  /*
   * The holidays of the project's holiday calendars (#12639): a layer off on
   * a calendar's holidays covers nobody on them, and the layers below take
   * over, as the server pages. Left out, no layer is off on any.
   */
  holidaysByCalendar?: HolidaysByCalendar | undefined;
  /*
   * Whether the schedule covers only its layers' active hours (#12654): its
   * coverage is then read against its on-call hours - nobody on call outside
   * them is off hours, never a gap, on the summary and on the grid. Left
   * out, it covers around the clock.
   */
  coversOnlyActiveHours?: boolean | undefined;
  /*
   * Offer, under the gaps of a schedule that covers around the clock when
   * some of them are outside its layers' active hours, to cover only those
   * hours (OnCallHoursSuggestion). Left out, nothing is offered: a layer's
   * own form, say, has no switch to send anybody to.
   */
  onCallHoursSuggestion?: OnCallHoursSuggestionProps | undefined;
  /*
   * Told everyone's colours on this preview whenever they change, for a page
   * that shows the schedule's people beside it (the Overview's user groups)
   * in the same colours.
   */
  onPersonColorsChange?: ((colors: PersonColors) => void) | undefined;
}

/*
 * Whether reading a schedule that covers around the clock against its
 * layers' active hours would leave less of it uncovered: some of its gaps
 * are outside those hours - an office-hours schedule's evenings - which a
 * schedule that covers only them would call off hours (#12654).
 */
export const hasGapsOutsideActiveHours: (data: {
  coverage: ScheduleCoverageState;
  againstActiveHours: ScheduleCoverageState;
}) => boolean = (data: {
  coverage: ScheduleCoverageState;
  againstActiveHours: ScheduleCoverageState;
}): boolean => {
  if (
    data.coverage.isReadAgainstOnCallHours ||
    data.coverage.status === ScheduleCoverageStatus.NoLayers ||
    data.coverage.status === ScheduleCoverageStatus.NoUsers ||
    data.coverage.gaps.length === 0
  ) {
    return false;
  }

  return (
    data.againstActiveHours.uncoveredSeconds < data.coverage.uncoveredSeconds
  );
};

interface UserInfo {
  name: string;
  email: string;
}

interface UserColorAssignment {
  userId: string;
  name: string;
  email: string;
  color: string;
  /*
   * Set for a user who is only on this calendar because an override routes
   * somebody else's alerts to them, and says WHOSE - "Covering Alice Scheduled".
   * A bare "Covering" tag names the wrong half of the swap: the reader can
   * already see who is covering, what they cannot see is who is being covered.
   */
  coveringLabel?: string;
}

interface PreviewCalendarEvent extends CalendarEvent {
  shiftUserId?: string | undefined;
  shiftUserName?: string | undefined;
  originalStartMs?: number | undefined;
  originalEndMs?: number | undefined;
  overrideOriginalUserName?: string | undefined;
  overrideIsSkip?: boolean | undefined;
  overrideIsPolicyScoped?: boolean | undefined;
}

interface ActiveCalendarShiftPopover {
  event: PreviewCalendarEvent;
  anchor: HTMLElement;
}

interface CalendarShiftOverrideDialog {
  userId: string;
  startsAt: Date;
  endsAt: Date;
}

const LayersPreview: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  // The zone the shifts are worked out in, whoever looks.
  const pagedTimezone: string = getPagedTimezone(props.timezone);

  // The zone they are first shown in: the viewer's own for a schedule without one.
  const defaultViewTimezone: string = props.timezone
    ? pagedTimezone
    : OneUptimeDate.getCurrentTimezone().toString();

  /*
   * The range the grid shows, in the grid's own terms: Dates whose
   * browser-local wall clock is the view zone's wall clock, as
   * react-big-calendar reports them (see displayEvents below).
   *
   * It is kept in these terms, not as instants, so the instants below follow
   * "View as". It used to be seeded from the BROWSER's week and converted only
   * on navigation. When the view zone was not the browser's, the computed range
   * then drifted away from the week actually drawn, and shifts and uncovered
   * hours at one edge of the grid went missing.
   *
   * Seeded to the view zone's current week so the initial render generates
   * events for the whole week the calendar actually shows. The calendar below
   * uses react-big-calendar's default "week" view, but react-big-calendar does
   * not fire onRangeChange on initial mount (only on navigation / view switch).
   * Initializing to a single day made the calendar show just one occurrence
   * until a view was toggled. https://github.com/OneUptime/oneuptime/issues/2466
   */
  const [displayRange, setDisplayRange] = useState<StartAndEndTime>(
    (): StartAndEndTime => {
      const displayNow: Date =
        OneUptimeDate.getBrowserLocalDateFromWallClockInTimezone(
          OneUptimeDate.getCurrentDate(),
          defaultViewTimezone,
        );

      return {
        startTime: OneUptimeDate.getStartOfTheWeek(displayNow),
        endTime: OneUptimeDate.getEndOfTheWeek(displayNow),
      };
    },
  );

  const [calendarEvents, setCalendarEvents] = useState<
    Array<PreviewCalendarEvent>
  >([]);

  // Uncovered stretches inside the calendar's currently-visible range.
  const [calendarGaps, setCalendarGaps] = useState<Array<CoverageGap>>([]);

  // Interactive shift popover, user highlight, and quick override modal.
  const [highlightedUserId, setHighlightedUserId] = useState<string | null>(
    null,
  );
  const [activePopover, setActivePopover] =
    useState<ActiveCalendarShiftPopover | null>(null);
  const popoverAnchorRef: MutableRefObject<HTMLElement | null> =
    useRef<HTMLElement | null>(null);
  const clickedCalendarEventRef: MutableRefObject<HTMLElement | null> =
    useRef<HTMLElement | null>(null);
  const [overrideToCreate, setOverrideToCreate] =
    useState<CalendarShiftOverrideDialog | null>(null);
  const [overrideToEdit, setOverrideToEdit] =
    useState<UserOverrideEditTarget | null>(null);

  /*
   * "now" is held in state, not read during render, so the coverage state
   * actually advances while the page is open. setInterval alone is not enough:
   * browsers throttle (and on mobile, suspend) timers in background tabs, so a
   * tab restored after hours would show a stale "on call right now" until the
   * next tick. Re-reading on visibilitychange makes the refresh immediate.
   */
  const [now, setNow] = useState<Date>(OneUptimeDate.getCurrentDate());

  useEffect(() => {
    const tick: VoidFunction = (): void => {
      setNow(OneUptimeDate.getCurrentDate());
    };

    const intervalId: ReturnType<typeof setInterval> = setInterval(
      tick,
      NOW_REFRESH_INTERVAL_MS,
    );

    const onVisibilityChange: VoidFunction = (): void => {
      if (document.visibilityState === "visible") {
        tick();
      }
    };

    document.addEventListener("visibilitychange", onVisibilityChange);

    return () => {
      clearInterval(intervalId);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, []);

  /*
   * The timezone the preview is DISPLAYED in. Distinct from pagedTimezone,
   * which is the schedule's operating zone used to COMPUTE shift boundaries and
   * must never change here. "View as" defaults to the schedule zone (so the grid
   * and summary show the zone people are actually paged in) but lets a viewer —
   * e.g. a US operator who configured an India schedule — re-render everything
   * in their own zone to see how the rotation lands for them. Display only: it
   * never affects who is on call or when.
   */
  const [viewAsTimezone, setViewAsTimezone] =
    useState<string>(defaultViewTimezone);

  // Follow the schedule zone when it changes (e.g. edited on the layers page).
  useEffect(() => {
    setViewAsTimezone(defaultViewTimezone);
  }, [props.timezone]);

  /*
   * The instants the grid shows: the inverse of the display shift, so event
   * computation and the override fetch stay in true UTC.
   */
  const startTime: Date = useMemo(() => {
    return OneUptimeDate.getInstantFromBrowserLocalWallClockInTimezone(
      displayRange.startTime,
      viewAsTimezone,
    );
  }, [displayRange, viewAsTimezone]);

  const endTime: Date = useMemo(() => {
    return OneUptimeDate.getInstantFromBrowserLocalWallClockInTimezone(
      displayRange.endTime,
      viewAsTimezone,
    );
  }, [displayRange, viewAsTimezone]);

  // The range the grid's shifts and overrides are computed over. See CALENDAR_EDGE_MARGIN_DAYS.
  const computeStartTime: Date = useMemo(() => {
    return OneUptimeDate.addRemoveDays(startTime, -CALENDAR_EDGE_MARGIN_DAYS);
  }, [startTime]);

  const computeEndTime: Date = useMemo(() => {
    return OneUptimeDate.addRemoveDays(endTime, CALENDAR_EDGE_MARGIN_DAYS);
  }, [endTime]);

  const scheduleUsersById: Dictionary<UserInfo> = useMemo(() => {
    const map: Dictionary<UserInfo> = {};
    for (const key in props.allLayerUsers) {
      const layerUsers: Array<OnCallDutyPolicyScheduleLayerUser> =
        props.allLayerUsers[key] || [];
      for (const layerUser of layerUsers) {
        const user: User | undefined = layerUser.user;
        const userId: string = user?.id?.toString() || "";
        if (user && userId && !map[userId]) {
          map[userId] = {
            name: user.name?.toString() || "",
            email: user.email?.toString() || "",
          };
        }
      }
    }
    return map;
  }, [props.allLayerUsers]);

  const scheduleUserIds: Set<string> = useMemo(() => {
    return new Set<string>(Object.keys(scheduleUsersById));
  }, [scheduleUsersById]);

  /*
   * The overrides in force for this schedule, resolved exactly the way the
   * server resolves them for routing and for the persisted roster. See
   * ./ScheduleOverrides.
   *
   * The fetch window spans BOTH the visible calendar range and the summary's
   * forward coverage window, so a substitution that lands weeks ahead reaches
   * the "upcoming hand-offs" list too, instead of appearing only once the user
   * navigates the calendar to that week — which used to make the summary
   * contradict the grid directly beneath it.
   *
   * Deliberately memoized on the calendar range and NOT on `now`: `now` ticks
   * every 30 seconds, and keying the window to it would refetch the override
   * list twice a minute for a window that has barely moved.
   */
  const overrideWindow: { start: Date; end: Date } = useMemo(() => {
    const windowNow: Date = OneUptimeDate.getCurrentDate();
    const coverageEnd: Date = getCoverageWindowEnd(windowNow);

    return {
      start: OneUptimeDate.isBefore(computeStartTime, windowNow)
        ? computeStartTime
        : windowNow,
      end: OneUptimeDate.isAfter(computeEndTime, coverageEnd)
        ? computeEndTime
        : coverageEnd,
    };
  }, [computeStartTime, computeEndTime]);

  const overrideResolution: ScheduleOverrideResolution =
    useScheduleUserOverrides({
      onCallDutyPolicyScheduleId: props.onCallDutyPolicyScheduleId,
      scheduleUserIds,
      windowStart: overrideWindow.start,
      windowEnd: overrideWindow.end,
      refreshKey: props.overridesRefreshKey,
    });

  const overrideRecords: Array<UserOverrideRecord> = overrideResolution.records;
  const overrideUserInfo: Dictionary<UserInfo> =
    overrideResolution.userInfoById;
  const overrideContext: UserOverrideContext = overrideResolution.context;
  const policyNameById: Dictionary<string> = overrideResolution.policyNameById;

  /*
   * Everyone who can appear on this screen: the roster, plus the substitutes an
   * override brought in. Built once here because the grid, the legend, the
   * summary and the overrides card all have to name the same person the same
   * way - a substitute known only to the override fetch would otherwise read as
   * "Unknown user" on whichever surface forgot to merge the two maps.
   */
  const allUsersById: Dictionary<UserInfo> = useMemo(() => {
    return { ...scheduleUsersById, ...overrideUserInfo };
  }, [scheduleUsersById, overrideUserInfo]);

  /*
   * Everyone's colour on this preview: the page's, when it coloured the
   * schedule already (the Layers page), and the schedule's people after it,
   * then the substitutes the overrides bring - so nobody on the calendar,
   * the legend, the summary or the overrides card shares a colour while one
   * is free (LayerUserColors).
   */
  const schedulePeople: PersonColorRequest = useMemo(() => {
    const layerIds: Array<string> = props.layers.map(
      (layer: OnCallDutyPolicyScheduleLayer): string => {
        return layer.id?.toString() || "";
      },
    );

    for (const layerId in props.allLayerUsers) {
      if (!layerIds.includes(layerId)) {
        layerIds.push(layerId);
      }
    }

    return getSchedulePeople(
      layerIds.map(
        (layerId: string): Array<OnCallDutyPolicyScheduleLayerUser> => {
          return props.allLayerUsers[layerId] || [];
        },
      ),
    );
  }, [props.layers, props.allLayerUsers]);

  const overridePeople: PersonColorRequest = useMemo(() => {
    return getOverridePeople(overrideRecords);
  }, [overrideRecords]);

  const colors: PersonColors = useExtendedPersonColors(
    schedulePeople,
    overridePeople,
  );

  const onPersonColorsChange: ((colors: PersonColors) => void) | undefined =
    props.onPersonColorsChange;

  useEffect(() => {
    onPersonColorsChange?.(colors);
  }, [colors, onPersonColorsChange]);

  const uniqueUsers: Array<UserColorAssignment> = useMemo(() => {
    const seen: Set<string> = new Set<string>();
    const result: Array<UserColorAssignment> = [];

    for (const userId in scheduleUsersById) {
      const info: UserInfo | undefined = scheduleUsersById[userId];
      if (!info || seen.has(userId)) {
        continue;
      }
      seen.add(userId);
      result.push({
        userId,
        name: getUserDisplayName(info),
        email: info.email,
        color: colors.getColor(userId),
      });
    }

    for (const o of overrideRecords) {
      // A skip names nobody: whoever has the turn is on the roster already.
      const routeId: string = o.routeAlertsToUserId || "";
      // Somebody who is not a member of the project takes no turn either.
      if (!routeId || o.isCoverNotAMember || seen.has(routeId)) {
        continue;
      }
      seen.add(routeId);
      const info: UserInfo | undefined = overrideUserInfo[routeId];
      result.push({
        userId: routeId,
        name: getUserDisplayName(info),
        email: info?.email || "",
        color: colors.getColor(routeId),
        coveringLabel: describeSubstituteCoverage({
          substituteUserId: routeId,
          records: overrideRecords,
          userInfoById: allUsersById,
        }),
      });
    }

    return result;
  }, [
    scheduleUsersById,
    overrideRecords,
    overrideUserInfo,
    allUsersById,
    colors,
  ]);

  /*
   * Build the LayerProps array once from the current layers/users. Shared by
   * both the calendar (visible range) and the textual summary (a fixed forward
   * window), so the two are always computed from identical inputs.
   */
  const buildLayerProps: () => Array<LayerProps> = (): Array<LayerProps> => {
    const layerProps: Array<LayerProps> = [];
    for (const layer of props.layers) {
      const layerUsers: Array<OnCallDutyPolicyScheduleLayerUser> =
        props.allLayerUsers[layer.id?.toString() || ""] || [];

      layerProps.push({
        users: layerUsers
          .map((layerUser: OnCallDutyPolicyScheduleLayerUser) => {
            return layerUser.user!;
          })
          .filter(Boolean),
        startDateTimeOfLayer: layer.startsAt!,
        handOffTime: layer.handOffTime!,
        rotation: layer.rotation!,
        restrictionTimes: layer.restrictionTimes!,
        timezone: pagedTimezone,
        holidays: getHolidaysOfLayer(
          layer.holidayCalendarId,
          props.holidaysByCalendar,
        ),
      });
    }
    return layerProps;
  };

  /*
   * The combined-schedule shifts for the summary. Computed over a fixed forward
   * window from "now" (independent of where the user has navigated the calendar)
   * so "on call now / up next / upcoming hand-offs" stays stable and meaningful.
   * Uses the same resolution as the calendar and the server (ScheduleResolution:
   * people who are away skipped in their layers, then named covers), so the
   * summary never contradicts the grid below it - or the page a phone rings for.
   */
  const summaryData: {
    shifts: Array<OnCallShift>;
    now: Date;
    windowEnd: Date;
    coverage: ScheduleCoverageState;
    // Some of its gaps are outside its layers' active hours (#12654).
    hasGapsOutsideActiveHours: boolean;
  } = useMemo(() => {
    /*
     * The shared coverage window, so this summary and the banner on the layers
     * tab always describe the same span of time. See ./CoverageWindow.
     */
    const windowEnd: Date = getCoverageWindowEnd(now);
    const layerProps: Array<LayerProps> = buildLayerProps();

    const events: Array<CalendarEvent> = ScheduleResolution.resolve({
      calendarStartDate: now,
      calendarEndDate: windowEnd,
      layers: layerProps,
      overrides: overrideRecords,
      ...overrideContext,
    }).events;

    /*
     * Grouped so an override window is its own shift. The default grouping is
     * by user id alone, which folds a substitute's OWN rostered segment into
     * the segment they are covering - and a shift only inherits metadata from
     * its first segment, so the merged block would silently lose the fact that
     * half of it is cover. See ScheduleShiftUtil.groupKeyByUserAndOverride.
     *
     * And on the minute, as the timeline, the emails and the phone read them
     * (ShiftSeamUtil): the engine ends a shift one second before a layer above
     * it takes over, and "Until 8:59 AM" was said of one that ends at 9:00.
     */
    const shifts: Array<OnCallShift> = ShiftSeamUtil.normalizeSeams(
      ScheduleShiftUtil.groupEventsIntoShifts(events, {
        groupKey: ScheduleShiftUtil.groupKeyByUserAndOverride,
      }),
    );

    /*
     * assignedUserCount counts ASSIGNMENT ROWS, not distinct people, and is
     * taken from the layers rather than from the computed events — a schedule
     * whose layers have no users produces no events at all, and we need to be
     * able to tell that apart from "users exist but none is on call right now".
     */
    const assignedUserCount: number = props.layers.reduce(
      (total: number, layer: OnCallDutyPolicyScheduleLayer) => {
        return (
          total + (props.allLayerUsers[layer.id?.toString() || ""] || []).length
        );
      },
      0,
    );

    /*
     * The layers' active hours, read from now - to the end of the coverage
     * window, and on as far as paging looks for the hours to begin again
     * (#12654). What a schedule that covers only them is read against.
     */
    const activeHours: Array<OnCallHoursWindow> =
      ScheduleOnCallHours.getWindows({
        layers: layerProps,
        from: now,
        until: ScheduleOnCallHours.getReadUntil(now, windowEnd),
      });

    const coverage: ScheduleCoverageState = ScheduleShiftUtil.getCoverageState({
      layerCount: props.layers.length,
      assignedUserCount,
      shifts,
      now,
      windowEnd,
      onCallHours: props.coversOnlyActiveHours ? activeHours : null,
    });

    return {
      shifts,
      now,
      windowEnd,
      coverage,
      hasGapsOutsideActiveHours:
        !props.coversOnlyActiveHours &&
        hasGapsOutsideActiveHours({
          coverage,
          againstActiveHours: ScheduleShiftUtil.getCoverageState({
            layerCount: props.layers.length,
            assignedUserCount,
            shifts,
            now,
            windowEnd,
            onCallHours: activeHours,
          }),
        }),
    };
  }, [
    props.layers,
    props.allLayerUsers,
    props.timezone,
    props.holidaysByCalendar,
    props.coversOnlyActiveHours,
    overrideRecords,
    overrideContext,
    now,
  ]);

  useEffect(() => {
    const layerProps: Array<LayerProps> = buildLayerProps();

    const events: Array<CalendarEvent> = ScheduleResolution.resolve({
      calendarEndDate: computeEndTime,
      calendarStartDate: computeStartTime,
      layers: layerProps,
      overrides: overrideRecords,
      ...overrideContext,
    }).events;

    /*
     * Gaps for the VISIBLE range, computed before the events below are
     * relabelled from user ids to display names. They are drawn as hatched
     * background bands so an uncovered stretch reads as "we computed this and
     * nobody is on call" instead of as an empty grid.
     *
     * Computed over the calendar's own range rather than reusing the summary's
     * 42-day window, so navigating to a past or far-future week still shades
     * that week correctly.
     *
     * The shifts run past the visible range (see CALENDAR_EDGE_MARGIN_DAYS),
     * and getCoverageGaps only bounds the leading gap by its window, so each
     * gap is clipped back to the visible range here. Otherwise a hole in the
     * margin would add an "Uncovered" legend entry for a band nobody can see.
     */
    const calendarShifts: Array<OnCallShift> =
      ScheduleShiftUtil.groupEventsIntoShifts(events, {
        groupKey: ScheduleShiftUtil.groupKeyByUserAndOverride,
      });

    const gaps: Array<CoverageGap> = ScheduleShiftUtil.getCoverageGaps(
      calendarShifts,
      startTime,
      endTime,
      // Sub-minute slivers would render as invisible hairlines on the grid.
      { minimumGapSeconds: CALENDAR_MINIMUM_GAP_SECONDS },
    );

    /*
     * getCoverageGaps never reports a trailing gap: its other callers only
     * know shifts up to their window's end, so a hole there could just be the
     * end of the data. Here shifts are known through computeEndTime, so a
     * hole after the last one is real. Without it, when the only shift was in
     * the margin, a whole uncovered day showed no hatching at all. For
     * example, a Saturday in Day view after a Friday-only shift.
     */
    if (calendarShifts.length > 0) {
      const coveredUntil: Date = calendarShifts.reduce(
        (latest: Date, shift: OnCallShift) => {
          return OneUptimeDate.getGreaterDate(latest, shift.end);
        },
        calendarShifts[0]!.end,
      );

      if (OneUptimeDate.isBefore(coveredUntil, computeEndTime)) {
        gaps.push({ start: coveredUntil, end: computeEndTime });
      }
    }

    /*
     * A schedule that covers only its layers' active hours (#12654): only
     * the part of a gap inside them is a gap. Outside them is off hours,
     * and the grid leaves it plain.
     */
    const meantGaps: Array<CoverageGap> = props.coversOnlyActiveHours
      ? ScheduleOnCallHours.clip(
          gaps,
          ScheduleOnCallHours.getWindows({
            layers: layerProps,
            from: computeStartTime,
            until: computeEndTime,
          }),
        )
      : gaps;

    setCalendarGaps(
      meantGaps
        .map((gap: CoverageGap) => {
          return {
            start: OneUptimeDate.getGreaterDate(gap.start, startTime),
            end: OneUptimeDate.getLesserDate(gap.end, endTime),
          };
        })
        .filter((gap: CoverageGap) => {
          return (
            OneUptimeDate.isAfter(gap.end, gap.start) &&
            OneUptimeDate.getDifferenceInSeconds(gap.end, gap.start) >
              CALENDAR_MINIMUM_GAP_SECONDS
          );
        }),
    );

    /*
     * On the minute, as the timeline and the summary above read them
     * (ShiftSeamUtil): the engine ends a shift one second before a layer
     * above it takes over, and its block said "10:00 AM - 11:59 AM" right
     * over one that starts at 12:00 PM.
     */
    const previewEvents: Array<PreviewCalendarEvent> =
      ShiftSeamUtil.normalizeSeams(events).map(
        (event: CalendarEvent): PreviewCalendarEvent => {
          const previewEvent: PreviewCalendarEvent = {
            ...event,
            originalStartMs: event.start.getTime(),
            originalEndMs: event.end.getTime(),
          };
          const meta: OverrideEventMeta | null =
            UserOverrideUtil.getOverrideMeta(event);
          const displayedUserId: string = event.title;
          const displayedInfo: UserInfo | undefined =
            allUsersById[displayedUserId];

          previewEvent.shiftUserId = displayedUserId;
          previewEvent.shiftUserName = getUserDisplayName(displayedInfo);
          // The person's colour, and the ink that reads on it (4.5:1 or more).
          previewEvent.color = colors.getColor(displayedUserId);
          previewEvent.textColor = colors.getInk(displayedUserId);

          if (!meta) {
            /*
             * The block shows the name, as an override's block does; the
             * address is in its tooltip with the times. "Nina Patel
             * (nina@example.com)" broke in a week's narrow column as
             * "(nina@exampl / e.com)" on every block.
             */
            previewEvent.title = getUserDisplayName(displayedInfo);
            previewEvent.desc = buildPlainEventTooltip({
              userLabel: formatUserLabel(displayedInfo),
              start: event.start,
              end: event.end,
              timezone: viewAsTimezone,
            });
            return previewEvent;
          }

          /*
           * An overridden block carries FOUR cues, because no single one survives
           * every way this grid gets read. Its words say it - the substitute's
           * name, and under it whose shift this is (CalendarShiftTitle); the
           * leading marker survives a column too narrow for them; the accent
           * stripe (drawn in the OVERRIDDEN person's colour, see Calendar.css)
           * survives one too narrow for any text at all; and the tooltip carries
           * the full statement, including the override's own window and what it
           * applies to.
           */
          const substituteName: string = getUserDisplayName(displayedInfo);
          const originalName: string = getUserDisplayName(
            allUsersById[meta.originalUserId],
          );

          const policyId: string = meta.onCallDutyPolicyId || "";

          previewEvent.title = substituteName;
          previewEvent.desc = buildOverrideEventTooltip({
            substituteName,
            originalName,
            overrideStartsAt: meta.overrideStartsAt,
            overrideEndsAt: meta.overrideEndsAt,
            scope: describeOverrideScope({
              onCallDutyPolicyId: meta.onCallDutyPolicyId,
              onCallDutyPolicyScheduleId: meta.onCallDutyPolicyScheduleId,
              ...(policyId && policyNameById[policyId]
                ? { policyName: policyNameById[policyId]! }
                : {}),
            }),
            timezone: viewAsTimezone,
            isSkip: UserOverrideUtil.isSkipMeta(meta),
          });
          previewEvent.accentColor = colors.getColor(meta.originalUserId);
          previewEvent.className = OVERRIDE_EVENT_CLASS_NAME;
          previewEvent.overrideOriginalUserName = originalName;
          previewEvent.overrideIsSkip = UserOverrideUtil.isSkipMeta(meta);
          previewEvent.overrideIsPolicyScoped = Boolean(
            meta.onCallDutyPolicyId,
          );

          return previewEvent;
        },
      );

    setCalendarEvents(previewEvents);
  }, [
    props.layers,
    props.allLayerUsers,
    props.timezone,
    props.holidaysByCalendar,
    props.coversOnlyActiveHours,
    startTime,
    endTime,
    computeStartTime,
    computeEndTime,
    overrideRecords,
    overrideContext,
    allUsersById,
    policyNameById,
    viewAsTimezone,
    colors,
  ]);

  /*
   * Shift each computed instant into the VIEW timezone for the grid. The
   * calendar (react-big-calendar, browser-local localizer) has no timezone
   * concept, so we hand it Dates whose browser-local wall-clock equals the
   * instant's wall-clock in viewAsTimezone. Computation stays in real UTC
   * anchored to pagedTimezone; only the display Dates move.
   *
   * These use the BROWSER-zone helpers, not the ones the datetime inputs use
   * (getLocalDateFromWallClockInTimezone). Those build the wall clock in the
   * user's User Settings zone, which is right for the inputs but not for the
   * grid, which draws in the browser's zone. With a settings zone of New York
   * on a browser in India, every block, band and the current-time line was
   * drawn nine and a half hours late against the hour gutter: a 09:00 shift
   * sat at 6:30 PM.
   */
  const displayEvents: Array<PreviewCalendarEvent> = useMemo(() => {
    return calendarEvents.map((event: PreviewCalendarEvent) => {
      const isDimmed: boolean =
        highlightedUserId !== null && event.shiftUserId !== highlightedUserId;
      const className: string | undefined =
        [event.className, isDimmed ? "opacity-30" : undefined]
          .filter(Boolean)
          .join(" ") || undefined;

      return {
        ...event,
        className,
        start: OneUptimeDate.getBrowserLocalDateFromWallClockInTimezone(
          event.start,
          viewAsTimezone,
        ),
        end: OneUptimeDate.getBrowserLocalDateFromWallClockInTimezone(
          event.end,
          viewAsTimezone,
        ),
      };
    });
  }, [calendarEvents, viewAsTimezone, highlightedUserId]);

  // Where "Override this shift" may add one: this schedule first.
  const ownScopes: ScheduleOverrideScopes = useScheduleOverrideScopes(
    props.overrideScopes
      ? null
      : props.onCallDutyPolicyScheduleId?.toString() || null,
  );
  const addable: ScheduleOverrideScopes = props.overrideScopes || ownScopes;

  const canCreateOverride: boolean = addable.scopes.length > 0;

  const openShiftPopover: (
    event: PreviewCalendarEvent,
    anchor: HTMLElement | null,
  ) => void = useCallback(
    (event: PreviewCalendarEvent, anchor: HTMLElement | null): void => {
      if (!anchor || !event.shiftUserId) {
        return;
      }

      popoverAnchorRef.current = anchor;
      setActivePopover((current: ActiveCalendarShiftPopover | null) => {
        if (
          current &&
          current.anchor === anchor &&
          current.event.id === event.id
        ) {
          return null;
        }
        return { event, anchor };
      });
    },
    [],
  );

  // "Wed, Dec 9, 9:00 AM - Thu, Dec 10, 9:00 AM", in the zone of the grid.
  const describeInterval: (start: Date, end: Date) => string = useCallback(
    (start: Date, end: Date): string => {
      return ScheduleTimelineLayout.formatInterval({
        start: start,
        end: end,
        timezone: viewAsTimezone,
        use12HourFormat: OneUptimeDate.getUserPrefers12HourFormat(),
      });
    },
    [viewAsTimezone],
  );

  const openEventId: number | undefined = activePopover?.event.id;

  const renderCalendarEventContent: (event: CalendarEvent) => ReactElement =
    useCallback(
      (event: CalendarEvent): ReactElement => {
        const previewEvent: PreviewCalendarEvent =
          event as PreviewCalendarEvent;

        return (
          <button
            type="button"
            data-testid="layers-preview-calendar-event"
            data-user-id={previewEvent.shiftUserId}
            className="oneuptime-calendar-event-link block w-full text-start"
            aria-haspopup="dialog"
            aria-expanded={previewEvent.id === openEventId}
            /*
             * The block's words, and when: written over them in a week, and
             * nowhere on a month's block.
             */
            aria-label={joinList(
              [
                previewEvent.title,
                previewEvent.overrideOriginalUserName
                  ? translator.translateTemplate("for {{name}}", {
                      name: previewEvent.overrideOriginalUserName,
                    })
                  : "",
                describeInterval(
                  new Date(previewEvent.originalStartMs ?? event.start),
                  new Date(previewEvent.originalEndMs ?? event.end),
                ),
              ].filter(Boolean),
            )}
            onClick={(clickEvent: React.MouseEvent<HTMLButtonElement>) => {
              clickEvent.stopPropagation();
              openShiftPopover(previewEvent, clickEvent.currentTarget);
            }}
          >
            <CalendarShiftTitle
              userName={previewEvent.title}
              coversForUserName={previewEvent.overrideOriginalUserName}
            />
          </button>
        );
      },
      [openShiftPopover, openEventId, describeInterval, translator],
    );

  const handleCalendarEventClick: (event: CalendarEvent) => void = useCallback(
    (event: CalendarEvent): void => {
      const anchor: HTMLElement | null = clickedCalendarEventRef.current;
      clickedCalendarEventRef.current = null;
      openShiftPopover(event as PreviewCalendarEvent, anchor);
    },
    [openShiftPopover],
  );

  useLayoutEffect(() => {
    if (activePopover && !activePopover.anchor.isConnected) {
      setActivePopover(null);
    }
  });

  /*
   * The same display shift for the uncovered bands. They carry no title —
   * react-big-calendar draws background events without text — so the "Uncovered"
   * legend swatch below is what names them.
   */
  const displayGapEvents: Array<CalendarEvent> = useMemo(() => {
    return calendarGaps.map((gap: CoverageGap, index: number) => {
      return {
        id: -1 * (index + 1),
        title: "",
        allDay: false,
        start: OneUptimeDate.getBrowserLocalDateFromWallClockInTimezone(
          gap.start,
          viewAsTimezone,
        ),
        end: OneUptimeDate.getBrowserLocalDateFromWallClockInTimezone(
          gap.end,
          viewAsTimezone,
        ),
      };
    });
  }, [calendarGaps, viewAsTimezone]);

  // "now" shifted into the view zone so the grid opens on that zone's today.
  const displayDefaultDate: Date = useMemo(() => {
    return OneUptimeDate.getBrowserLocalDateFromWallClockInTimezone(
      OneUptimeDate.getCurrentDate(),
      viewAsTimezone,
    );
  }, [viewAsTimezone]);

  /*
   * The grid's clock, shifted into the view zone like the events on it. Left
   * to the browser clock, the current-time line and the highlighted day were
   * drawn at the browser's time on a grid showing viewAsTimezone. For someone
   * in India viewing a Singapore schedule, the line sat two and a half hours
   * early. It reads the clock on every call, because the calendar calls it
   * again each time it moves the line.
   */
  const getDisplayNow: () => Date = useCallback((): Date => {
    return OneUptimeDate.getBrowserLocalDateFromWallClockInTimezone(
      OneUptimeDate.getCurrentDate(),
      viewAsTimezone,
    );
  }, [viewAsTimezone]);

  /*
   * Explain which zone the grid/summary below are rendered in, and — when the
   * viewer has switched away from the schedule's own zone — that these times are
   * for reference only and not the zone people are actually paged in. Zones
   * are named and compared in current names, as the "View as" bubble shows
   * them: a schedule stored as "US/Pacific" viewed as America/Los_Angeles is
   * being viewed in its own zone.
   */
  const scheduleZoneName: string | undefined = props.timezone
    ? TimezoneAlias.getCanonicalTimezone(pagedTimezone)
    : undefined;
  const viewZoneName: string =
    TimezoneAlias.getCanonicalTimezone(viewAsTimezone);

  const viewNote: string = scheduleZoneName
    ? viewZoneName === scheduleZoneName
      ? translator.translateTemplate(
          "Times below are shown in the schedule's timezone ({{timezone}}) — the zone people are actually paged in.",
          { timezone: scheduleZoneName },
        )
      : translator.translateTemplate(
          "Viewing in {{viewZone}}. This schedule is configured and paged in {{scheduleZone}}, so the times below are for your reference only.",
          { viewZone: viewZoneName, scheduleZone: scheduleZoneName },
        )
    : translator.translateTemplate(
        "Viewing in {{viewZone}}. This schedule has no timezone set, so it is paged in UTC.",
        { viewZone: viewZoneName },
      );

  const hasActiveOverrides: boolean = overrideRecords.length > 0;

  /*
   * Rows for the overrides card above the grid. Keyed off `now` so a
   * substitution that starts while the page is open flips to "in force now"
   * on the same 30-second tick that moves the rest of the screen.
   */
  const overrideSummaryRows: Array<OverrideSummaryRow> = useMemo(() => {
    return buildOverrideSummaryRows({
      records: overrideRecords,
      userInfoById: allUsersById,
      policyNameById,
      now,
    });
  }, [overrideRecords, allUsersById, policyNameById, now]);

  /*
   * Say which overrides this preview applied. Silence would be worse than the
   * old (wrong) blanket caveat: a reader cannot tell a preview that applied
   * every relevant override apart from one that applied none, and on a roster
   * screen that difference is the difference between paging the right person
   * and the wrong one.
   */
  const getOverrideScopeNote: () => ReactElement | null =
    (): ReactElement | null => {
      // Nothing to claim yet; a note now could contradict itself a beat later.
      if (
        overrideResolution.policyContextState === PolicyContextState.Resolving
      ) {
        return null;
      }

      /*
       * With no override in the window, and at most one policy escalating
       * here, there is nothing whose scope to explain: "this preview
       * reflects global user overrides only. No on-call policy escalates to
       * this schedule yet, so there are no policy-scoped overrides to
       * apply" sat under every schedule, two sentences about nothing,
       * between the legend and the calendar. Several policies keep their
       * caveat with no override showing: each may scope overrides of its
       * own, which this one preview does not draw.
       */
      if (!hasActiveOverrides && overrideResolution.attachedPolicyCount <= 1) {
        return null;
      }

      const globalWord: ReactElement = (
        <span className="font-medium">
          {translator.translateText("global")}
        </span>
      );

      /*
       * No schedule to resolve against - an unsaved schedule being configured -
       * so no override of its own or of a policy can be attributed to it.
       */
      if (!props.onCallDutyPolicyScheduleId) {
        return (
          <div className="mt-2 text-xs text-gray-500">
            <TranslatedSentence
              template="Note: this preview reflects {{global}} user overrides only."
              slots={{ global: globalWord }}
            />
          </div>
        );
      }

      const ownAndGlobal: ReactElement = (
        <TranslatedSentence
          template="Note: this preview reflects this schedule's own user overrides and {{global}} ones."
          slots={{ global: globalWord }}
        />
      );

      if (
        overrideResolution.policyContextState ===
        PolicyContextState.SinglePolicy
      ) {
        return (
          <div className="mt-2 text-xs text-gray-500">
            <TranslatedSentence
              template="Note: this preview reflects this schedule's own user overrides, {{global}} ones and those of the one on-call policy that escalates to this schedule — the same set used to route alerts."
              slots={{ global: globalWord }}
            />
          </div>
        );
      }

      /*
       * Attached to several policies. One preview cannot show divergent
       * per-policy substitutions, and neither can the schedule's stored roster,
       * which the server resolves policy-blind for exactly this reason.
       */
      if (overrideResolution.attachedPolicyCount > 1) {
        return (
          <div className="mt-2 text-xs text-gray-500">
            {ownAndGlobal}{" "}
            {translator.translatePlural(
              {
                one: "{{count}} on-call policy escalates to this schedule and may scope its own overrides, so the person actually paged by a given policy may differ.",
                other:
                  "{{count}} on-call policies escalate to this schedule and each may scope its own overrides, so the person actually paged by a given policy may differ.",
              },
              overrideResolution.attachedPolicyCount,
            )}
          </div>
        );
      }

      return (
        <div className="mt-2 text-xs text-gray-500">
          {ownAndGlobal}{" "}
          {translator.translateText(
            "No on-call policy escalates to this schedule yet, so there are no policy-scoped overrides to apply.",
          )}
        </div>
      );
    };

  /*
   * The preview's own width, read once before it is first drawn: the room
   * the calendar's first view is chosen for (getFinalScheduleCalendarView).
   * Its layout width, which a dialog's opening scale does not shrink.
   */
  const previewRef: MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  const [previewWidth, setPreviewWidth] = useState<number | undefined>(
    undefined,
  );

  useLayoutEffect(() => {
    const width: number = previewRef.current?.offsetWidth || 0;

    if (width > 0) {
      setPreviewWidth(width);
    }
  }, []);

  const calendarView: DefaultCalendarView = getFinalScheduleCalendarView({
    previewWidth: previewWidth,
    windowWidth: typeof window === "undefined" ? undefined : window.innerWidth,
  });

  const preview: ReactElement = (
    <div
      ref={previewRef}
      id={props.id}
      data-testid="layers-preview"
      /*
       * Whether the overrides in force are known yet: "resolving" while the
       * policy context or a new window's overrides are being read. Nothing
       * on screen says so when there is no override to explain.
       */
      data-overrides={
        overrideResolution.policyContextState === PolicyContextState.Resolving
          ? "resolving"
          : "resolved"
      }
    >
      {props.showFieldLabel && (
        <FieldLabelElement
          required={true}
          title="Layer Preview"
          description={SCHEDULE_FINAL_SCHEDULE_DESCRIPTION}
        />
      )}

      {/*
       * Textual "who is on call now / next / upcoming" summary of the combined
       * schedule, above the calendar grid it is derived from.
       */}
      {/*
       * Rendered whenever the schedule has layers — NOT only when it has users.
       * Gating this on "has users" was exactly inverted: a schedule with no
       * assigned users is permanently uncovered, and it was the one case where
       * the component that says so never mounted, leaving an empty calendar and
       * no explanation. FinalScheduleSummary handles zero shifts on its own.
       */}
      {props.layers.length > 0 && (
        <FinalScheduleSummary
          shifts={summaryData.shifts}
          now={summaryData.now}
          windowEnd={summaryData.windowEnd}
          coverage={summaryData.coverage}
          timezone={viewAsTimezone}
          userById={allUsersById}
          policyNameById={policyNameById}
          onCallHoursSuggestion={
            props.onCallHoursSuggestion &&
            summaryData.hasGapsOutsideActiveHours ? (
              <OnCallHoursSuggestion {...props.onCallHoursSuggestion} />
            ) : undefined
          }
        />
      )}

      {/*
       * The substitutions in force, spelled out above the grid. A block of the
       * grid names who covers and who for, but not until when the override
       * runs, whether every policy follows it, or a cover whose shifts are on
       * another page of the calendar.
       */}
      {overrideSummaryRows.length > 0 && (
        <div className="mb-4">
          <ActiveOverridesCard
            rows={overrideSummaryRows}
            userById={allUsersById}
            timezone={viewAsTimezone}
          />
        </div>
      )}

      {getOverrideScopeNote()}

      {/* View-as timezone bubble + note above the calendar grid. */}
      <div className={VIEW_AS_ROW_CLASS_NAME} data-testid="view-as-row">
        <div className={VIEW_AS_CONTROL_CLASS_NAME}>
          <span className={VIEW_AS_LABEL_CLASS_NAME}>
            {translator.translateText("View as")}
          </span>
          <TimezoneSelectButton
            value={viewAsTimezone}
            icon={IconProp.Clock}
            modalTitle={translationKey("View schedule in timezone")}
            modalDescription={translationKey(
              "Change the timezone this preview is shown in — for example, to see how an India schedule lands in your US working hours. This only changes what you see; it does not affect who is on call or when.",
            )}
            submitButtonText="Apply"
            dataTestId="view-as-timezone-button"
            onChange={(timezone: string | undefined) => {
              if (timezone) {
                setViewAsTimezone(timezone);
              }
            }}
          />
        </div>
        <p className={VIEW_AS_NOTE_CLASS_NAME} data-testid="view-as-note">
          {viewNote}
        </p>
      </div>

      {/*
       * The legend for the grid, right above it: whose colour is whose, and
       * what a striped or hatched block means. Plain words in a row - it used
       * to be a framed grey box with an upper-case label and a framed chip
       * per person, the loudest thing between the hand-offs and the grid it
       * explains, and above the "View as" row rather than beside the grid.
       * Renders when there is either a colour to explain or a hatched band
       * to name — a schedule with no users still needs the "Uncovered" key,
       * since in that case the whole grid is hatched.
       */}
      {(uniqueUsers.length > 0 || calendarGaps.length > 0) && (
        <div
          className="mb-3 mt-4 flex flex-wrap items-center gap-x-4 gap-y-1.5"
          data-testid="final-schedule-legend"
        >
          <span className="text-xs font-medium text-gray-500">
            {translator.translateText(
              uniqueUsers.length > 0 ? "On-Call Users" : "Legend",
            )}
          </span>
          {uniqueUsers.map((u: UserColorAssignment) => {
            return (
              <div
                key={u.userId}
                className="inline-flex items-center gap-1.5 text-xs text-gray-700"
                title={u.email}
              >
                <span
                  className="inline-block h-2.5 w-2.5 rounded-full"
                  style={{ backgroundColor: u.color }}
                />
                <span className="font-medium text-gray-900">{u.name}</span>
                {u.coveringLabel && (
                  <span
                    data-testid="legend-covering-label"
                    className="text-xs font-medium text-indigo-600"
                  >
                    {u.coveringLabel}
                  </span>
                )}
              </div>
            );
          })}
          {/*
           * Names the striped edge drawn on substituted blocks. Without this
           * the stripe is decoration: the reader can see that two blocks differ
           * without being told that the difference means somebody else's alerts
           * are being answered.
           */}
          {hasActiveOverrides && (
            <div
              data-testid="legend-override-key"
              className="inline-flex items-center gap-1.5 text-xs text-gray-700"
              title={translator.translateText(
                "A block with a striped edge is covered by a substitute. The stripe is the colour of the person who was overridden.",
              )}
            >
              <span className="oneuptime-calendar-override-swatch inline-block h-2.5 w-2.5 rounded-sm" />
              <span className="font-medium text-indigo-700">
                {translator.translateText("Covered by an override")}
              </span>
            </div>
          )}

          {/*
           * Names the hatched bands drawn on the grid below. Only shown when
           * the visible range actually contains one, so a fully-covered week
           * does not carry a legend entry for something that is not there.
           */}
          {calendarGaps.length > 0 && (
            <div
              className="inline-flex items-center gap-1.5 text-xs text-gray-700"
              title={translator.translateText(
                "Nobody is on call during these hours",
              )}
            >
              <span className="oneuptime-calendar-gap-swatch inline-block h-2.5 w-2.5 rounded-sm" />
              <span className="font-medium text-amber-800">
                {translator.translateText("Uncovered")}
              </span>
            </div>
          )}

          {highlightedUserId && (
            <button
              type="button"
              data-testid="layers-preview-clear-highlight"
              onClick={() => {
                setHighlightedUserId(null);
              }}
              className="text-xs font-medium text-indigo-600 hover:text-indigo-700 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            >
              {translator.translateText("Clear highlight")}
            </button>
          )}
        </div>
      )}

      <div
        onClickCapture={(clickEvent: React.MouseEvent<HTMLDivElement>) => {
          const target: EventTarget | null = clickEvent.target;
          const block: HTMLElement | null =
            target instanceof Element
              ? target.closest<HTMLElement>(".rbc-event")
              : null;

          if (block) {
            clickedCalendarEventRef.current = block;
          }
        }}
      >
        <Calendar
          /*
           * Opened again on the view for the room the preview turned out to
           * have, if that is not the one the window suggested (the width is
           * read before anything is drawn, so nobody sees the first).
           */
          key={calendarView}
          events={displayEvents}
          backgroundEvents={displayGapEvents}
          defaultCalendarView={calendarView}
          defaultDate={displayDefaultDate}
          getNow={getDisplayNow}
          onEventClick={handleCalendarEventClick}
          renderEventContent={renderCalendarEventContent}
          onRangeChange={(startEndTime: StartAndEndTime) => {
            /*
             * react-big-calendar reports the visible range in the grid's
             * (view-zone) wall-clock rendered as browser-local Dates. It is kept
             * that way and converted to instants above, so the conversion always
             * uses the current "View as" zone.
             */
            setActivePopover(null);
            setDisplayRange(startEndTime);
          }}
        />
      </div>

      {activePopover &&
        activePopover.event.shiftUserId &&
        activePopover.event.originalStartMs !== undefined &&
        activePopover.event.originalEndMs !== undefined &&
        (() => {
          const shiftStart: Date = new Date(
            activePopover.event.originalStartMs,
          );
          const shiftEnd: Date = new Date(activePopover.event.originalEndMs);
          const shiftUserId: string = activePopover.event.shiftUserId;
          const shiftUserName: string =
            activePopover.event.shiftUserName || activePopover.event.title;
          const isShiftActive: boolean =
            shiftStart.getTime() <= now.getTime() &&
            shiftEnd.getTime() > now.getTime();
          const isShiftHighlighted: boolean = highlightedUserId === shiftUserId;
          const shiftInterval: string = describeInterval(shiftStart, shiftEnd);
          const shiftDuration: string = ScheduleTimelineLayout.formatDuration(
            shiftEnd.getTime() - shiftStart.getTime(),
            translator,
          );

          return (
            <LayeredPopover
              anchorRef={popoverAnchorRef}
              onClose={() => {
                setActivePopover(null);
              }}
              dataTestId="layers-preview-shift-popover"
            >
              <div
                role="dialog"
                aria-label={shiftUserName}
                className="w-72 max-w-[calc(100vw-1rem)] rounded-lg border border-gray-200 bg-white p-3.5 text-start shadow-lg"
              >
                <div className="flex items-center gap-2">
                  <span
                    className="inline-block h-2.5 w-2.5 shrink-0 rounded-full"
                    style={{
                      backgroundColor: colors.getColor(shiftUserId),
                    }}
                  />
                  <span className="min-w-0 truncate text-sm font-semibold text-gray-900">
                    {shiftUserName}
                  </span>
                  {isShiftActive && (
                    <Pill
                      text="On call now"
                      tone={PillTone.Success}
                      size={PillSize.Small}
                      className="ms-auto shrink-0"
                    />
                  )}
                </div>
                <div className="mt-2 text-xs font-medium text-gray-700">
                  {shiftInterval}
                </div>
                <div className="text-xs text-gray-500">{shiftDuration}</div>
                {activePopover.event.overrideOriginalUserName && (
                  <div className="mt-2 rounded-md bg-indigo-50 px-2 py-1.5 text-xs text-indigo-800">
                    <TranslatedSentence
                      template={
                        activePopover.event.overrideIsSkip
                          ? "Next in the rotation while {{name}} is away."
                          : activePopover.event.overrideIsPolicyScoped
                            ? "Covering for {{name}} through a policy-scoped override."
                            : "Covering for {{name}} through an override."
                      }
                      slots={{
                        name: (
                          <span className="font-semibold">
                            {activePopover.event.overrideOriginalUserName}
                          </span>
                        ),
                      }}
                    />
                  </div>
                )}
                <div className="mt-3 flex flex-col gap-2 border-t border-gray-100 pt-3">
                  {canCreateOverride && (
                    <Button
                      title="Override this shift"
                      icon={IconProp.User}
                      buttonStyle={ButtonStyleType.PRIMARY}
                      buttonSize={ButtonSize.Small}
                      dataTestId="layers-preview-override-shift-button"
                      onClick={() => {
                        setActivePopover(null);
                        setOverrideToCreate({
                          userId: shiftUserId,
                          startsAt: shiftStart,
                          endsAt: shiftEnd,
                        });
                      }}
                    />
                  )}
                  <Button
                    title={
                      isShiftHighlighted
                        ? "Clear highlight"
                        : "Highlight all shifts"
                    }
                    icon={IconProp.Eye}
                    buttonStyle={ButtonStyleType.OUTLINE}
                    buttonSize={ButtonSize.Small}
                    dataTestId="layers-preview-highlight-shift-button"
                    onClick={() => {
                      setHighlightedUserId((current: string | null) => {
                        return current === shiftUserId ? null : shiftUserId;
                      });
                      setActivePopover(null);
                    }}
                  />
                </div>
              </div>
            </LayeredPopover>
          );
        })()}

      {overrideToCreate && props.onCallDutyPolicyScheduleId && (
        <ScheduleOverrideFormModal
          onCallDutyPolicyScheduleId={props.onCallDutyPolicyScheduleId}
          scopes={addable.scopes}
          initialAwayUserId={overrideToCreate.userId}
          initialTimes={{
            startsAt: overrideToCreate.startsAt,
            endsAt: overrideToCreate.endsAt,
          }}
          timezone={viewAsTimezone}
          onClose={() => {
            setOverrideToCreate(null);
          }}
          onSaved={() => {
            setOverrideToCreate(null);
            notifyScheduleUserOverridesChanged();
          }}
          onEditOverride={(target: UserOverrideEditTarget) => {
            setOverrideToCreate(null);
            setOverrideToEdit(target);
          }}
        />
      )}

      {overrideToEdit && (
        <UserOverrideFormModal
          key={overrideToEdit.id}
          overrideToEdit={overrideToEdit}
          timezone={viewAsTimezone}
          onClose={() => {
            setOverrideToEdit(null);
          }}
          onSaved={() => {
            setOverrideToEdit(null);
            notifyScheduleUserOverridesChanged();
          }}
          onEditOverride={setOverrideToEdit}
        />
      )}
    </div>
  );

  return <PersonColorScope colors={colors}>{preview}</PersonColorScope>;
};

export default LayersPreview;
