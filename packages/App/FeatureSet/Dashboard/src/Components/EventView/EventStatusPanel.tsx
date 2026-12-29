import { Black, Red500 } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import IsolatedLine from "Common/UI/Components/IsolatedText/IsolatedLine";
import MoreMenu from "Common/UI/Components/MoreMenu/MoreMenu";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import MoreMenuSection from "Common/UI/Components/MoreMenu/MoreMenuSection";
import Pill from "Common/UI/Components/Pill/Pill";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import { getLineDirection } from "Common/UI/Utils/LineDirection";
import { PermissionGateResult } from "Common/UI/Utils/PermissionGate";
import useTranslateValue from "Common/UI/Utils/Translation";
import { StateMoveList } from "Common/Utils/StateMove";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import EventSeverityPicker, {
  EventSeverityPickerConfig,
} from "./EventSeverityPicker";
import EventStickyCommandBar from "./EventStickyCommandBar";
import LiveDuration from "./LiveDuration";
import { getEventStateMenuStates } from "./EventStateMenu";
import EventStateTrack from "./EventStateTrack";
import {
  EVENT_HEADER_BUTTONS_CLASS_NAME,
  EVENT_HEADER_CLASS_NAME,
  EVENT_HEADER_EDITABLE_FACT_CLASS_NAME,
  EVENT_HEADER_FACT_CLASS_NAME,
  EVENT_HEADER_FACT_EDIT_HINT_CLASS_NAME,
  EVENT_HEADER_FACT_LABEL_CLASS_NAME,
  EVENT_HEADER_FACT_LABEL_ICON_CLASS_NAME,
  EVENT_HEADER_FACT_LABEL_TEXT_CLASS_NAME,
  EVENT_HEADER_FACT_VALUE_CLASS_NAME,
  EVENT_HEADER_LOCKED_WRAPPER_CLASS_NAME,
  EVENT_HEADER_MENU_WRAPPER_CLASS_NAME,
  EVENT_HEADER_NOTICE_CLASS_NAMES,
  EVENT_HEADER_NUMBER_CLASS_NAME,
  EVENT_HEADER_SPLIT_BUTTON_CLASS_NAME,
  EVENT_HEADER_SPLIT_CLASS_NAME,
  EVENT_HEADER_STATE_LABEL_CLASS_NAME,
  EVENT_HEADER_TEST_IDS,
  EVENT_HEADER_TITLE_WORDS_CLASS_NAME,
  EVENT_HEADER_TOP_SECTION_CLASS_NAME,
  EventHeaderActionWidthInput,
  EventHeaderNoticeTone,
  EventHeaderTopRowClassNames,
  getEventHeaderActionsBesideWidth,
  getEventHeaderButtonClassName,
  getEventHeaderFactsClassName,
  getEventHeaderSplitChevronClassName,
  getEventHeaderTopRowClassNames,
} from "./EventHeaderLayout";

export interface EventStateItem {
  id: string;
  name: string;
  color: Color;
  /*
   * Its place in the project's list of states (1 is the top): what the
   * server compares a move by, so the menu offers only the states the
   * record may move into next.
   */
  order?: number | undefined;
  /*
   * An archived state (Common/Utils/ArchivableValues): shown only while the
   * record is in it, and never offered as a state to move to.
   */
  isArchived?: boolean | undefined;
}

export interface EventStateAction {
  stateId: string;
  label: string;
  icon?: IconProp | undefined;
  buttonStyle: ButtonStyleType;
  id?: string | undefined;
  shortcutKey?: string | undefined;
}

/*
 * A header action that is not a state change - "Declare Incident" on an
 * alert, say. It sits in the same row as the state actions, with the same
 * size and the neutral look, so the state action stays the one primary
 * button. A disabled one can carry a tooltip saying why.
 */
