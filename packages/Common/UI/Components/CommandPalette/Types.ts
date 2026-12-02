import IconProp from "../../../Types/Icon/IconProp";
import { KeyboardShortcutKey } from "../KeyboardShortcut/KeyboardKey";

/**
 * One executable entry in the command palette: a page to jump to, or an
 * action to run. Commands are static (known before the user types) — async
 * results from the backend go through PaletteSearchProvider instead.
 */
export interface PaletteCommand {
  /** Stable unique id — recents are persisted as a list of these ids. */
  id: string;
  title: string;
  description?: string | undefined;
  icon?: IconProp | undefined;
  /** Tailwind color name like "blue" | "purple" — same convention as NavBar items. */
  iconColor?: string | undefined;
  /** Section the command is grouped under when browsing (e.g. "Essentials"). */
  category: string;
  /**
   * Other names for the command that are not in its title ("pager" for
   * On-Call, "delete project" for the Danger Zone). Matched like a weaker
   * title.
   */
  keywords?: Array<string> | undefined;
  /**
   * The title itself in other words, matched exactly as the title is: the
   * English title behind a translated one, so "api keys" still opens
   * "API-Schlüssel" first in German. Never shown.
   */
  titleAliases?: Array<string> | undefined;
  /**
   * Where the command lives, outermost first: ["Project Settings",
   * "Advanced"] for API Keys. Shown under the title instead of the
   * description, so two pages that are both called "Custom Fields" can be
   * told apart, and searched as context: "incident custom fields" finds the
   * Incidents one. A command with a breadcrumb is not searched by its
   * category.
   */
  breadcrumb?: Array<string> | undefined;
  /**
   * More words for the breadcrumb that are searched but never shown, such as
   * the English names behind a translated breadcrumb.
   */
  breadcrumbKeywords?: Array<string> | undefined;
  /**
   * Offered only to someone searching. Browsing lists the catalog without
   * it (it would be hundreds of rows), but it can still show under Recent.
   */
  isSearchOnly?: boolean | undefined;
  /**
   * The id of the command for the page this one is on: a setting found by
   * the name its card shows ("SAML", on Settings > SSO). When the page is
   * listed too, this comes right after it, never before it: "saml" and
   * "single sign-on" open SSO first, then its SAML card.
   */
  onPageCommandId?: string | undefined;
  /**
   * Breaks a tie between two commands that match a search equally well:
   * the higher goes first (0 when left out). The Dashboard puts its products
   * above its pages, and pages above actions and quick links, so "pager"
   * opens On-Call Duty, then On-Call Policies.
   */
  searchPriority?: number | undefined;
  /**
   * Points a match on this command gives up (0 when left out): a command
   * named for something other than OneUptime's own pages - "Import from
   * PagerDuty" - gives way to a page that holds the word typed as one of
   * its other names, so "pager" still opens On-Call Policies first, and
   * "pagerduty", which no page holds, opens the import.
   */
  searchPenalty?: number | undefined;
  /**
   * Found only by a query that holds one of these names whole - case,
   * spaces and punctuation aside - for a command named for something whose
   * name starts with a word OneUptime's own pages go by: "Import from
   * incident.io" is found by "incident.io", "incidentio" or "import from
   * incident io", and never by "incident" or "incidents", which open
   * Incidents (#7034). A name with no letter or digit in it is left out;
   * left out or empty, the command is found as any other.
   */
  foundOnlyByWholeName?: Array<string> | undefined;
  /** Optional shortcut hint rendered as keycaps on the row. */
  shortcut?: Array<KeyboardShortcutKey> | undefined;
  onSelect: () => void;
  /** Optional handler invoked on Cmd/Ctrl+Enter to open the item in a new tab. */
  onOpenInNewTab?: (() => void) | undefined;
}

/** One row returned by an async search provider. */
export interface PaletteSearchResult {
  /** Unique within the provider's result set. */
  id: string;
  title: string;
  description?: string | undefined;
  /**
   * Where the result lives, outermost first, drawn as a command's is in
   * place of the description: ["Status Pages", "Acme Status", "Security"]
   * for a status page's Single Sign-On.
   */
  breadcrumb?: Array<string> | undefined;
  icon?: IconProp | undefined;
  /** Tailwind color name like "blue" | "purple" — same convention as NavBar items. */
  iconColor?: string | undefined;
  /** Optional stable command id persisted into recents when selected. */
  recentCommandId?: string | undefined;
  onSelect: () => void;
  /** Optional handler invoked on Cmd/Ctrl+Enter to open the result in a new tab. */
  onOpenInNewTab?: (() => void) | undefined;
}

/**
 * Async source of palette rows (e.g. "search monitors by name"). Providers
 * run in parallel once the query is long enough; a provider that rejects
 * shows nothing — it must never take the palette down with it.
 */
export interface PaletteSearchProvider {
  /** Stable unique id, also used in section test ids. */
  id: string;
  /** Section heading shown above this provider's results. */
  title: string;
  search: (searchText: string) => Promise<Array<PaletteSearchResult>>;
}
