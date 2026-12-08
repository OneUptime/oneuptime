import SafeHtml from "../../../../Types/SafeHtml";
import { fitTextToLength } from "../../../../Utils/MessageFit";
import { WorkspacePayloadMention } from "../../../../Types/Workspace/WorkspaceMessagePayload";

/*
 * MATRIX MESSAGE FORMATTING (`body` + `org.matrix.custom.html`).
 *
 * Matrix clients (Element, Tchap, BwMessenger) render `org.matrix.custom.html`
 * sanitized to a strict HTML subset while keeping `body` as plain-text
 * fallback (and for push notifications / screen readers).
 *
 * Security & performance guarantees:
 *  1. Linear O(n) single-pass scanner — never hands megabyte or pathological
 *     quadratic Markdown strings to backtracking regexes or heavy AST parsers
 *     (HugeTextInLongRunningProcess).
 *  2. All literal text is HTML-escaped via SafeHtml.escape before emitting
 *     `formatted_body`, and only `https://`, `http://`, and `mailto:` links
 *     are allowed in `<a href="...">` (never `javascript:` or `data:`).
 *  3. Untrusted `@room` tokens are broken with a Word Joiner (`\u2060`) so
 *     user-supplied incident titles or notes can never notify an entire room.
 *  4. Both `body` and `formatted_body` are capped well below the Matrix event
 *     64 KiB JSON limit via `fitTextToLength`.
 */

export const MATRIX_MAX_PLAIN_BODY_LENGTH: number = 16000;
export const MATRIX_MAX_HTML_BODY_LENGTH: number = 32000;

const WORD_JOINER: string = "\u2060";
const SAFE_HREF_PATTERN: RegExp = /^(?:https?:\/\/|mailto:)/i;
const AT_ROOM_PATTERN: RegExp = /@room\b/gi;

export interface MatrixFormattedContent {
  body: string;
  formattedBody: string;
  mentionedUserIds: Array<string>;
}

export interface MatrixRenderedPiece {
  kind: "header" | "markdown" | "divider" | "links" | "image";
  text?: string | undefined;
  links?: Array<{ title: string; url: string }> | undefined;
  mentions?: Array<WorkspacePayloadMention> | undefined;
  imageUrl?: string | undefined;
  altText?: string | undefined;
}

export default class MatrixMarkdown {
  /*
   * Neutralizes accidental `@room` pings in arbitrary text by inserting a
   * zero-width Word Joiner between `@` and `room` so it reads identically
   * without triggering Matrix's room-wide notification rule.
   */
  public static neutralizeRoomMentions(text: string): string {
    if (!text || !text.includes("@")) {
      return text || "";
    }

    return text.replace(AT_ROOM_PATTERN, (match: string): string => {
      return `@${WORD_JOINER}${match.substring(1)}`;
    });
  }

  public static isSafeLinkUrl(url: string): boolean {
    const trimmed: string = (url || "").trim();

    return Boolean(trimmed) && SAFE_HREF_PATTERN.test(trimmed);
  }

  /*
   * Converts a single line of OneUptime Markdown (built with `FeedMarkdown` /
   * `mdText`) into Matrix-safe HTML in strictly linear O(n) time, escaping all
   * raw HTML characters and supporting inline `code`, `**bold**`, `*italic*`,
   * and `[label](url)` links. Monotonic lookahead indices ensure adversarial
   * inputs (e.g., 64 KiB of unclosed `[` or `*`) never degrade to O(n^2).
   */
  public static inlineMarkdownToHtml(line: string): string {
    const out: Array<string> = [];
    const len: number = line.length;
    let i: number = 0;

    // Monotonic search cursors: -2 = unsearched, -1 = not found anywhere ahead.
    let nextBacktick: number = -2;
    let nextDoubleStar: number = -2;
    let nextSingleStar: number = -2;
    let nextCloseBracket: number = -2;
    let nextCloseParen: number = -2;

    const findFrom: (needle: string, from: number, cached: number) => number = (
      needle: string,
      from: number,
      cached: number,
    ): number => {
      if (cached === -1) {
        return -1;
      }

      if (cached >= from) {
        return cached;
      }

      return line.indexOf(needle, from);
    };

    while (i < len) {
      const ch: string = line[i]!;

      // Backslash escape from FeedMarkdown / mdText: emit literal next char.
      if (ch === "\\" && i + 1 < len) {
        out.push(SafeHtml.escape(line[i + 1]!));
        i += 2;
        continue;
      }

      // Inline code span: `...`
      if (ch === "`") {
        nextBacktick = findFrom("`", i + 1, nextBacktick);

        if (nextBacktick > i + 1) {
          out.push(
            `<code>${SafeHtml.escape(line.slice(i + 1, nextBacktick))}</code>`,
          );
          i = nextBacktick + 1;
          continue;
        }
      }

      // Bold: **...**
      if (ch === "*" && line[i + 1] === "*") {
        nextDoubleStar = findFrom("**", i + 2, nextDoubleStar);

        if (nextDoubleStar > i + 2) {
          out.push(
            `<strong>${SafeHtml.escape(line.slice(i + 2, nextDoubleStar))}</strong>`,
          );
          i = nextDoubleStar + 2;
          continue;
        }
      }

      // Italic: *...*
      if (ch === "*" && line[i + 1] !== " " && line[i + 1] !== "*") {
        nextSingleStar = findFrom("*", i + 1, nextSingleStar);

        if (nextSingleStar > i + 1 && line[nextSingleStar - 1] !== " ") {
          out.push(
            `<em>${SafeHtml.escape(line.slice(i + 1, nextSingleStar))}</em>`,
          );
          i = nextSingleStar + 1;
          continue;
        }
      }

      // Markdown link: [label](url)
      if (ch === "[") {
        nextCloseBracket = findFrom("]", i + 1, nextCloseBracket);

        if (nextCloseBracket > i + 1 && line[nextCloseBracket + 1] === "(") {
          nextCloseParen = findFrom(")", nextCloseBracket + 2, nextCloseParen);

          if (nextCloseParen > nextCloseBracket + 2) {
            const label: string = line.slice(i + 1, nextCloseBracket);
            const href: string = line
              .slice(nextCloseBracket + 2, nextCloseParen)
              .trim();

            if (MatrixMarkdown.isSafeLinkUrl(href)) {
              out.push(
                `<a href="${SafeHtml.escape(href)}">${SafeHtml.escape(label)}</a>`,
              );
              i = nextCloseParen + 1;
              continue;
            }
          }
        }
      }

      out.push(SafeHtml.escape(ch));
      i++;
    }

    return out.join("");
  }

