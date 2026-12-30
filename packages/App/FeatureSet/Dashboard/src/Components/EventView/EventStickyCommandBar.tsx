import { Black } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import {
  measurePageTop,
  PageTopPart,
  TOP_BAR_HEIGHT_VARIABLE,
} from "Common/UI/Utils/PageTop";
import useTranslateValue from "Common/UI/Utils/Translation";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import { StateMoveList } from "Common/Utils/StateMove";
import { StateListType } from "Common/Utils/StateOrder";
import React, {
  FunctionComponent,
  ReactElement,
  useLayoutEffect,
  useRef,
} from "react";
import {
  EVENT_HEADER_NEUTRAL_BUTTON_CLASS_NAME,
  EVENT_HEADER_NEUTRAL_BUTTON_HOVER_CLASS_NAME,
  EVENT_HEADER_NUMBER_CLASS_NAME,
  EVENT_HEADER_PRIMARY_BUTTON_CLASS_NAME,
  EVENT_HEADER_PRIMARY_BUTTON_HOVER_CLASS_NAME,
  EVENT_HEADER_QUIET_ACTION_HOVER_CLASS_NAME,
} from "./EventHeaderLayout";
import LiveDuration from "./LiveDuration";
import type {
  EventPanelAction,
  EventStateAction,
  EventStateItem,
} from "./EventStatusPanel";

export const EVENT_STICKY_COMMAND_BAR_TEST_IDS: {
  bar: string;
  identifier: string;
  duration: string;
  actions: string;
} = {
  bar: "event-sticky-command-bar",
  identifier: "event-sticky-command-bar-number",
  duration: "event-sticky-command-bar-duration",
  actions: "event-sticky-command-bar-actions",
};

const STICKY_BAR_BASE_CLASS_NAME: string =
  "inline-flex h-8 select-none items-center justify-center gap-1.5 whitespace-nowrap rounded-md px-2.5 text-xs transition-colors duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2";

// A move of the record is a button here too, and everything else is quiet.
const STICKY_BAR_BUTTON_CLASS_NAME: string = "border font-semibold shadow-sm";
const STICKY_BAR_QUIET_ACTION_CLASS_NAME: string = "font-medium text-gray-600";

/*
 * How each button takes its room. A state button can carry a name of any
 * length ("Mark as Waiting for customer confirmation"), so it is cut before
 * it squeezes the record's title out, and the whole name is its title; on a
 * phone the main one gives way first, so the short word beside it - Resolve -
 * stays whole and the bar never runs over its edge.
 */
enum StickyBarButtonPlace {
  MainState = "MainState",
  OtherState = "OtherState",
  Action = "Action",
}

const STICKY_BAR_PLACE_CLASS_NAMES: Record<StickyBarButtonPlace, string> = {
  [StickyBarButtonPlace.MainState]: "min-w-0 max-w-56 lg:max-w-80",
  [StickyBarButtonPlace.OtherState]:
    "shrink-0 max-w-32 sm:max-w-56 lg:max-w-80",
  [StickyBarButtonPlace.Action]: "shrink-0",
};

/*
 * A phone has room for the number, the state buttons and one more action:
 * its icon alone, named for a screen reader. The second one waits for a
 * wider screen.
 */
const STICKY_BAR_ICON_ALONE_ON_PHONE_CLASS_NAME: string = "max-sm:sr-only";
const STICKY_BAR_NOT_ON_PHONE_CLASS_NAME: string = "max-sm:hidden";

