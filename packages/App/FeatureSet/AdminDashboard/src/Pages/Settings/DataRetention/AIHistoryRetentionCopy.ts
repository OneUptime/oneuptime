import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * HOW LONG THIS SERVER KEEPS ONEUPTIME AI'S HISTORY (issue #12205, Types/
 * Retention/LogRetention), the words of Admin Dashboard > Settings > Data
 * Retention's "AI History" card: a length picked from its choices, or
 * Forever - empty, which keeps all of it. A server starts at 90 days. Every
 * day the purge by age deletes the Code tasks, investigations and chats
 * older than that, with every step AI took in them, except what is still
 * going, a task with a newer turn, an open pull request or a fix still
 * checked in production, and a chat someone wrote in since
 * (Server/Utils/Retention/AIHistoryRetention). Drawn
 * only where billing is off: OneUptime Cloud keeps AI history for 90 days,
 * whatever this says.
 *
 * Kept free of React so the card and its tests read these exact strings.
 * Every string is a whole sentence or a whole name, wrapped in
 * translationKey() so AdminOwnPagesStringsLocales finds it, and worded in
 * each of the Admin Dashboard's locale files. The picks are the log card's
 * (LogRetentionCopy): Forever, then the lengths as the page words them.
 */

export const AI_HISTORY_RETENTION_CARD_TEST_ID: string = "ai-history-retention";

export const AIHistoryRetentionCopy: {
  title: string;
  description: string;
  editButton: string;
  aiHistoryTitle: string;
  aiHistoryDescription: string;
} = {
  title: translationKey("AI History"),
  description: translationKey(
    "How long this server keeps what OneUptime AI did for its projects. Older history is deleted every day and can't be brought back.",
  ),
  editButton: translationKey("Edit AI History Retention"),
  aiHistoryTitle: translationKey("Tasks, Investigations and Chats"),
  aiHistoryDescription: translationKey(
    "Code tasks, incident and alert investigations and chats with AI, with every step AI took. What is still going stays, and so does a task whose pull request is open.",
  ),
};

export default AIHistoryRetentionCopy;
