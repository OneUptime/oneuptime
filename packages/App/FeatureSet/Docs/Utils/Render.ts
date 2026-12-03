import Markdown, { MarkdownContentType } from "Common/Server/Types/Markdown";
import {
  setsPunctuationApart,
  withFrenchSpacingInHtml,
} from "Common/Types/NoBreakSpaces";
import DocsNav, { NavGroup, NavLink } from "./Nav";
import {
  DOCS_DEFAULT_ICON,
  DOCS_EXTERNAL_LINK_ICON,
  DOCS_SECTION_LINK_ICON,
  getDocsNavIcon,
} from "./NavIcons";
import {
  DEFAULT_DOCS_LANGUAGE,
  isSupportedDocsLanguage,
  makeT,
  TranslateFn,
} from "./I18n";
import {
  cachedManifest,
  DocsScreenManifest,
  resolveScreen,
  ResolvedScreen,
} from "../Screens/DocsScreenFiles";

export interface DocsRenderOptions {
  // The language the page is served in: in-content links stay in it.
  lang?: string | undefined;
  /*
   * The language the markdown is written in: English when the page has no
   * translation yet. Labels the renderer adds (a callout's "Note") follow
   * the text around them.
   */
  contentLang?: string | undefined;
  /*
   * Which screenshots exist, in which languages (Screens/DocsScreenFiles.ts):
   * the manifest on disk unless a test hands one in.
   */
  screens?: DocsScreenManifest | undefined;
}

// The screenshots' manifest: the one on disk, read once, unless a test hands one in.
const screensOf: (options: DocsRenderOptions) => DocsScreenManifest = (
  options: DocsRenderOptions,
): DocsScreenManifest => {
  return options.screens || cachedManifest();
};

/*
 * A screenshot as the shared renderer draws it, from a docs page's
 * `![alt](screen:<shot>)`: its address names the shot, not a file.
 */
const SCREEN_IMAGE: RegExp =
  /<img src="screen:([a-z0-9]+(?:-[a-z0-9]+)*)" alt="([^"]*)"((?: title="[^"]*")?) class="docs-image" loading="lazy" decoding="async" \/>/g;

/*
 * Which UI string replaces a default label the renderer marked with
 * data-docs-label (see Common/Server/Types/MarkdownDocsExtensions.ts).
 */
const LABEL_KEYS: Record<string, string> = {
  note: "calloutNote",
  tip: "calloutTip",
  info: "calloutInfo",
  important: "calloutImportant",
  warning: "calloutWarning",
  caution: "calloutCaution",
  danger: "calloutDanger",
  details: "detailsSummary",
};

// A link that leaves this site.
const EXTERNAL_URL: RegExp = /^https?:\/\//i;

// First path segments under /docs/ that are not pages.
const NON_PAGE_SEGMENTS: Array<string> = [
  "static",
  "as-markdown",
  "llms.txt",
  "llms-full.txt",
];

const escapeHtml: (text: string) => string = (text: string): string => {
  return Markdown.escapeHtml(text);
};

/*
 * "/docs/<category>/<page>" for a link to a docs page written without a
 * language, with any #anchor or ?query split off; null for anything else.
 */