  /*
   * Converts Markdown text into plain-text fallback (stripping Markdown link
   * syntax cleanly into `label (url)` and unescaping FeedMarkdown backslashes)
   * in strictly linear O(n) time.
   */
  public static markdownToPlainText(markdown: string): string {
    const out: Array<string> = [];
    const len: number = markdown.length;
    let i: number = 0;
    let nextCloseBracket: number = -2;
    let nextCloseParen: number = -2;

    while (i < len) {
      const ch: string = markdown[i]!;

      if (ch === "\\" && i + 1 < len) {
        out.push(markdown[i + 1]!);
        i += 2;
        continue;
      }

      if (ch === "[") {
        if (nextCloseBracket !== -1 && nextCloseBracket < i + 1) {
          nextCloseBracket = markdown.indexOf("]", i + 1);
        }

        if (
          nextCloseBracket > i + 1 &&
          markdown[nextCloseBracket + 1] === "("
        ) {
          if (nextCloseParen !== -1 && nextCloseParen < nextCloseBracket + 2) {
            nextCloseParen = markdown.indexOf(")", nextCloseBracket + 2);
          }

          if (nextCloseParen > nextCloseBracket + 2) {
            const label: string = markdown.slice(i + 1, nextCloseBracket);
            const href: string = markdown
              .slice(nextCloseBracket + 2, nextCloseParen)
              .trim();

            if (MatrixMarkdown.isSafeLinkUrl(href)) {
              out.push(label === href ? href : `${label} (${href})`);
              i = nextCloseParen + 1;
              continue;
            }
          }
        }
      }

      out.push(ch);
      i++;
    }

    return out.join("");
  }

  /*
   * Renders Markdown text to Matrix-allowed HTML (`org.matrix.custom.html`) in
   * strictly linear time, honoring `MATRIX_MAX_PLAIN_BODY_LENGTH` first so even
   * multi-megabyte inputs never allocate oversized HTML buffers.
   */
  public static markdownToHtml(markdown: string): string {
    const bounded: string = fitTextToLength(
      MatrixMarkdown.neutralizeRoomMentions(markdown || ""),
      MATRIX_MAX_PLAIN_BODY_LENGTH,
    );

    const lines: Array<string> = bounded.split("\n");
    const htmlParts: Array<string> = [];
    let inList: boolean = false;
    let inCodeBlock: boolean = false;
    const codeLines: Array<string> = [];

    const closeList: () => void = (): void => {
      if (inList) {
        htmlParts.push("</ul>");
        inList = false;
      }
    };

    for (const rawLine of lines) {
      const line: string = rawLine.endsWith("\r")
        ? rawLine.slice(0, -1)
        : rawLine;
      const trimmed: string = line.trim();

      if (trimmed.startsWith("```")) {
        closeList();

        if (!inCodeBlock) {
          inCodeBlock = true;
          codeLines.length = 0;
        } else {
          htmlParts.push(
            `<pre><code>${SafeHtml.escape(codeLines.join("\n"))}</code></pre>`,
          );
          inCodeBlock = false;
          codeLines.length = 0;
        }
        continue;
      }

      if (inCodeBlock) {
        codeLines.push(line);
        continue;
      }

      if (!trimmed) {
        closeList();
        continue;
      }

      if (trimmed === "---" || trimmed === "***") {
        closeList();
        htmlParts.push("<hr/>");
        continue;
      }

      if (trimmed.startsWith("### ")) {
        closeList();
        htmlParts.push(
          `<h4>${MatrixMarkdown.inlineMarkdownToHtml(trimmed.slice(4))}</h4>`,
        );
        continue;
      }

      if (trimmed.startsWith("## ")) {
        closeList();
        htmlParts.push(
          `<h3>${MatrixMarkdown.inlineMarkdownToHtml(trimmed.slice(3))}</h3>`,
        );
        continue;
      }

      if (trimmed.startsWith("# ")) {
        closeList();
        htmlParts.push(
          `<h2>${MatrixMarkdown.inlineMarkdownToHtml(trimmed.slice(2))}</h2>`,
        );
        continue;
      }

      if (trimmed.startsWith("- ") || trimmed.startsWith("* ")) {
        if (!inList) {
          htmlParts.push("<ul>");
          inList = true;
        }
        htmlParts.push(
          `<li>${MatrixMarkdown.inlineMarkdownToHtml(trimmed.slice(2))}</li>`,
        );
        continue;
      }

      if (trimmed.startsWith("> ")) {
        closeList();
        htmlParts.push(
          `<blockquote>${MatrixMarkdown.inlineMarkdownToHtml(trimmed.slice(2))}</blockquote>`,
        );
        continue;
      }

      closeList();
      htmlParts.push(`<p>${MatrixMarkdown.inlineMarkdownToHtml(line)}</p>`);
    }

    if (inCodeBlock && codeLines.length > 0) {
      htmlParts.push(
        `<pre><code>${SafeHtml.escape(codeLines.join("\n"))}</code></pre>`,
      );
    }

    closeList();

    return htmlParts.join("");
  }

