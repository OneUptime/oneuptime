import {
  SERVER_CANNOT_SEND_COPY,
  SERVER_CANNOT_SEND_FIX_WORDS,
  ServerCannotSendChannel,
  getServerCannotSendFixUrl,
} from "../../NotificationMethods/ServerCannotSendPanel";
import { PagingMethodChoice, findMethodChoice } from "./PagingLadderMethods";
import URL from "Common/Types/API/URL";
import {
  PagingLadderStep,
  PagingMethodColumn,
  getChannelForPagingMethodColumn,
} from "Common/Types/NotificationRule/PagingLadder";
import { OnCallPageChannel } from "Common/Types/OnCallDutyPolicy/OnCallPageChannel";
import { ProjectCanSendAnswer } from "Common/Types/ServerSending/ProjectCanSend";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { ADMIN_DASHBOARD_URL } from "Common/UI/Config";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import UserUtil from "Common/UI/Utils/User";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * STEPS THIS SERVER CAN'T SEND RIGHT NOW (#9446).
 *
 * A self-hosted server sends no email until its admin sets it up, and no
 * SMS or call without a Twilio account or a gateway, the project's own or
 * the server's. Notification Methods says so over the person's addresses
 * and numbers (ServerCannotSendPanel, #6880), and How to Reach Me drew an
 * email, SMS or call step as if it would reach them.
 *
 * Now each such step is marked "Not sent right now", and the ladder says
 * once - not on every step - why, in the very words of Notification
 * Methods, and who can fix it: the server's admin, or, for a master admin,
 * where in the Admin Dashboard. It reads the same three yes-or-noes
 * (GET /project-can-send, useProjectCanSend): never why, nor any setting.
 * Only a plain "no" marks anything; while the answer is on its way, could
 * not be read, or is yes - always, on OneUptime Cloud - the ladder says
 * what it always did. A project whose own Twilio config sends SMS and calls
 * is answered yes for them, so its SMS and call steps are not marked.
 *
 * So is a step on a custom channel that the server's admin turned off
 * (#20730), which stays in everybody's rules: it is named, marked, and said
 * to be off by its name.
 */

// What a step that cannot go out says, beside its method.
export const NOT_SENT_RIGHT_NOW: string = translationKey("Not sent right now");

/*
 * SMS and calls stopped together - no Twilio account or gateway at all -
 * said once: Notification Methods' two sentences side by side would each
 * ask for the same fix.
 */
export const SMS_AND_CALLS_NOT_SENT_COPY: { member: string; admin: string } = {
  member: translationKey(
    "This server can't send SMS or make calls right now, so these numbers get no SMS or calls. Ask your server's admin to set up SMS and calls.",
  ),
  admin: translationKey(
    "This server can't send SMS or make calls right now, so these numbers get no SMS or calls. Set up SMS and calls in the Admin Dashboard.",
  ),
};

/*
 * The project's Default Ladder for New Members holds channels rather than a
 * person's specific addresses or phone numbers (#9473), so its notice speaks
 * about members' steps rather than "these addresses" / "these numbers".
 */
export const DEFAULT_LADDER_NOT_SENT_COPY: Readonly<
  Record<
    ServerCannotSendChannel | "sms-and-call",
    { member: string; admin: string }
  >
> = {
  [ServerCannotSendChannel.Email]: {
    member: translationKey(
      "This server can't send email right now, so members' email steps are not sent. Ask your server's admin to set up email.",
    ),
    admin: translationKey(
      "This server can't send email right now, so members' email steps are not sent. Set up email in the Admin Dashboard.",
    ),
  },
  [ServerCannotSendChannel.SMS]: {
    member: translationKey(
      "This server can't send SMS right now, so members' SMS steps are not sent. Ask your server's admin to set up SMS and calls.",
    ),
    admin: translationKey(
      "This server can't send SMS right now, so members' SMS steps are not sent. Set up SMS and calls in the Admin Dashboard.",
    ),
  },
  [ServerCannotSendChannel.Call]: {
    member: translationKey(
      "This server can't make calls right now, so members' call steps are not sent. Ask your server's admin to set up SMS and calls.",
    ),
    admin: translationKey(
      "This server can't make calls right now, so members' call steps are not sent. Set up SMS and calls in the Admin Dashboard.",
    ),
  },
  "sms-and-call": {
    member: translationKey(
      "This server can't send SMS or make calls right now, so members' SMS and call steps are not sent. Ask your server's admin to set up SMS and calls.",
    ),
    admin: translationKey(
      "This server can't send SMS or make calls right now, so members' SMS and call steps are not sent. Set up SMS and calls in the Admin Dashboard.",
    ),
  },
};

// What is said of a custom channel that is turned off.
const CHANNEL_TURNED_OFF_COPY: { member: string; admin: string } = {
  member: translationKey(
    "{{channel}} is turned off on this server, so its steps are not sent. Ask your server's admin to turn it on.",
  ),
  admin: translationKey(
    "{{channel}} is turned off on this server, so its steps are not sent. Turn it on in the Admin Dashboard, under {{customChannels}}.",
  ),
};

// The Admin Dashboard's Settings > Custom Channels, under ADMIN_DASHBOARD_URL.
const ADMIN_CUSTOM_CHANNELS_ROUTE: string = "/settings/custom-channels";

export const STEPS_NOT_SENT_NOW_TEST_ID: string = "paging-ladder-not-sent-now";

// The channels of the answer, in the order Notification Methods lists them.
const CHANNELS_BY_ANSWER: ReadonlyArray<{
  channel: OnCallPageChannel;
  isSent: (answer: ProjectCanSendAnswer) => boolean;
  panelChannel: ServerCannotSendChannel;
}> = [
  {
    channel: OnCallPageChannel.Email,
    isSent: (answer: ProjectCanSendAnswer): boolean => {
      return answer.email;
    },
    panelChannel: ServerCannotSendChannel.Email,
  },
  {
    channel: OnCallPageChannel.SMS,
    isSent: (answer: ProjectCanSendAnswer): boolean => {
      return answer.sms;
    },
    panelChannel: ServerCannotSendChannel.SMS,
  },
  {
    channel: OnCallPageChannel.Call,
    isSent: (answer: ProjectCanSendAnswer): boolean => {
      return answer.call;
    },
    panelChannel: ServerCannotSendChannel.Call,
  },
];

/*
 * The channels this server can't send through right now: each one the
 * answer says a plain "no" to. None while it is not known.
 */
export const getChannelsNotSentNow: (
  answer: ProjectCanSendAnswer | null | undefined,
) => Array<OnCallPageChannel> = (
  answer: ProjectCanSendAnswer | null | undefined,
): Array<OnCallPageChannel> => {
  if (!answer) {
    return [];
  }

  return CHANNELS_BY_ANSWER.filter(
    (entry: (typeof CHANNELS_BY_ANSWER)[number]): boolean => {
      return entry.isSent(answer) === false;
    },
  ).map((entry: (typeof CHANNELS_BY_ANSWER)[number]): OnCallPageChannel => {
    return entry.channel;
  });
};

/*
 * Whether a step goes out through a channel that can't send right now, or
 * through `choice`, a custom channel that is turned off.
 */
export const isStepNotSentNow: (
  step: { methodColumn: PagingMethodColumn },
  channelsNotSentNow: ReadonlyArray<OnCallPageChannel>,
  choice?: PagingMethodChoice | undefined,
) => boolean = (
  step: { methodColumn: PagingMethodColumn },
  channelsNotSentNow: ReadonlyArray<OnCallPageChannel>,
  choice?: PagingMethodChoice | undefined,
): boolean => {
  return (
    Boolean(choice?.isTurnedOff) ||
    channelsNotSentNow.includes(
      getChannelForPagingMethodColumn(step.methodColumn),
    )
  );
};

// The custom channels of the steps that are turned off, each once.
export const getChannelsTurnedOffInSteps: (
  steps: ReadonlyArray<PagingLadderStep>,
  methods: ReadonlyArray<PagingMethodChoice>,
) => Array<PagingMethodChoice> = (
  steps: ReadonlyArray<PagingLadderStep>,
  methods: ReadonlyArray<PagingMethodChoice>,
): Array<PagingMethodChoice> => {
  return methods.filter((choice: PagingMethodChoice): boolean => {
    return (
      Boolean(choice.isTurnedOff) &&
      steps.some((step: PagingLadderStep): boolean => {
        return findMethodChoice([choice], step) !== undefined;
      })
    );
  });
};

/*
 * Which of those channels the steps use, each once, in the order
 * Notification Methods lists them: what the ladder has to say why for.
 */
export const getChannelsNotSentNowInSteps: (
  steps: ReadonlyArray<{ methodColumn: PagingMethodColumn }>,
  channelsNotSentNow: ReadonlyArray<OnCallPageChannel>,
) => Array<OnCallPageChannel> = (
  steps: ReadonlyArray<{ methodColumn: PagingMethodColumn }>,
  channelsNotSentNow: ReadonlyArray<OnCallPageChannel>,
): Array<OnCallPageChannel> => {
  return CHANNELS_BY_ANSWER.map(
    (entry: (typeof CHANNELS_BY_ANSWER)[number]): OnCallPageChannel => {
      return entry.channel;
    },
  ).filter((channel: OnCallPageChannel): boolean => {
    return (
      channelsNotSentNow.includes(channel) &&
      steps.some((step: { methodColumn: PagingMethodColumn }): boolean => {
        return getChannelForPagingMethodColumn(step.methodColumn) === channel;
      })
    );
  });
};

// The mark on a step that can't go out: the shared chip, in the warning tone.
export const NotSentNowMark: FunctionComponent = (): ReactElement => {
  return (
    <span
      className="inline-flex flex-none"
      data-testid="paging-ladder-not-sent-now-mark"
    >
      <Pill
        text={NOT_SENT_RIGHT_NOW}
        tone={PillTone.Warning}
        size={PillSize.Small}
      />
    </span>
  );
};

export interface StepsNotSentNowNoticeProps {
  // The channels the steps use that can't send right now (getChannelsNotSentNowInSteps).
  channels: ReadonlyArray<OnCallPageChannel>;
  // The custom channels the steps use that are turned off (getChannelsTurnedOffInSteps).
  channelsTurnedOff?: ReadonlyArray<PagingMethodChoice> | undefined;
  // True on the project's Default Ladder for New Members, whose steps are channels (#9473).
  isDefaultLadder?: boolean | undefined;
}

// One sentence of the notice: its words, and where a master admin fixes it.
export interface StepsNotSentNowLine {
  // "email", "sms", "call" or "sms-and-call": what it is about.
  key: string;
  words: { member: string; admin: string };
  fixChannel: ServerCannotSendChannel;
}

/*
 * The notice's sentences, in Notification Methods' order: email, then SMS
 * and calls - one sentence for both when both are stopped.
 */
export const getStepsNotSentNowLines: (
  channels: ReadonlyArray<OnCallPageChannel>,
  isDefaultLadder?: boolean | undefined,
) => Array<StepsNotSentNowLine> = (
  channels: ReadonlyArray<OnCallPageChannel>,
  isDefaultLadder?: boolean | undefined,
): Array<StepsNotSentNowLine> => {
  const lines: Array<StepsNotSentNowLine> = [];

  if (channels.includes(OnCallPageChannel.Email)) {
    lines.push({
      key: ServerCannotSendChannel.Email,
      words: isDefaultLadder
        ? DEFAULT_LADDER_NOT_SENT_COPY[ServerCannotSendChannel.Email]
        : SERVER_CANNOT_SEND_COPY[ServerCannotSendChannel.Email],
      fixChannel: ServerCannotSendChannel.Email,
    });
  }

  const isSmsStopped: boolean = channels.includes(OnCallPageChannel.SMS);
  const isCallStopped: boolean = channels.includes(OnCallPageChannel.Call);

  if (isSmsStopped && isCallStopped) {
    lines.push({
      key: "sms-and-call",
      words: isDefaultLadder
        ? DEFAULT_LADDER_NOT_SENT_COPY["sms-and-call"]
        : SMS_AND_CALLS_NOT_SENT_COPY,
      fixChannel: ServerCannotSendChannel.SMS,
    });
  } else if (isSmsStopped) {
    lines.push({
      key: ServerCannotSendChannel.SMS,
      words: isDefaultLadder
        ? DEFAULT_LADDER_NOT_SENT_COPY[ServerCannotSendChannel.SMS]
        : SERVER_CANNOT_SEND_COPY[ServerCannotSendChannel.SMS],
      fixChannel: ServerCannotSendChannel.SMS,
    });
  } else if (isCallStopped) {
    lines.push({
      key: ServerCannotSendChannel.Call,
      words: isDefaultLadder
        ? DEFAULT_LADDER_NOT_SENT_COPY[ServerCannotSendChannel.Call]
        : SERVER_CANNOT_SEND_COPY[ServerCannotSendChannel.Call],
      fixChannel: ServerCannotSendChannel.Call,
    });
  }

  return lines;
};

// That a custom channel is turned off, with a master admin's link to where it is turned on.
const ChannelTurnedOffSentence: FunctionComponent<{ name: string }> = (props: {
  name: string;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const channel: ReactElement = <IsolatedText text={props.name} />;

  if (!UserUtil.isMasterAdmin()) {
    return (
      <TranslatedSentence
        template={CHANNEL_TURNED_OFF_COPY.member}
        slots={{ channel }}
      />
    );
  }

  return (
    <TranslatedSentence
      template={CHANNEL_TURNED_OFF_COPY.admin}
      slots={{
        channel,
        customChannels: (
          <a
            href={URL.fromString(ADMIN_DASHBOARD_URL.toString())
              .addRoute(ADMIN_CUSTOM_CHANNELS_ROUTE)
              .toString()}
            target="_blank"
            rel="noopener noreferrer"
            className="font-medium underline"
          >
            {translator.translateText("Custom Channels")}
          </a>
        ),
      }}
    />
  );
};

/*
 * Why the marked steps are not sent, once for the page: a sentence a
 * channel, as Notification Methods says it over that channel's list, and
 * who can fix it. Nothing when no step's channel is stopped.
 */
export const StepsNotSentNowNotice: FunctionComponent<
  StepsNotSentNowNoticeProps
> = (props: StepsNotSentNowNoticeProps): ReactElement => {
  const translator: Translator = useTranslator();
  const lines: Array<StepsNotSentNowLine> = getStepsNotSentNowLines(
    props.channels,
    props.isDefaultLadder,
  );
  const channelsTurnedOff: ReadonlyArray<PagingMethodChoice> =
    props.channelsTurnedOff || [];

  if (lines.length === 0 && channelsTurnedOff.length === 0) {
    return <></>;
  }

  const isMasterAdmin: boolean = Boolean(UserUtil.isMasterAdmin());

  return (
    <Alert
      type={AlertType.WARNING}
      // As wide as the steps it is about, as the ladder's other notes are.
      className="max-w-3xl"
      dataTestId={STEPS_NOT_SENT_NOW_TEST_ID}
      title={
        <div className="flex flex-col gap-1">
          {lines.map((line: StepsNotSentNowLine) => {
            return (
              <p
                key={line.key}
                data-testid={`${STEPS_NOT_SENT_NOW_TEST_ID}-${line.key}`}
              >
                {translator.translateText(
                  isMasterAdmin ? line.words.admin : line.words.member,
                )}
                {isMasterAdmin ? (
                  <>
                    {" "}
                    <a
                      href={getServerCannotSendFixUrl(
                        line.fixChannel,
                      ).toString()}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="font-medium underline"
                      data-testid={`${STEPS_NOT_SENT_NOW_TEST_ID}-fix`}
                    >
                      {translator.translateText(
                        SERVER_CANNOT_SEND_FIX_WORDS[line.fixChannel],
                      )}
                    </a>
                  </>
                ) : (
                  <></>
                )}
              </p>
            );
          })}
          {channelsTurnedOff.map((channel: PagingMethodChoice) => {
            return (
              <p
                key={channel.methodId}
                data-testid={`${STEPS_NOT_SENT_NOW_TEST_ID}-turned-off`}
              >
                <ChannelTurnedOffSentence name={channel.identifier} />
              </p>
            );
          })}
        </div>
      }
    />
  );
};
