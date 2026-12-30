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
import { PAGE_TOP_HEIGHT_VARIABLE } from "Common/UI/Utils/PageTop";
import { PermissionGateResult } from "Common/UI/Utils/PermissionGate";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslateValue from "Common/UI/Utils/Translation";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { StateMoveList } from "Common/Utils/StateMove";
import {
  isRecordNameAsWritten,
  translateRecordName,
} from "Common/Utils/DefaultRecordNames";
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
import { EventStateItem } from "./EventHeaderStates";
import EventStickyCommandBar from "./EventStickyCommandBar";
import LiveDuration from "./LiveDuration";
import { getEventStateMenuStates } from "./EventStateMenu";
import EventStateTrack, {
  EventStateProgress,
  EventStateTrackState,
  getEventStateTrackAcrossWidth,
} from "./EventStateTrack";
import { formatEventDurationParts } from "../../Utils/EventDuration";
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
  EVENT_HEADER_USUAL_DURATION,
  EVENT_HEADER_NOTICE_CLASS_NAMES,
  EVENT_HEADER_QUIET_ACTIONS_CLASS_NAME,
  EVENT_HEADER_SPLIT_BUTTON_CLASS_NAME,
  EVENT_HEADER_SPLIT_CLASS_NAME,
  EVENT_HEADER_STATE_LABEL_CLASS_NAME,
  EVENT_HEADER_TEST_IDS,
  EVENT_HEADER_TOP_SECTION_CLASS_NAME,
  EventHeaderActionWidthInput,
  EventHeaderNoticeTone,
  EventHeaderTopRowClassNames,
  atContainerWidth,
  getEventHeaderActionsBesideWidth,
  getEventHeaderButtonClassName,
  getEventHeaderFactsClassName,
  getEventHeaderQuietActionClassName,
  getEventHeaderSplitChevronClassName,
  getEventHeaderTopRowClassNames,
} from "./EventHeaderLayout";

export type { EventStateItem };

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
 * alert, say. It stands after the state buttons and is quiet, gray words
 * after an icon, so what is drawn as a button is always a move of the
 * record. A disabled one can carry a tooltip saying why.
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
  // e.g. "INC-42", "#42": in the bar that stays when the header is scrolled away.
  identifier?: string | undefined;
  // What its strip of states says under each: when, by whom, how long after.
  progress?: EventStateProgress | undefined;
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
   * How long, beside the severity: its label ("Ongoing for", "Lasted",
   * "Starts in") before the duration from durationStartsAt to
   * durationEndsAt, or to now, ticking.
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
   * Non-state actions, shown quietly after the state buttons. They never
   * change what the main button's menu offers, and they are shown whatever
   * the current state is - even when there is no state button left.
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
   * The labelled facts: who is on it, what it is about. Facts with an empty
   * value are skipped, so callers can pass optional ones without filtering
   * first.
   */
  facts?: Array<EventStatusFact> | undefined;
}

/*
 * The top of an incident, an alert, an episode or a scheduled maintenance
 * event, under the page's title that names it: how severe it is and how
 * long it has been going on, the moves it takes next, where it stands and
 * how it got there, what a reader needs at a glance, and - in a band of its
 * own - what OneUptime AI made of it. Laid out by its own width, beside the
 * side menu at every window width (EventHeaderLayout.ts).
 */
