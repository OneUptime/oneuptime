/*
 * THE STRINGS A RUST SOURCE WRITES (#15073).
 *
 * The sentences report counts a sentence as spelled when code writes it
 * whole as a literal (UnspelledSentences.ts), and the server's code is Rust.
 * Common/UI/esbuild-locale-areas.js's getSourceLiterals reads TypeScript:
 * it ends a string at the end of its line, and takes a quote for a string's
 * start. Rust is not read so. A lifetime (`&'static str`) opened a string
 * that ran to the end of its line, so the reader missed the literal after
 * it; and a Rust string runs over lines, so the words a prompt quotes on
 * its later lines ('TL;DR') were read as literals of their own.
 *
 * This reads Rust as its lexer does, for the strings alone: comments are
 * skipped, nested ones too; a string may run over lines, and a backslash
 * at the end of a line drops the line break and the indentation after it;
 * raw strings (`r"..."`, `r#"..."#`) keep their text as written, up to the
 * quote and as many hashes as opened them; byte and C strings (`b"..."`,
 * `c"..."`, `br"..."`, `cr"..."`) are read as strings; and a quote that
 * opens a character (`'a'`, `'\n'`, `'"'`) is told apart from one that
 * opens a lifetime or a label (`'a`, `'static`, `'outer:`).
 */

// The characters the reading turns on, as character codes: it reads a whole server's code.
const DOUBLE_QUOTE: number = 0x22;
const SINGLE_QUOTE: number = 0x27;
const SLASH: number = 0x2f;
const ASTERISK: number = 0x2a;
const BACKSLASH: number = 0x5c;
const LINE_FEED: number = 0x0a;
const CARRIAGE_RETURN: number = 0x0d;
const SPACE: number = 0x20;
const TAB: number = 0x09;
const UNDERSCORE: number = 0x5f;

// A letter or "_", which a name starts with.
const isNameStart: (code: number) => boolean = (code: number): boolean => {
  return (
    (code >= 0x61 && code <= 0x7a) ||
    (code >= 0x41 && code <= 0x5a) ||
    code === UNDERSCORE
  );
};

// A letter, a digit or "_", which a name goes on with.
const isNamePart: (code: number) => boolean = (code: number): boolean => {
  return isNameStart(code) || (code >= 0x30 && code <= 0x39);
};

// What a backslash at the end of a line drops after the line break.
const isContinuationWhitespace: (code: number) => boolean = (
  code: number,
): boolean => {
  return (
    code === SPACE ||
    code === TAB ||
    code === LINE_FEED ||
    code === CARRIAGE_RETURN
  );
};

// The prefixes a string may have: byte, C and raw, and raw byte and raw C.
const STRING_PREFIXES: ReadonlySet<string> = new Set<string>([
  "b",
  "c",
  "r",
  "br",
  "cr",
]);

const RAW_STRING_PREFIXES: ReadonlySet<string> = new Set<string>([
  "r",
  "br",
  "cr",
]);

const HEX_DIGITS: RegExp = /^[0-9a-fA-F]+$/;

const SIMPLE_ESCAPES: Readonly<Record<string, string>> = {
  n: "\n",
  r: "\r",
  t: "\t",
  "0": "\0",
  "\\": "\\",
  "'": "'",
  '"': '"',
};

interface ReadString {
  text: string;
  // Where the reading goes on: just past the string's closing quote.
  end: number;
}

/*
 * The text of the string whose opening quote is at `start`, its escapes
 * read, to the quote that closes it. A string left open reads to the end.
 */
const readQuotedString: (source: string, start: number) => ReadString = (
  source: string,
  start: number,
): ReadString => {
  let text: string = "";
  let index: number = start + 1;
  // Where the run of plain characters the text has not taken yet starts.
  let runStart: number = index;

  while (index < source.length) {
    const code: number = source.charCodeAt(index);

    if (code !== DOUBLE_QUOTE && code !== BACKSLASH) {
      index++;
      continue;
    }

    text += source.slice(runStart, index);

    if (code === DOUBLE_QUOTE) {
      return { text: text, end: index + 1 };
    }

    const escaped: string = source.charAt(index + 1);

    if (escaped === "\n" || (escaped === "\r" && source[index + 2] === "\n")) {
      // A line continuation: the break and the next line's indentation go.
      index += escaped === "\r" ? 3 : 2;

      while (
        index < source.length &&
        isContinuationWhitespace(source.charCodeAt(index))
      ) {
        index++;
      }
    } else if (
      escaped === "x" &&
      index + 4 <= source.length &&
      HEX_DIGITS.test(source.slice(index + 2, index + 4))
    ) {
      text += String.fromCharCode(
        parseInt(source.slice(index + 2, index + 4), 16),
      );
      index += 4;
    } else if (escaped === "u" && source[index + 2] === "{") {
      const close: number = source.indexOf("}", index + 3);
      const hex: string =
        close === -1 ? "" : source.slice(index + 3, close).replace(/_/g, "");

      if (hex.length > 0 && hex.length <= 6 && HEX_DIGITS.test(hex)) {
        const codePoint: number = parseInt(hex, 16);

        if (codePoint <= 0x10ffff) {
          text += String.fromCodePoint(codePoint);
        }

        index = close + 1;
      } else {
        text += escaped;
        index += 2;
      }
    } else {
      text += Object.prototype.hasOwnProperty.call(SIMPLE_ESCAPES, escaped)
        ? SIMPLE_ESCAPES[escaped]
        : escaped;
      index += 2;
    }

    runStart = index;
  }

  return { text: text + source.slice(runStart), end: source.length };
};

