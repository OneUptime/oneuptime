import AppLink from "../../AppLink/AppLink";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import { ON_CALL_TAG_TEXT_CLASS_NAME } from "../OnCallLabelClasses";
import PersonColors, {
  getUserInitials,
} from "../OnCallScheduleLayer/LayerUserColors";
import { usePersonColors } from "../OnCallScheduleLayer/PersonColorScope";
import { OVERRIDE_TITLE_MARKER } from "../OnCallScheduleLayer/OverridePresentation";
import { TimelineOverride, TimelineShift } from "./TimelineModel";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import ScheduleTimelineLayout, {
  PositionedInterval,
  TimeInterval,
} from "Common/Types/OnCallDutyPolicy/ScheduleTimelineLayout";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import LayeredPopover from "Common/UI/Components/Tooltip/LayeredPopover";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import React, {
  FunctionComponent,
  ReactElement,
  useRef,
  useState,
} from "react";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { joinList } from "Common/UI/Utils/ListSeparator";

/*
 * The four kinds of block a timeline row draws: a shift (who is on call),
 * a gap (nobody is), and on thin lanes under it the shift somebody else is
 * covering, and who one of the schedule's policies pages instead because of
 * an override of its own. Geometry comes in as a
 * PositionedInterval (percent of the day area) plus the pixel width the
 * caller measured, which only decides how much text fits.
 */

// Below these widths (px) a block drops its avatar, then its text.
export const BAR_AVATAR_MIN_WIDTH_PX: number = 96;
export const BAR_TEXT_MIN_WIDTH_PX: number = 40;
export const GAP_TEXT_MIN_WIDTH_PX: number = 110;

// Unknown width (no ResizeObserver, first paint): assume there is room.
function fits(widthPx: number | null, minimum: number): boolean {
  return widthPx === null || widthPx >= minimum;
}

function getCornerRadius(data: {
  continuesBefore: boolean;
  continuesAfter: boolean;
}): string {
  const left: string = data.continuesBefore ? "2px" : "6px";
  const right: string = data.continuesAfter ? "2px" : "6px";
  return `${left} ${right} ${right} ${left}`;
}

// Why a substitute is on call, and whose shift it was.
const OverrideSentence: FunctionComponent<{
  override: TimelineOverride;
}> = (props: { override: TimelineOverride }): ReactElement => {
  return (
    <TranslatedSentence
      template={
        props.override.isSkip
          ? "Next in the rotation while {{name}} is away."
          : props.override.isPolicyScoped
            ? "Covering for {{name}} through a policy-scoped override."
            : "Covering for {{name}} through an override."
      }
      slots={{
        name: (
          <span className="font-semibold">
            {props.override.originalUserName}
          </span>
        ),
      }}
    />
  );
};

export interface TimelineShiftOverrideRequest {
  scheduleId: string;
  scheduleName: string;
  scheduleTimezone: string | null;
  userId: string;
  userName: string;
  startsAt: Date;
  endsAt: Date;
}

export interface TimelineGapFillRequest {
  scheduleId: string;
  scheduleName: string;
  scheduleTimezone: string | null;
  startsAt: Date;
  endsAt: Date;
}

export interface ShiftBarProps {
  positioned: PositionedInterval<TimelineShift>;
  widthPx: number | null;
  scheduleId?: string | undefined;
  scheduleName: string;
  scheduleTimezone?: string | null | undefined;
  timezone: string;
  // Probed once per grid: the probe builds an Intl.DateTimeFormat.
  use12HourFormat: boolean;
  now: Date;
  // Another user is highlighted: fade this bar unless it is theirs.
  highlightedUserId: string | null;
  onToggleHighlight: (userId: string) => void;
  canCreateOverride?: boolean | undefined;
  onOverrideShift?:
    | ((request: TimelineShiftOverrideRequest) => void)
    | undefined;
}

