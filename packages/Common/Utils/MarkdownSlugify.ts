import { removeHtmlMarkup } from "../../Types/HtmlMarkup";

/*
 * Heading text -> the `id` used for in-page anchors.
 *
 * This is the single source of truth for anchor ids. The docs renderer
 * (Common/Server/Types/Markdown.ts) exposes it as Markdown.slugify, and the
 * docs anchor scripts (Scripts/Docs/CheckAnchors.ts, Scripts/Docs/FixAnchors.ts)
 * import it directly; a second copy of these rules would drift and then pass a
 * link the renderer serves as a 404.
 *
 * It lives in its own module, apart from Markdown.ts, on purpose: Markdown.ts
 * pulls in marked and the telemetry stack, which only resolve inside a fully
 * installed package. The scripts run in CI with nothing but the root npm
 * install, so they must be able to load the slugify rules without any of
 * that. Its one import, HtmlMarkup, imports nothing either.
 *
 * Markup is taken out of the heading by removeHtmlMarkup (Types/HtmlMarkup),
 * the walk product code reads every tag and comment out of text with. It
 * used to be one pass of /<[^>]*>/, which ended a tag at a ">" inside a
 * quoted attribute value and a comment at its first ">", so the rest of the
 * value or comment became part of the anchor. The headings the docs render
 * hold no such markup, so no published anchor changes.
 *
 * The character class keeps letters and numbers in ANY script, via \p{L} and
 * \p{N} with the /u flag. It used to be `\w`, which is ASCII-only — so every
 * Cyrillic, CJK and Devanagari heading was stripped to nothing and rendered
 * as id="", breaking every anchor in those locales. Accented Latin lost the
 * accented letter alone ("gravité" -> "gravit").
 *
 * \p{M} (combining marks) is required alongside \p{L}: Devanagari matras and
 * Arabic/Thai vowel signs are marks, not letters, so without it Hindi headings
 * come out mangled rather than merely transliterated ("लॉग" -> "लग"). It also
 * covers decomposed (NFD) Latin, where "é" is "e" + a combining accent.
 *
 * Variation selectors are dropped first. They are marks too, so \p{M} would
 * otherwise keep them — and an emoji heading like "⚠️ Important" carries an
 * invisible U+FE0F that would survive its emoji and lead the id.
 *
 * `_` is listed explicitly because \p{L}/\p{N} do not cover it but the old
 * `\w` did, and real headings depend on it — e.g. "`ceph_health_status` is 1
 * but no incident fires". Dropping it would silently renumber existing
 * English anchors and break inbound deep links.
 */
const slugify: (text: string) => string = (text: string): string => {
  return removeHtmlMarkup(text.toLowerCase())
    .replace(/&[^;]+;/g, "")
    .replace(/[\uFE00-\uFE0F\u{E0100}-\u{E01EF}]/gu, "")
    .replace(/[^\p{L}\p{N}\p{M}_\s-]/gu, "")
    .replace(/\s+/g, "-")
    .replace(/-+/g, "-")
    .replace(/^-|-$/g, "");
};

/*
 * What marked reads where a backtick or a "<" starts something (each is
 * read where the one before it ends; marked's text never runs past either):
 * a code span (marked's codespan: a run of backticks, then up to a run as
 * long), whose text is shown as written; a run of backticks no such run
 * closes, which is text; and an HTML comment (marked's inline comment:
 * "<!--", then "-->", ">" or "->", or up to the first "-->").
 */
const CODE_SPAN: RegExp = /(`+)(?:[^`]|[^`][\s\S]*?[^`])\1(?!`)/y;
const BACKTICK_RUN: RegExp = /`+/y;
const INLINE_COMMENT: RegExp = /<!--(?:-?>|[\s\S]*?-->)/y;

/*
 * The comment the docs renderer shows nothing of (Markdown.isOneHtmlComment,
 * #12879): one "<!--" and the first "-->" its end. marked's "<!-->" and
 * "<!--->" are not, and are escaped as text.
 */
const ONE_HTML_COMMENT: RegExp = /^<!--(?:(?!-->)[\s\S])*-->$/;

type ReadEndFunction = (pattern: RegExp, text: string, at: number) => number;

// Where what `pattern` reads at `at` ends, or -1 when it reads nothing there.
const readEnd: ReadEndFunction = (
  pattern: RegExp,
  text: string,
  at: number,
): number => {
  pattern.lastIndex = at;

  return pattern.test(text) ? pattern.lastIndex : -1;
};

type WithoutHtmlCommentsFunction = (heading: string) => string;

/*
 * A heading as written, without the HTML comments the docs renderer shows
 * nothing of, read in one walk from its start as marked's lexer reads it:
 * a comment in a code span, or after a backslash (marked's escape), is text
 * on the page, and stays. Not a sanitizer: what it returns is escaped next.
 */
const withoutHtmlComments: WithoutHtmlCommentsFunction = (
  heading: string,
): string => {
  let text: string = "";
  let at: number = 0;

  while (at < heading.length) {
    const character: string = heading.charAt(at);
    let end: number = at + 1;

    if (character === "\\") {
      end = Math.min(at + 2, heading.length);
    } else if (character === "`") {
      end = readEnd(CODE_SPAN, heading, at);

      if (end === -1) {
        end = readEnd(BACKTICK_RUN, heading, at);
      }
    } else if (character === "<") {
      const commentEnd: number = readEnd(INLINE_COMMENT, heading, at);

      if (commentEnd !== -1) {
        if (ONE_HTML_COMMENT.test(heading.slice(at, commentEnd))) {
          at = commentEnd;
          continue;
        }

        end = commentEnd;
      }
    }

    text += heading.slice(at, end);
    at = end;
  }

  return text;
};

/*
 * The anchor of a heading, from the heading as it is written in Markdown -
 * what the docs search index, the anchor scripts and the docs tests read.
 *
 * The renderer slugifies the heading's HTML, and there a `<` or `>` the
 * author typed - in inline code such as "`oneuptime <resource> list`", or as
 * text - is an entity, which slugify drops while keeping the word between
 * them ("oneuptime-resource-list"). Slugified as written, "<resource>" would
 * look like a tag and lose the word too ("oneuptime-list"), and a link to
 * the heading would miss it. A bare `&` is escaped the way marked escapes
 * it, so "A & B; C" keeps its "B" as it does on the page. A link in a
 * heading is its text on the page.
 *
 * An HTML comment in a heading - "Retry <!-- b > c --> Policy" - is a note
 * to the people who edit the page: the docs renderer shows nothing of it
 * (#12879), so it is not part of the heading's text or its anchor
 * ("retry-policy"), and it is taken out here before the rest is escaped.
 * Escaped with the rest, it became part of the anchor ("retry-b-c-policy"),
 * an anchor the page no longer has. A comment in a code span, or after a
 * backslash, is text on the page, and stays.
 */
export const slugifyMarkdownHeading: (heading: string) => string = (
  heading: string,
): string => {
  return slugify(
    withoutHtmlComments(heading.replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1"))
      .replace(/&(?!#?\w+;)/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;"),
  );
};

export default slugify;
