import { translationKey } from "../Translator";
import {
  ServerExtendedSendingChannel,
  ServerSendingState,
} from "./ServerSendingStatus";

/*
 * WHETHER THE SERVER'S WHATSAPP AND TELEGRAM WORK, WHERE THEY ARE MENDED
 * (#12951).
 *
 * Settings > WhatsApp and Settings > Telegram are where an admin goes to
 * mend the channel, and they showed only its settings and a test send: not
 * whether its messages go out, nor what WhatsApp or Telegram last answered
 * - which the server knows (ServerSendingStatus.getExtendedChannelStatuses)
 * and Admin Health said. Now each page starts with where its channel
 * stands, as a Server setup row is drawn: working, and when a message was
 * last accepted; set up and not tried yet; failing since when, and what
 * was answered; or not set up. GET /global-config/messaging-channel-status
 * answers it, to master admins only: why a provider refuses a server's
 * messages is its admins' business.
 */

// GET, on the app's API: master admins only.
export const SERVER_MESSAGING_CHANNEL_STATUS_ROUTE: string =
  "/global-config/messaging-channel-status";

// Where one channel stands.
export interface ServerMessagingChannelStatus {
  channel: ServerExtendedSendingChannel;
  state: ServerSendingState;
  // When WhatsApp or Telegram last accepted a message, ISO; null if never.
  lastWorkedAt: string | null;
  // Since when it fails, ISO; null while it does not.
  failingSince: string | null;
  // What WhatsApp or Telegram last answered, while it fails.
  lastFailure: string | null;
  /*
   * When the credentials were last checked, without sending (#12949), ISO;
   * why that check could not tell, when it could not; and failing because
   * they were refused then. Left out until a check has run, and by an
   * older server.
   */
  credentialsCheckedAt?: string | null | undefined;
  credentialsUnchecked?: string | null | undefined;
  isCredentialsRefused?: boolean | undefined;
}

// The body of GET /global-config/messaging-channel-status.
export interface ServerMessagingChannelStatusAnswer {
  channels: Array<ServerMessagingChannelStatus>;
}

/*
 * What the card says, by where the channel stands, and its line of what
 * was last answered ({{channel}}: WhatsApp or Telegram). Keys of the Admin
 * Dashboard's locales.
 */
export const SERVER_MESSAGING_CHANNEL_STATUS_WORDS: {
  title: string;
  description: string;
  notSetUp: string;
  untested: string;
  failing: string;
  // Failing, from a server that did not say since when.
  failingWithoutTime: string;
  working: string;
  acceptedOn: string;
  loadError: string;
} = {
  title: translationKey("Status"),
  description: translationKey(
    "Whether this server's {{channel}} messages go out, as it last tried.",
  ),
  notSetUp: translationKey(
    "Not set up yet: on-call alerts do not go out by {{channel}}.",
  ),
  untested: translationKey(
    "Set up, but not tested yet: send a test message to make sure it arrives.",
  ),
  failing: translationKey(
    "Failing since {{time}}: {{channel}} messages are not getting through.",
  ),
  failingWithoutTime: translationKey(
    "Failing: {{channel}} messages are not getting through.",
  ),
  working: translationKey(
    "Set up: OneUptime sends on-call alerts by {{channel}}.",
  ),
  acceptedOn: translationKey("{{channel}} accepted a message on {{time}}."),
  // With {{error}}, as ErrorSentence draws it.
  loadError: translationKey(
    "Couldn't read whether {{channel}} messages go out. {{error}}",
  ),
};

// The name a channel is said by, the same in every language.
export const SERVER_MESSAGING_CHANNEL_NAMES: Record<
  ServerExtendedSendingChannel,
  string
> = {
  [ServerExtendedSendingChannel.WhatsApp]: "WhatsApp",
  [ServerExtendedSendingChannel.Telegram]: "Telegram",
};

function readText(value: unknown, maxLength: number): string | null {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = value.trim();

  return text ? text.slice(0, maxLength) : null;
}

function readTime(value: unknown): string | null {
  const text: string | null = readText(value, 64);

  return text && !Number.isNaN(new Date(text).getTime()) ? text : null;
}

/*
 * The answer as a browser reads it, held to what it may be: a channel or a
 * state it does not know is left out. Null when it is not one at all.
 */
export function parseServerMessagingChannelStatusAnswer(
  value: unknown,
): ServerMessagingChannelStatusAnswer | null {
  if (
    !value ||
    typeof value !== "object" ||
    !Array.isArray((value as Record<string, unknown>)["channels"])
  ) {
    return null;
  }

  const channels: Array<ServerMessagingChannelStatus> = [];

  for (const row of (value as Record<string, unknown>)[
    "channels"
  ] as Array<unknown>) {
    if (!row || typeof row !== "object") {
      continue;
    }

    const entry: Record<string, unknown> = row as Record<string, unknown>;
    const channel: unknown = entry["channel"];
    const state: unknown = entry["state"];

    if (
      !Object.values(ServerExtendedSendingChannel).includes(
        channel as ServerExtendedSendingChannel,
      ) ||
      !Object.values(ServerSendingState).includes(state as ServerSendingState)
    ) {
      continue;
    }

    const isFailing: boolean = state === ServerSendingState.Failing;

    const status: ServerMessagingChannelStatus = {
      channel: channel as ServerExtendedSendingChannel,
      state: state as ServerSendingState,
      lastWorkedAt: readTime(entry["lastWorkedAt"]),
      failingSince: isFailing ? readTime(entry["failingSince"]) : null,
      lastFailure: isFailing ? readText(entry["lastFailure"], 2000) : null,
    };

    // When the credentials were last checked, and what was found (#12949).
    const credentialsCheckedAt: string | null = readTime(
      entry["credentialsCheckedAt"],
    );

    if (credentialsCheckedAt) {
      status.credentialsCheckedAt = credentialsCheckedAt;

      const credentialsUnchecked: string | null = readText(
        entry["credentialsUnchecked"],
        2000,
      );

      if (credentialsUnchecked) {
        status.credentialsUnchecked = credentialsUnchecked;
      }

      // Refused only of a channel that fails.
      if (isFailing && entry["isCredentialsRefused"] === true) {
        status.isCredentialsRefused = true;
      }
    }

    channels.push(status);
  }

  return { channels: channels };
}
