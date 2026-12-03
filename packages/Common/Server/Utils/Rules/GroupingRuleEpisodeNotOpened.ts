import { isEmptyErrorPhrase } from "../../../Types/Exception/ErrorMessageRule";
import Exception from "../../../Types/Exception/Exception";
import { MarkdownText, mdText } from "../../../Utils/Markdown/FeedMarkdown";

/*
 * WHAT AN INCIDENT'S OR ALERT'S FEED SAYS WHEN ITS GROUPING RULE COULD NOT
 * OPEN AN EPISODE FOR IT (#12125).
 *
 * A grouping rule opens its episode with the first incident (or alert) of a
 * group. When that failed, the engines (IncidentGroupingEngineService,
 * AlertGroupingEngineService) only logged it: the record stayed in no
 * episode, the episode's number was used, and nothing anyone could see said
 * so - a rule whose description template held a long description opened no
 * episode at all, and the rule, the alert and its feed all looked as if
 * nothing had gone wrong. Now the record's feed says so: which rule, that
 * the record is in no episode and what to do about it, and why, when
 * OneUptime's own words say why. Kept to the dashboard, as a video call
 * that could not be started is (EventVideoCall.announceFailure): it is
 * about the project's setup, not about the incident.
 */

/*
 * Why, when the failure has no words of OneUptime's - a database's or a
 * network's, which say nothing the reader can act on and can name
 * OneUptime's own tables.
 */
export const EPISODE_NOT_OPENED_UNEXPLAINED_REASON: string =
  "OneUptime could not save the episode.";

type GetEpisodeNotOpenedReasonFunction = (error: unknown) => string;

/*
 * Why the episode was not opened: the message of a OneUptime exception,
 * which is written for the people who read it, unless it is one of the
 * phrases that say only that something failed (isEmptyErrorPhrase).
 */
export const getEpisodeNotOpenedReason: GetEpisodeNotOpenedReasonFunction = (
  error: unknown,
): string => {
  if (error instanceof Exception && !isEmptyErrorPhrase(error.message)) {
    return error.message.trim();
  }

  return EPISODE_NOT_OPENED_UNEXPLAINED_REASON;
};

type GetEpisodeNotOpenedFeedMarkdownFunction = (data: {
  // "incident" or "alert", as the sentence names the record.
  recordNoun: string;
  ruleName: string | undefined;
  error: unknown;
}) => string;

/*
 * The entry: the rule, by name, as text - it is the project's own, typed on
 * a form - then why. A sentence of its own each, so the feed shows the
 * reason on a line of its own.
 */
export const getEpisodeNotOpenedFeedMarkdown: GetEpisodeNotOpenedFeedMarkdownFunction =
  (data: {
    recordNoun: string;
    ruleName: string | undefined;
    error: unknown;
  }): string => {
    const rule: MarkdownText = data.ruleName?.trim()
      ? mdText`The **${data.ruleName.trim()}** grouping rule`
      : mdText`A grouping rule`;

    return mdText`⚠️ ${rule} matched this ${data.recordNoun} but could not open an episode for it, so the ${data.recordNoun} is in no episode. You can add it to one from the ${data.recordNoun}s list.

${getEpisodeNotOpenedReason(data.error)}`.toString();
  };