function getStickyBarButtonClassName(data: {
  isPrimary: boolean;
  isLocked: boolean;
  place: StickyBarButtonPlace;
}): string {
  if (data.place === StickyBarButtonPlace.Action) {
    return `${STICKY_BAR_BASE_CLASS_NAME} ${STICKY_BAR_QUIET_ACTION_CLASS_NAME} ${
      STICKY_BAR_PLACE_CLASS_NAMES[data.place]
    } ${getHandDrawnButtonStateClassName({
      isLocked: data.isLocked,
      hoverClassName: EVENT_HEADER_QUIET_ACTION_HOVER_CLASS_NAME,
    })}`;
  }

  return `${STICKY_BAR_BASE_CLASS_NAME} ${STICKY_BAR_BUTTON_CLASS_NAME} ${
    STICKY_BAR_PLACE_CLASS_NAMES[data.place]
  } ${
    data.isPrimary
      ? EVENT_HEADER_PRIMARY_BUTTON_CLASS_NAME
      : EVENT_HEADER_NEUTRAL_BUTTON_CLASS_NAME
  } ${getHandDrawnButtonStateClassName({
    isLocked: data.isLocked,
    hoverClassName: data.isPrimary
      ? EVENT_HEADER_PRIMARY_BUTTON_HOVER_CLASS_NAME
      : EVENT_HEADER_NEUTRAL_BUTTON_HOVER_CLASS_NAME,
  })}`;
}

function getStickySecondaryActions(
  secondaryActions: Array<EventPanelAction>,
): Array<EventPanelAction> {
  // Menus stay in the full header; keep the sticky strip to single-click actions.
  const directActions: Array<EventPanelAction> = secondaryActions.filter(
    (action: EventPanelAction): boolean => {
      return !(action.menuItems && action.menuItems.length > 0);
    },
  );

  const isPriorityAction: (action: EventPanelAction) => boolean = (
    action: EventPanelAction,
  ): boolean => {
    return Boolean(
      action.shortcutKey ||
        action.id === "join-video-call" ||
        action.id.includes("post-update"),
    );
  };

  const prioritized: Array<EventPanelAction> = [
    ...directActions.filter(isPriorityAction),
    ...directActions.filter((action: EventPanelAction): boolean => {
      return !isPriorityAction(action);
    }),
  ];

  return prioritized.slice(0, 2);
}

export interface EventStickyCommandBarProps {
  isVisible: boolean;
  identifier?: string | undefined;
  currentState?: EventStateItem | undefined;
  stateList: StateMoveList;
  severity?: { name: string; color: Color } | undefined;
  durationStartsAt?: Date | undefined;
  durationEndsAt?: Date | undefined;
  stateActions: Array<EventStateAction>;
  secondaryActions: Array<EventPanelAction>;
  onActionClick: (stateId: string) => void;
  isDisabled?: boolean | undefined;
  stateChangeLockReason?: string | undefined;
}

