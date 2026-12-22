/*
 * WHAT A RECORD'S OWN CHANNEL SAYS IN ITS TOPIC (#13788).
 *
 * Somebody who joins an incident's channel partway through - a responder
 * paged later, a manager, support - sees its header before anything else:
 * the channel's name (inc-42) and its topic. The topic answers what they
 * would otherwise scroll back or open OneUptime for: how bad it is, where it
 * stands, who leads it and what it is about, in one line:
 *
 *   Critical Incident · Acknowledged · Incident Commander: Jane Doe · Payment API latency spike
 *
 * Its parts, in that order, each left out when the record has none: the
 * severity, the current state, who holds the project's primary incident
 * role (its Incident Commander, by the name the project gives the role)
 * and the title. The parts that change while people work come first, so a
 * header that shows only the start of the topic still shows them, and only
 * the title is shortened when the line is too long for the workspace.
 *
 * Plain text: Slack does not read formatting in a topic, and a person's
 * name is said as the record's other channel lines say it (FeedPersonName),
 * never as a mention, so a topic changed at every state change notifies
 * nobody. Each workspace escapes the line as it stores text (format), and
 * the line is fitted to the workspace's limit as escaped.
 */

// What the topic says: the parts, read from the record as it is now.
export interface WorkspaceChannelTopicFacts {
  severityName?: string | undefined;
  stateName?: string | undefined;
  /*
   * The primary incident role and who holds it: "Incident Commander" and
   * "Jane Doe". Said only when both are known.
   */
  leadRoleName?: string | undefined;
  leadName?: string | undefined;
  title?: string | undefined;
}

// How a workspace stores a topic.
export interface WorkspaceChannelTopicFormat {
  // The most characters the workspace takes, counted as it stores them.
  maxLength: number;
  /*
   * The topic as the workspace stores it: escaped where the workspace reads
   * markup or mentions in a topic, so it shows as written and notifies
   * nobody. Escaping adds characters, never takes any away.
   */
  escape: (text: string) => string;
}

// Plain text, as most workspaces store it: nothing to escape.
export const PLAIN_TOPIC_TEXT: (text: string) => string = (
  text: string,
): string => {
  return text;
};

// Any run of spaces, tabs and line breaks: a topic is one line.
const WHITESPACE_RUN: RegExp = /\s+/g;

export default class WorkspaceChannelTopicText {
  // Between the parts: a middle dot, which no workspace reads as markup.
  public static readonly SEPARATOR: string = " · ";

  // Where a part was cut short.
  public static readonly ELLIPSIS: string = "…";

  /*
   * The topic for the record's facts, as the workspace stores it, no longer
   * than its limit. Empty when the record has none of the parts: a channel
   * whose topic would say nothing is left as it is.
   */
  public static getTopic(data: {
    facts: WorkspaceChannelTopicFacts;
    format: WorkspaceChannelTopicFormat;
  }): string {
    const status: string = WorkspaceChannelTopicText.getStatusParts(
      data.facts,
    ).join(WorkspaceChannelTopicText.SEPARATOR);
    const title: string = WorkspaceChannelTopicText.oneLine(data.facts.title);
    const format: WorkspaceChannelTopicFormat = data.format;
    const maxLength: number = Math.max(0, Math.floor(format.maxLength));

    const whole: string = [status, title]
      .filter((part: string): boolean => {
        return part.length > 0;
      })
      .join(WorkspaceChannelTopicText.SEPARATOR);

    if (!whole) {
      return "";
    }

    if (
      WorkspaceChannelTopicText.escapeLine(whole, format).length <= maxLength
    ) {
      return WorkspaceChannelTopicText.escapeLine(whole, format);
    }

    /*
     * Too long: the status stays whole and the title is shortened, as long
     * as some of it still fits after the status.
     */
    if (title) {
      const head: string = status
        ? status + WorkspaceChannelTopicText.SEPARATOR
        : "";

      const shortTitle: string = WorkspaceChannelTopicText.getLongestPrefix(
        title,
        (prefix: string): boolean => {
          return (
            WorkspaceChannelTopicText.escapeLine(
              head + prefix + WorkspaceChannelTopicText.ELLIPSIS,
              format,
            ).length <= maxLength
          );
        },
      );

      if (shortTitle) {
        return WorkspaceChannelTopicText.escapeLine(
          head + shortTitle + WorkspaceChannelTopicText.ELLIPSIS,
          format,
        );
      }
    }

    // Not even that: the line itself is cut where it no longer fits.
    const shortLine: string = WorkspaceChannelTopicText.getLongestPrefix(
      whole,
      (prefix: string): boolean => {
        return (
          WorkspaceChannelTopicText.escapeLine(
            prefix + WorkspaceChannelTopicText.ELLIPSIS,
            format,
          ).length <= maxLength
        );
      },
    );

    // An ellipsis alone says nothing.
    if (!shortLine) {
      return "";
    }

    return WorkspaceChannelTopicText.escapeLine(
      shortLine + WorkspaceChannelTopicText.ELLIPSIS,
      format,
    );
  }

  /*
   * The parts before the title - severity, state, and who leads - each on
   * one line, without the ones the record does not have.
   */
  public static getStatusParts(
    facts: WorkspaceChannelTopicFacts,
  ): Array<string> {
    const parts: Array<string> = [];
    const severity: string = WorkspaceChannelTopicText.oneLine(
      facts.severityName,
    );
    const state: string = WorkspaceChannelTopicText.oneLine(facts.stateName);
    const leadRoleName: string = WorkspaceChannelTopicText.oneLine(
      facts.leadRoleName,
    );
    const leadName: string = WorkspaceChannelTopicText.oneLine(facts.leadName);

    if (severity) {
      parts.push(severity);
    }

    if (state) {
      parts.push(state);
    }

    if (leadRoleName && leadName) {
      parts.push(`${leadRoleName}: ${leadName}`);
    }

    return parts;
  }

  // Text on one line: line breaks and runs of spaces become one space.
  public static oneLine(text: string | null | undefined): string {
    if (typeof text !== "string") {
      return "";
    }

    return text.replace(WHITESPACE_RUN, " ").trim();
  }

  // The line as the workspace stores it.
  private static escapeLine(
    line: string,
    format: WorkspaceChannelTopicFormat,
  ): string {
    return format.escape(line);
  }

  /*
   * The longest start of `text` that `fits`, ending in no space, cut
   * between characters as people read them: never through an emoji or
   * another character JavaScript stores in two halves. Empty when not even
   * one character fits. `fits` is asked of longer starts only while a
   * shorter one fitted: what a start escapes to only grows as it does.
   */
  private static getLongestPrefix(
    text: string,
    fits: (prefix: string) => boolean,
  ): string {
    const characters: Array<string> = Array.from(text);
    let low: number = 0;
    let high: number = characters.length;

    while (low < high) {
      const middle: number = Math.ceil((low + high) / 2);

      if (fits(characters.slice(0, middle).join("").trimEnd())) {
        low = middle;
      } else {
        high = middle - 1;
      }
    }

    return characters.slice(0, low).join("").trimEnd();
  }
}
