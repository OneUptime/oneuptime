/*
 * Anchor validator for the docs.
 *
 * The docs renderer turns each heading into an `id` with Markdown.slugify, so an
 * in-page link `](#foo)` only resolves if some heading in the SAME file slugifies
 * to exactly `foo`, and a link to another page, `](/docs/telemetry/logs#foo)`, if
 * some heading of THAT page does. Nothing enforced that, and a broken anchor is
 * invisible — the page still renders, the link just goes nowhere. This walks every
 * markdown file under Docs/Content and fails if any anchor has no matching heading.
 *
 * A link opens the other page in the reader's language, so a translated page names
 * the translated heading. Its English anchor works there too: the docs site opens
 * it at the heading in the same place (ou-frontend-host's docs/markdown.rs).
 *
 * It imports the real slugify rather than reimplementing it. A second copy of
 * those rules would drift from the renderer and then cheerfully pass a link
 * the renderer serves as a 404 — which is exactly how the last round of
 * broken anchors survived. It reads the heading as written, through
 * slugifyMarkdownHeading, which gives the anchor the renderer gives the
 * heading's HTML (a `<word>` in inline code keeps its word).
 *
 * The import is a relative path into a dependency-free module, NOT the bare
 * specifier "Common/Server/Types/Markdown". The bare form only resolves after
 * `npm install` inside Scripts/ (Common is a file: dep there), and the CI
 * js-lint job installs at the repo root alone — so it broke in CI while
 * working on every dev machine. The slugify module imports only HtmlMarkup,
 * which imports nothing, so this runs anywhere plain ts-node does.
 *
 * To run:
 *   npm run docs:check-anchors
 */
import { slugifyMarkdownHeading } from "../../packages/Common/Utils/MarkdownSlugify";
import * as fs from "fs";
import * as path from "path";

const CONTENT_DIR: string = path.resolve(
  __dirname,
  "../../packages/App/FeatureSet/Docs/Content",
);

const FENCE_LINE: RegExp = /^\s*```/;

// A link to a heading of its own page, or of the page after /docs/.
const ANCHOR_LINK: RegExp = /\]\((?:\/docs\/([^)#\s]+))?#([^)]*)\)/g;

type AnchorLink = {
  // The page it is on, as in "fa/telemetry/logs".
  page: string;
  line: number;
  // The page it opens, as in "telemetry/logs". Null for the page it is on.
  target: string | null;
  anchor: string;
};

type DocsPage = {
  headingSlugs: Set<string>;
  links: Array<AnchorLink>;
};

const markdownFilesIn: (dir: string) => Array<string> = (
  dir: string,
): Array<string> => {
  const found: Array<string> = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full: string = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      found.push(...markdownFilesIn(full));
    } else if (full.endsWith(".md")) {
      found.push(full);
    }
  }
  return found;
};

/*
 * Fenced blocks are skipped for both headings and anchors: a `#` inside a shell
 * snippet is a comment, not a heading, and a URL in a code sample is not a link.
 * Fences can be indented (inside a list item), so the fence test is not anchored
 * to the start of the line.
 */
const readPage: (page: string) => DocsPage = (page: string): DocsPage => {
  const lines: Array<string> = fs
    .readFileSync(path.join(CONTENT_DIR, `${page}.md`), "utf8")
    .split("\n");
  const headingSlugs: Set<string> = new Set();
  const links: Array<AnchorLink> = [];

  let inFence: boolean = false;
  lines.forEach((line: string, index: number): void => {
    if (FENCE_LINE.test(line)) {
      inFence = !inFence;
      return;
    }
    if (inFence) {
      return;
    }

    const heading: RegExpMatchArray | null = line.match(/^#{1,6}\s+(.*)$/);
    if (heading && heading[1]) {
      headingSlugs.add(slugifyMarkdownHeading(heading[1].trim()));
    }

    for (const match of line.matchAll(ANCHOR_LINK)) {
      links.push({
        page,
        line: index + 1,
        target: match[1] || null,
        anchor: match[2] || "",
      });
    }
  });

  return { headingSlugs, links };
};

const pages: Map<string, DocsPage> = new Map(
  markdownFilesIn(CONTENT_DIR).map((file: string): [string, DocsPage] => {
    const page: string = path
      .relative(CONTENT_DIR, file)
      .split(path.sep)
      .join("/")
      .replace(/\.md$/, "");
    return [page, readPage(page)];
  }),
);

const isBroken: (link: AnchorLink) => boolean = (link: AnchorLink): boolean => {
  const language: string = link.page.split("/")[0]!;
  const opened: Array<string> = link.target
    ? [`${language}/${link.target}`, `en/${link.target}`]
    : [link.page];

  return !opened.some((page: string): boolean => {
    return Boolean(pages.get(page)?.headingSlugs.has(link.anchor));
  });
};

const broken: Array<AnchorLink> = [...pages.values()].flatMap(
  (page: DocsPage): Array<AnchorLink> => {
    return page.links.filter(isBroken);
  },
);

if (broken.length === 0) {
  // eslint-disable-next-line no-console
  console.log(
    "All docs anchor links resolve to a heading of the page they open.",
  );
  process.exit(0);
}

// eslint-disable-next-line no-console
console.error(
  `${broken.length} broken anchor link(s) — each points at an id no heading of the page it opens produces:\n`,
);
for (const b of broken) {
  const target: string = b.target ? `/docs/${b.target}` : "";
  // eslint-disable-next-line no-console
  console.error(`  ${b.page}.md:${b.line}  ->  ${target}#${b.anchor}`);
}
// eslint-disable-next-line no-console
console.error(
  "\nAnchor ids come from the heading text via slugify (packages/Common/Utils/MarkdownSlugify.ts).\n" +
    "Translated headings produce translated ids, so a link within a translated page cannot keep the English anchor.\n" +
    "Do not hand-write a slug — read the heading and let slugify compute it.",
);
process.exit(1);
