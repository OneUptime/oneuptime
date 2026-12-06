import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * A SLACK OR MICROSOFT TEAMS CONNECTION, OR A RULE'S CHANNEL, THAT STOPPED
 * TAKING POSTS (#12939), AS ITS PAGE SAYS IT.
 *
 * The posts write it down (WorkspaceBrokenState): since when, and what the
 * workspace said - "token_revoked" for a connection, "#incidents:
 * is_archived" for a rule's channel. The project's Slack or Microsoft Teams
 * card says it, with Connect Again, and so does each rule's row. The next
 * post that goes out clears it, and so does connecting again.
 *
 * React-free, so the pages and the tests read the same words.
 */

export const WORKSPACE_BROKEN_WORDS: Readonly<{
  notWorking: string;
  notWorkingSince: string;
  notWorkingSinceWithReason: string;
  connectionNotWorking: string;
  ruleChannelNotWorking: string;
  connectAgain: string;
}> = {
  notWorking: translationKey("Not working"),
  notWorkingSince: translationKey("Not working since {{time}}"),
  notWorkingSinceWithReason: translationKey(
    "Not working since {{time}}: {{workspace}} said {{reason}}",
  ),
  connectionNotWorking: translationKey(
    "{{workspace}} refuses OneUptime's posts, so the messages your notification rules post there don't arrive. Connect {{workspace}} again: your notification rules are kept, and post again once it is connected.",
  ),
  ruleChannelNotWorking: translationKey(
    "{{workspace}} refuses this rule's posts to its channel. Unarchive the channel, add the OneUptime app to it again, or pick another channel: the next post that goes out clears this.",
  ),
  connectAgain: translationKey("Connect Again"),
};