  public static renderPieces(
    pieces: Array<MatrixRenderedPiece>,
    fallbackText?: string | undefined,
  ): MatrixFormattedContent {
    const plainParts: Array<string> = [];
    const htmlParts: Array<string> = [];
    const mentionedSet: Set<string> = new Set<string>();

    for (const piece of pieces) {
      if (piece.kind === "header" && piece.text) {
        const safeText: string = MatrixMarkdown.neutralizeRoomMentions(
          piece.text.trim(),
        );

        if (safeText) {
          plainParts.push(safeText);
          htmlParts.push(`<h3>${SafeHtml.escape(safeText)}</h3>`);
        }
        continue;
      }

      if (piece.kind === "divider") {
        plainParts.push("---");
        htmlParts.push("<hr/>");
        continue;
      }

      if (piece.kind === "markdown" && piece.text) {
        for (const mention of piece.mentions || []) {
          if (mention.workspaceUserId) {
            mentionedSet.add(mention.workspaceUserId);
          }
        }

        const bounded: string = fitTextToLength(
          MatrixMarkdown.neutralizeRoomMentions(piece.text),
          MATRIX_MAX_PLAIN_BODY_LENGTH,
        );

        const plain: string =
          MatrixMarkdown.markdownToPlainText(bounded).trim();
        const html: string = MatrixMarkdown.markdownToHtml(bounded);

        if (plain) {
          plainParts.push(plain);
        }

        if (html) {
          htmlParts.push(html);
        }
        continue;
      }

      if (piece.kind === "links" && piece.links && piece.links.length > 0) {
        const safeLinks: Array<{ title: string; url: string }> =
          piece.links.filter(
            (link: { title: string; url: string }): boolean => {
              return MatrixMarkdown.isSafeLinkUrl(link.url);
            },
          );

        if (safeLinks.length > 0) {
          plainParts.push(
            safeLinks
              .map((link: { title: string; url: string }): string => {
                return `${link.title}: ${link.url}`;
              })
              .join(" | "),
          );
          htmlParts.push(
            `<p>${safeLinks
              .map((link: { title: string; url: string }): string => {
                return `<a href="${SafeHtml.escape(link.url)}">${SafeHtml.escape(link.title)}</a>`;
              })
              .join(" &middot; ")}</p>`,
          );
        }
        continue;
      }

      if (
        piece.kind === "image" &&
        piece.imageUrl &&
        MatrixMarkdown.isSafeLinkUrl(piece.imageUrl)
      ) {
        const label: string = (piece.altText || "Image").trim();

        plainParts.push(`${label}: ${piece.imageUrl}`);
        htmlParts.push(
          `<p><a href="${SafeHtml.escape(piece.imageUrl)}">${SafeHtml.escape(label)}</a></p>`,
        );
      }
    }

    const rawBody: string =
      plainParts.join("\n\n").trim() ||
      MatrixMarkdown.neutralizeRoomMentions((fallbackText || "").trim()) ||
      "OneUptime notification";

    const body: string = fitTextToLength(rawBody, MATRIX_MAX_PLAIN_BODY_LENGTH);
    let formattedBody: string =
      htmlParts.join("") || `<p>${SafeHtml.escape(body)}</p>`;

    if (formattedBody.length > MATRIX_MAX_HTML_BODY_LENGTH) {
      formattedBody = `<p>${SafeHtml.escape(
        fitTextToLength(body, MATRIX_MAX_PLAIN_BODY_LENGTH),
      )}</p>`;
    }

    return {
      body: body,
      formattedBody: formattedBody,
      mentionedUserIds: Array.from(mentionedSet),
    };
  }
}