const EventStickyCommandBar: FunctionComponent<EventStickyCommandBarProps> = (
  props: EventStickyCommandBarProps,
): ReactElement | null => {
  const { translateString } = useTranslateValue();
  const barRef: React.RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);

  /*
   * While it is there, the top of the window is covered as far down as it
   * reaches: the side menu, a long table's header and the place a link lands
   * on sit under it, not behind it (PageTop).
   */
  useLayoutEffect(() => {
    return props.isVisible
      ? measurePageTop(PageTopPart.SlimBar, barRef.current)
      : undefined;
  }, [props.isVisible]);

  if (!props.isVisible) {
    return null;
  }

  const translateLabel: (label: string) => string = (label: string): string => {
    return translateString(label) || label;
  };

  const isStateNameAsWritten: boolean = isRecordNameAsWritten(
    props.stateList,
    props.currentState?.name,
  );
  const isSeverityNameAsWritten: boolean = isRecordNameAsWritten(
    props.stateList === StateListType.AlertState
      ? StateListType.AlertSeverity
      : StateListType.IncidentSeverity,
    props.severity?.name,
  );

  const stickySecondaryActions: Array<EventPanelAction> =
    getStickySecondaryActions(props.secondaryActions);

  const renderShortcutHint: (
    shortcutKey: string | undefined,
    isPrimary: boolean,
  ) => ReactElement | null = (
    shortcutKey: string | undefined,
    isPrimary: boolean,
  ): ReactElement | null => {
    if (!shortcutKey) {
      return null;
    }

    return (
      <kbd
        aria-hidden="true"
        className={
          isPrimary
            ? "max-sm:hidden rounded bg-white/15 px-1 font-mono text-[11px] font-medium leading-4 text-indigo-50 sm:inline-block"
            : "max-sm:hidden rounded border border-gray-200 bg-gray-100 px-1 font-mono text-[11px] font-medium leading-4 text-gray-600 sm:inline-block"
        }
      >
        {shortcutKey}
      </kbd>
    );
  };

  return (
    <div
      ref={barRef}
      role="region"
      aria-label={translateLabel("Quick triage bar")}
      data-testid={EVENT_STICKY_COMMAND_BAR_TEST_IDS.bar}
      /*
       * Right under the top bar, whatever it is drawn among: a page's blocks
       * are kept apart by margins, and one of those moved it down from there.
       */
      style={{ top: `var(${TOP_BAR_HEIGHT_VARIABLE}, 0px)`, margin: 0 }}
      className="fixed inset-x-0 z-20 border-b border-gray-200 bg-white shadow-sm"
    >
      <div className="mx-auto flex max-w-screen-2xl items-center justify-between gap-2 px-4 py-2 sm:px-6 lg:px-8">
        {props.identifier && (
          <span
            className={`${EVENT_HEADER_NUMBER_CLASS_NAME} shrink-0`}
            data-testid={EVENT_STICKY_COMMAND_BAR_TEST_IDS.identifier}
          >
            {props.identifier}
          </span>
        )}
        {/* Gives way to the buttons, down to nothing on a phone. */}
        <div className="flex min-w-0 flex-1 items-center gap-2 overflow-hidden">
          {props.currentState && (
            <span className="max-sm:hidden shrink-0 sm:inline-flex">
              <Pill
                color={props.currentState.color || Black}
                text={props.currentState.name}
                size={PillSize.Small}
                isUserContent={isStateNameAsWritten}
              />
            </span>
          )}
          {props.severity && (
            <span className="max-md:hidden shrink-0 md:inline-flex">
              <Pill
                color={props.severity.color || Black}
                text={props.severity.name}
                size={PillSize.Small}
                isUserContent={isSeverityNameAsWritten}
              />
            </span>
          )}
          {props.durationStartsAt && (
            <span
              className="max-lg:hidden shrink-0 items-center gap-1 whitespace-nowrap text-xs font-medium text-gray-600 lg:inline-flex"
              data-testid={EVENT_STICKY_COMMAND_BAR_TEST_IDS.duration}
            >
              <Icon
                icon={IconProp.Clock}
                className="h-3.5 w-3.5 shrink-0 text-gray-500"
              />
              <LiveDuration
                startDate={props.durationStartsAt}
                endDate={props.durationEndsAt}
                isCompact={true}
              />
            </span>
          )}
        </div>

        {(props.stateActions.length > 0 ||
          stickySecondaryActions.length > 0) && (
          <div
            className="flex min-w-0 items-center gap-2"
            role="group"
            aria-label={translateLabel("Event actions")}
            data-testid={EVENT_STICKY_COMMAND_BAR_TEST_IDS.actions}
          >
            {props.stateActions.map(
              (action: EventStateAction, index: number) => {
                const place: StickyBarButtonPlace =
                  index === 0
                    ? StickyBarButtonPlace.MainState
                    : StickyBarButtonPlace.OtherState;
                const isPrimary: boolean =
                  action.buttonStyle === ButtonStyleType.PRIMARY;
                const translatedActionLabel: string = translateLabel(
                  action.label,
                );
                const isDisabled: boolean = Boolean(
                  props.isDisabled || props.stateChangeLockReason,
                );
                const lockReason: string | undefined =
                  props.stateChangeLockReason
                    ? translateLabel(props.stateChangeLockReason)
                    : undefined;

                const button: ReactElement = (
                  <button
                    key={action.stateId}
                    type="button"
                    data-testid={`sticky-${action.id || action.stateId}`}
                    title={lockReason ? undefined : translatedActionLabel}
                    aria-keyshortcuts={
                      isDisabled ? undefined : action.shortcutKey
                    }
                    disabled={isDisabled}
                    aria-disabled={isDisabled}
                    onClick={() => {
                      if (isDisabled) {
                        return;
                      }

                      props.onActionClick(action.stateId);
                    }}
                    className={`${getStickyBarButtonClassName({
                      isPrimary: isPrimary,
                      isLocked: isDisabled,
                      place: place,
                    })}${lockReason ? " pointer-events-none" : ""}`}
                  >
                    {action.icon && (
                      <Icon
                        icon={action.icon}
                        className="h-3.5 w-3.5 shrink-0"
                      />
                    )}
                    <span className="truncate">{translatedActionLabel}</span>
                    {!isDisabled &&
                      renderShortcutHint(action.shortcutKey, isPrimary)}
                  </button>
                );

                if (!lockReason) {
                  return button;
                }

                return (
                  <Tooltip key={action.stateId} text={lockReason}>
                    <span
                      className={`inline-flex ${STICKY_BAR_PLACE_CLASS_NAMES[place]}`}
                      tabIndex={0}
                    >
                      {button}
                    </span>
                  </Tooltip>
                );
              },
            )}

            {stickySecondaryActions.map(
              (action: EventPanelAction, index: number) => {
                const translatedActionLabel: string = translateLabel(
                  action.label,
                );
                const placeClassName: string =
                  index > 0 ? ` ${STICKY_BAR_NOT_ON_PHONE_CLASS_NAME}` : "";
                const label: ReactElement = (
                  <>
                    {action.icon && (
                      <Icon
                        icon={action.icon}
                        className="h-3.5 w-3.5 shrink-0"
                      />
                    )}
                    <span
                      className={`truncate${
                        action.icon
                          ? ` ${STICKY_BAR_ICON_ALONE_ON_PHONE_CLASS_NAME}`
                          : ""
                      }`}
                    >
                      {translatedActionLabel}
                    </span>
                  </>
                );

                if (action.href && !props.isDisabled && !action.isDisabled) {
                  return (
                    <a
                      key={action.id}
                      href={action.href}
                      target="_blank"
                      rel="noopener noreferrer"
                      title={translatedActionLabel}
                      data-testid={`sticky-${action.id}`}
                      className={`${getStickyBarButtonClassName({
                        isPrimary: false,
                        isLocked: false,
                        place: StickyBarButtonPlace.Action,
                      })}${placeClassName}`}
                    >
                      {label}
                    </a>
                  );
                }

                const isDisabled: boolean = Boolean(
                  props.isDisabled || action.isDisabled,
                );
                const translatedTooltip: string | undefined = action.tooltip
                  ? translateLabel(action.tooltip)
                  : undefined;
                const hasReachableTooltip: boolean =
                  isDisabled && Boolean(translatedTooltip);

                const button: ReactElement = (
                  <button
                    key={action.id}
                    type="button"
                    data-testid={`sticky-${action.id}`}
                    title={
                      hasReachableTooltip ? undefined : translatedActionLabel
                    }
                    aria-keyshortcuts={
                      isDisabled ? undefined : action.shortcutKey
                    }
                    disabled={isDisabled}
                    aria-disabled={isDisabled}
                    onClick={() => {
                      if (isDisabled) {
                        return;
                      }

                      action.onClick();
                    }}
                    className={`${getStickyBarButtonClassName({
                      isPrimary: false,
                      isLocked: isDisabled,
                      place: StickyBarButtonPlace.Action,
                    })}${
                      hasReachableTooltip
                        ? " pointer-events-none"
                        : placeClassName
                    }`}
                  >
                    {label}
                    {!isDisabled &&
                      renderShortcutHint(action.shortcutKey, false)}
                  </button>
                );

                if (!hasReachableTooltip) {
                  return button;
                }

                return (
                  <Tooltip key={action.id} text={translatedTooltip}>
                    <span
                      className={`inline-flex shrink-0${placeClassName}`}
                      tabIndex={0}
                    >
                      {button}
                    </span>
                  </Tooltip>
                );
              },
            )}
          </div>
        )}
      </div>
    </div>
  );
};

export default EventStickyCommandBar;
