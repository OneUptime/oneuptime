import PageMap from "../../Utils/PageMap";
import IconProp from "Common/Types/Icon/IconProp";

/*
 * What an entry of the index Search (Cmd/Ctrl+K) reads is, and when one is
 * offered (PageSearchIndex.ts holds the entries). A file of its own so the
 * palette's helpers (DashboardCommandPaletteHelpers), which parts every
 * page draws import - the keyboard shortcuts, Quick Create - read these
 * without the index: the index is fetched with the palette, once the page
 * has settled, not in every page's first load (#12412).
 *
 * Kept free of React and of Common/UI so the App tests can read it.
 */

// When a page is offered: some exist only on SaaS or behind a project flag.
export enum PageSearchGate {
  // Billing, invoices and AI credits exist only where billing is turned on.
  Billing = "billing",
  // Monitor groups are behind a per-project feature flag.
  MonitorGroups = "monitor-groups",
  /*
   * The switches that turn off recording of the setup pages (#6834) are
   * shown only where OneUptime Cloud records them.
   */
  DashboardRecording = "dashboard-recording",
  /*
   * The Mobile Apps page, where the server offers the mobile app: not where
   * its admins took it away (Admin Dashboard > Settings > Help and Support,
   * #10866), as the settings menu lists no such page there.
   */
  MobileApp = "mobile-app",
}

// What someone must be allowed to do for an action to be offered.
export enum PageSearchPermission {
  DeleteProject = "delete-project",
}

/*
 * Something people search for by what they want to do rather than by the
 * page it is done on: "Delete Project" is done on the Danger Zone page.
 * Selecting it opens that page.
 */
export interface PageSearchAction {
  // Stable, and unique in the index: recents remember it.
  id: string;
  title: string;
  keywords?: Array<string> | undefined;
  icon?: IconProp | undefined;
  // Offered only to people who may do it.
  permission?: PageSearchPermission | undefined;
  /*
   * The place on the page it is done at (its "#" name, a card's place): a
   * card folded under the page's More settings opens there, so a result
   * never lands on a page with what it was for hidden.
   */
  anchor?: string | undefined;
  /*
   * A query string the page reads to open on the action, with its "?", in
   * place of the page's own: "Import from PagerDuty" opens the importer on
   * PagerDuty's connect step.
   */
  queryString?: string | undefined;
  /*
   * Names put into the title's {{placeholders}} once it is translated -
   * brands, never translated themselves: "Import from {{tool}}" with
   * { tool: "PagerDuty" }.
   */
  titleValues?: Record<string, string> | undefined;
  /*
   * Named for another product (a tool OneUptime imports from): it gives way
   * in Search to OneUptime's own pages that hold the word typed, so "pager"
   * opens On-Call Policies before "Import from PagerDuty"
   * (PALETTE_SEARCH_PENALTY).
   */
  isNamedForAnotherProduct?: boolean | undefined;
  /*
   * Found only by a query that holds one of these names whole: a tool whose
   * name starts with a word OneUptime's own pages go by ("incident.io",
   * Incidents) is offered for "incident.io" or "incidentio", never for
   * "incident" (PaletteCommand.foundOnlyByWholeName, #7034).
   */
  foundOnlyByWholeName?: Array<string> | undefined;
}

/*
 * A setting a page holds, by the name its card or switch shows, in English as
 * the page writes it. Gated like a page where the setting is: Customer
 * Support Access is on OneUptime Cloud only.
 */
export interface PageSearchSetting {
  name: string;
  gate?: PageSearchGate | undefined;
  /*
   * Its card's place on the page, for a card folded under the page's More
   * settings: the result opens the fold there (as PageSearchAction.anchor),
   * so it never lands on a page with the setting it was for hidden.
   */
  anchor?: string | undefined;
}

export interface PageSearchPage {
  // The page's key in RouteMap: a PageMap key, or a generated Developer page.
  page: PageMap | string;
  title: string;
  // Former menu titles kept for Search so renamed pages are still found (#11669).
  formerTitles?: Array<string> | undefined;
  icon?: IconProp | undefined;
  keywords?: Array<string> | undefined;
  /*
   * The settings the page holds, by the names their cards and switches show:
   * each is a result of its own that opens the page (see the note at the
   * top).
   */
  settings?: Array<string | PageSearchSetting> | undefined;
  // A query string the menu's link carries, with its "?".
  queryString?: string | undefined;
  gate?: PageSearchGate | undefined;
  actions?: Array<PageSearchAction> | undefined;
}

export interface PageSearchSection {
  // The menu section the pages sit in. Left out for a product's tabs.
  title?: string | undefined;
  gate?: PageSearchGate | undefined;
  pages: Array<PageSearchPage>;
}

export interface PageSearchArea {
  // Stable id, used in tests and to tell areas apart.
  id: string;
  /*
   * The area's name. A result's breadcrumb starts with the products menu's
   * name for `productPage` when there is one, so the two always agree; this
   * is the name when the products menu has none.
   */
  title: string;
  // Former product titles kept for Search so renamed products are still found (#11669).
  formerTitles?: Array<string> | undefined;
  productPage?: PageMap | undefined;
  icon: IconProp;
  iconColor: string;
  sections: Array<PageSearchSection>;
}
