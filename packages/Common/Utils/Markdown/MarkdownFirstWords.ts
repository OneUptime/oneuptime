import { readMarkdownAsPlainText } from "../Monitor/MonitorStatusReason";

// What stands before the words of a line: a heading's, a quote's or a list's marks.
const LINE_MARKS: RegExp = /^\s*(?:(?:#{1,6}|>|[-*+]|\d{1,9}[.)])\s+)+/;

const IMAGE_START: RegExp = /!\[/g;

// A code block's fence, a rule, or the line under a table's headings.
const LINE_WITHOUT_WORDS: RegExp = /^(?:\s*(?:```|~~~).*|[-*_=|:\s]+)$/;

/*
 * As much of a line as is read: far more than one line on the screen shows,
 * and a log of a megabyte pasted without a line break costs no more.
 */
const READ_LINE_LENGTH: number = 1000;

// The spaces and the line breaks an editor leaves as HTML.
const HTML_SPACES: RegExp = /&nbsp;|<br\s*\/?>/gi;

/*
 * "*words*", "_words_" and "~~words~~", read as their words. The underscores
 * of a name (checkout_service_eu) are the name's own. Bounded, so linear.
 */
const EMPHASIS: RegExp =
  /(^|[^\p{L}\p{N}\\*_~])([*_]|~~)(?=\S)([^*_~\n]{1,500})\2(?![\p{L}\p{N}])/gu;

/*
 * The words of the first line that has any, without Markdown's marks: what a
 * list or a folded line shows of a longer text - a note's template, a note
 * somebody started, an action item's description. "" where nothing has words.
 */
export const getMarkdownFirstWords: (markdown: string) => string = (
  markdown: string,
): string => {
  for (const wholeLine of markdown.split("\n")) {
    const line: string = wholeLine.slice(0, READ_LINE_LENGTH);

    if (LINE_WITHOUT_WORDS.test(line)) {
      continue;
    }

    const words: string = readMarkdownAsPlainText(
      line
        .replace(HTML_SPACES, " ")
        .replace(LINE_MARKS, "")
        .replace(IMAGE_START, "[")
        .replace(EMPHASIS, "$1$3"),
    );

    if (words) {
      return words;
    }
  }

  return "";
};
