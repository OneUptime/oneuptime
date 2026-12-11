import {
  DEFAULT_DOCS_LANGUAGE,
  DocsLanguageDirection,
  getDocsLanguageDirection,
  isSupportedDocsLanguage,
  makeT,
  SUPPORTED_DOCS_LANGUAGES,
  TranslateFn,
} from "./I18n";
import {
  buildReferenceNavigation,
  buildSearchIndex,
  findAdjacentPages,
  findNavLocation,
  ReferenceNavAdjacent,
  ReferenceNavLocation,
  ReferenceNavSection,
  ReferenceSearchEntry,
} from "./Navigation";
import DataTypeUtil from "./DataTypes";
import ResourceUtil from "./Resources";
import { ReferencePageSeo, getReferencePageSeo } from "./Seo";
import { AppApiRoute } from "Common/ServiceRoute";
import Dictionary from "Common/Types/Dictionary";
import { ExpressRequest } from "Common/Server/Utils/Express";
import { IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import { getPublicOrigin } from "Common/Server/Utils/Sitemap";
import DocsSiteLinksStore from "Common/Server/Utils/HelpAndSupport/DocsSiteLinksStore";
import { DocsSiteLinks } from "Common/Types/HelpAndSupport/HelpAndSupport";
import crypto from "crypto";
import zlib from "zlib";

export const REFERENCE_SEARCH_INDEX_CACHE_CONTROL: string =
  "public, max-age=600, stale-while-revalidate=86400";

export interface CachedSearchIndexPayload {
  body: Buffer;
  gzip: Buffer;
  hash: string;
}

export interface ReferenceRenderContext {
  lang: string;
  /** Which way the language is written; set on <html> as `dir`. */
  dir: DocsLanguageDirection;
  t: TranslateFn;
  supportedLanguages: typeof SUPPORTED_DOCS_LANGUAGES;
  currentPath: string;
  /*
   * Master admin APIs only exist for operators who run their own instance, so
   * the page and its nav links are hidden on the billing-enabled (SaaS) build —
   * the same rule Resources.ts applies to master-admin model docs.
   */
  showMasterAdminApis: boolean;
  /** Last URL segment, e.g. "introduction" or "monitor". "" when there is none. */
  currentPage: string;
  /** The sidebar (which the mobile drawer borrows) and the pager read this. */
  navSections: Array<ReferenceNavSection>;
  /** Previous/next links for the pager. Both null on pages outside the nav. */
  pager: ReferenceNavAdjacent;
  /** Where the current page sits in the tree; null for pages outside it. */
  currentLocation: ReferenceNavLocation | null;
  /*
   * The page's canonical address and its translations' (Utils/Seo.ts),
   * which the head writes on every page but the 404. Null with no page.
   */
  seo: ReferencePageSeo | null;
}

/*
 * Navigation is identical for every request in a language, and building it
 * instantiates every documented model, so it is built once per language and
 * held. The registries it reads are fixed at boot.
 */
const navigationCache: Dictionary<Array<ReferenceNavSection>> = {};
const searchIndexCache: Dictionary<Array<ReferenceSearchEntry>> = {};
const searchIndexPayloadCache: Dictionary<CachedSearchIndexPayload> = {};

export function getNavigationForLanguage(
  lang: string,
): Array<ReferenceNavSection> {
  const cached: Array<ReferenceNavSection> | undefined = navigationCache[lang];

  if (cached) {
    return cached;
  }

  const sections: Array<ReferenceNavSection> = buildReferenceNavigation({
    t: makeT(lang),
    resources: ResourceUtil.getResources(),
    dataTypes: DataTypeUtil.getDataTypes(),
    showMasterAdminApis: !IsBillingEnabled,
  });

  navigationCache[lang] = sections;

  return sections;
}

export function getSearchIndexForLanguage(
  lang: string,
): Array<ReferenceSearchEntry> {
  const cached: Array<ReferenceSearchEntry> | undefined =
    searchIndexCache[lang];

  if (cached) {
    return cached;
  }

  const apiPathBySlug: Record<string, string> = {};
  const apiPrefix: string = AppApiRoute.toString();

  for (const resource of ResourceUtil.getResources()) {
    const crudPath: string | undefined = resource.model.crudApiPath?.toString();
    apiPathBySlug[resource.path] = crudPath
      ? `${apiPrefix}${crudPath}`
      : `${apiPrefix}/${resource.path}`;
  }

  const index: Array<ReferenceSearchEntry> = buildSearchIndex(
    getNavigationForLanguage(lang),
    apiPathBySlug,
  );

  searchIndexCache[lang] = index;

  return index;
}

/*
 * Serialised and pre-gzipped search index payload for /reference/search-index/:lang.json,
 * built once per language and held for the life of the process. Both the API
 * Reference's own command palette (loaded lazily on first open) and the Docs
 * site's cross-site search read it.
 */
export function getSearchIndexPayloadForLanguage(
  lang: string,
): CachedSearchIndexPayload {
  const cached: CachedSearchIndexPayload | undefined =
    searchIndexPayloadCache[lang];

  if (cached) {
    return cached;
  }

  const entries: Array<ReferenceSearchEntry> = getSearchIndexForLanguage(lang);
  const body: Buffer = Buffer.from(
    JSON.stringify({
      lang: lang,
      entries: entries.map((entry: ReferenceSearchEntry) => {
        return {
          name: entry.name,
          slug: entry.slug,
          section: entry.section,
          sectionId: entry.sectionId,
          description: entry.description,
          apiPath: entry.apiPath || "",
          url: `/reference/${lang}/${entry.slug}`,
        };
      }),
    }),
    "utf8",
  );
  const payload: CachedSearchIndexPayload = {
    body: body,
    gzip: zlib.gzipSync(body),
    hash: crypto
      .createHash("sha256")
      .update(body)
      .digest("base64url")
      .slice(0, 32),
  };

  searchIndexPayloadCache[lang] = payload;

  return payload;
}

/** Only used by tests, which build navigation for several languages in one process. */
export function clearNavigationCaches(): void {
  for (const key of Object.keys(navigationCache)) {
    delete navigationCache[key];
  }

  for (const key of Object.keys(searchIndexCache)) {
    delete searchIndexCache[key];
  }

  for (const key of Object.keys(searchIndexPayloadCache)) {
    delete searchIndexPayloadCache[key];
  }
}

/*
 * A page's context with what its top bar and footer link to (#10940): Slack,
 * Support and GitHub, as this server's Admin Dashboard > Settings > Help and
 * Support says (the reader the App hands DocsSiteLinksStore). Null without
 * one, and a view rendered so links to what it always did.
 */
export interface ReferencePageRenderContext extends ReferenceRenderContext {
  helpLinks: DocsSiteLinks | null;
}

export async function buildPageRenderContext(
  req: ExpressRequest,
): Promise<ReferencePageRenderContext> {
  return {
    ...buildRenderContext(req),
    helpLinks: await DocsSiteLinksStore.getLinks(req),
  };
}

/*
 * Build the per-request rendering context (language, translation function,
 * canonical path, navigation) every API Reference view receives.
 */
export function buildRenderContext(
  req: ExpressRequest,
): ReferenceRenderContext {
  const langParam: string = req.params["lang"] || "";
  const lang: string = isSupportedDocsLanguage(langParam)
    ? langParam
    : DEFAULT_DOCS_LANGUAGE;
  const currentPage: string = req.params["page"] || "";
  const navSections: Array<ReferenceNavSection> =
    getNavigationForLanguage(lang);

  return {
    lang: lang,
    dir: getDocsLanguageDirection(lang),
    t: makeT(lang),
    supportedLanguages: SUPPORTED_DOCS_LANGUAGES,
    /*
     * A page's own address, whatever query this request named it with: the
     * page is kept for every one of them (Utils/ReferencePageCache.ts).
     */
    currentPath: currentPage
      ? `/reference/${lang}/${currentPage}`
      : req.originalUrl,
    showMasterAdminApis: !IsBillingEnabled,
    currentPage: currentPage,
    navSections: navSections,
    pager: findAdjacentPages(navSections, currentPage),
    currentLocation: findNavLocation(navSections, currentPage),
    seo: currentPage
      ? getReferencePageSeo({
          origin: getPublicOrigin(),
          page: currentPage,
          lang: lang,
        })
      : null,
  };
}