const EventStatusPanel: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const translator: Translator = useTranslator();
  const panelMarkRef: React.RefObject<HTMLSpanElement> =
    useRef<HTMLSpanElement>(null);
  const [isStickyBarVisible, setIsStickyBarVisible] = useState<boolean>(false);

  /*
   * Once the responder has scrolled past this card into the timeline or the
   * telemetry below, a slim bar right under the top bar keeps the buttons of
   * the triage one click away. Past it means its foot has gone behind what
   * covers the top of the window: the mark (panelMarkRef) is as tall as the
   * card and stands that much higher, so it leaves the window at that moment,
   * and the browser says so. No height is read here - one read as the page
   * opened was wrong as soon as a banner came or went above the page - and
   * once the slim bar is there the mark counts it too, so the bar goes when
   * the card would show under it again. A mark at the foot alone is not
   * enough: the browser tells what comes and goes, and on a phone, where the
   * foot is still below the window as the page opens, a jump to the end of
   * the page takes it past the window untold.
   */
  useEffect(() => {
    if (
      props.isStickyCommandBarDisabled ||
      typeof IntersectionObserver === "undefined" ||
      !panelMarkRef.current
    ) {
      setIsStickyBarVisible(false);
      return undefined;
    }

    const observer: IntersectionObserver = new IntersectionObserver(
      (entries: Array<IntersectionObserverEntry>): void => {
        const entry: IntersectionObserverEntry | undefined =
          entries[entries.length - 1];

        if (!entry) {
          return;
        }

        // Out of the window at its top, not still to come below it.
        setIsStickyBarVisible(
          !entry.isIntersecting && entry.boundingClientRect.top < 0,
        );
      },
    );

    observer.observe(panelMarkRef.current);

    return () => {
      observer.disconnect();
    };
  }, [props.isStickyCommandBarDisabled]);

  const states: Array<EventStateItem> = props.states;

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
   * offer, rather than losing the menu it would recover with. A state that is
   * drawn only because the record was in it is none of them.
   */
  const statesForMenu: Array<EventStateItem> = getEventStateMenuStates({
    list: props.stateList,
    states: states,
    currentStateId: props.currentStateId,
    buttonStateIds: props.actions.map((action: EventStateAction): string => {
      return action.stateId;
    }),
  }).filter((state: EventStateItem): boolean => {
    return state.isOffered !== false;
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

  const getSecondaryAction: (action: EventPanelAction) => ReactElement = (
    action: EventPanelAction,
  ): ReactElement => {
    const translatedActionLabel: string = translateLabel(action.label);

    if (action.menuItems && action.menuItems.length > 0 && !props.isDisabled) {
      /*
       * The menu is drawn over the page: the header is a size container, and
       * a menu inside it would sit under the cards after it.
       */
      return (
        <div key={action.id} className="max-w-full">
          <MoreMenu
            text={translatedActionLabel}
            dataTestId={action.id}
            isMenuPortaled={true}
            elementToBeShownInsteadOfButton={
              <span className="inline-flex items-center gap-1.5">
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
            triggerClassName={`${getEventHeaderQuietActionClassName({
              isLocked: false,
            })} cursor-pointer`}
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
          className={getEventHeaderQuietActionClassName({ isLocked: false })}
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
        className={`${getEventHeaderQuietActionClassName({
          isLocked: isDisabled,
        })}${hasReachableTooltip ? " pointer-events-none" : ""}`}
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
          className="inline-flex max-w-full rounded-md focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2"
          tabIndex={0}
          data-testid={`${action.id}-disabled-wrapper`}
        >
          {button}
        </span>
      </Tooltip>
    );
  };

  /*
   * The states draw themselves side by side from this width of the header.
   * There the strip says where the record stands; narrower it is a list
   * under the buttons, and the top row says the state in a pill.
   */
  const hasStateTrack: boolean = states.length > 1;
  const stateTrackAcrossWidthRem: number | null = hasStateTrack
    ? getEventStateTrackAcrossWidth(
        states.map((state: EventStateItem): string => {
          return translateRecordName(translator, props.stateList, state.name);
        }),
      )
    : null;

  /*
   * Where the actions go is worked out from the pills and the buttons as the
   * reader's language spells them: beside the pills from the width that
   * holds both, under them below it.
   */
  const pillTexts: Array<string> = [];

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
          isQuiet: true,
        };
      },
    ),
  ];

  const durationLabel: string = translateLabel(
    props.durationPrefix || "Ongoing for",
  );

  const besideWidthRem: number | null = getEventHeaderActionsBesideWidth({
    pills: pillTexts,
    statePill: currentState
      ? {
          text: translateRecordName(
            translator,
            props.stateList,
            currentState.name,
          ),
          belowRem: stateTrackAcrossWidthRem,
        }
      : undefined,
    duration: props.durationStartsAt
      ? {
          label: durationLabel,
          value: formatEventDurationParts(
            EVENT_HEADER_USUAL_DURATION,
            translator.language,
          ),
        }
      : undefined,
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

  const visibleFacts: Array<EventStatusFact> = (props.facts || []).filter(
    (fact: EventStatusFact) => {
      if (!fact || !fact.label) {
        return false;
      }

      if (typeof fact.value === "string") {
        return fact.value.trim().length > 0;
      }

      return Boolean(fact.value);
    },
  );

  const noticeTone: EventHeaderNoticeTone = props.headerNoticeTone || "neutral";

  return (
    <>
      <section
        className={EVENT_HEADER_CLASS_NAME}
        data-testid={EVENT_HEADER_TEST_IDS.header}
        data-actions-beside-from={
          besideWidthRem === null ? "never" : `${besideWidthRem}rem`
        }
      >
        {/* As tall as the card, and as much higher as the window is covered. */}
        <span
          ref={panelMarkRef}
          aria-hidden="true"
          data-testid={EVENT_HEADER_TEST_IDS.scrollMark}
          className="pointer-events-none absolute start-0 h-full w-px"
          style={{ top: `calc(-1 * var(${PAGE_TOP_HEIGHT_VARIABLE}, 0px))` }}
        />

        <div className={EVENT_HEADER_TOP_SECTION_CLASS_NAME}>
          <div className={topRow.row} data-testid={EVENT_HEADER_TEST_IDS.top}>
            <div
              className={topRow.chips}
              data-testid={EVENT_HEADER_TEST_IDS.chips}
            >
              {currentState && (
                <span
                  className={`inline-flex min-w-0 max-w-full ${
                    stateTrackAcrossWidthRem === null
                      ? ""
                      : atContainerWidth(stateTrackAcrossWidthRem, "hidden")
                  }`}
                  data-testid={EVENT_HEADER_TEST_IDS.state}
                >
                  <Pill
                    color={currentState.color || Black}
                    text={currentState.name}
                    isUserContent={isStateNameAsWritten}
                    tooltip="Current state"
                  />
                </span>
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
              {props.durationStartsAt && (
                <span
                  data-testid={EVENT_HEADER_TEST_IDS.duration}
                  className="inline-flex items-center gap-1.5 text-sm text-gray-500"
                >
                  <Icon
                    icon={IconProp.Clock}
                    className="h-4 w-4 shrink-0 text-gray-400"
                  />
                  <span>{durationLabel}</span>
                  <span className="font-medium text-gray-900">
                    <LiveDuration
                      startDate={props.durationStartsAt}
                      endDate={props.durationEndsAt}
                      isCompact={true}
                    />
                  </span>
                </span>
              )}
            </div>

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
                  {secondaryActions.length > 0 && (
                    <div
                      className={EVENT_HEADER_QUIET_ACTIONS_CLASS_NAME}
                      data-testid={EVENT_HEADER_TEST_IDS.quietActions}
                    >
                      {secondaryActions.map(getSecondaryAction)}
                    </div>
                  )}
                </div>
              </div>
            )}
          </div>

          {hasStateTrack && (
            <div className="mt-4">
              <EventStateTrack
                states={states.map(
                  (state: EventStateItem): EventStateTrackState => {
                    return {
                      id: state.id,
                      name: state.name,
                      color: state.color,
                    };
                  },
                )}
                currentStateId={props.currentStateId}
                stateList={props.stateList}
                progress={props.progress}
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
