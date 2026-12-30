import LlmObservabilityConnection from "Common/Models/DatabaseModels/LlmObservabilityConnection";
import { Gray500, Green, Red, Yellow } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import OneUptimeDate from "Common/Types/Date";
import {
  formatReaderCount,
  formatReaderFigure,
  getDateDisplayLanguage,
  getNumberLocale,
} from "Common/Types/DateLanguage";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import {
  PluralTemplate,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * How a connection is doing, from its last reads: off, waiting for its
 * first read, working, or not working - with the reason when it is not.
 * And what its last read brought in, in a few words.
 *
 * Labels are English translation keys; the table translates them. An
 * error is the server's own text, with secrets removed before it was
 * stored, and is shown as it is.
 */

export interface LlmConnectionHealth {
  key: "off" | "waiting" | "working" | "failing";
  label: string;
  color: Color;
  // A translation key, or the stored error itself for "failing".
  tooltip: string;
  tooltipIsError: boolean;
}

function toTime(value: Date | string | undefined): number | undefined {
  if (!value) {
    return undefined;
  }

  const time: number = OneUptimeDate.fromString(value).getTime();
  return Number.isFinite(time) ? time : undefined;
}

export function getLlmConnectionHealth(
  connection: LlmObservabilityConnection,
): LlmConnectionHealth {
  if (connection.isEnabled === false) {
    return {
      key: "off",
      label: translationKey("Off"),
      color: Gray500,
      tooltip: translationKey(
        "Turned off: it is not read until it is turned on.",
      ),
      tooltipIsError: false,
    };
  }

  const lastPulledAt: number | undefined = toTime(connection.lastPulledAt);
  const lastSuccessAt: number | undefined = toTime(
    connection.lastSuccessfulPullAt,
  );

  if (
    connection.lastError &&
    (lastSuccessAt === undefined ||
      (lastPulledAt !== undefined && lastPulledAt > lastSuccessAt))
  ) {
    return {
      key: "failing",
      label: translationKey("Not working"),
      color: Red,
      tooltip: connection.lastError,
      tooltipIsError: true,
    };
  }

  if (lastSuccessAt !== undefined) {
    return {
      key: "working",
      label: translationKey("Working"),
      color: Green,
      tooltip: translationKey("Its last read finished without a problem."),
      tooltipIsError: false,
    };
  }

  return {
    key: "waiting",
    label: translationKey("Waiting for the first read"),
    color: Yellow,
    tooltip: translationKey(
      "The first read starts within a minute of connecting, and can take a few minutes.",
    ),
    tooltipIsError: false,
  };
}

// A whole number of a read, in the page's language: "30", "1.204" in German.
function writeWhole(value: number): string {
  return formatReaderFigure(value, { decimals: 0 });
}

function readNumber(result: JSONObject, key: string): number | undefined {
  const value: JSONValue | undefined = result[key];
  return typeof value === "number" && Number.isFinite(value)
    ? value
    : undefined;
}

/*
 * What the last read brought in, as a translation template and its
 * values: "{{count}} new conversations" for a company AI tool, "{{cost}}
 * over {{days}} days" for a provider account. Undefined before the first
 * read, or when it brought nothing in.
 */
export function getLlmConnectionLastReadSummary(
  connection: LlmObservabilityConnection,
): LlmConnectionSummary | undefined {
  const result: JSONObject | undefined = connection.lastPullResult;

  if (!result || result["status"] === "failed") {
    return undefined;
  }

  if (result["kind"] === "conversations") {
    const turns: number = readNumber(result, "turnsImported") || 0;
    const conversations: number =
      readNumber(result, "conversationsImported") || 0;

    if (turns === 0) {
      return { template: translationKey("No new chats"), values: {} };
    }

    return {
      template: translationKey(
        "{{turns}} answers in {{conversations}} conversations",
      ),
      values: {
        turns: writeWhole(turns),
        conversations: writeWhole(conversations),
      },
    };
  }

  if (result["kind"] === "usage") {
    const days: number = readNumber(result, "days") || 0;
    const cost: number | undefined = readNumber(result, "costUsd");
    const tokens: number =
      (readNumber(result, "inputTokens") || 0) +
      (readNumber(result, "outputTokens") || 0);

    if (cost !== undefined && cost > 0) {
      return {
        template: translationKey("${{cost}} over the last {{days}} days"),
        // "12,345.67", "12.345,67" in German: the template has the dollar sign.
        values: {
          cost: cost.toLocaleString(getNumberLocale(getDateDisplayLanguage()), {
            minimumFractionDigits: 2,
            maximumFractionDigits: 2,
          }),
          days: writeWhole(days),
        },
      };
    }

    if (tokens > 0) {
      return {
        template: translationKey(
          "{{tokens}} tokens over the last {{days}} days",
        ),
        values: { tokens: formatReaderCount(tokens), days: writeWhole(days) },
      };
    }

    return getLlmConnectionNoUsageSummary(result);
  }

  return undefined;
}

/*
 * What a provider account's quiet last read means, instead of a bare "No
 * usage yet". A read after the first covers only the last few days, so it
 * says what the reads found overall (LlmConnectionPullRunner keeps it on the
 * result):
 *
 *   - "No Azure OpenAI or Foundry resource found": Azure listed none the
 *     app registration can see - a role in the wrong place, not a quiet
 *     subscription. Such a read fails since #12551 (the connection is not
 *     working, and says why); this is a result earlier releases stored,
 *     until the connection's next read;
 *   - "Last used Oct 28": usage was read before, none since;
 *   - "3 resources read, no usage since Oct 5" (Azure) or "No usage since
 *     Oct 5": every day since the first read was read, and none was used.
 *
 * A result from before reads kept this says "No usage yet", as it did.
 */
export const LLM_CONNECTION_NO_RESOURCES: string = translationKey(
  "No Azure OpenAI or Foundry resource found",
);
export const LLM_CONNECTION_LAST_USED: string =
  translationKey("Last used {{date}}");
export const LLM_CONNECTION_NO_USAGE_SINCE: string = translationKey(
  "No usage since {{date}}",
);
export const LLM_CONNECTION_RESOURCES_NO_USAGE_SINCE: PluralTemplate = {
  one: "{{count}} resource read, no usage since {{date}}",
  other: "{{count}} resources read, no usage since {{date}}",
};
export const LLM_CONNECTION_NO_USAGE_YET: string =
  translationKey("No usage yet");

/*
 * A UTC day as the reader's calendar writes it. A provider's day starts at
 * midnight UTC; written from its noon, it is the same date in every
 * timezone from UTC-12 to UTC+11, where its midnight would be the day
 * before in the Americas.
 */
export function formatLlmUsageDay(isoDay: string): string {
  const time: number = Date.parse(isoDay);

  if (!Number.isFinite(time)) {
    return "";
  }

  return OneUptimeDate.getDateAsCompactLocalString(
    new Date(time + 12 * 60 * 60 * 1000),
    { onlyShowDate: true },
  );
}

export interface LlmConnectionSummary {
  template: string;
  values: Record<string, string>;
  // A count-dependent sentence: shown with translatePlural.
  plural?: PluralTemplate | undefined;
  count?: number | undefined;
}

/*
 * A team's people, for a tool that counts them (Cursor): how many of its
 * members were active in the past 7 days, or how many members it has when
 * that could not be read. Undefined for a connection that does not count
 * them, before its first count, and after a failed read.
 */
export const LLM_CONNECTION_ACTIVE_MEMBERS: PluralTemplate = {
  one: "{{active}} of {{count}} member active in the last 7 days",
  other: "{{active}} of {{count}} members active in the last 7 days",
};
export const LLM_CONNECTION_MEMBERS: PluralTemplate = {
  one: "{{count}} member",
  other: "{{count}} members",
};

export function getLlmConnectionPeopleSummary(
  connection: LlmObservabilityConnection,
  /*
   * How the reader's language writes a number: the translator's
   * formatNumber, which writes the count beside it, so a big team reads
   * "1,031 of 1,248" - or "1.031 von 1.248" - and never "1031 of 1,248".
   */
  formatNumber: (value: number) => string = (value: number): string => {
    return value.toLocaleString("en-US");
  },
): LlmConnectionSummary | undefined {
  const result: JSONObject | undefined = connection.lastPullResult;

  if (!result || result["kind"] !== "usage") {
    return undefined;
  }

  const members: number | undefined = readNumber(result, "members");

  if (members === undefined) {
    return undefined;
  }

  const active: number | undefined = readNumber(result, "activeMembers");

  if (active !== undefined) {
    return {
      template: LLM_CONNECTION_ACTIVE_MEMBERS.other,
      values: { active: formatNumber(Math.min(active, members)) },
      plural: LLM_CONNECTION_ACTIVE_MEMBERS,
      count: members,
    };
  }

  return {
    template: LLM_CONNECTION_MEMBERS.other,
    values: {},
    plural: LLM_CONNECTION_MEMBERS,
    count: members,
  };
}

/*
 * A provider account whose reads are still catching up - a first read of a
 * busy Cursor team takes more than one run - says so under what it has
 * read, so a short history on Usage is not taken for all there is.
 */
export const LLM_CONNECTION_STILL_READING: string = translationKey(
  "Still reading earlier usage",
);

export function getLlmConnectionReadingNote(
  connection: LlmObservabilityConnection,
): string | undefined {
  const result: JSONObject | undefined = connection.lastPullResult;

  return result &&
    result["kind"] === "usage" &&
    result["status"] === "partial" &&
    connection.isEnabled !== false
    ? LLM_CONNECTION_STILL_READING
    : undefined;
}

export function getLlmConnectionNoUsageSummary(
  result: JSONObject,
): LlmConnectionSummary {
  const resources: number | undefined = readNumber(result, "resources");

  if (resources === 0) {
    return { template: LLM_CONNECTION_NO_RESOURCES, values: {} };
  }

  const newest: unknown = result["newestUsageDay"];

  if (typeof newest === "string" && formatLlmUsageDay(newest)) {
    return {
      template: LLM_CONNECTION_LAST_USED,
      values: { date: formatLlmUsageDay(newest) },
    };
  }

  const since: unknown = result["readSince"];

  if (typeof since === "string" && formatLlmUsageDay(since)) {
    if (resources !== undefined && resources > 0) {
      return {
        template: LLM_CONNECTION_RESOURCES_NO_USAGE_SINCE.other,
        values: { date: formatLlmUsageDay(since) },
        plural: LLM_CONNECTION_RESOURCES_NO_USAGE_SINCE,
        count: resources,
      };
    }

    return {
      template: LLM_CONNECTION_NO_USAGE_SINCE,
      values: { date: formatLlmUsageDay(since) },
    };
  }

  return { template: LLM_CONNECTION_NO_USAGE_YET, values: {} };
}
