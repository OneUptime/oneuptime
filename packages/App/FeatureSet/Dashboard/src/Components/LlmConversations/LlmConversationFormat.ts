import {
  formatReaderCount,
  formatReaderDollars,
  formatReaderFigure,
} from "Common/Types/DateLanguage";
import {
  getGlobalTranslator,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import {
  formatCompactDuration,
  formatDurationInUnit,
  formatMilliseconds,
} from "../../Utils/Milliseconds";

/*
 * How the AI pages write numbers: a latency, a cost, a token count, so the
 * rules are pinned by tests and every surface (the list, the replay, the
 * alert cards) writes "2.3 s" and "$0.0012" the same way.
 *
 * A latency is the Dashboard's duration, in the reader's language and
 * digits, in every unit ("850 ms", "۸۵۰ میلی‌ثانیه", "850 ملي ث"; "۲٫۳
 * ثانیه", "4 min 05 s"; issues #7418, #8348), its translator the page's
 * unless one is handed in. A cost, a token count and a share are in the
 * page's language too ("0,0012 $", "12,3k", "3,1 %" in German; #22160).
 */

/*
 * "850 ms", "2.3 s", "42 s", "4m 05s", "1h 02m". From a minute up, the
 * Dashboard's compact minutes and hours (formatCompactDuration, #8455): a
 * two-digit field is the reader's zero before the reader's digit ("۴ دقیقه
 * ۰۵ ثانیه").
 */
export function formatLlmDuration(
  ms: number,
  translator: Translator = getGlobalTranslator(),
): string {
  if (!Number.isFinite(ms) || ms <= 0) {
    return formatMilliseconds(translator, 0);
  }

  /*
   * Each unit is chosen from the value as it will be written, so a value
   * that rounds up reads in the next unit: 999.6 ms is "1.0 s", 9.96 s is
   * "10 s" and 59.6 s is "1m 00s" - never "1000 ms", "10.0 s" or "60 s".
   */
  if (Math.round(ms) < 1000) {
    return formatMilliseconds(translator, ms, { maximumFractionDigits: 0 });
  }

  const tenths: number = Math.round(ms / 100);

  if (tenths < 100) {
    return formatDurationInUnit(translator, tenths / 10, "second", {
      decimals: 1,
    });
  }

  const totalSeconds: number = Math.round(ms / 1000);

  if (totalSeconds < 60) {
    return formatDurationInUnit(translator, totalSeconds, "second", {
      decimals: 0,
      dropTrailingZeros: true,
    });
  }

  if (totalSeconds < 3600) {
    return formatCompactDuration(
      translator,
      {
        minutes: Math.floor(totalSeconds / 60),
        seconds: totalSeconds % 60,
      },
      { padsAfterTheFirst: true },
    );
  }

  const totalMinutes: number = Math.round(totalSeconds / 60);

  return formatCompactDuration(
    translator,
    {
      hours: Math.floor(totalMinutes / 60),
      minutes: totalMinutes % 60,
    },
    { padsAfterTheFirst: true },
  );
}

/*
 * "$0", "<$0.0001", "$0.0012", "$0.042", "$12.40", "$1,204.00". A single
 * call costs fractions of a cent, so small amounts keep their digits; a
 * total reads like money. As with durations, an amount that rounds up reads
 * the next way: $0.99996 is "$1.00", not "$1.000".
 */
export function formatLlmCost(usd: number): string {
  if (!Number.isFinite(usd) || usd <= 0) {
    return formatReaderDollars(0, { decimals: 0 });
  }

  if (usd < 0.0001) {
    return `<${formatReaderDollars(0.0001, { decimals: 4 })}`;
  }

  if (usd < 0.00995) {
    return formatReaderDollars(usd, { decimals: 4 });
  }

  if (usd < 0.9995) {
    return formatReaderDollars(usd, { decimals: 3 });
  }

  return formatReaderDollars(usd, {
    decimals: 2,
    english: `$${usd.toLocaleString("en-US", {
      minimumFractionDigits: 2,
      maximumFractionDigits: 2,
    })}`,
  });
}

// "12.3k": the figure as the page's language writes it, the scale as written.
function formatThousandsOrMillions(figure: number, scale: "k" | "M"): string {
  return `${formatReaderFigure(figure, {
    decimals: 1,
    dropTrailingZeros: true,
  })}${scale}`;
}

// "850", "12.3k", "124k", "4.5M", "150M".
export function formatLlmTokens(count: number): string {
  if (!Number.isFinite(count) || count <= 0) {
    return formatReaderCount(0);
  }

  if (Math.round(count) < 1000) {
    return formatReaderCount(Math.round(count));
  }

  // One decimal below 100k ("12.3k"), whole thousands above ("124k").
  if (count < 99_950) {
    return formatThousandsOrMillions(Math.round(count / 100) / 10, "k");
  }

  if (Math.round(count / 1000) < 1000) {
    return formatThousandsOrMillions(Math.round(count / 1000), "k");
  }

  if (count < 99_950_000) {
    return formatThousandsOrMillions(Math.round(count / 100_000) / 10, "M");
  }

  return formatThousandsOrMillions(Math.round(count / 1_000_000), "M");
}

// "1,204".
export function formatLlmCount(count: number): string {
  return formatReaderCount(Number.isFinite(count) ? Math.round(count) : 0);
}

// "3.1%" of a whole; "0%" when there is no whole.
export function formatLlmShare(part: number, whole: number): string {
  if (!Number.isFinite(part) || !Number.isFinite(whole) || whole <= 0) {
    return formatReaderFigure(0, { decimals: 0, isPercent: true });
  }

  const percent: number = (part / whole) * 100;

  if (percent > 0 && percent < 0.1) {
    return `<${formatReaderFigure(0.1, { decimals: 1, isPercent: true })}`;
  }

  return formatReaderFigure(
    percent >= 10 ? Math.round(percent) : Math.round(percent * 10) / 10,
    { decimals: 1, dropTrailingZeros: true, isPercent: true },
  );
}

// The replay clock: "0:07", "1:05", "1:02:09".
export function formatLlmClock(ms: number): string {
  const totalSeconds: number = Math.max(
    0,
    Math.floor((Number(ms) || 0) / 1000),
  );
  const hours: number = Math.floor(totalSeconds / 3600);
  const minutes: number = Math.floor((totalSeconds % 3600) / 60);
  const seconds: number = totalSeconds % 60;

  if (hours > 0) {
    return `${hours}:${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
  }

  return `${minutes}:${String(seconds).padStart(2, "0")}`;
}

/*
 * Text cut for a one-line preview, on a character boundary, with an
 * ellipsis when it was cut. Never splits a surrogate pair.
 */
export function truncateLlmText(text: string, length: number): string {
  const characters: Array<string> = Array.from(text || "");

  if (characters.length <= length) {
    return characters.join("");
  }

  return `${characters
    .slice(0, Math.max(0, length - 1))
    .join("")
    .trimEnd()}…`;
}

/*
 * Whitespace runs read as one space, for a one-line preview. A loop over at
 * most `limit` characters - never a regular expression over a value that can
 * be megabytes long (a tool's result, a pasted document).
 */
export function collapseLlmWhitespace(text: string, limit: number): string {
  let collapsed: string = "";
  let lastWasSpace: boolean = true;
  let read: number = 0;

  for (const character of text || "") {
    if (read >= limit) {
      break;
    }

    read++;

    const isSpace: boolean =
      character === " " ||
      character === "\n" ||
      character === "\t" ||
      character === "\r";

    if (isSpace) {
      if (!lastWasSpace) {
        collapsed += " ";
      }
      lastWasSpace = true;
      continue;
    }

    collapsed += character;
    lastWasSpace = false;
  }

  return collapsed.trimEnd();
}

/*
 * A tool call's arguments for one line: JSON written compactly
 * ({"city":"Paris"}), anything else as it is.
 */
export function compactLlmArguments(value: string): string {
  const trimmed: string = (value || "").trim();

  if (!trimmed) {
    return "";
  }

  if (trimmed.length > 20_000) {
    return trimmed;
  }

  try {
    return JSON.stringify(JSON.parse(trimmed));
  } catch {
    return trimmed;
  }
}

/*
 * Arguments or a result for a code block: JSON pretty-printed, anything
 * else as it is.
 */
export function prettyLlmJson(value: string): string {
  const trimmed: string = (value || "").trim();

  if (!trimmed || trimmed.length > 200_000) {
    return trimmed;
  }

  try {
    return JSON.stringify(JSON.parse(trimmed), null, 2);
  } catch {
    return trimmed;
  }
}
