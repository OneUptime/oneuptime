/*
 * JSON WHOSE END IS MISSING.
 *
 * A client that cuts a long text off does not look at what is in it: Gemini
 * CLI does so at 10,000 characters, an OpenTelemetry SDK at its limit for an
 * attribute. What stands before the cut can still be read. The server reads
 * it by the same rules (llm_calls/cut_off_json.rs in ou-telemetry).
 */

/*
 * How the mark opens that Gemini CLI leaves where it cut a text off, with the
 * length the text had: ...[TRUNCATED: original length 52133].
 */
const MARK: string = "[TRUNCATED";

// The escape of the first half of a character: the second half is one of its own.
const FIRST_HALF: RegExp = /^\\u[dD][89abAB]/;

// What a number is made of, or the dots a client writes where it cut.
const OF_A_NUMBER: RegExp = /^[-+.eE0-9…]*$/;

const OPENS_A_LIST_OR_OBJECT: RegExp = /^[[{]/;
const OPENS_JSON: RegExp = /^[[{"]/;

function beforeTheMark(text: string): string | null {
  const at: number = text.lastIndexOf(MARK);

  if (at < 0 || text.indexOf("]", at) !== text.length - 1) {
    return null;
  }

  const before: string = text.slice(0, at);

  return before.endsWith("...") ? before.slice(0, -3) : before;
}

// How long the escape is that starts at `at`; null when its end is missing.
function escapeLength(json: string, at: number): number | null {
  const escape: string = json.slice(at, at + 12);
  let length: number = 2;

  if (escape[1] === "u") {
    const isHalf: boolean =
      FIRST_HALF.test(escape) && "\\u".startsWith(escape.slice(6, 8));
    length = isHalf ? 12 : 6;
  }

  return escape.length < length ? null : length;
}

/*
 * Where the text ends whose opening quote stands before `from`: at its closing
 * quote, or where it was cut off. An escape that was cut off is no part of it.
 */
function endOfText(json: string, from: number): number {
  let at: number = from;

  while (at < json.length && json[at] !== '"') {
    const length: number | null =
      json[at] === "\\" ? escapeLength(json, at) : 1;

    if (length === null) {
      break;
    }

    at += length;
  }

  return at;
}

/*
 * Whether a number, true, false or null can start as `rest` does, or `rest` is
 * the dots a client writes where it cut.
 */
function mayGoOn(rest: string): boolean {
  return (
    OF_A_NUMBER.test(rest) ||
    ["true", "false", "null"].some((word: string): boolean => {
      return word.startsWith(rest);
    })
  );
}

function isJson(text: string): boolean {
  try {
    JSON.parse(text);
    return true;
  } catch {
    return false;
  }
}

/*
 * The list, the object or the text in quotes that `json` begins, closed where
 * it stops. A text in it keeps what there is of it; half a name, or a name
 * without its value, is left out. Null when it begins none of them: "[BUG] It
 * is slow" does not.
 */
function closed(json: string): string | null {
  // What closes each list and object that is open, the innermost first.
  const open: Array<string> = [];
  let at: number = 0;
  // Up to where it can be read.
  let wholeTo: number = 0;
  // Whether a text there is a value, and not the name of one.
  let isValue: boolean = true;

  while (at < json.length) {
    const from: number = at;
    const character: string = json[at] as string;
    at++;

    switch (character) {
      case " ":
      case "\n":
      case "\r":
      case "\t":
        break;
      case "[":
      case "{":
        open.unshift(character === "[" ? "]" : "}");
        isValue = character === "[";
        wholeTo = at;
        break;
      case "]":
      case "}":
        if (open.shift() !== character || open.length === 0) {
          return null;
        }
        wholeTo = at;
        break;
      case ",":
        isValue = open[0] === "]";
        break;
      case ":":
        isValue = true;
        break;
      case '"': {
        const end: number = endOfText(json, at);

        if (json[end] !== '"') {
          const kept: string = isValue
            ? `${json.slice(0, end)}"`
            : json.slice(0, wholeTo);
          return kept + open.join("");
        }

        // More stands after a text of its own: a quote only opens what was said.
        if (open.length === 0) {
          return null;
        }

        at = end + 1;
        wholeTo = isValue ? at : wholeTo;
        break;
      }
      default: {
        const length: number = json.slice(from).search(/[,\]} \n\r\t]/);

        if (length < 0) {
          return mayGoOn(json.slice(from))
            ? json.slice(0, wholeTo) + open.join("")
            : null;
        }

        at = from + length;

        if (!isValue || !isJson(json.slice(from, at))) {
          return null;
        }

        wholeTo = at;
      }
    }
  }

  return json.slice(0, wholeTo) + open.join("");
}

/*
 * What there is of a text whose end was cut off: the list, the object or the
 * text in quotes it begins, or the text before the mark. Undefined when nothing
 * says that it was cut off.
 */
export function readCutOffJson(text: string): unknown {
  const trimmed: string = text.trim();
  const marked: string | null = beforeTheMark(trimmed);
  // Without a mark, numbers in brackets can be all there was: "[1, 2".
  const canBeJson: boolean =
    marked === null
      ? OPENS_A_LIST_OR_OBJECT.test(trimmed) && trimmed.includes('"')
      : OPENS_JSON.test(marked);
  const json: string | null = canBeJson ? closed(marked ?? trimmed) : null;

  if (json !== null) {
    try {
      return JSON.parse(json);
    } catch {
      // It is the text it looks like.
    }
  }

  return marked ?? undefined;
}