export const ShiftBar: FunctionComponent<ShiftBarProps> = (
  props: ShiftBarProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const buttonRef: React.MutableRefObject<HTMLButtonElement | null> =
    useRef<HTMLButtonElement | null>(null);
  const [isPopoverOpen, setIsPopoverOpen] = useState<boolean>(false);
  const colors: PersonColors = usePersonColors();
  const shift: TimelineShift = props.positioned.item;
  const color: string = colors.getColor(shift.userId);
  const isActive: boolean =
    shift.start.getTime() <= props.now.getTime() &&
    shift.end.getTime() > props.now.getTime();
  const isPast: boolean = shift.end.getTime() <= props.now.getTime();
  const isHighlighted: boolean = props.highlightedUserId === shift.userId;
  const isDimmed: boolean = props.highlightedUserId !== null && !isHighlighted;

  const interval: string = ScheduleTimelineLayout.formatInterval({
    start: shift.start,
    end: shift.end,
    timezone: props.timezone,
    use12HourFormat: props.use12HourFormat,
  });
  const duration: string = ScheduleTimelineLayout.formatDuration(
    shift.end.getTime() - shift.start.getTime(),
    translator,
  );

  const label: string = shift.override
    ? `${OVERRIDE_TITLE_MARKER} ${shift.userName}`
    : shift.userName;

  // Too narrow for text: no padding either, or a sliver renders 16px wide.
  const hasText: boolean = fits(props.widthPx, BAR_TEXT_MIN_WIDTH_PX);

  // Its phrases joined as their words are written: "، " in Persian.
  const ariaLabel: string = joinList(
    [
      translator.translateTemplate("{{name}} on call for {{schedule}}", {
        name: shift.userName,
        schedule: props.scheduleName,
      }),
      interval,
      shift.override
        ? translator.translateTemplate("covering for {{name}}", {
            name: shift.override.originalUserName,
          })
        : "",
      isActive ? translator.translateTemplate("on call now") : "",
    ].filter(Boolean),
  );

  let opacity: number = 1;

  if (isDimmed) {
    opacity = 0.18;
  } else if (isPast && !isHighlighted) {
    opacity = 0.55;
  }

  const background: string = ScheduleTimelineLayout.withAlpha(
    color,
    isActive || isHighlighted ? 0.32 : 0.18,
  );

  const tooltip: ReactElement = (
    <div className="min-w-[240px] max-w-[320px] p-1 text-left">
      <div className="flex items-center gap-2">
        <span
          className="inline-block h-2.5 w-2.5 shrink-0 rounded-full"
          style={{ backgroundColor: color }}
        />
        <span className="truncate text-sm font-semibold text-gray-900">
          {shift.userName}
        </span>
        {isActive && (
          <span
            className={`ml-auto shrink-0 rounded-full bg-green-50 px-1.5 py-0.5 ${ON_CALL_TAG_TEXT_CLASS_NAME} text-green-700 ring-1 ring-inset ring-green-200`}
          >
            {translator.translateText("On call now")}
          </span>
        )}
      </div>
      <div className="mt-1 truncate text-xs text-gray-500">
        {props.scheduleName}
        {shift.layerName ? ` · ${shift.layerName}` : ""}
      </div>
      <div className="mt-2 text-xs font-medium text-gray-700">{interval}</div>
      <div className="text-xs text-gray-500">{duration}</div>
      {shift.override && (
        <div className="mt-2 rounded-md bg-indigo-50 px-2 py-1.5 text-xs text-indigo-800">
          <OverrideSentence override={shift.override} />
        </div>
      )}
      <div className="mt-2 border-t border-gray-100 pt-1.5 text-xs text-gray-500">
        {translator.translateText("Click for shift actions.")}
      </div>
    </div>
  );

  return (
    <>
      <Tooltip
        lazy={true}
        interactive={false}
        isHidden={isPopoverOpen}
        richContent={tooltip}
      >
        <button
          ref={buttonRef}
          type="button"
          data-testid="timeline-shift-bar"
          data-user-id={shift.userId}
          data-active={isActive ? "true" : "false"}
          data-override={shift.override ? "true" : "false"}
          aria-label={ariaLabel}
          aria-pressed={isHighlighted}
          aria-expanded={isPopoverOpen}
          aria-haspopup="dialog"
          onClick={() => {
            setIsPopoverOpen((open: boolean): boolean => {
              return !open;
            });
          }}
          className={`absolute top-[9px] flex h-[30px] items-center gap-1.5 overflow-hidden text-left text-xs font-medium text-gray-900 transition-[opacity,box-shadow] duration-150 hover:z-10 focus:z-10 focus:outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:!opacity-100 focus-visible:outline-indigo-500 ${
            hasText ? "px-1.5" : "px-0"
          }`}
          style={{
            left: `${props.positioned.left}%`,
            width: `max(calc(${props.positioned.width}% - 2px), 3px)`,
            marginLeft: "1px",
            opacity,
            backgroundColor: background,
            backgroundImage: shift.override
              ? `repeating-linear-gradient(135deg, ${ScheduleTimelineLayout.withAlpha(
                  color,
                  0.16,
                )} 0 5px, transparent 5px 10px)`
              : undefined,
            border: `1px solid ${ScheduleTimelineLayout.withAlpha(color, 0.5)}`,
            borderLeft: props.positioned.continuesBefore
              ? `1px dashed ${ScheduleTimelineLayout.withAlpha(color, 0.6)}`
              : `${hasText ? 3 : 2}px solid ${color}`,
            borderRadius: getCornerRadius(props.positioned),
            boxShadow: isHighlighted
              ? `0 0 0 2px ${ScheduleTimelineLayout.withAlpha(color, 0.55)}`
              : isActive
                ? `0 1px 3px ${ScheduleTimelineLayout.withAlpha(color, 0.35)}`
                : undefined,
          }}
        >
          {fits(props.widthPx, BAR_AVATAR_MIN_WIDTH_PX) && (
            <span
              aria-hidden="true"
              className="inline-flex h-[18px] w-[18px] shrink-0 items-center justify-center rounded-full text-[9px] font-bold"
              style={colors.getAvatarStyle(shift.userId)}
            >
              {getUserInitials(shift.userName, "")}
            </span>
          )}
          {hasText && <span className="truncate">{label}</span>}
        </button>
      </Tooltip>
      {isPopoverOpen && (
        <LayeredPopover
          anchorRef={buttonRef}
          onClose={() => {
            setIsPopoverOpen(false);
          }}
          dataTestId="timeline-shift-popover"
        >
          <div
            role="dialog"
            aria-label={ariaLabel}
            className="w-72 max-w-[calc(100vw-1rem)] rounded-lg border border-gray-200 bg-white p-3.5 text-start shadow-lg"
          >
            <div className="flex items-center gap-2">
              <span
                className="inline-block h-2.5 w-2.5 shrink-0 rounded-full"
                style={{ backgroundColor: color }}
              />
              <span className="min-w-0 truncate text-sm font-semibold text-gray-900">
                {shift.userName}
              </span>
              {isActive && (
                <Pill
                  text="On call now"
                  tone={PillTone.Success}
                  size={PillSize.Small}
                  className="ms-auto shrink-0"
                />
              )}
            </div>
            <div className="mt-1 truncate text-xs text-gray-500">
              {props.scheduleName}
              {shift.layerName ? ` · ${shift.layerName}` : ""}
            </div>
            <div className="mt-2 text-xs font-medium text-gray-700">
              {interval}
            </div>
            <div className="text-xs text-gray-500">{duration}</div>
            {shift.override && (
              <div className="mt-2 rounded-md bg-indigo-50 px-2 py-1.5 text-xs text-indigo-800">
                <OverrideSentence override={shift.override} />
              </div>
            )}
            <div className="mt-3 flex flex-col gap-2 border-t border-gray-100 pt-3">
              {props.canCreateOverride && props.onOverrideShift && (
                <Button
                  title="Override this shift"
                  icon={IconProp.User}
                  buttonStyle={ButtonStyleType.PRIMARY}
                  buttonSize={ButtonSize.Small}
                  dataTestId="timeline-shift-override-button"
                  onClick={() => {
                    setIsPopoverOpen(false);
                    props.onOverrideShift?.({
                      scheduleId: props.scheduleId || "",
                      scheduleName: props.scheduleName,
                      scheduleTimezone: props.scheduleTimezone ?? null,
                      userId: shift.userId,
                      userName: shift.userName,
                      startsAt: shift.start,
                      endsAt: shift.end,
                    });
                  }}
                />
              )}
              <Button
                title={
                  isHighlighted ? "Clear highlight" : "Highlight all shifts"
                }
                icon={IconProp.Eye}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                dataTestId="timeline-shift-highlight-button"
                onClick={() => {
                  props.onToggleHighlight(shift.userId);
                  setIsPopoverOpen(false);
                }}
              />
            </div>
          </div>
        </LayeredPopover>
      )}
    </>
  );
};

