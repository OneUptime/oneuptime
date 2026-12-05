import {
  getTwilioErrorCodeMeaning,
  isTwilioErrorCode,
} from "../CallAndSMS/TwilioErrorCode";
import ProbeBehindUtil, { ProbeBehindBy } from "../Probe/ProbeBehind";
import ServerSendingStatusUtil, {
  ServerChannelStatus,
  ServerExtendedSendingChannel,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "./ServerSendingStatus";

/*
 * TELLING MASTER ADMINS WHEN THE SERVER'S SMS, CALLS, PUSH, WHATSAPP OR
 * TELEGRAM STOP SENDING (#12938).
 *
 * Email was the only sending channel Outage Notifications (ServerAlerts)
 * spoke of. The server's own Twilio account can be suspended for an unpaid
 * balance, its auth token rotated or its number released; the push relay
 * can become unreachable from a firewalled server. Then every on-call page
 * by SMS, call or push fails - the channels that wake people at night - and
 * only someone who opened the Admin Dashboard found out.
 *
 * So each of them is a subject of its own, read from where the server
 * stands (ServerSendingStatus: SMS, calls and push; the extended statuses
 * for WhatsApp and Telegram): working -> failing, and failing -> working
 * again. Nothing to say while one is not set up, or not tried since its
 * settings changed: what was last told stands. One recipient's refusal
 * (a number that replied STOP) never makes a channel fail (#12941), so it
 * never pages the master admins.
 *
 * The words say for how long, never since what clock time - a message goes
 * to every master admin at once, and to a number and an address that are
 * nobody's - and, for SMS and calls, Twilio's error code and what it means
 * (TWILIO_ERROR_CODE_MEANINGS), never Twilio's own words, which can name a
 * recipient: the Admin Dashboard says those, to whoever opens it.
 *
 * Kept apart from ServerAlerts, which reads it, as CustomChannelAlerts is.
 * Pure.
 */

// The subjects of this file, as ServerAlertSubject spells them.
export enum ServerChannelAlertSubject {
  SMS = "sms",
  Call = "call",
  Push = "push",
  WhatsApp = "whatsapp",
  Telegram = "telegram",
}

/*
 * Where WhatsApp or Telegram stands, as the server reads it
 * (ServerSendingStatus.getExtendedChannelStatuses): null or left out when
 * it was not read.
 */
export interface ServerAlertExtendedChannel {
  channel: ServerExtendedSendingChannel;
  state: ServerSendingState;
  failingSince: string | null;
  lastFailure: string | null;
}

// The server's channel each subject is about, and how its message speaks of it.
interface ChannelWords {
  // What fails, as the message's first words: "SMS", "Phone calls".
  name: string;
  // Whether the name takes a plural verb: "Phone calls have been failing".
  isPlural: boolean;
  // What does not happen while it fails.
  lost: string;
  // Where the Admin Dashboard says why.
  settings: string;
}

const WORDS: Record<ServerChannelAlertSubject, ChannelWords> = {
  [ServerChannelAlertSubject.SMS]: {
    name: "SMS",
    isPlural: false,
    lost: "on-call pages by SMS do not reach anyone",
    settings: "Settings > Call and SMS",
  },
  [ServerChannelAlertSubject.Call]: {
    name: "Phone calls",
    isPlural: true,
    lost: "on-call pages by phone call do not reach anyone",
    settings: "Settings > Call and SMS",
  },
  [ServerChannelAlertSubject.Push]: {
    name: "Push notifications",
    isPlural: true,
    lost: "on-call pages by push do not reach anyone's phone",
    settings: "Settings > Push Notifications",
  },
  [ServerChannelAlertSubject.WhatsApp]: {
    name: "WhatsApp messages",
    isPlural: true,
    lost: "notifications by WhatsApp do not reach anyone",
    settings: "Settings > WhatsApp",
  },
  [ServerChannelAlertSubject.Telegram]: {
    name: "Telegram messages",
    isPlural: true,
    lost: "notifications by Telegram do not reach anyone",
    settings: "Settings > Telegram",
  },
};

// The server's own channel of SMS, calls and push.
const SENDING_CHANNEL_OF: Partial<
  Record<ServerChannelAlertSubject, ServerSendingChannel>
> = {
  [ServerChannelAlertSubject.SMS]: ServerSendingChannel.SMS,
  [ServerChannelAlertSubject.Call]: ServerSendingChannel.Call,
  [ServerChannelAlertSubject.Push]: ServerSendingChannel.Push,
};

// WhatsApp's and Telegram's, read from their own statuses.
const EXTENDED_CHANNEL_OF: Partial<
  Record<ServerChannelAlertSubject, ServerExtendedSendingChannel>
> = {
  [ServerChannelAlertSubject.WhatsApp]: ServerExtendedSendingChannel.WhatsApp,
  [ServerChannelAlertSubject.Telegram]: ServerExtendedSendingChannel.Telegram,
};

// Twilio's code in what the server kept of a failure: "... (Twilio error 20003)".
const TWILIO_CODE_IN_TEXT: RegExp = /Twilio error (\d{4,6})\b/;

/*
 * How long, in the largest whole unit that fits, as ServerAlerts says it:
 * "12 minutes", "11 hours", "2 days". Said by the backups' and the
 * findings' notifications too (BackupAlerts, FindingAlerts).
 */
export const forHowLong: (ms: number) => string = (ms: number): string => {
  const amount: ProbeBehindBy = ProbeBehindUtil.getBehindByAmount(
    Math.max(0, ms),
  );

  return `${amount.count} ${amount.unit}${amount.count === 1 ? "" : "s"}`;
};

const isChannelSubject: (
  subject: string,
) => subject is ServerChannelAlertSubject = (
  subject: string,
): subject is ServerChannelAlertSubject => {
  return Object.values(ServerChannelAlertSubject).includes(
    subject as ServerChannelAlertSubject,
  );
};

export default class ServerChannelAlerts {
  // Whether a subject is one of this file's.
  public static isChannelSubject(
    subject: string,
  ): subject is ServerChannelAlertSubject {
    return isChannelSubject(subject);
  }

  /*
   * The server's own channel a subject is about, when it is one an outage
   * notification goes by (SMS, push): never sent through it.
   */
  public static getSendingChannel(
    subject: string,
  ): ServerSendingChannel | null {
    if (!isChannelSubject(subject)) {
      return null;
    }

    return SENDING_CHANNEL_OF[subject] || null;
  }

  // Where the channel stands, or null when there is nothing to read of it.
  public static getStatus(data: {
    subject: ServerChannelAlertSubject;
    answer: ServerSendingStatusAnswer;
    extendedChannels?: Array<ServerAlertExtendedChannel> | null | undefined;
  }): {
    state: ServerSendingState;
    failingSince: string | null;
    lastFailure: string | null;
  } | null {
    const sendingChannel: ServerSendingChannel | undefined =
      SENDING_CHANNEL_OF[data.subject];

    if (sendingChannel) {
      const status: ServerChannelStatus | null =
        ServerSendingStatusUtil.getChannel(data.answer, sendingChannel);

      return status
        ? {
            state: status.state,
            failingSince: status.failingSince || null,
            lastFailure: status.lastFailure || null,
          }
        : null;
    }

    const extendedChannel: ServerExtendedSendingChannel | undefined =
      EXTENDED_CHANNEL_OF[data.subject];

    const extended: ServerAlertExtendedChannel | undefined = (
      data.extendedChannels || []
    ).find((entry: ServerAlertExtendedChannel): boolean => {
      return entry.channel === extendedChannel;
    });

    return extended
      ? {
          state: extended.state,
          failingSince: extended.failingSince || null,
          lastFailure: extended.lastFailure || null,
        }
      : null;
  }

  /*
   * Failing (true), working (false), or nothing to say (null): not set up,
   * not tried since its settings changed, or not read.
   */
  public static isFailing(data: {
    subject: ServerChannelAlertSubject;
    answer: ServerSendingStatusAnswer;
    extendedChannels?: Array<ServerAlertExtendedChannel> | null | undefined;
  }): boolean | null {
    const status: { state: ServerSendingState } | null =
      ServerChannelAlerts.getStatus(data);

    if (status?.state === ServerSendingState.Failing) {
      return true;
    }

    if (status?.state === ServerSendingState.Working) {
      return false;
    }

    return null;
  }

  /*
   * Twilio's error code in what the server kept of a failure, with what it
   * means where OneUptime has words for it: "Twilio error 20003: Twilio
   * did not accept the account's credentials." Null when it names no
   * Twilio code. Never Twilio's own words.
   */
  public static getTwilioCodeWords(
    lastFailure: string | null | undefined,
  ): string | null {
    const match: RegExpMatchArray | null = (lastFailure || "").match(
      TWILIO_CODE_IN_TEXT,
    );
    const code: string | null = match && match[1] ? match[1] : null;

    if (!code || !isTwilioErrorCode(code)) {
      return null;
    }

    const meaning: string | null = getTwilioErrorCodeMeaning(code);

    return meaning
      ? `Twilio error ${code}: ${meaning}`
      : `Twilio error ${code}.`;
  }

  // The message's words: a title and a few sentences, short enough for an SMS.
  public static getText(data: {
    subject: ServerChannelAlertSubject;
    isFailing: boolean;
    server: string;
    answer: ServerSendingStatusAnswer;
    extendedChannels?: Array<ServerAlertExtendedChannel> | null | undefined;
    now: Date;
  }): { title: string; body: string } {
    const words: ChannelWords = WORDS[data.subject];
    const server: string = data.server;

    if (!data.isFailing) {
      return {
        title: `${words.name} from ${server} ${words.isPlural ? "work" : "works"} again`,
        body: `${words.name} from ${server} ${words.isPlural ? "go" : "goes"} out again.`,
      };
    }

    const status: {
      failingSince: string | null;
      lastFailure: string | null;
    } | null = ServerChannelAlerts.getStatus(data);
    const since: number = status?.failingSince
      ? Date.parse(status.failingSince)
      : NaN;
    const failing: string = Number.isNaN(since)
      ? `${words.isPlural ? "are" : "is"} failing`
      : `${words.isPlural ? "have" : "has"} been failing for ${forHowLong(data.now.getTime() - since)}`;

    // Twilio's code, for what goes through the server's Twilio account.
    const code: string | null =
      data.subject === ServerChannelAlertSubject.SMS ||
      data.subject === ServerChannelAlertSubject.Call
        ? ServerChannelAlerts.getTwilioCodeWords(status?.lastFailure)
        : null;

    return {
      title: `${words.name} from ${server} stopped working`,
      body: `${words.name} from ${server} ${failing}, so ${words.lost}.${code ? ` ${code}` : ""} See why in the Admin Dashboard, under ${words.settings}.`,
    };
  }
}
