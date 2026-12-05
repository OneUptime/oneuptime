import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../Utils/Markdown/FeedMarkdown";

/*
 * WHAT A MONITOR'S STATUS CHANGE SAYS: in its feed, and in Slack, Microsoft
 * Teams and Mattermost.
 *
 * One status change reads as it always has, in the monitor's feed and in
 * every channel that hears of it (ofOne):
 *
 *   🔴 Changed Monitor **[API](…) State** to **Offline**
 *
 * Several monitors put in one status by one change - a maintenance event
 * starting on 2,000 of them, an incident declared on them - are said in one
 * message in each channel that hears of more than one of them (ofMany,
 * #12330), naming the first MONITORS_NAMED and counting the rest:
 *
 *   ➡️ Changed the State of **2000 Monitors** to **Under Maintenance**:
 *   - [API](…)
 *   - [Web](…)
 *   …
 *   _And 1980 more._
 *
 * Both start the way a feed entry written to follow a name starts, so the
 * name of whoever made the change leads them in a channel: "🔴 Ana changed
 * Monitor API State to Offline" (FeedLead).
 */

// What a status change of one monitor is said with.
export interface MonitorStatusChangeText {
  // The monitor's name: placed as text.
  monitorName: string | null;
  // The monitor's page in the Dashboard.
  monitorLink: string;
  // The status's name: placed as text.
  stateName: string;
  // 🟢 operational, 🔴 offline, ➡️ any other (getStateEmoji).
  stateEmoji: string;
}

export default class MonitorStatusChangeMessage {
  /*
   * How many monitors a message about several names: the rest it counts.
   * Twenty links fit Slack's 3,000 characters a section, Teams's card and
   * a phone's screen; a channel that wants the others has the Dashboard.
   */
  public static readonly MONITORS_NAMED: number = 20;

  // The emoji a status change opens with: green for up, red for offline.
  public static getStateEmoji(
    status:
      | {
          isOperationalState?: boolean | undefined;
          isOfflineState?: boolean | undefined;
        }
      | null
      | undefined,
  ): string {
    if (status?.isOperationalState) {
      return "🟢";
    }

    if (status?.isOfflineState) {
      return "🔴";
    }

    return "➡️";
  }

  // One monitor's status change: its feed item, and its message in a channel.
  public static ofOne(text: MonitorStatusChangeText): string {
    return mdText`${text.stateEmoji} Changed Monitor **[${text.monitorName}](${text.monitorLink}) State** to **${text.stateName}**`.toString();
  }

  /*
   * The status changes of several monitors that one change put in one
   * status, as one channel hears of them: in the order they were made. One
   * is said as ofOne says it, so a channel that hears of one monitor alone
   * reads what it always read.
   */
  public static ofMany(texts: Array<MonitorStatusChangeText>): string {
    const first: MonitorStatusChangeText | undefined = texts[0];

    if (!first) {
      return "";
    }

    if (texts.length === 1) {
      return this.ofOne(first);
    }

    const named: Array<MonitorStatusChangeText> = texts.slice(
      0,
      this.MONITORS_NAMED,
    );

    const links: Array<MarkdownText> = named.map(
      (text: MonitorStatusChangeText): MarkdownText => {
        return FeedMarkdown.link(text.monitorName, text.monitorLink);
      },
    );

    let markdown: string =
      mdText`${first.stateEmoji} Changed the State of **${texts.length} Monitors** to **${first.stateName}**:\n${FeedMarkdown.bulletList(links)}`.toString();

    const notNamed: number = texts.length - named.length;

    if (notNamed > 0) {
      markdown += mdText`\n\n_And ${notNamed} more._`.toString();
    }

    return markdown;
  }
}