export interface GapBlockProps {
  positioned: PositionedInterval<TimeInterval>;
  widthPx: number | null;
  scheduleId?: string | undefined;
  scheduleName?: string | undefined;
  scheduleTimezone?: string | null | undefined;
  timezone: string;
  // Probed once per grid: the probe builds an Intl.DateTimeFormat.
  use12HourFormat: boolean;
  canCreateOverride?: boolean | undefined;
  onFillGap?: ((request: TimelineGapFillRequest) => void) | undefined;
}

/*
 * A stretch where nobody is on call. Hatched amber rather than left blank,
 * so "we computed this and nobody is there" never reads as "nothing loaded".
 */
export const GapBlock: FunctionComponent<GapBlockProps> = (
  props: GapBlockProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const buttonRef: React.MutableRefObject<HTMLButtonElement | null> =
    useRef<HTMLButtonElement | null>(null);
  const [isPopoverOpen, setIsPopoverOpen] = useState<boolean>(false);
  const gap: TimeInterval = props.positioned.item;

  const interval: string = ScheduleTimelineLayout.formatInterval({
    start: gap.start,
    end: gap.end,
    timezone: props.timezone,
    use12HourFormat: props.use12HourFormat,
  });
  const duration: string = ScheduleTimelineLayout.formatDuration(
    gap.end.getTime() - gap.start.getTime(),
    translator,
  );
  const ariaLabel: string = translator.translateTemplate(
    "No one on call, {{interval}}",
    { interval: interval },
  );

  const layersRoute: Route | undefined = props.scheduleId
    ? RouteUtil.populateRouteParams(
        RouteMap[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_LAYERS] as Route,
        { modelId: new ObjectID(props.scheduleId) },
      )
    : undefined;

  const tooltip: ReactElement = (
    <div className="max-w-[300px] p-1 text-left">
      <div className="text-sm font-semibold text-amber-800">
        {translator.translateText("No one on call")}
      </div>
      <div className="mt-1 text-xs font-medium text-gray-700">{interval}</div>
      <div className="text-xs text-gray-500">{duration}</div>
      <div className="mt-2 text-xs text-gray-500">
        {translator.translateText(
          "Alerts that escalate to this schedule during this time will not page anyone.",
        )}
      </div>
    </div>
  );

  return (
    <>
      <Tooltip
        lazy={true}
        interactive={false}
        isHidden={isPopoverOpen}
        richContent={tooltip}
      >
        <button
          ref={buttonRef}
          type="button"
          data-testid="timeline-gap"
          aria-label={ariaLabel}
          aria-expanded={isPopoverOpen}
          aria-haspopup="dialog"
          onClick={() => {
            setIsPopoverOpen((open: boolean): boolean => {
              return !open;
            });
          }}
          className={`oneuptime-schedule-timeline-gap absolute top-[9px] flex h-[30px] cursor-pointer items-center overflow-hidden text-left hover:z-10 focus:z-10 focus:outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:!opacity-100 focus-visible:outline-amber-500 ${
            fits(props.widthPx, GAP_TEXT_MIN_WIDTH_PX) ? "px-2" : "px-0"
          }`}
          style={{
            left: `${props.positioned.left}%`,
            width: `max(calc(${props.positioned.width}% - 2px), 2px)`,
            marginLeft: "1px",
            borderRadius: getCornerRadius(props.positioned),
          }}
        >
          {fits(props.widthPx, GAP_TEXT_MIN_WIDTH_PX) && (
            <span className="truncate text-xs font-semibold text-amber-800">
              {translator.translateText("No one on call")}
            </span>
          )}
        </button>
      </Tooltip>
      {isPopoverOpen && (
        <LayeredPopover
          anchorRef={buttonRef}
          onClose={() => {
            setIsPopoverOpen(false);
          }}
          dataTestId="timeline-gap-popover"
        >
          <div
            role="dialog"
            aria-label={ariaLabel}
            className="w-72 max-w-[calc(100vw-1rem)] rounded-lg border border-gray-200 bg-white p-3.5 text-start shadow-lg"
          >
            <div className="flex items-center gap-2">
              <Pill
                text="No one on call"
                tone={PillTone.Warning}
                icon={IconProp.Alert}
                size={PillSize.Small}
              />
            </div>
            {props.scheduleName && (
              <div className="mt-1.5 truncate text-xs font-medium text-gray-700">
                {props.scheduleName}
              </div>
            )}
            <div className="mt-1.5 text-xs font-medium text-gray-700">
              {interval}
            </div>
            <div className="text-xs text-gray-500">{duration}</div>
            <p className="mt-2 text-xs text-gray-600">
              {translator.translateText(
                "Alerts that escalate to this schedule during this time will not page anyone.",
              )}
            </p>
            <div className="mt-3 flex flex-col gap-2 border-t border-gray-100 pt-3">
              {props.canCreateOverride && props.onFillGap && (
                <Button
                  title="Fill this coverage gap"
                  icon={IconProp.Add}
                  buttonStyle={ButtonStyleType.PRIMARY}
                  buttonSize={ButtonSize.Small}
                  dataTestId="timeline-gap-fill-button"
                  onClick={() => {
                    setIsPopoverOpen(false);
                    props.onFillGap?.({
                      scheduleId: props.scheduleId || "",
                      scheduleName: props.scheduleName || "",
                      scheduleTimezone: props.scheduleTimezone ?? null,
                      startsAt: gap.start,
                      endsAt: gap.end,
                    });
                  }}
                />
              )}
              {layersRoute && (
                <AppLink
                  to={layersRoute}
                  dataTestId="timeline-gap-open-layers"
                  onNavigateComplete={() => {
                    setIsPopoverOpen(false);
                  }}
                  className="inline-flex items-center justify-center text-xs font-medium text-indigo-600 hover:text-indigo-700 hover:underline"
                >
                  <span>
                    {translator.translateText("Edit schedule layers")}
                  </span>
                </AppLink>
              )}
            </div>
          </div>
        </LayeredPopover>
      )}
    </>
  );
};

