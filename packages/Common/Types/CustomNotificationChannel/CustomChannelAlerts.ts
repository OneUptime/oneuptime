import CustomChannelHealthUtil, {
  CustomChannelHealthFact,
  CustomChannelHealthState,
} from "./CustomChannelHealth";

/*
 * TELLING MASTER ADMINS WHEN A CUSTOM CHANNEL STOPS DELIVERING PAGES (#12943).
 *
 * One of the Outage Notifications' subjects (Types/ServerSending/
 * ServerAlerts): failing while a channel that is on fails
 * (CustomChannelHealth), and working again once none does and one has
 * delivered. Nothing to say while no channel is on, or none has delivered
 * or failed since its URL was saved: what was last told stands.
 *
 * The words name the channel and why, in OneUptime's words ("HTTP 503"),
 * never its URL: the message also goes to a number and an address that are
 * nobody's in particular.
 *
 * Kept apart from ServerAlerts, which reads it, so neither imports the
 * other's rules. Pure.
 */

/*
 * The custom channels that are on, as the Outage Notifications job read
 * them (CustomChannelHealthReader). Null or left out when they were not
 * read, or while custom channels are not active.
 */
export interface ServerAlertCustomChannelsSignal {
  channels: Array<CustomChannelHealthFact>;
}

// The failing channels a message names; the rest are counted.
const CHANNELS_NAMED: number = 2;

const SEE_THEM: string =
  "See them in the Admin Dashboard, under Settings > Custom Channels.";

export default class CustomChannelAlerts {
  // Failing (true), working (false), or nothing to say (null).
  public static isFailing(
    signal: ServerAlertCustomChannelsSignal | null | undefined,
  ): boolean | null {
    if (!signal) {
      return null;
    }

    if (CustomChannelHealthUtil.getFailing(signal.channels).length > 0) {
      return true;
    }

    return signal.channels.some((channel: CustomChannelHealthFact): boolean => {
      return channel.state === CustomChannelHealthState.Working;
    })
      ? false
      : null;
  }

  // The message's words: a title and a sentence or two, short enough for an SMS.
  public static getText(data: {
    isFailing: boolean;
    server: string;
    signal: ServerAlertCustomChannelsSignal | null | undefined;
  }): { title: string; body: string } {
    const server: string = data.server;

    if (!data.isFailing) {
      return {
        title: `Custom channels of ${server} deliver pages again`,
        body: `Custom channels of ${server} deliver pages again: none is failing.`,
      };
    }

    const failing: Array<CustomChannelHealthFact> =
      CustomChannelHealthUtil.getFailing(data.signal?.channels);

    if (failing.length <= 1) {
      const channel: CustomChannelHealthFact | undefined = failing[0];
      const name: string = channel?.name || "A custom channel";
      const why: string = channel?.reason ? ` (${channel.reason})` : "";
      const reach: string = channel?.pagesEveryone
        ? "It pages everyone, so on-call pages may not reach people."
        : "Pages through it do not arrive.";

      return {
        title: `Custom channel ${name} of ${server} stopped delivering pages`,
        body: `Custom channel ${name} of ${server} stopped delivering pages${why}. ${reach} See it in the Admin Dashboard, under Settings > Custom Channels.`,
      };
    }

    const named: Array<string> = failing
      .slice(0, CHANNELS_NAMED)
      .map((channel: CustomChannelHealthFact): string => {
        return channel.reason
          ? `${channel.name} (${channel.reason})`
          : channel.name;
      });
    const more: number = failing.length - named.length;
    const names: string =
      more > 0
        ? `${named.join(", ")} and ${more} more`
        : `${named.slice(0, -1).join(", ")} and ${named[named.length - 1]}`;

    return {
      title: `${failing.length} custom channels of ${server} stopped delivering pages`,
      body: `${failing.length} custom channels of ${server} stopped delivering pages: ${names}. ${SEE_THEM}`,
    };
  }
}