const parseDocsPageHref: (
  href: string,
) => { category: string; page: string; rest: string } | null = (
  href: string,
): { category: string; page: string; rest: string } | null => {
  const match: RegExpMatchArray | null = href.match(
    /^\/docs\/([a-z0-9][a-z0-9-]*)\/([a-z0-9][a-z0-9-]*)\/?([?#].*)?$/i,
  );

  if (!match) {
    return null;
  }

  const category: string = match[1]!;

  if (
    isSupportedDocsLanguage(category) ||
    NON_PAGE_SEGMENTS.includes(category.toLowerCase())
  ) {
    return null;
  }

  return { category: category, page: match[2]!, rest: match[3] || "" };
};

/*
 * The nav group a docs URL belongs to: the group listing that exact page, or
 * failing that the first group with a page in the same category.
 */
export const findDocsNavGroupForUrl: (url: string) => NavGroup | null = (
  url: string,
): NavGroup | null => {
  const parsed: { category: string; page: string; rest: string } | null =
    parseDocsPageHref(url);

  if (!parsed) {
    return null;
  }

  const target: string =
    `/docs/${parsed.category}/${parsed.page}`.toLowerCase();

  const exact: NavGroup | undefined = DocsNav.find(
    (group: NavGroup): boolean => {
      return group.links.some((link: NavLink): boolean => {
        return link.url.toLowerCase() === target;
      });
    },
  );

  if (exact) {
    return exact;
  }

  const prefix: string = `/docs/${parsed.category.toLowerCase()}/`;

  return (
    DocsNav.find((group: NavGroup): boolean => {
      return group.links.some((link: NavLink): boolean => {
        return link.url.toLowerCase().startsWith(prefix);
      });
    }) || null
  );
};

/*
 * Per-page icon overrides for multi-topic groups like Guides and Introduction
 * so top-level hub cards each show a distinct domain icon instead of repeating
 * the same group icon.
 */
const CARD_PAGE_ICON_GROUPS: Record<string, string> = {
  "/docs/guides/website-down": "Monitor",
  "/docs/guides/paging": "On-Call",
  "/docs/guides/status-page": "Status Pages",
  "/docs/introduction/quickstart": "App Platforms",
  "/docs/introduction/core-concepts": "Inventory",
  "/docs/introduction/glossary": "Runbooks",
  "/docs/introduction/which-one": "Moving to OneUptime",
  "/docs/introduction/home": "Dashboards",
  "/docs/installation/docker-compose": "Crossplane Provider",
};

const iconForCard: (href: string | null) => string = (
  href: string | null,
): string => {
  if (!href) {
    return DOCS_DEFAULT_ICON;
  }

  if (EXTERNAL_URL.test(href)) {
    return DOCS_EXTERNAL_LINK_ICON;
  }

  // A section further down this page: no group to borrow an icon from.
  if (href.startsWith("#")) {
    return DOCS_SECTION_LINK_ICON;
  }

  const parsed: { category: string; page: string; rest: string } | null =
    parseDocsPageHref(href);

  if (parsed) {
    const normalizedPath: string =
      `/docs/${parsed.category}/${parsed.page}`.toLowerCase();
    const overrideGroup: string | undefined =
      CARD_PAGE_ICON_GROUPS[normalizedPath];

    if (overrideGroup) {
      return getDocsNavIcon(overrideGroup);
    }
  }

  const group: NavGroup | null = findDocsNavGroupForUrl(href);

  return group ? getDocsNavIcon(group.title) : DOCS_DEFAULT_ICON;
};

const svgIcon: (paths: string) => string = (paths: string): string => {
  return `<svg fill="none" stroke="currentColor" viewBox="0 0 24 24" aria-hidden="true">${paths}</svg>`;
};

// This class is responsible for rendering markdown content to HTML
export default class DocsRender {
  // Render markdown content to HTML and return the result as a promise
  public static async render(
    markdownContent: string,
    options: DocsRenderOptions = {},
  ): Promise<string> {
    // Use the Markdown library to convert markdown content to HTML
    const html: string = await Markdown.convertToHTML(
      markdownContent,
      MarkdownContentType.Docs,
    );

    return DocsRender.localize(html, options);
  }

  /*
   * What the shared renderer cannot do, because it knows nothing about the
   * docs site: put its default labels into the reader's language, keep links
   * between docs pages in the language the reader is reading, and give each
   * card the icon of the section it points into.
   */
  public static localize(
    html: string,
    options: DocsRenderOptions = {},
  ): string {
    const lang: string = DocsRender.resolveLanguage(options.lang);
    const contentLang: string = DocsRender.resolveLanguage(
      options.contentLang || options.lang,
    );
    const t: TranslateFn = makeT(contentLang);

    let result: string = html.replace(
      /(<span\b[^>]*\bdata-docs-label="([a-z]+)"[^>]*>)([^<]*)(<\/span>)/g,
      (
        whole: string,
        open: string,
        key: string,
        _text: string,
        close: string,
      ): string => {
        const uiKey: string | undefined = LABEL_KEYS[key];
        return uiKey ? `${open}${escapeHtml(t(`ui.${uiKey}`))}${close}` : whole;
      },
    );

    /*
     * A screenshot (#6823) in the language the page is written in, so the
     * buttons in the picture are the ones its steps name; the English one
     * when the shot is not drawn in that language. Its size is set, so the
     * page does not jump as it loads. A shot with no picture at all (the
     * content rules fail one) leaves its alt text.
     */
    result = result.replace(
      SCREEN_IMAGE,
      (_whole: string, name: string, alt: string, title: string): string => {
        const screen: ResolvedScreen | null = resolveScreen(
          screensOf(options),
          name,
          contentLang,
        );

        if (!screen) {
          return alt;
        }

        return `<img src="${screen.src}" alt="${alt}"${title} width="${screen.width}" height="${screen.height}" class="docs-image docs-screen" loading="lazy" decoding="async" />`;
      },
    );

    // Cards first: the icon is chosen from the link as the author wrote it.
    result = result.replace(
      /(<a class="docs-card" href="([^"]*)"[^>]*>)<span class="docs-card__icon" aria-hidden="true"><\/span>/g,
      (_whole: string, open: string, href: string): string => {
        return `${open}<span class="docs-card__icon" aria-hidden="true">${svgIcon(iconForCard(DocsRender.unescapeAttribute(href)))}</span>`;
      },
    );

    result = result.replace(
      /(<div class="docs-card docs-card--static">)<span class="docs-card__icon" aria-hidden="true"><\/span>/g,
      (_whole: string, open: string): string => {
        return `${open}<span class="docs-card__icon" aria-hidden="true">${svgIcon(DOCS_DEFAULT_ICON)}</span>`;
      },
    );

    /*
     * A page links to another as /docs/<category>/<page>, with no language.
     * Served as written, that address redirects by the browser's language,
     * so a reader who picked German with an English browser was sent to
     * English by every link in the text. The link goes to the page in the
     * language being read instead.
     */
    if (options.lang) {
      result = result.replace(
        /(<a\b[^>]*?\bhref=")(\/docs\/[^"]*)(")/g,
        (whole: string, before: string, href: string, after: string) => {
          const parsed: {
            category: string;
            page: string;
            rest: string;
          } | null = parseDocsPageHref(DocsRender.unescapeAttribute(href));

          if (!parsed) {
            return whole;
          }

          return `${before}${escapeHtml(`/docs/${lang}/${parsed.category}/${parsed.page}${parsed.rest}`)}${after}`;
        },
      );
    }

    /*
     * A page written in French keeps each of French's marks on the line of
     * the words before or after it: the space before » ? ! : and ; and
     * after « is a no-break one, in the text and never in the code
     * (Common/Types/NoBreakSpaces).
     */
    if (setsPunctuationApart(contentLang)) {
      result = withFrenchSpacingInHtml(result);
    }

    return result;
  }

  private static resolveLanguage(lang: string | undefined): string {
    return lang && isSupportedDocsLanguage(lang) ? lang : DEFAULT_DOCS_LANGUAGE;
  }

  private static unescapeAttribute(value: string): string {
    return value
      .replace(/&quot;/g, '"')
      .replace(/&#39;/g, "'")
      .replace(/&lt;/g, "<")
      .replace(/&gt;/g, ">")
      .replace(/&amp;/g, "&");
  }
}