export interface OverriddenSegmentProps {
  positioned: PositionedInterval<TimelineShift>;
  widthPx: number | null;
  timezone: string;
  // Probed once per grid: the probe builds an Intl.DateTimeFormat.
  use12HourFormat: boolean;
  highlightedUserId: string | null;
}

/*
 * On the lane under a row: whose shift an override replaced, struck through,
 * directly beneath the substitute's bar. The bar itself can only show who IS
 * paged; this is the one place the row says who would have been.
 */
export const OverriddenSegment: FunctionComponent<OverriddenSegmentProps> = (
  props: OverriddenSegmentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const colors: PersonColors = usePersonColors();
  const shift: TimelineShift = props.positioned.item;

  if (!shift.override) {
    return <></>;
  }

  const originalColor: string = colors.getColor(shift.override.originalUserId);

  const isDimmed: boolean =
    props.highlightedUserId !== null &&
    props.highlightedUserId !== shift.userId &&
    props.highlightedUserId !== shift.override.originalUserId;

  const tooltip: ReactElement = (
    <div className="max-w-[300px] p-1 text-left text-xs text-gray-600">
      <div className="text-sm font-semibold text-gray-900">
        {shift.override.isSkip
          ? translator.translateTemplate("{{name}} is away", {
              name: shift.override.originalUserName,
            })
          : translator.translateTemplate("{{name}}'s shift, overridden", {
              name: shift.override.originalUserName,
            })}
      </div>
      <div className="mt-1">
        <TranslatedSentence
          template="{{name}} is covering {{interval}}."
          values={{
            interval: ScheduleTimelineLayout.formatInterval({
              start: shift.start,
              end: shift.end,
              timezone: props.timezone,
              use12HourFormat: props.use12HourFormat,
            }),
          }}
          slots={{
            name: (
              <span className="font-medium text-gray-800">
                {shift.userName}
              </span>
            ),
          }}
        />
      </div>
      <div className="mt-1 text-gray-500">
        {translator.translateTemplate(
          shift.override.isSkip
            ? "Away: {{interval}}"
            : "Override window: {{interval}}",
          {
            interval: ScheduleTimelineLayout.formatInterval({
              start: shift.override.start,
              end: shift.override.end,
              timezone: props.timezone,
              use12HourFormat: props.use12HourFormat,
            }),
          },
        )}
      </div>
    </div>
  );

  return (
    <Tooltip lazy={true} interactive={false} richContent={tooltip}>
      <div
        data-testid="timeline-overridden-segment"
        tabIndex={0}
        aria-label={translator.translateTemplate(
          "{{original}}'s shift, covered by {{substitute}}",
          {
            original: shift.override.originalUserName,
            substitute: shift.userName,
          },
        )}
        className={`absolute top-[46px] flex h-[18px] items-center gap-1 overflow-hidden rounded text-xs text-gray-500 focus:z-10 focus:outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:!opacity-100 focus-visible:outline-indigo-500 ${
          fits(props.widthPx, BAR_TEXT_MIN_WIDTH_PX) ? "px-1.5" : "px-0"
        }`}
        style={{
          left: `${props.positioned.left}%`,
          width: `max(calc(${props.positioned.width}% - 2px), 3px)`,
          marginLeft: "1px",
          opacity: isDimmed ? 0.25 : 1,
          border: `1px dashed ${ScheduleTimelineLayout.withAlpha(originalColor, 0.55)}`,
          backgroundImage: `repeating-linear-gradient(135deg, ${ScheduleTimelineLayout.withAlpha(
            originalColor,
            0.14,
          )} 0 4px, transparent 4px 8px)`,
        }}
      >
        {fits(props.widthPx, BAR_TEXT_MIN_WIDTH_PX) && (
          <span className="truncate">
            <span className="line-through decoration-gray-400">
              {shift.override.originalUserName}
            </span>{" "}
            <span className="text-gray-500">
              {translator.translateText(
                shift.override.isSkip ? "(away)" : "(overridden)",
              )}
            </span>
          </span>
        )}
      </div>
    </Tooltip>
  );
};