/*
 * The text of the raw string whose first hash or quote is at `start`, as
 * written, to the quote and as many hashes as opened it; null when what
 * follows the prefix is no raw string (`r#type`, a raw identifier).
 */
const readRawString: (source: string, start: number) => ReadString | null = (
  source: string,
  start: number,
): ReadString | null => {
  let hashes: number = 0;

  while (source[start + hashes] === "#") {
    hashes++;
  }

  if (source[start + hashes] !== '"') {
    return null;
  }

  const textStart: number = start + hashes + 1;
  const closing: string = `"${"#".repeat(hashes)}`;
  const close: number = source.indexOf(closing, textStart);

  if (close === -1) {
    return { text: source.slice(textStart), end: source.length };
  }

  return { text: source.slice(textStart, close), end: close + closing.length };
};

/*
 * Where the reading goes on past the quote at `start`: past the character
 * it opens ('a', '\n', '\u{1F600}', '"'), or just past the quote itself
 * when it opens a lifetime or a label ('a, 'static), whose name is read
 * as a name.
 */
const skipCharacterOrLifetime: (source: string, start: number) => number = (
  source: string,
  start: number,
): number => {
  if (source[start + 1] === "\\") {
    // An escape: the escaped character, then on to the closing quote.
    let index: number = start + 3;

    while (
      index < source.length &&
      source[index] !== "'" &&
      source[index] !== "\n"
    ) {
      index++;
    }

    return source[index] === "'" ? index + 1 : start + 1;
  }

  const codePoint: number | undefined = source.codePointAt(start + 1);

  if (codePoint === undefined || source[start + 1] === "\n") {
    return start + 1;
  }

  const afterCharacter: number = start + 1 + (codePoint > 0xffff ? 2 : 1);

  return source[afterCharacter] === "'" ? afterCharacter + 1 : start + 1;
};

// Where the block comment opened at `start` ends, comments nested in it included.
const skipBlockComment: (source: string, start: number) => number = (
  source: string,
  start: number,
): number => {
  let depth: number = 0;
  let index: number = start;

  while (index < source.length) {
    if (source[index] === "/" && source[index + 1] === "*") {
      depth++;
      index += 2;
    } else if (source[index] === "*" && source[index + 1] === "/") {
      depth--;
      index += 2;

      if (depth === 0) {
        return index;
      }
    } else {
      index++;
    }
  }

  return source.length;
};

// The text of each string a Rust source writes, escapes read, in order.
export const getRustLiterals: (source: string) => Array<string> = (
  source: string,
): Array<string> => {
  const literals: Array<string> = [];
  let index: number = 0;

  while (index < source.length) {
    const code: number = source.charCodeAt(index);

    if (code === SLASH && source.charCodeAt(index + 1) === SLASH) {
      const end: number = source.indexOf("\n", index);
      index = end === -1 ? source.length : end;
    } else if (code === SLASH && source.charCodeAt(index + 1) === ASTERISK) {
      index = skipBlockComment(source, index);
    } else if (code === DOUBLE_QUOTE) {
      const read: ReadString = readQuotedString(source, index);
      literals.push(read.text);
      index = read.end;
    } else if (code === SINGLE_QUOTE) {
      index = skipCharacterOrLifetime(source, index);
    } else if (isNameStart(code)) {
      let end: number = index + 1;

      while (end < source.length && isNamePart(source.charCodeAt(end))) {
        end++;
      }

      // Only a name of one or two letters can be a string's prefix.
      const name: string = end - index <= 2 ? source.slice(index, end) : "";
      const raw: ReadString | null =
        RAW_STRING_PREFIXES.has(name) &&
        (source[end] === '"' || source[end] === "#")
          ? readRawString(source, end)
          : null;

      if (raw) {
        literals.push(raw.text);
        index = raw.end;
      } else if (STRING_PREFIXES.has(name) && source[end] === '"') {
        const read: ReadString = readQuotedString(source, end);
        literals.push(read.text);
        index = read.end;
      } else {
        // A name, or a byte's prefix (b'x'), whose quote is read next.
        index = end;
      }
    } else {
      index++;
    }
  }

  return literals;
};