export interface EventPanelAction {
  id: string;
  label: string;
  icon?: IconProp | undefined;
  onClick: () => void;
  isDisabled?: boolean | undefined;
  tooltip?: string | undefined;
  shortcutKey?: string | undefined;
  /*
   * An action that goes somewhere else - Open in Slack - is a link: it opens
   * in a new tab, and can be copied or opened with the browser's own
   * gestures. Its tooltip, when it has one, says where it goes.
   */
  href?: string | undefined;
  /*
   * Choices under the button instead of one action: Open in Slack for a
   * record with two Slack channels lists both.
   */
  menuItems?: Array<EventPanelMenuItem> | undefined;
}

export interface EventPanelMenuItem {
  id: string;
  label: string;
  // The Open channel menu marks each channel with its product's logo.
  icon?: IconProp | undefined;
  onClick: () => void;
}

/*
 * A labelled fact of the header, e.g.
 * { label: "Owners", value: <OwnersFactValue ... /> } or
 * { label: "Monitor", value: <Link ...>checkout-api</Link> }.
 */
export interface EventStatusFact {
  label: string;
  /*
   * The label is a name someone typed, not one of the product's words: the
   * project's own name for its primary role ("Incident Lead") over the
   * person who holds it. It is a line of its own that reads the way it is
   * written (IsolatedLine): on an Arabic or Persian page an English role
   * name wraps from its own start beside its icon, its brackets and full
   * stops where they were typed. A built-in name ("Incident Commander") is
   * still looked up in the reader's language first.
   */
  isLabelTyped?: boolean | undefined;
  value: string | ReactElement;
  icon?: IconProp | undefined;
  /*
   * The value is a control that changes it right there - the commander's
   * name, which hands the role on (#10195) - marked with
   * EVENT_HEADER_FACT_EDITOR_ATTRIBUTE: a pencil fades in after the label
   * while that control is pointed at, focused or open.
   */
  isEditableInPlace?: boolean | undefined;
}

export interface ComponentProps {
  states: Array<EventStateItem>; // ordered by state order.
  /*
   * The list of states the record walks down - incident states for an
   * incident or an incident episode, alert states for an alert or an alert
   * episode, scheduled maintenance states for an event - by which the menu
   * offers its moves (getEventStateMenuStates).
   */
  stateList: StateMoveList;
  identifier?: string | undefined; // e.g. "INC-42", "#42" — the number chip.
  // The record's title, on a line of its own under the number and the pills.
  title?: string | undefined;
  currentStateId?: string | undefined;
  severity?: { name: string; color: Color } | undefined;
  /*
   * When supplied, turns the severity pill into a compact LayeredPopover
   * picker so responders with edit permission can re-triage severity inline.
   */
  severityPicker?: EventSeverityPickerConfig | undefined;
  isPrivate?: boolean | undefined;
  privateTooltip?: string | undefined;
  /*
   * Set true to suppress the scrolled-past sticky command bar (defaults false).
   */
  isStickyCommandBarDisabled?: boolean | undefined;
  /*
   * How long, as the first of the facts: its label ("Ongoing for", "Lasted",
   * "Starts in") over the duration from durationStartsAt to durationEndsAt,
   * or to now, ticking.
   */
  durationPrefix?: string | undefined;
  durationStartsAt?: Date | undefined;
  durationEndsAt?: Date | undefined;
  /*
   * The state buttons, the main one first (getEventHeaderStateActions). A
   * chevron joined to it opens every other state the record may move into
   * next, told by onStateSelect.
   */
  actions: Array<EventStateAction>;
  onActionClick: (stateId: string) => void;
  /*
   * Non-state actions, shown after the state buttons. They never change what
   * the main button's menu offers, and they are shown whatever the current
   * state is - even when there is no state button left.
   */
  secondaryActions?: Array<EventPanelAction> | undefined;
  onStateSelect?: ((stateId: string) => void) | undefined;
  isDisabled?: boolean | undefined;
  /*
   * Whether the reader may change the record's state (PermissionGate.check
   * on the record's state timeline): left out, they may. One who may not
   * sees the state buttons locked, each saying why, and no menu of other
   * states; while the permissions are not known yet, neither is shown.
   */
  stateChangeGate?: PermissionGateResult | undefined;
  /*
   * The band at the foot of the header: OneUptime AI's root cause analysis,
   * a maintenance event that missed its start, an episode that could not be
   * refreshed. Its tone colours the band.
   */
  headerNotice?: ReactElement | undefined;
  headerNoticeTone?: EventHeaderNoticeTone | undefined;
  /*
   * The labelled facts after how long: who is on it, what it is about.
   * Facts with an empty value are skipped, so callers can pass optional ones
   * without filtering first.
   */
  facts?: Array<EventStatusFact> | undefined;
}