export interface PolicyShiftSegmentProps {
  positioned: PositionedInterval<TimelineShift>;
  widthPx: number | null;
  // Where the policy's lane begins, from the top of the row.
  topPx: number;
  policyName: string;
  scheduleName: string;
  timezone: string;
  // Probed once per grid: the probe builds an Intl.DateTimeFormat.
  use12HourFormat: boolean;
  now: Date;
  highlightedUserId: string | null;
}

/*
 * On the lane of one of several policies under a row: who that policy pages
 * instead of the person above, because of an override of its own. The bar
 * above is who the schedule has on call, whom its other policies page.
 */
export const PolicyShiftSegment: FunctionComponent<PolicyShiftSegmentProps> = (
  props: PolicyShiftSegmentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const colors: PersonColors = usePersonColors();
  const shift: TimelineShift = props.positioned.item;
  const color: string = colors.getColor(shift.userId);
  const hasText: boolean = fits(props.widthPx, BAR_TEXT_MIN_WIDTH_PX);

  const isDimmed: boolean =
    props.highlightedUserId !== null &&
    props.highlightedUserId !== shift.userId;
  const isPast: boolean = shift.end.getTime() <= props.now.getTime();

  let opacity: number = 1;

  if (isDimmed) {
    opacity = 0.25;
  } else if (isPast && props.highlightedUserId === null) {
    opacity = 0.55;
  }

  const interval: string = ScheduleTimelineLayout.formatInterval({
    start: shift.start,
    end: shift.end,
    timezone: props.timezone,
    use12HourFormat: props.use12HourFormat,
  });
  const onlyOnPolicy: string = translator.translateTemplate(
    "Only on policy {{name}}",
    { name: props.policyName },
  );

  const tooltip: ReactElement = (
    <div className="min-w-[240px] max-w-[320px] p-1 text-left">
      <div className="flex items-center gap-2">
        <span
          className="inline-block h-2.5 w-2.5 shrink-0 rounded-full"
          style={{ backgroundColor: color }}
        />
        <span className="truncate text-sm font-semibold text-gray-900">
          {shift.userName}
        </span>
      </div>
      <div className="mt-1 truncate text-xs text-gray-500">
        {props.scheduleName}
      </div>
      <div className="mt-2 text-xs font-medium text-gray-700">{interval}</div>
      <div className="mt-2 rounded-md bg-indigo-50 px-2 py-1.5 text-xs text-indigo-800">
        <div className="font-semibold">{onlyOnPolicy}</div>
        {shift.override && <OverrideSentence override={shift.override} />}
      </div>
    </div>
  );

  return (
    <Tooltip lazy={true} interactive={false} richContent={tooltip}>
      <div
        data-testid="timeline-policy-shift"
        data-user-id={shift.userId}
        tabIndex={0}
        aria-label={joinList(
          [
            translator.translateTemplate("{{name}} on call for {{schedule}}", {
              name: shift.userName,
              schedule: props.scheduleName,
            }),
            onlyOnPolicy,
            interval,
            shift.override
              ? translator.translateTemplate("covering for {{name}}", {
                  name: shift.override.originalUserName,
                })
              : "",
          ].filter(Boolean),
        )}
        className={`absolute flex h-[18px] items-center overflow-hidden rounded text-xs text-gray-700 focus:z-10 focus:outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:!opacity-100 focus-visible:outline-indigo-500 ${
          hasText ? "px-1.5" : "px-0"
        }`}
        style={{
          top: `${props.topPx}px`,
          left: `${props.positioned.left}%`,
          width: `max(calc(${props.positioned.width}% - 2px), 3px)`,
          marginLeft: "1px",
          opacity,
          border: `1px solid ${ScheduleTimelineLayout.withAlpha(color, 0.5)}`,
          backgroundColor: ScheduleTimelineLayout.withAlpha(color, 0.18),
        }}
      >
        {hasText && (
          <span className="truncate">
            {`${OVERRIDE_TITLE_MARKER} ${shift.userName} · ${props.policyName}`}
          </span>
        )}
      </div>
    </Tooltip>
  );
};
