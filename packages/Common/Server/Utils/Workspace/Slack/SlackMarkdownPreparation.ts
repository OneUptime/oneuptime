import FeedMarkdown, { mdText } from "../../../../Utils/Markdown/FeedMarkdown";
import { replacePipeTables } from "../../../../Utils/Markdown/PipeTables";

/*
 * Markdown made ready for Slack's mrkdwn, before slackify-markdown converts
 * it (SlackUtil.slackify), for what mrkdwn cannot show (#13704):
 *
 *   - a pipe table: Slack has none, and showed its rows as raw "| a | b |"
 *     text. Each row becomes a line for each cell, "**Header:** value", so
 *     slackify writes the header in bold;
 *   - underline: Slack has none, and showed the editor's "<u>" and "</u>"
 *     as text. A link pasted from Jira is underlined, so its words became
 *     "<u>https://…</u>", and Slack, reading the "<" and ">" in the link's
 *     words, showed "<https://…%7C<u>https://…</u>>". The tags come off and
 *     the words stay;
 *   - bold inside a heading: slackify writes a heading in bold, so the
 *     bold inside it wrote "*" within "*" and Slack showed the asterisks.
 *     A heading's own bold comes off: the heading is bold already.
 *
 * Code is left as it is: a fenced block line for line, and the code spans
 * of a line. Linear in the length of the Markdown.
 */

// A line opening or closing a fenced code block: its fence's character and length.
interface CodeFence {
  character: string;
  length: number;
}

const readCodeFence: (line: string) => CodeFence | null = (
  line: string,
): CodeFence | null => {
  const match: RegExpMatchArray | null = line.match(/^ {0,3}(`{3,}|~{3,})/);

  if (!match) {
    return null;
  }

  return { character: match[1]!.charAt(0), length: match[1]!.length };
};

const isClosingFence: (line: string, opening: CodeFence) => boolean = (
  line: string,
  opening: CodeFence,
): boolean => {
  const fence: CodeFence | null = readCodeFence(line);

  return (
    fence !== null &&
    fence.character === opening.character &&
    fence.length >= opening.length &&
    line.trim().length === fence.length
  );
};

/*
 * `line` with `change` made to each part of it outside its code spans: a
 * run of backticks up to the next run of as many.
 */
const changeOutsideCodeSpans: (
  line: string,
  change: (text: string) => string,
) => string = (line: string, change: (text: string) => string): string => {
  if (line.indexOf("`") === -1) {
    return change(line);
  }

  let result: string = "";
  let textFrom: number = 0;
  let index: number = 0;

  while (index < line.length) {
    if (line.charAt(index) !== "`") {
      index++;
      continue;
    }

    let runEnd: number = index;

    while (runEnd < line.length && line.charAt(runEnd) === "`") {
      runEnd++;
    }

    const run: string = line.slice(index, runEnd);
    let close: number = line.indexOf(run, runEnd);

    // The same number of backticks, and no more, closes the span.
    while (close !== -1 && line.charAt(close + run.length) === "`") {
      let after: number = close;

      while (after < line.length && line.charAt(after) === "`") {
        after++;
      }

      close = line.indexOf(run, after);
    }

    if (close === -1) {
      // No span: the backticks are text.
      index = runEnd;
      continue;
    }

    result +=
      change(line.slice(textFrom, index)) +
      line.slice(index, close + run.length);
    textFrom = close + run.length;
    index = textFrom;
  }

  return result + change(line.slice(textFrom));
};

const withoutUnderlineTags: (text: string) => string = (
  text: string,
): string => {
  return text.indexOf("<") === -1 ? text : text.replace(/<\/?u>/gi, "");
};

const ATX_HEADING: RegExp = /^ {0,3}#{1,6}(?:[ \t]|$)/;

const withoutBoldMarkers: (text: string) => string = (text: string): string => {
  return text.indexOf("**") === -1 ? text : text.split("**").join("");
};

// A table cell's text: its pipes' spaces off, and an escaped pipe a pipe.
const readCells: (row: string) => Array<string> = (
  row: string,
): Array<string> => {
  let trimmed: string = row.trim();

  if (trimmed.startsWith("|")) {
    trimmed = trimmed.slice(1);
  }

  if (trimmed.endsWith("|") && !trimmed.endsWith("\\|")) {
    trimmed = trimmed.slice(0, -1);
  }

  return trimmed.split(/(?<!\\)\|/).map((cell: string): string => {
    return cell.trim().split("\\|").join("|");
  });
};

/*
 * A pipe table, as lines Slack shows: each row a line for each cell that
 * has something in it, its column's header in bold before it; a row of a
 * table of several rows headed with its number.
 */
export const formatPipeTableForSlack: (lines: Array<string>) => string = (
  lines: Array<string>,
): string => {
  const headers: Array<string> = readCells(lines[0] || "");
  const rows: Array<string> = lines.slice(2);
  const formattedRows: Array<string> = [];

  for (let rowIndex: number = 0; rowIndex < rows.length; rowIndex++) {
    const cells: Array<string> = readCells(rows[rowIndex] || "");
    const parts: Array<string> = [];

    for (let cellIndex: number = 0; cellIndex < cells.length; cellIndex++) {
      const value: string = cells[cellIndex] || "";

      if (!value) {
        continue;
      }

      const header: string = headers[cellIndex] || `Column ${cellIndex + 1}`;

      // A cell is Markdown the note's writer wrote, placed as it is.
      parts.push(
        mdText`**${FeedMarkdown.asMarkdown(withoutBoldMarkers(header))}:** ${FeedMarkdown.asMarkdown(value)}`.toString(),
      );
    }

    if (parts.length === 0) {
      continue;
    }

    formattedRows.push(
      rows.length > 1
        ? `_Row ${rowIndex + 1}_\n${parts.join("\n")}`
        : parts.join("\n"),
    );
  }

  return formattedRows.join("\n\n");
};

/*
 * The Markdown outside fenced code blocks, a run of lines at a time, with
 * `change` made to each run; the blocks as they are.
 */
const changeOutsideCodeBlocks: (
  markdown: string,
  change: (lines: string) => string,
) => string = (markdown: string, change: (lines: string) => string): string => {
  const lines: Array<string> = markdown.split("\n");
  const output: Array<string> = [];
  let run: Array<string> = [];
  let opening: CodeFence | null = null;

  const flush: () => void = (): void => {
    if (run.length > 0) {
      output.push(change(run.join("\n")));
      run = [];
    }
  };

  for (const line of lines) {
    if (opening) {
      output.push(line);

      if (isClosingFence(line, opening)) {
        opening = null;
      }

      continue;
    }

    const fence: CodeFence | null = readCodeFence(line);

    if (fence) {
      flush();
      opening = fence;
      output.push(line);
      continue;
    }

    run.push(line);
  }

  flush();

  return output.join("\n");
};

export const prepareMarkdownForSlack: (markdown: string) => string = (
  markdown: string,
): string => {
  if (!markdown) {
    return markdown;
  }

  return changeOutsideCodeBlocks(markdown, (text: string): string => {
    const lines: string = text
      .split("\n")
      .map((line: string): string => {
        const isHeading: boolean = ATX_HEADING.test(line);

        return changeOutsideCodeSpans(line, (part: string): string => {
          const withoutTags: string = withoutUnderlineTags(part);

          return isHeading ? withoutBoldMarkers(withoutTags) : withoutTags;
        });
      })
      .join("\n");

    return replacePipeTables(lines, formatPipeTableForSlack);
  });
};

export default prepareMarkdownForSlack;
