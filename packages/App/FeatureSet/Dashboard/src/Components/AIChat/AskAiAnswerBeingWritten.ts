import AIConversationMessage from "Common/Models/DatabaseModels/AIConversationMessage";
import AIChatMessageStatus, {
  AIChatMessageStatusHelper,
} from "Common/Types/AI/AIChatMessageStatus";

/*
 * WHAT ASK AI READS AGAIN WHILE AN ANSWER IS BEING WRITTEN (#12440).
 *
 * While an answer is written, the thread is read again every couple of
 * seconds and whenever its run moves on. Each of those reads used to be the
 * last 50 messages in full - every answer's text, citations, charts and
 * actions - for a change in one of them. Now a read in the background asks
 * only for the messages from the oldest one still going on (written, or
 * waiting for an approval) onwards, and lays them over the rest of the
 * thread as it was last read. Opening a conversation, sending, approving
 * and stopping still read it whole.
 */

// When a message was written, as a time; null for one that does not say.
export function getMessageTime(message: AIConversationMessage): number | null {
  const createdAt: unknown = message.createdAt;

  if (!createdAt) {
    return null;
  }

  const time: number = new Date(createdAt as string | Date).getTime();

  return Number.isFinite(time) ? time : null;
}

/*
 * When the oldest message still going on was written: a read in the
 * background asks for it and every message after it. Null when none is
 * going on, or when one does not say when it was written - then the read
 * is whole, as it always was.
 */
export function getOldestActiveMessageTime(
  messages: Array<AIConversationMessage>,
): Date | null {
  let oldest: number | null = null;

  for (const message of messages) {
    if (
      !message.status ||
      !AIChatMessageStatusHelper.isActiveStatus(message.status)
    ) {
      continue;
    }

    const time: number | null = getMessageTime(message);

    if (time === null) {
      return null;
    }

    if (oldest === null || time < oldest) {
      oldest = time;
    }
  }

  return oldest === null ? null : new Date(oldest);
}

// The run writing the answer: the one whose news Ask AI listens for.
export function getRunBeingWritten(
  messages: Array<AIConversationMessage>,
): string | null {
  for (const message of messages) {
    if (
      (message.status === AIChatMessageStatus.InProgress ||
        message.status === AIChatMessageStatus.Pending) &&
      message.aiRunId
    ) {
      return message.aiRunId.toString();
    }
  }

  return null;
}

/*
 * The thread after a read of its newest messages (`newestFirst`, as the
 * server answers, from `since` on): the messages held from before `since`,
 * then what the read found, in the order they were written. A message the
 * read found is the read's, wherever it was held; one held from `since` on
 * that the read did not find is gone.
 */
export function layNewestMessagesOver(data: {
  held: Array<AIConversationMessage>;
  since: Date;
  newestFirst: Array<AIConversationMessage>;
}): Array<AIConversationMessage> {
  const read: Array<AIConversationMessage> = [...data.newestFirst].reverse();
  const readIds: Set<string> = new Set<string>(
    read.map((message: AIConversationMessage): string => {
      return message.id?.toString() || "";
    }),
  );
  const since: number = data.since.getTime();

  const kept: Array<AIConversationMessage> = data.held.filter(
    (message: AIConversationMessage): boolean => {
      if (readIds.has(message.id?.toString() || "")) {
        return false;
      }

      // One that does not say when it was written is kept: never lose one.
      const time: number | null = getMessageTime(message);

      return time === null || time < since;
    },
  );

  // Stable: messages written at the same moment keep the order they came in.
  return [...kept, ...read].sort(
    (a: AIConversationMessage, b: AIConversationMessage): number => {
      return (getMessageTime(a) || 0) - (getMessageTime(b) || 0);
    },
  );
}