/*
 * The top of an incident, an alert, an episode or a scheduled maintenance
 * event: its number, state, severity and title, the moves it takes next,
 * where it stands on its way through its states, what a reader needs at a
 * glance, and - in a band of its own - what OneUptime AI made of it. Laid
 * out by its own width, beside the side menu at every window width
 * (EventHeaderLayout.ts).
 */
const EventStatusPanel: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString, language } = useTranslateValue();
  const panelRef: React.RefObject<HTMLElement> = useRef<HTMLElement>(null);
  const [isStickyBarVisible, setIsStickyBarVisible] = useState<boolean>(false);

  /*
   * Observe the status panel card: once the responder scrolls past it into the
   * timeline or telemetry below, reveal a compact sticky command bar right
   * under the app header so key triage actions stay 1 click away.
   */
  useEffect(() => {
    if (
      props.isStickyCommandBarDisabled ||
      typeof IntersectionObserver === "undefined" ||
      !panelRef.current
    ) {
      setIsStickyBarVisible(false);
      return undefined;
    }

    let headerHeight: number = 0;

    if (typeof window !== "undefined" && typeof document !== "undefined") {
      const rawHeight: string = window
        .getComputedStyle(document.documentElement)
        .getPropertyValue("--app-header-height");
      const parsedHeight: number = Number.parseFloat(rawHeight);

      if (Number.isFinite(parsedHeight) && parsedHeight > 0) {
        headerHeight = parsedHeight;
      }
    }

    const observer: IntersectionObserver = new IntersectionObserver(
      (entries: Array<IntersectionObserverEntry>): void => {
        const entry: IntersectionObserverEntry | undefined =
          entries[entries.length - 1];

        if (!entry) {
          return;
        }

        const isScrolledPast: boolean =
          !entry.isIntersecting && entry.boundingClientRect.top <= headerHeight;

        setIsStickyBarVisible(isScrolledPast);
      },
      {
        rootMargin: `-${headerHeight}px 0px 0px 0px`,
        threshold: 0,
      },
    );

    observer.observe(panelRef.current);

    return () => {
      observer.disconnect();
    };
  }, [props.isStickyCommandBarDisabled]);

  /*
   * The states the panel draws and offers: an archived state only while
   * the record is in it - its header still says where it is - and never as
   * one to move to, which the server would refuse.
   */
  const states: Array<EventStateItem> = props.states.filter(
    (state: EventStateItem): boolean => {
      return !state.isArchived || state.id === props.currentStateId;
    },
  );

  const currentState: EventStateItem | undefined = states.find(
    (state: EventStateItem) => {
      return state.id === props.currentStateId;
    },
  );

  /*
   * How the state's and the severity's names read: OneUptime's default
   * names looked up, the project's own as written - a state named "Open"
   * is never the verb "Abrir" (Common/Utils/DefaultRecordNames). An
   * incident's severity is one of the incident severities, an alert's of
   * the alert severities; a scheduled maintenance event has none.
   */
  const isStateNameAsWritten: boolean = isRecordNameAsWritten(
    props.stateList,
    currentState?.name,
  );
  const isSeverityNameAsWritten: boolean = isRecordNameAsWritten(
    props.stateList === StateListType.AlertState
      ? StateListType.AlertSeverity
      : StateListType.IncidentSeverity,
    props.severity?.name,
  );

  /*
   * Who may change the state. Unknown (the permissions not read yet) hides
   * the state buttons and the menu rather than accuse the reader of lacking
   * a permission they may hold; known and missing locks the buttons, each
   * saying which permission.
   */
  const stateChangeGate: PermissionGateResult = props.stateChangeGate || {
    isAllowed: true,
  };
  const isStateChangeHidden: boolean =
    !stateChangeGate.isAllowed && !stateChangeGate.disabledReason;
  const stateChangeLockReason: string | undefined = stateChangeGate.isAllowed
    ? undefined
    : stateChangeGate.disabledReason;

  const stateActions: Array<EventStateAction> = isStateChangeHidden
    ? []
    : props.actions;

  /*
   * The states the main button's menu offers: the ones no button of their
   * own offers already. Every state timeline refuses a move back up the
   * list, for an episode as for an incident, an alert or a maintenance event
   * (Common/Utils/StateMove), so the menu holds only the states the record
   * may move into next and never offers a change the server would refuse. A
   * record in a state that is not in the list keeps every other state on
   * offer, rather than losing the menu it would recover with.
   */
  const statesForMenu: Array<EventStateItem> = getEventStateMenuStates({
    list: props.stateList,
    states: states,
    currentStateId: props.currentStateId,
    buttonStateIds: props.actions.map((action: EventStateAction): string => {
      return action.stateId;
    }),
  });

  // A reader who may not change the state gets no menu of states to change it to.
  const hasStateMenu: boolean = Boolean(
    props.onStateSelect &&
      statesForMenu.length > 0 &&
      stateChangeGate.isAllowed,
  );

  const secondaryActions: Array<EventPanelAction> =
    props.secondaryActions || [];

  const translateLabel: (label: string) => string = (label: string): string => {
    return translateString(label) || label;
  };

  /*
   * The chevron joined to the main state button: every other state the
   * record may move into next. The menu is drawn over the page: the header
   * is a size container, and a menu inside it would sit under the cards
   * after it.
   */
  const getStateMenu: (isPrimary: boolean) => ReactElement = (
    isPrimary: boolean,
  ): ReactElement => {
    const menuName: string = translateLabel("Change State");

    return (
      <MoreMenu
        elementToBeShownInsteadOfButton={
          <button
            type="button"
            title={menuName}
            aria-label={menuName}
            className={getEventHeaderSplitChevronClassName({
              isPrimary: isPrimary,
              isLocked: Boolean(props.isDisabled),
            })}
          >
            <Icon icon={IconProp.ChevronDown} className="h-4 w-4" />
          </button>
        }
        isDisabled={props.isDisabled}
        isMenuPortaled={true}
      >
        {[
          <MoreMenuSection key="states" title="Change state to">
            {statesForMenu.map((state: EventStateItem) => {
              return (
                <MoreMenuItem
                  key={state.id}
                  text={state.name}
                  // As the state's badge reads it.
                  isUserContent={isRecordNameAsWritten(
                    props.stateList,
                    state.name,
                  )}
                  color={state.color}
                  onClick={() => {
                    props.onStateSelect!(state.id);
                  }}
                />
              );
            })}
          </MoreMenuSection>,
        ]}
      </MoreMenu>
    );
  };

  const getActionButton: (
    action: EventStateAction,
    index: number,
  ) => ReactElement = (
    action: EventStateAction,
    index: number,
  ): ReactElement => {
    const isPrimary: boolean = action.buttonStyle === ButtonStyleType.PRIMARY;
    const isSplit: boolean = hasStateMenu && index === 0;
    const translatedActionLabel: string = translateLabel(action.label);
    const isDisabled: boolean = Boolean(
      props.isDisabled || stateChangeLockReason,
    );
    const lockReason: string | undefined = stateChangeLockReason
      ? translateLabel(stateChangeLockReason)
      : undefined;

    const button: ReactElement = (
      <button
        key={action.stateId}
        id={action.id}
        type="button"
        title={lockReason ? undefined : translatedActionLabel}
        aria-keyshortcuts={isDisabled ? undefined : action.shortcutKey}
        disabled={isDisabled}
        aria-disabled={isDisabled}
        onClick={() => {
          if (isDisabled) {
            return;
          }

          props.onActionClick(action.stateId);
        }}
        className={`${getEventHeaderButtonClassName({
          isPrimary: isPrimary,
          isLocked: isDisabled,
        })}${isSplit ? ` ${EVENT_HEADER_SPLIT_BUTTON_CLASS_NAME}` : ""}${
          lockReason ? " pointer-events-none w-full" : ""
        }`}
      >
        {action.icon && (
          <Icon icon={action.icon} className="h-4 w-4 shrink-0" />
        )}
        <span className={EVENT_HEADER_STATE_LABEL_CLASS_NAME}>
          {translatedActionLabel}
        </span>
      </button>
    );

    if (isSplit) {
      return (
        <div
          key={action.stateId}
          className={EVENT_HEADER_SPLIT_CLASS_NAME}
          data-testid={EVENT_HEADER_TEST_IDS.splitButton}
        >
          {button}
          {getStateMenu(isPrimary)}
        </div>
      );
    }

    if (!lockReason) {
      return button;
    }

    /*
     * A disabled <button> swallows the pointer, and tippy will not show a
     * tooltip on a disabled trigger, so a locked action hands the pointer
     * (and keyboard focus) to a wrapper that carries why.
     */
    return (
      <Tooltip key={action.stateId} text={lockReason}>
        <span
          className={EVENT_HEADER_LOCKED_WRAPPER_CLASS_NAME}
          tabIndex={0}
          data-testid={`${action.id || action.stateId}-disabled-wrapper`}
        >
          {button}
        </span>
      </Tooltip>
    );
  };

  const getSecondaryActionButton: (action: EventPanelAction) => ReactElement = (
    action: EventPanelAction,
  ): ReactElement => {
    const translatedActionLabel: string = translateLabel(action.label);

    if (action.menuItems && action.menuItems.length > 0 && !props.isDisabled) {
      /*
       * The menu's own wrapper is what the row lays out, so it grows on a
       * phone the way the other buttons do, and the button fills it. The
       * menu is drawn over the page: the header is a size container, and a
       * menu inside it would sit under the cards after it.
       */
      return (
        <div key={action.id} className={EVENT_HEADER_MENU_WRAPPER_CLASS_NAME}>
          <MoreMenu
            text={translatedActionLabel}
            dataTestId={action.id}
            isMenuPortaled={true}
            elementToBeShownInsteadOfButton={
              <span className="inline-flex items-center gap-2">
                {action.icon && (
                  <Icon icon={action.icon} className="h-4 w-4 shrink-0" />
                )}
                <span className="truncate">{translatedActionLabel}</span>
                <Icon
                  icon={IconProp.ChevronDown}
                  className="h-3.5 w-3.5 shrink-0 text-gray-400"
                />
              </span>
            }
            triggerClassName={`${getEventHeaderButtonClassName({
              isPrimary: false,
              isLocked: false,
            })} w-full cursor-pointer`}
          >
            {action.menuItems.map((item: EventPanelMenuItem) => {
              return (
                <MoreMenuItem
                  key={item.id}
                  text={item.label}
                  icon={item.icon}
                  onClick={item.onClick}
                />
              );
            })}
          </MoreMenu>
        </div>
      );
    }

    if (action.href && !props.isDisabled && !action.isDisabled) {
      // Where the link goes - "#incident-42" - is a name, not text to translate.
      const linkTooltip: string | undefined = action.tooltip || undefined;

      const link: ReactElement = (
        <a
          key={action.id}
          id={action.id}
          href={action.href}
          target="_blank"
          rel="noopener noreferrer"
          className={getEventHeaderButtonClassName({
            isPrimary: false,
            isLocked: false,
          })}
        >
          {action.icon && (
            <Icon icon={action.icon} className="h-4 w-4 shrink-0" />
          )}
          <span className="truncate">{translatedActionLabel}</span>
        </a>
      );

      if (!linkTooltip) {
        return link;
      }

      return (
        <Tooltip key={action.id} text={linkTooltip}>
          {link}
        </Tooltip>
      );
    }

    const translatedTooltip: string | undefined = action.tooltip
      ? translateLabel(action.tooltip)
      : undefined;
    const isDisabled: boolean = Boolean(props.isDisabled || action.isDisabled);
    /*
     * A disabled <button> swallows the pointer, and tippy will not show a
     * tooltip on a disabled trigger, so a disabled action with a reason hands
     * the pointer (and keyboard focus) to a wrapper that carries the tooltip -
     * the same arrangement as the shared Button.
     */
    const hasReachableTooltip: boolean =
      isDisabled && Boolean(translatedTooltip);

    const button: ReactElement = (
      <button
        key={action.id}
        id={action.id}
        type="button"
        title={hasReachableTooltip ? undefined : translatedActionLabel}
        aria-keyshortcuts={isDisabled ? undefined : action.shortcutKey}
        disabled={isDisabled}
        aria-disabled={isDisabled}
        onClick={() => {
          if (isDisabled) {
            return;
          }

          action.onClick();
        }}
        className={`${getEventHeaderButtonClassName({
          isPrimary: false,
          isLocked: isDisabled,
        })}${hasReachableTooltip ? " pointer-events-none w-full" : ""}`}
      >
        {action.icon && (
          <Icon icon={action.icon} className="h-4 w-4 shrink-0" />
        )}
        <span className="truncate">{translatedActionLabel}</span>
      </button>
    );

    if (!hasReachableTooltip) {
      return button;
    }

    return (
      <Tooltip key={action.id} text={translatedTooltip}>
        <span
          className={EVENT_HEADER_LOCKED_WRAPPER_CLASS_NAME}
          tabIndex={0}
          data-testid={`${action.id}-disabled-wrapper`}
        >
          {button}
        </span>
      </Tooltip>
    );
  };

  /*
   * Where the actions go is worked out from the pills and the buttons as the
   * reader's language spells them: beside the pills from the width that
   * holds both, under the title below it.
   */
  const pillTexts: Array<string> = [];

  if (currentState) {
    pillTexts.push(
      isStateNameAsWritten
        ? currentState.name
        : translateLabel(currentState.name),
    );
  }

  if (props.severity) {
    pillTexts.push(
      isSeverityNameAsWritten
        ? props.severity.name
        : translateLabel(props.severity.name),
    );
  }

  if (props.isPrivate) {
    pillTexts.push(translateLabel("Private"));
  }

  const actionWidths: Array<EventHeaderActionWidthInput> = [
    ...stateActions.map(
      (
        action: EventStateAction,
        index: number,
      ): EventHeaderActionWidthInput => {
        return {
          label: translateLabel(action.label),
          hasIcon: Boolean(action.icon),
          isSplit: hasStateMenu && index === 0,
        };
      },
    ),
    ...secondaryActions.map(
      (action: EventPanelAction): EventHeaderActionWidthInput => {
        return {
          label: translateLabel(action.label),
          hasIcon: Boolean(action.icon),
          hasMenu: Boolean(action.menuItems && action.menuItems.length > 0),
        };
      },
    ),
  ];

  const besideWidthRem: number | null = getEventHeaderActionsBesideWidth({
    identifier: props.identifier,
    pills: pillTexts,
    hasPillIcon: Boolean(props.isPrivate),
    actions: actionWidths,
    hasMore: false,
  });

  const topRow: EventHeaderTopRowClassNames = getEventHeaderTopRowClassNames({
    besideWidthRem: besideWidthRem,
    hasMore: false,
  });

  const hasActions: boolean =
    stateActions.length > 0 || secondaryActions.length > 0;

  /*
   * How long comes first among the facts, labelled the way the record reads
   * it: "Ongoing for", "Lasted", "Starts in", "Overrunning by".
   */
  const durationFact: EventStatusFact | null = props.durationStartsAt
    ? {
        label: props.durationPrefix || "Ongoing for",
        icon: IconProp.Clock,
        value: (
          <span data-testid="event-header-duration">
            <LiveDuration
              startDate={props.durationStartsAt}
              endDate={props.durationEndsAt}
            />
          </span>
        ),
      }
    : null;

  const visibleFacts: Array<EventStatusFact> = [
    ...(durationFact ? [durationFact] : []),
    ...(props.facts || []),
  ].filter((fact: EventStatusFact) => {
    if (!fact || !fact.label) {
      return false;
    }

    if (typeof fact.value === "string") {
      return fact.value.trim().length > 0;
    }

    return Boolean(fact.value);
  });

  const noticeTone: EventHeaderNoticeTone = props.headerNoticeTone || "neutral";

  return (
    <>
      <section
        ref={panelRef}
        className={EVENT_HEADER_CLASS_NAME}
        data-testid={EVENT_HEADER_TEST_IDS.header}
        data-actions-beside-from={
          besideWidthRem === null ? "never" : `${besideWidthRem}rem`
        }
      >
        <div className={EVENT_HEADER_TOP_SECTION_CLASS_NAME}>
          <div className={topRow.row} data-testid={EVENT_HEADER_TEST_IDS.top}>
            <div
              className={topRow.chips}
              data-testid={EVENT_HEADER_TEST_IDS.chips}
            >
              {props.identifier && (
                <span
                  className={EVENT_HEADER_NUMBER_CLASS_NAME}
                  title={translateLabel("Number")}
                  data-testid={EVENT_HEADER_TEST_IDS.number}
                >
                  {props.identifier}
                </span>
              )}
              {currentState && (
                <Pill
                  color={currentState.color || Black}
                  text={currentState.name}
                  isUserContent={isStateNameAsWritten}
                  tooltip="Current state"
                />
              )}
              {props.severity &&
                (props.severityPicker ? (
                  <EventSeverityPicker
                    severity={props.severity}
                    config={props.severityPicker}
                  />
                ) : (
                  <Pill
                    color={props.severity.color || Black}
                    text={props.severity.name}
                    isUserContent={isSeverityNameAsWritten}
                    tooltip="Severity"
                  />
                ))}
              {props.isPrivate && (
                <Pill
                  color={Red500}
                  text="Private"
                  icon={IconProp.Lock}
                  tooltip={
                    props.privateTooltip ||
                    "Visible only to owners, owner teams, and Project Admins."
                  }
                />
              )}
            </div>

            {/*
             * Before the actions in the page, as it is read and as a screen
             * reader reads it; on a wide header drawn under the pills and the
             * actions both.
             */}
            {props.title && (
              <h2
                className={topRow.title}
                data-testid={EVENT_HEADER_TEST_IDS.title}
              >
                {/*
                 * The title reads the way it is written. One that reads the
                 * other way from the page (an English title on an Arabic
                 * page) is a line of its own inside the heading
                 * (EVENT_HEADER_TITLE_WORDS_CLASS_NAME): it wraps from its
                 * own start and keeps its full stop at its own end, while
                 * the heading keeps its place and its whole width in the
                 * header. One that reads the page's way is drawn as it
                 * always was.
                 */}
                {getLineDirection(props.title, language) ? (
                  <IsolatedLine
                    as="span"
                    text={props.title}
                    className={EVENT_HEADER_TITLE_WORDS_CLASS_NAME}
                    dataTestId={EVENT_HEADER_TEST_IDS.titleWords}
                  />
                ) : (
                  props.title
                )}
              </h2>
            )}

            {hasActions && (
              <div
                className={topRow.actions}
                role="group"
                aria-label={translateLabel("Event actions")}
                data-testid={EVENT_HEADER_TEST_IDS.actions}
              >
                <div
                  className={EVENT_HEADER_BUTTONS_CLASS_NAME}
                  data-testid={EVENT_HEADER_TEST_IDS.buttons}
                >
                  {stateActions.map(getActionButton)}
                  {secondaryActions.map((action: EventPanelAction) => {
                    return getSecondaryActionButton(action);
                  })}
                </div>
              </div>
            )}
          </div>

          {states.length > 1 && (
            <div className="mt-4">
              <EventStateTrack
                states={states}
                stateList={props.stateList}
                currentStateId={props.currentStateId}
              />
            </div>
          )}
        </div>

        {visibleFacts.length > 0 && (
          <dl
            data-testid={EVENT_HEADER_TEST_IDS.facts}
            className={getEventHeaderFactsClassName(visibleFacts.length)}
          >
            {visibleFacts.map((fact: EventStatusFact, index: number) => {
              return (
                <div
                  key={`${fact.label}-${index}`}
                  className={
                    fact.isEditableInPlace
                      ? `${EVENT_HEADER_FACT_CLASS_NAME} ${EVENT_HEADER_EDITABLE_FACT_CLASS_NAME}`
                      : EVENT_HEADER_FACT_CLASS_NAME
                  }
                >
                  <dt className={EVENT_HEADER_FACT_LABEL_CLASS_NAME}>
                    {fact.icon && (
                      <Icon
                        icon={fact.icon}
                        className={EVENT_HEADER_FACT_LABEL_ICON_CLASS_NAME}
                      />
                    )}
                    {fact.isLabelTyped ? (
                      <IsolatedLine
                        as="span"
                        text={translateLabel(fact.label)}
                        className={EVENT_HEADER_FACT_LABEL_TEXT_CLASS_NAME}
                      />
                    ) : (
                      <span className={EVENT_HEADER_FACT_LABEL_TEXT_CLASS_NAME}>
                        {translateLabel(fact.label)}
                      </span>
                    )}
                    {/*
                     * The value can be changed right there: a pencil after the
                     * label while its control is pointed at, focused or open.
                     */}
                    {fact.isEditableInPlace && (
                      <span
                        aria-hidden="true"
                        data-testid="event-header-fact-edit-hint"
                        className="inline-flex"
                      >
                        <Icon
                          icon={IconProp.Pencil}
                          className={EVENT_HEADER_FACT_EDIT_HINT_CLASS_NAME}
                        />
                      </span>
                    )}
                  </dt>
                  <dd className={EVENT_HEADER_FACT_VALUE_CLASS_NAME}>
                    {fact.value}
                  </dd>
                </div>
              );
            })}
          </dl>
        )}

        {props.headerNotice && (
          <div
            className={EVENT_HEADER_NOTICE_CLASS_NAMES[noticeTone]}
            data-testid={EVENT_HEADER_TEST_IDS.notice}
            data-tone={noticeTone}
          >
            {props.headerNotice}
          </div>
        )}
      </section>

      <EventStickyCommandBar
        isVisible={isStickyBarVisible}
        identifier={props.identifier}
        title={props.title}
        currentState={currentState}
        stateList={props.stateList}
        severity={props.severity}
        durationStartsAt={props.durationStartsAt}
        durationEndsAt={props.durationEndsAt}
        stateActions={stateActions}
        secondaryActions={secondaryActions}
        onActionClick={props.onActionClick}
        isDisabled={props.isDisabled}
        stateChangeLockReason={stateChangeLockReason}
      />
    </>
  );
};

export default EventStatusPanel;
