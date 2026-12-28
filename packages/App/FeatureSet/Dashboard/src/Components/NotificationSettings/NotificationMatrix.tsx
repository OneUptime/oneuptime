import {
  ChannelReach,
  NotificationChannelDefinition,
  NotificationChannelKey,
  canChannelReach,
  getChannelSetUpRoute,
  getChannelWord,
  isChannelColumnShown,
} from "./NotificationChannelReadiness";
import {
  NotificationSettingsWords,
  OfferedChannel,
} from "./NotificationSettingsWords";
import {
  RowsByEvent,
  SetChannelRequest,
  isChannelOn,
} from "./useNotificationSettingRows";
import UserNotificationSetting from "Common/Models/DatabaseModels/UserNotificationSetting";
import Route from "Common/Types/API/Route";
import NotificationSettingEventType from "Common/Types/NotificationSetting/NotificationSettingEventType";
import { isNotificationChannelOfferedForEvent } from "Common/Types/WhatsApp/WhatsAppEventTemplates";
import Card from "Common/UI/Components/Card/Card";
import { useCardRuledBodyClassName } from "Common/UI/Components/Card/CardSurface";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import SaveStatus, {
  SaveState,
} from "Common/UI/Components/SaveStatus/SaveStatus";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import useTableBoxWidth, {
  TableBoxWidth,
} from "Common/UI/Components/Table/useTableBoxWidth";
import {
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import API from "Common/UI/Utils/API/API";
import React, {
  Fragment,
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * ONE CARD OF USER SETTINGS > NOTIFICATION SETTINGS.
 *
 * Its events are rows and the channels are columns, each cell the shared
 * switch (Common/UI/Components/Toggle): on is a filled indigo track with the
 * knob at the end, off a grey one with the knob at the start - the switch
 * every other setting in OneUptime is. The cells were faint circles, a
 * green tick for on and a grey dot for off, that read as a grid of
 * decorations rather than of things to press (#8887).
 *
 *   - A card of several events opens on "All events": a switch per channel
 *     that is on while every event of the card is on for it, and turns that
 *     channel on - or, when every event already is, off - for all of them
 *     at once. Turning Slack on for seven incident events was seven clicks.
 *   - A channel that cannot reach the person yet (NotificationChannelReadiness)
 *     is no column, unless one of the card's switches is on for it: then its
 *     column says why under its name - "Set up", a link to the tab of
 *     Notification Methods that sets it up, or "Turned off" - and only its
 *     switches that are on can be pressed, to turn them off.
 *   - What a press saves shows at once; "Saving…" and then "Saved" beside
 *     the card's title (SaveStatus) say it reached the server, and a write
 *     the server refuses goes back, with the reason over the matrix.
 *   - A channel that cannot send an event at all - WhatsApp, for an event
 *     it has no approved template for (Types/WhatsApp/WhatsAppEventTemplates)
 *     - offers no switch for it (#9715): no column on a card none of whose
 *     events it can send, which says so under its matrix, and on a card
 *     where it is a column, a dash in the event's cell and a line under the
 *     event saying it is not available. "All events" switches it for the
 *     events it can send. A switch on for such an event sends nothing, so
 *     it is neither shown nor counted.
 *
 * Narrower than the table needs - the event's column at least 13rem, and
 * each channel 60px - each event is drawn on its own: its name and
 * description across the card, and its channels under them as switches
 * that say their names.
 */

export const NOTIFICATION_MATRIX_EVENT_COLUMN_MIN_WIDTH_PX: number = 208;
export const NOTIFICATION_MATRIX_CHANNEL_COLUMN_WIDTH_PX: number = 60;

export const doesNotificationMatrixTableFit: (data: {
  // The matrix's box, in pixels.
  width: number;
  // How many channels it shows.
  channelCount: number;
}) => boolean = (data: { width: number; channelCount: number }): boolean => {
  return (
    data.width >=
    NOTIFICATION_MATRIX_EVENT_COLUMN_MIN_WIDTH_PX +
      data.channelCount * NOTIFICATION_MATRIX_CHANNEL_COLUMN_WIDTH_PX
  );
};

export interface NotificationMatrixEvent {
  type: NotificationSettingEventType;
  label: string;
  description: string;
}

export interface NotificationMatrixSection {
  title: string;
  description: string;
  events: Array<NotificationMatrixEvent>;
}

export const NOTIFICATION_MATRIX_TEST_ID: string = "notification-matrix";
export const NOTIFICATION_MATRIX_LIST_TEST_ID: string =
  "notification-matrix-list";
export const NOTIFICATION_MATRIX_EVENT_TEST_ID: string =
  "notification-matrix-event";
export const NOTIFICATION_MATRIX_ALL_EVENTS_TEST_ID: string =
  "notification-matrix-all-events";
export const NOTIFICATION_CHANNEL_SWITCH_TEST_ID: string =
  "notification-channel-switch";
export const NOTIFICATION_MATRIX_SAVE_STATUS_TEST_ID: string =
  "notification-matrix-save-status";
export const NOTIFICATION_CHANNEL_SET_UP_TEST_ID: string =
  "notification-channel-set-up";
// Where a channel offers no switch for an event it cannot send (#9715).
export const NOTIFICATION_CHANNEL_NOT_AVAILABLE_TEST_ID: string =
  "notification-channel-not-available";
export const NOTIFICATION_CHANNEL_NOT_AVAILABLE_ON_CARD_TEST_ID: string =
  "notification-channel-not-available-on-card";

/*
 * The events of a card a channel can send: every one, but for WhatsApp only
 * those it has an approved template for (Types/WhatsApp/WhatsAppEventTemplates,
 * #9715). A switch is offered for these alone.
 */
export const getEventsChannelSends: (data: {
  eventTypes: ReadonlyArray<NotificationSettingEventType>;
  channel: NotificationChannelKey;
}) => Array<NotificationSettingEventType> = (data: {
  eventTypes: ReadonlyArray<NotificationSettingEventType>;
  channel: NotificationChannelKey;
}): Array<NotificationSettingEventType> => {
  return data.eventTypes.filter(
    (eventType: NotificationSettingEventType): boolean => {
      return isNotificationChannelOfferedForEvent({
        channel: data.channel,
        eventType: eventType,
      });
    },
  );
};

/*
 * The channels that could reach the person but can send none of a card's
 * events, so are no column of it: the card says so under its matrix
 * ("WhatsApp is not available for these events."). A channel that cannot
 * reach the person anyway is not named here.
 */
export const getChannelsNotAvailableOnCard: (data: {
  channels: ReadonlyArray<OfferedChannel>;
  eventTypes: ReadonlyArray<NotificationSettingEventType>;
}) => Array<OfferedChannel> = (data: {
  channels: ReadonlyArray<OfferedChannel>;
  eventTypes: ReadonlyArray<NotificationSettingEventType>;
}): Array<OfferedChannel> => {
  return data.channels.filter((channel: OfferedChannel): boolean => {
    return (
      data.eventTypes.length > 0 &&
      canChannelReach(channel.reach) &&
      getEventsChannelSends({
        eventTypes: data.eventTypes,
        channel: channel.definition.key,
      }).length === 0
    );
  });
};

/*
 * The columns a card shows: every channel that can reach the person, and a
 * channel that cannot only while one of the card's switches is on for it.
 * A column once shown stays while the card is open, so turning off its last
 * switch does not take the switch away from under the pointer. A channel
 * that can send none of the card's events is never a column (#9715).
 */
export const getShownMatrixChannels: (data: {
  channels: ReadonlyArray<OfferedChannel>;
  eventTypes: ReadonlyArray<NotificationSettingEventType>;
  rowsByEvent: RowsByEvent;
  alreadyShown?: ReadonlySet<NotificationChannelKey> | undefined;
}) => Array<OfferedChannel> = (data: {
  channels: ReadonlyArray<OfferedChannel>;
  eventTypes: ReadonlyArray<NotificationSettingEventType>;
  rowsByEvent: RowsByEvent;
  alreadyShown?: ReadonlySet<NotificationChannelKey> | undefined;
}): Array<OfferedChannel> => {
  return data.channels.filter((channel: OfferedChannel): boolean => {
    const sentEvents: Array<NotificationSettingEventType> =
      getEventsChannelSends({
        eventTypes: data.eventTypes,
        channel: channel.definition.key,
      });

    if (sentEvents.length === 0) {
      return false;
    }

    if (data.alreadyShown?.has(channel.definition.key)) {
      return true;
    }

    return isChannelColumnShown({
      reach: channel.reach,
      isOnForAnEvent: sentEvents.some(
        (eventType: NotificationSettingEventType): boolean => {
          return isChannelOn(
            data.rowsByEvent.get(eventType),
            channel.definition.key,
          );
        },
      ),
    });
  });
};

/*
 * Whether every event given that the channel can send is on for it: what
 * "All events" shows. An event the channel cannot send (#9715) is not asked.
 */
export const isOnForEveryEvent: (data: {
  eventTypes: ReadonlyArray<NotificationSettingEventType>;
  rowsByEvent: RowsByEvent;
  channel: NotificationChannelKey;
}) => boolean = (data: {
  eventTypes: ReadonlyArray<NotificationSettingEventType>;
  rowsByEvent: RowsByEvent;
  channel: NotificationChannelKey;
}): boolean => {
  const sentEvents: Array<NotificationSettingEventType> = getEventsChannelSends(
    {
      eventTypes: data.eventTypes,
      channel: data.channel,
    },
  );

  return (
    sentEvents.length > 0 &&
    sentEvents.every((eventType: NotificationSettingEventType): boolean => {
      return isChannelOn(data.rowsByEvent.get(eventType), data.channel);
    })
  );
};

export interface NotificationMatrixProps {
  section: NotificationMatrixSection;
  // The channels the page offers, in its order, each with whether it can reach the person.
  channels: ReadonlyArray<OfferedChannel>;
  rowsByEvent: RowsByEvent;
  setChannel: (request: SetChannelRequest) => Promise<void>;
  /*
   * Events highlighted by a deep-link anchor (e.g. `#shift-reminders` from
   * Calendar Feed's "Choose how reminders reach you"). The first matching row
   * in this card scrolls into view once, and matching rows get a calm highlight.
   */
  highlightedEventTypes?: ReadonlySet<NotificationSettingEventType> | undefined;
  // More of an event's own, under its description (New security case's priority).
  renderEventDetail?:
    | ((
        event: NotificationMatrixEvent,
        row: UserNotificationSetting | undefined,
        onSaving: <T>(save: Promise<T>) => Promise<T>,
      ) => ReactElement | null)
    | undefined;
}

interface ColumnNoteProps {
  channel: OfferedChannel;
  isCompact: boolean;
}

/*
 * Why a column's channel sends nothing, under its name: a link that sets it
 * up, or "Turned off" for one the project or the server has off.
 */
const ColumnNote: FunctionComponent<ColumnNoteProps> = (
  props: ColumnNoteProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  if (canChannelReach(props.channel.reach)) {
    return <></>;
  }

  const route: Route | null =
    props.channel.reach === ChannelReach.NotSetUp
      ? getChannelSetUpRoute(props.channel.definition.key)
      : null;

  if (route) {
    return (
      <Link
        to={route}
        dataTestId={NOTIFICATION_CHANNEL_SET_UP_TEST_ID}
        title={translator.translateTemplate(
          NotificationSettingsWords.setUpChannel,
          {
            channel: translatableTerm(getChannelWord(props.channel.definition)),
          },
        )}
        isTitleTranslated={true}
        className={`${
          props.isCompact ? "text-xs" : "text-xs"
        } font-medium text-indigo-600 hover:text-indigo-800 hover:underline`}
      >
        {translator.translateText(NotificationSettingsWords.setUp)}
      </Link>
    );
  }

  return (
    <span
      className={`${props.isCompact ? "text-xs" : "text-xs"} text-gray-500`}
    >
      {translator.translateText(NotificationSettingsWords.turnedOff)}
    </span>
  );
};

const NotificationMatrix: FunctionComponent<NotificationMatrixProps> = (
  props: NotificationMatrixProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const ruledBodyClassName: string = useCardRuledBodyClassName();
  const [error, setError] = useState<string>("");
  const [saveState, setSaveState] = useState<SaveState>(SaveState.Idle);
  // Writes of this card still on their way.
  const savingRef: MutableRefObject<number> = useRef<number>(0);
  const shownRef: MutableRefObject<Set<NotificationChannelKey>> = useRef<
    Set<NotificationChannelKey>
  >(new Set());

  const eventTypes: Array<NotificationSettingEventType> =
    props.section.events.map(
      (event: NotificationMatrixEvent): NotificationSettingEventType => {
        return event.type;
      },
    );

  const shownChannels: Array<OfferedChannel> = getShownMatrixChannels({
    channels: props.channels,
    eventTypes: eventTypes,
    rowsByEvent: props.rowsByEvent,
    alreadyShown: shownRef.current,
  });

  for (const channel of shownChannels) {
    shownRef.current.add(channel.definition.key);
  }

  // The channels that could reach the person but send none of these events.
  const notAvailableChannels: Array<OfferedChannel> =
    getChannelsNotAvailableOnCard({
      channels: props.channels,
      eventTypes: eventTypes,
    });

  // Whether the channel can send the event at all (#9715).
  const canChannelSendEvent: (
    channel: OfferedChannel,
    event: NotificationMatrixEvent,
  ) => boolean = (
    channel: OfferedChannel,
    event: NotificationMatrixEvent,
  ): boolean => {
    return isNotificationChannelOfferedForEvent({
      channel: channel.definition.key,
      eventType: event.type,
    });
  };

  // "WhatsApp is not available for this event.", in the reader's language.
  const describeNotAvailable: (
    channel: OfferedChannel,
    template: string,
  ) => string = (channel: OfferedChannel, template: string): string => {
    return translator.translateTemplate(template, {
      channel: translatableTerm(getChannelWord(channel.definition)),
    });
  };

  /*
   * The matrix's box, always drawn so its width is read from the first
   * paint - the window's where nothing is laid out (a test).
   */
  const matrixBoxRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const matrixBoxWidth: TableBoxWidth = useTableBoxWidth(matrixBoxRef);
  const isTableShown: boolean = doesNotificationMatrixTableFit({
    width: matrixBoxWidth.boxWidth ?? matrixBoxWidth.windowWidth,
    channelCount: shownChannels.length,
  });

  const firstHighlightedEventType: NotificationSettingEventType | undefined =
    props.highlightedEventTypes && props.highlightedEventTypes.size > 0
      ? props.section.events.find((event: NotificationMatrixEvent): boolean => {
          return Boolean(props.highlightedEventTypes?.has(event.type));
        })?.type
      : undefined;

  const firstHighlightedRowRef: MutableRefObject<HTMLElement | null> =
    useRef<HTMLElement | null>(null);
  const lastScrolledHighlightRef: MutableRefObject<string | null> = useRef<
    string | null
  >(null);

  useEffect(() => {
    if (!firstHighlightedEventType) {
      lastScrolledHighlightRef.current = null;
      return;
    }

    if (lastScrolledHighlightRef.current === firstHighlightedEventType) {
      return;
    }

    const rowElement: HTMLElement | null = firstHighlightedRowRef.current;

    if (rowElement && typeof rowElement.scrollIntoView === "function") {
      lastScrolledHighlightRef.current = firstHighlightedEventType;
      const prefersReducedMotion: boolean =
        typeof window !== "undefined" &&
        typeof window.matchMedia === "function" &&
        window.matchMedia("(prefers-reduced-motion: reduce)").matches;

      rowElement.scrollIntoView({
        behavior: prefersReducedMotion ? "auto" : "smooth",
        block: "center",
      });
    }
  }, [firstHighlightedEventType, isTableShown]);

  /*
   * Every write of the card goes through here, so the card says "Saving…"
   * while any is on its way, "Saved" once the last has landed, and why one
   * was refused.
   */
  const trackSave: <T>(save: Promise<T>) => Promise<T> = async <T,>(
    save: Promise<T>,
  ): Promise<T> => {
    savingRef.current++;
    setSaveState(SaveState.Saving);
    setError("");

    try {
      const result: T = await save;
      savingRef.current--;

      if (savingRef.current === 0) {
        setSaveState(SaveState.Saved);
      }

      return result;
    } catch (err) {
      savingRef.current--;
      setSaveState(SaveState.Idle);
      // Already in the reader's words (useNotificationSettingRows).
      setError(
        err instanceof Error && err.message
          ? err.message
          : API.getFriendlyMessage(err),
      );
      throw err;
    }
  };

  const switchChannel: (
    events: ReadonlyArray<NotificationSettingEventType>,
    channel: NotificationChannelKey,
    value: boolean,
  ) => void = (
    events: ReadonlyArray<NotificationSettingEventType>,
    channel: NotificationChannelKey,
    value: boolean,
  ): void => {
    trackSave(
      props.setChannel({
        eventTypes: events,
        channel: channel,
        value: value,
      }),
    ).catch((): void => {
      // Said over the matrix (trackSave).
    });
  };

  const hasAllEventsRow: boolean = props.section.events.length > 1;

  const sectionName: ReturnType<typeof translatableTerm> = translatableTerm(
    props.section.title,
  );

  /*
   * A cell's switch. One whose channel cannot reach the person can only be
   * turned off: it is there because it is on, and turning it on again would
   * send nothing. A channel that cannot send the event at all has no switch:
   * a dash, and the line under the event says why (#9715).
   */
  const renderCellSwitch: (data: {
    event: NotificationMatrixEvent;
    channel: OfferedChannel;
    isNamedBeside: boolean;
  }) => ReactElement = (data: {
    event: NotificationMatrixEvent;
    channel: OfferedChannel;
    isNamedBeside: boolean;
  }): ReactElement => {
    if (!canChannelSendEvent(data.channel, data.event)) {
      return (
        <span
          className="text-sm text-gray-400"
          title={describeNotAvailable(
            data.channel,
            NotificationSettingsWords.notAvailableForEvent,
          )}
          aria-hidden="true"
        >
          —
        </span>
      );
    }

    const isOn: boolean = isChannelOn(
      props.rowsByEvent.get(data.event.type),
      data.channel.definition.key,
    );
    const isLocked: boolean = !isOn && !canChannelReach(data.channel.reach);

    if (data.isNamedBeside) {
      return (
        <Toggle
          value={isOn}
          title={getChannelWord(data.channel.definition)}
          description={
            canChannelReach(data.channel.reach)
              ? undefined
              : data.channel.reach === ChannelReach.TurnedOff
                ? NotificationSettingsWords.turnedOff
                : NotificationSettingsWords.notSetUp
          }
          disabled={isLocked}
          dataTestId={NOTIFICATION_CHANNEL_SWITCH_TEST_ID}
          onChange={(value: boolean): void => {
            switchChannel(
              [data.event.type],
              data.channel.definition.key,
              value,
            );
          }}
        />
      );
    }

    return (
      <Toggle
        value={isOn}
        ariaLabel={translator.translateTemplate(
          NotificationSettingsWords.channelForEvent,
          {
            channel: translatableTerm(getChannelWord(data.channel.definition)),
            event: translatableTerm(data.event.label),
          },
        )}
        isAriaLabelTranslated={true}
        disabled={isLocked}
        onChange={(value: boolean): void => {
          switchChannel([data.event.type], data.channel.definition.key, value);
        }}
      />
    );
  };

  // "All events": a channel's switch for every event of the card.
  const renderAllEventsSwitch: (data: {
    channel: OfferedChannel;
    isNamedBeside: boolean;
  }) => ReactElement = (data: {
    channel: OfferedChannel;
    isNamedBeside: boolean;
  }): ReactElement => {
    // A channel that cannot reach the person takes no new switches.
    if (!canChannelReach(data.channel.reach)) {
      return <></>;
    }

    const isOn: boolean = isOnForEveryEvent({
      eventTypes: eventTypes,
      rowsByEvent: props.rowsByEvent,
      channel: data.channel.definition.key,
    });
    const name: string = translator.translateTemplate(
      NotificationSettingsWords.channelForEveryEvent,
      {
        channel: translatableTerm(getChannelWord(data.channel.definition)),
        section: sectionName,
      },
    );

    // The card's events the channel can send: never one it cannot (#9715).
    const onChange: (value: boolean) => void = (value: boolean): void => {
      switchChannel(
        getEventsChannelSends({
          eventTypes: eventTypes,
          channel: data.channel.definition.key,
        }),
        data.channel.definition.key,
        value,
      );
    };

    if (data.isNamedBeside) {
      return (
        <Toggle
          value={isOn}
          title={getChannelWord(data.channel.definition)}
          dataTestId={NOTIFICATION_CHANNEL_SWITCH_TEST_ID}
          onChange={onChange}
        />
      );
    }

    return (
      <Toggle
        value={isOn}
        ariaLabel={name}
        isAriaLabelTranslated={true}
        onChange={onChange}
      />
    );
  };

  const isEventReachingUser: (event: NotificationMatrixEvent) => boolean = (
    event: NotificationMatrixEvent,
  ): boolean => {
    const row: UserNotificationSetting | undefined = props.rowsByEvent.get(
      event.type,
    );

    return shownChannels.some((channel: OfferedChannel): boolean => {
      return (
        canChannelReach(channel.reach) &&
        canChannelSendEvent(channel, event) &&
        isChannelOn(row, channel.definition.key)
      );
    });
  };

  const renderEventText: (
    event: NotificationMatrixEvent,
    isActive: boolean,
  ) => ReactElement = (
    event: NotificationMatrixEvent,
    isActive: boolean,
  ): ReactElement => {
    const row: UserNotificationSetting | undefined = props.rowsByEvent.get(
      event.type,
    );
    const detail: ReactElement | null = props.renderEventDetail
      ? props.renderEventDetail(event, row, trackSave)
      : null;

    return (
      <Fragment>
        <div
          className={`flex items-center gap-2 text-sm font-medium ${
            isActive ? "text-gray-900" : "text-gray-700"
          }`}
        >
          <span
            aria-hidden="true"
            className={`h-1.5 w-1.5 shrink-0 rounded-full transition-colors ${
              isActive ? "bg-indigo-500" : "bg-gray-300"
            }`}
          />
          <span>{translator.translateText(event.label) || event.label}</span>
        </div>
        <div className="mt-0.5 max-w-xl pl-3.5 text-xs leading-relaxed text-gray-500">
          {translator.translateText(event.description) || event.description}
        </div>
        {shownChannels
          .filter((channel: OfferedChannel): boolean => {
            return !canChannelSendEvent(channel, event);
          })
          .map((channel: OfferedChannel) => {
            return (
              <div
                key={channel.definition.key}
                className="mt-1 max-w-xl pl-3.5 text-xs text-gray-500"
                data-testid={NOTIFICATION_CHANNEL_NOT_AVAILABLE_TEST_ID}
              >
                {describeNotAvailable(
                  channel,
                  NotificationSettingsWords.notAvailableForEvent,
                )}
              </div>
            );
          })}
        {detail ? <div className="pl-3.5">{detail}</div> : <></>}
      </Fragment>
    );
  };

  const table: ReactElement = (
    <div className="overflow-x-auto">
      <table className="w-full border-collapse">
        <thead>
          <tr className="border-b border-gray-200 bg-gray-50">
            <th
              scope="col"
              className="sticky left-0 z-10 bg-gray-50 py-3 pl-5 pr-4 text-left align-middle text-[11px] font-semibold uppercase tracking-wider text-gray-500 md:pl-6"
            >
              {translator.translateText("Event")}
            </th>
            {shownChannels.map((channel: OfferedChannel) => {
              /*
               * Top-aligned, so the icons stay in one row when a label takes
               * two lines ("Microsoft Teams" in a narrow column, or a long
               * translation such as "Correo electronico"), or a column says
               * why it sends nothing under its name.
               */
              const isReachable: boolean = canChannelReach(channel.reach);

              return (
                <th
                  key={channel.definition.key}
                  scope="col"
                  className="w-[88px] min-w-[76px] px-2.5 py-3 text-center align-top last:pr-5 md:last:pr-6"
                  data-reach={channel.reach}
                >
                  <div className="flex flex-col items-center gap-1.5">
                    <div
                      aria-hidden="true"
                      className={`flex h-7 w-7 items-center justify-center rounded-md ring-1 ${
                        isReachable
                          ? "bg-white text-gray-600 ring-gray-200/80"
                          : "bg-gray-100 text-gray-400 ring-gray-200/60"
                      }`}
                    >
                      <Icon
                        icon={channel.definition.icon}
                        className="h-3.5 w-3.5"
                        size={SizeProp.Regular}
                      />
                    </div>
                    <span
                      className={`text-xs font-medium leading-tight ${
                        isReachable ? "text-gray-700" : "text-gray-500"
                      }`}
                    >
                      {translator.translateText(
                        getChannelWord(channel.definition),
                      )}
                    </span>
                    <ColumnNote channel={channel} isCompact={true} />
                  </div>
                </th>
              );
            })}
          </tr>
        </thead>
        <tbody>
          {hasAllEventsRow ? (
            <tr
              className="border-b border-gray-200 bg-gray-50"
              data-testid={NOTIFICATION_MATRIX_ALL_EVENTS_TEST_ID}
            >
              <th
                scope="row"
                className="sticky left-0 z-10 bg-gray-50 py-3 pl-5 pr-4 text-left align-middle text-sm font-semibold text-gray-800 md:pl-6"
              >
                {translator.translateText(NotificationSettingsWords.allEvents)}
              </th>
              {shownChannels.map((channel: OfferedChannel) => {
                return (
                  <td
                    key={channel.definition.key}
                    className="px-2.5 py-3 text-center align-middle last:pr-5 md:last:pr-6"
                  >
                    <div className="flex justify-center">
                      {renderAllEventsSwitch({
                        channel: channel,
                        isNamedBeside: false,
                      })}
                    </div>
                  </td>
                );
              })}
            </tr>
          ) : (
            <></>
          )}
          {props.section.events.map((event: NotificationMatrixEvent) => {
            const isHighlighted: boolean = Boolean(
              props.highlightedEventTypes?.has(event.type),
            );
            const isFirstHighlighted: boolean =
              event.type === firstHighlightedEventType;
            const isActive: boolean = isEventReachingUser(event);

            return (
              <tr
                key={event.type}
                ref={
                  isFirstHighlighted
                    ? (element: HTMLTableRowElement | null): void => {
                        firstHighlightedRowRef.current = element;
                      }
                    : undefined
                }
                data-event-type={event.type}
                data-highlighted={isHighlighted ? "true" : undefined}
                data-active={isActive ? "true" : "false"}
                className="group border-b border-gray-100 transition-colors last:border-b-0"
              >
                <th
                  scope="row"
                  className={
                    isHighlighted
                      ? "sticky left-0 z-10 border-l-2 border-indigo-500 bg-indigo-50 py-3.5 pl-[18px] pr-4 text-left align-top font-normal transition-colors md:pl-[22px]"
                      : "sticky left-0 z-10 bg-white py-3.5 pl-5 pr-4 text-left align-top font-normal transition-colors group-hover:bg-gray-50/70 md:pl-6"
                  }
                >
                  {renderEventText(event, isActive)}
                </th>
                {shownChannels.map((channel: OfferedChannel) => {
                  return (
                    <td
                      key={channel.definition.key}
                      className={
                        isHighlighted
                          ? "bg-indigo-50 px-2.5 py-3.5 text-center align-middle transition-colors last:pr-5 md:last:pr-6"
                          : "px-2.5 py-3.5 text-center align-middle transition-colors group-hover:bg-gray-50/70 last:pr-5 md:last:pr-6"
                      }
                    >
                      <div className="flex justify-center">
                        {renderCellSwitch({
                          event: event,
                          channel: channel,
                          isNamedBeside: false,
                        })}
                      </div>
                    </td>
                  );
                })}
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );

  /*
   * The narrow layout: each event across the card, its channels under it as
   * switches that say their names, two to a line (three from sm), so they
   * line up from one event to the next.
   */
  const channelGridClassName: string =
    "mt-3 grid grid-cols-2 gap-x-4 gap-y-2.5 sm:grid-cols-3";

  const list: ReactElement = (
    <ul
      className="divide-y divide-gray-100 bg-white"
      data-testid={NOTIFICATION_MATRIX_LIST_TEST_ID}
    >
      {hasAllEventsRow ? (
        <li
          className="border-b border-gray-200 bg-gray-50 px-5 py-3.5 md:px-6"
          data-testid={NOTIFICATION_MATRIX_ALL_EVENTS_TEST_ID}
        >
          <div className="text-sm font-semibold text-gray-800">
            {translator.translateText(NotificationSettingsWords.allEvents)}
          </div>
          <div
            role="group"
            aria-label={translator.translateText(
              NotificationSettingsWords.allEvents,
            )}
            className={channelGridClassName}
          >
            {shownChannels
              .filter((channel: OfferedChannel): boolean => {
                return canChannelReach(channel.reach);
              })
              .map((channel: OfferedChannel) => {
                return (
                  <div key={channel.definition.key} className="min-w-0">
                    {renderAllEventsSwitch({
                      channel: channel,
                      isNamedBeside: true,
                    })}
                  </div>
                );
              })}
          </div>
        </li>
      ) : (
        <></>
      )}
      {props.section.events.map((event: NotificationMatrixEvent) => {
        const eventName: string =
          translator.translateText(event.label) || event.label;
        const isHighlighted: boolean = Boolean(
          props.highlightedEventTypes?.has(event.type),
        );
        const isFirstHighlighted: boolean =
          event.type === firstHighlightedEventType;
        const isActive: boolean = isEventReachingUser(event);

        return (
          <li
            key={event.type}
            ref={
              isFirstHighlighted
                ? (element: HTMLLIElement | null): void => {
                    firstHighlightedRowRef.current = element;
                  }
                : undefined
            }
            data-event-type={event.type}
            data-highlighted={isHighlighted ? "true" : undefined}
            data-active={isActive ? "true" : "false"}
            className={
              isHighlighted
                ? "border-l-2 border-indigo-500 bg-indigo-50 py-4 pl-[18px] pr-5 md:pl-[22px] md:pr-6"
                : "px-5 py-4 md:px-6"
            }
            data-testid={NOTIFICATION_MATRIX_EVENT_TEST_ID}
          >
            {renderEventText(event, isActive)}
            <div
              role="group"
              aria-label={eventName}
              className={channelGridClassName}
            >
              {shownChannels
                .filter((channel: OfferedChannel): boolean => {
                  // Said under the event instead (#9715).
                  return canChannelSendEvent(channel, event);
                })
                .map((channel: OfferedChannel) => {
                  return (
                    <div key={channel.definition.key} className="min-w-0">
                      {renderCellSwitch({
                        event: event,
                        channel: channel,
                        isNamedBeside: true,
                      })}
                    </div>
                  );
                })}
            </div>
          </li>
        );
      })}
    </ul>
  );

  return (
    <Card
      title={props.section.title}
      description={props.section.description}
      headerLayout="stacked"
      rightElement={
        <SaveStatus
          state={saveState}
          dataTestId={NOTIFICATION_MATRIX_SAVE_STATUS_TEST_ID}
        />
      }
      bodyClassName="mt-4"
    >
      <div ref={matrixBoxRef} data-testid={NOTIFICATION_MATRIX_TEST_ID}>
        {error ? (
          <div className="mb-4">
            <ErrorMessage message={error} />
          </div>
        ) : (
          <></>
        )}
        <div className={`${ruledBodyClassName} overflow-hidden rounded-b-xl`}>
          {isTableShown ? table : list}
          {notAvailableChannels.length > 0 ? (
            <div className="space-y-1 border-t border-gray-100 bg-gray-50/50 px-5 py-3 md:px-6">
              {notAvailableChannels.map((channel: OfferedChannel) => {
                /*
                 * A channel that can send none of the card's events is no column
                 * of it: said once, under the matrix, rather than left missing
                 * (#9715).
                 */
                return (
                  <p
                    key={channel.definition.key}
                    className="text-xs text-gray-500"
                    data-testid={
                      NOTIFICATION_CHANNEL_NOT_AVAILABLE_ON_CARD_TEST_ID
                    }
                  >
                    {describeNotAvailable(
                      channel,
                      props.section.events.length > 1
                        ? NotificationSettingsWords.notAvailableForEvents
                        : NotificationSettingsWords.notAvailableForEvent,
                    )}
                  </p>
                );
              })}
            </div>
          ) : (
            <></>
          )}
        </div>
      </div>
    </Card>
  );
};

export default NotificationMatrix;

// What a channel of the matrix is drawn from, for a page that lists them.
export type { NotificationChannelDefinition };
