import { JSONObject, JSONValue } from "Common/Types/JSON";
import {
  formatFeedTimeAgo,
  getFeedClock,
} from "Common/UI/Components/Feed/FeedTime";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

/*
 * The threats of a log source, or the alerts of a connected product, that
 * wait to open their security cases (#17771): more came at once than one
 * read opens cases for. The server writes them into the result of the last
 * read (rust/crates/ou-domain-platform/src/security_threats_waiting.rs).
 */
export interface ThreatsWaiting {
  count: number;
  // When the first of them came.
  since: Date;
  // The less severe that found no place among them, and open no case.
  leftOut: number;
}

// Read from a source's lastScanResult or a connection's lastPollResult: null while none waits.
export function readThreatsWaiting(
  result: JSONObject | undefined,
): ThreatsWaiting | null {
  const waiting: JSONValue | undefined = result?.["waitingForCase"];

  if (!waiting || typeof waiting !== "object" || Array.isArray(waiting)) {
    return null;
  }

  const { count, since, leftOut } = waiting as JSONObject;
  const first: Date = new Date(String(since));

  if (
    typeof count !== "number" ||
    !(count > 0) ||
    Number.isNaN(first.getTime())
  ) {
    return null;
  }

  return {
    count,
    since: first,
    leftOut: typeof leftOut === "number" && leftOut > 0 ? leftOut : 0,
  };
}

/*
 * What a page says of them, a sentence each: how many wait and since when,
 * always first; which go first; and how many open no case at all.
 */
export function describeThreatsWaiting(data: {
  waiting: ThreatsWaiting;
  translator: Translator;
}): Array<string> {
  const { waiting, translator } = data;

  const sentences: Array<string> = [
    translator.translatePlural(
      {
        one: "{{count}} threat waits to open its case. It came {{time}}.",
        other:
          "{{count}} threats wait to open their cases. The first came {{time}}.",
      },
      waiting.count,
      {
        time:
          formatFeedTimeAgo(
            waiting.since,
            getFeedClock({ language: translator.language }),
          ) || "",
      },
    ),
  ];

  if (waiting.count > 1) {
    sentences.push(
      translator.translateText(
        "OneUptime opens them minute by minute, the most severe first.",
      ) || "",
    );
  }

  if (waiting.leftOut > 0) {
    sentences.push(
      translator.translatePlural(
        {
          one: "{{count}} less severe threat opens no case, because too many wait. It is kept as an event only.",
          other:
            "{{count}} less severe threats open no case, because too many wait. They are kept as events only.",
        },
        waiting.leftOut,
      ),
    );
  }

  return sentences;
}
