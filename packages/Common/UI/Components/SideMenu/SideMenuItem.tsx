import useTranslateValue from "../../Utils/Translation";
import { PRODUCT_TEXT_CLASS_NAME } from "../../Utils/ProductText";
import Badge, { BadgeType } from "../Badge/Badge";
import Icon from "../Icon/Icon";
import UILink, { LinkAriaCurrent } from "../Link/Link";
import IconProp from "../../../Types/Icon/IconProp";
import Route from "../../../Types/API/Route";
import Link from "../../../Types/Link";
import React, { FunctionComponent, useContext } from "react";
import {
  getDrawnLanguage,
  getMenuWordsBreakClassName,
  getSideMenuEntryCurrent,
  SIDE_MENU_ITEM_BADGES_TEST_ID,
  SIDE_MENU_ITEM_CONTENT_TEST_ID,
  SIDE_MENU_ITEM_TITLE_TEST_ID,
  SIDE_MENU_LONG_WORDS,
} from "./SideMenuEntryState";
import HyphenatedWords from "../HyphenatedWords/HyphenatedWords";
import SideMenuRowListContext, { isRowListLink } from "./SideMenuRowPage";
import SideMenuIconLink from "./SideMenuIconLink";
import SideMenuIconsOnlyContext from "./SideMenuIconsOnly";
import { getCrumbTitle, getCrumbTitleEnglish } from "../Page/RecordNameInTrail";

export interface ComponentProps {
  link: Link;
  activeRoute?: Link["to"] | undefined;
  activeRoutes?: Array<Link["to"]> | undefined;
  showAlert?: undefined | boolean;
  showWarning?: undefined | boolean;
  badge?: undefined | number;
  badgeType?: BadgeType | undefined;
  /*
   * What the badge's count means, for a screen reader, in the reader's
   * language already ("23 need attention"). Without it the count is read
   * as it stands, after the title.
   */
  badgeLabel?: undefined | string;
  icon?: undefined | IconProp;
  className?: undefined | string;
  /*
   * Optional uppercase sub-group heading drawn above this row inside a large
   * section (e.g., grouping the Project Settings > AI pages so inbound vs
   * outbound MCP and models vs activity read apart at a glance).
   */
  groupLabel?: undefined | string;
  /*
   * Optional short helper line under the title (never part of the row's
   * title test id, so menu assertions still read the title alone).
   */
  subtitle?: undefined | string;
  subItemLink?: undefined | Link;
  subItemIcon?: undefined | IconProp;
}

/*
 * One navigation row.
 *
 * The icon is drawn bare rather than inside a filled chip. A chip per row
 * turns a fifteen-entry menu into a column of grey squares that all read the
 * same, and it costs ~28px of the menu's width, which titles like "Scheduled
 * Maintenance" and "Recommendations" next to a badge need. The icon still
 * carries the active and hover colour; it just does it without a box around
 * it.
 *
 * A title is drawn whole, on as many lines as it takes. It used to be cut
 * to one line with an ellipsis, which in other languages cut the words that
 * say what a page is: French "Règles de taux de consommation" (Burn Rate
 * Rules) read "Règles de taux de con…", and a tablet's 160 pixels cut
 * English "Import from another tool" too. A word that fits on a line moves
 * there whole; one longer than the whole line (a German compound) is
 * hyphenated where its language breaks it, the title saying which language
 * it is in (getDrawnLanguage, HyphenatedWords), or else breaks at the edge
 * rather than running out of the menu. The icon and the rail keep to the
 * first line, so a row of one line is drawn exactly as before.
 *
 * So does the badge, beside a title whose words can share a line with it.
 * Beside a 224 pixel menu (a 768 to 1023 pixel window) a count leaves a
 * title some 120 pixels, and "Recommendations" (131) broke there as
 * "Recommendatio / ns", without a hyphen, in every browser: English is
 * never hyphenated, and the word fits a line of its own. Now a title whose
 * longest word cannot share its line with the badge keeps the whole line,
 * and the badge moves under it, at the row's end: the row lays out its
 * title at its narrowest (w-min) and wraps (flex-wrap) when even that and
 * the badge do not fit. Every other row is drawn as before.
 *
 * The entry for the page the user is on is lit, and says so to a screen
 * reader too (aria-current): "page" when it links to that very page, "true"
 * when the page sits under it - a role's page under Roles, a run's under
 * its runbook's Executions - and the entry marks it by its activeRoute, or
 * the menu finds the page is one of the rows of the list the entry leads to
 * (SideMenuRowPage: a node's page under Nodes).
 */
const SideMenuItem: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
) => {
  const { translateString, language } = useTranslateValue();
  const rowList: Route | null = useContext(SideMenuRowListContext);
  const isIconsOnly: boolean = useContext(SideMenuIconsOnlyContext);
  const mainCurrent: LinkAriaCurrent | undefined =
    getSideMenuEntryCurrent({
      link: props.link,
      activeRoute: props.activeRoute,
      activeRoutes: props.activeRoutes,
    }) || (isRowListLink(props.link, rowList) ? "true" : undefined);
  const isActive: boolean = mainCurrent !== undefined;
  const subItemCurrent: LinkAriaCurrent | undefined = props.subItemLink
    ? getSideMenuEntryCurrent({ link: props.subItemLink }) ||
      (isRowListLink(props.subItemLink, rowList) ? "true" : undefined)
    : undefined;
  const isSubItemActive: boolean = subItemCurrent !== undefined;
  /*
   * Looked up once, as a crumb's title is (getCrumbTitle): English is
   * looked up here; a record's name (Link.isRecordName) and a title the
   * page put in the reader's words already (Link.isTitleTranslated: the
   * Admin Dashboard's t("sideMenu.…")) are drawn as given. Looked up again,
   * a translation that is itself an English key read as another word
   * (#8225).
   */
  const translatedTitle: string = getCrumbTitle(props.link, translateString);
  const translatedSubItemTitle: string | undefined = props.subItemLink
    ? getCrumbTitle(props.subItemLink, translateString)
    : undefined;
  const titleLanguage: string | undefined = getDrawnLanguage({
    english: getCrumbTitleEnglish(props.link),
    drawn: translatedTitle,
    language: language,
  });
  const subItemTitleLanguage: string | undefined = getDrawnLanguage({
    english: props.subItemLink
      ? getCrumbTitleEnglish(props.subItemLink)
      : undefined,
    drawn: translatedSubItemTitle,
    language: language,
  });

  if (isIconsOnly) {
    return (
      <>
        <SideMenuIconLink
          link={props.link}
          title={translatedTitle}
          titleLanguage={titleLanguage}
          icon={props.icon}
          ariaCurrent={mainCurrent}
          className={props.className}
          badge={props.badge}
          badgeType={props.badgeType}
          badgeLabel={props.badgeLabel}
          showAlert={props.showAlert}
          showWarning={props.showWarning}
        />
        {props.subItemLink && translatedSubItemTitle && (
          <SideMenuIconLink
            link={props.subItemLink}
            title={translatedSubItemTitle}
            titleLanguage={subItemTitleLanguage}
            icon={props.subItemIcon}
            ariaCurrent={subItemCurrent}
            className={props.className}
          />
        )}
      </>
    );
  }

  const translatedGroupLabel: string | undefined = props.groupLabel
    ? translateString(props.groupLabel) || props.groupLabel
    : undefined;
  const translatedSubtitle: string | undefined = props.subtitle
    ? translateString(props.subtitle) || props.subtitle
    : undefined;

  return (
    <>
      {translatedGroupLabel && (
        <div
          className="px-3 pt-3 pb-1 text-[11px] font-semibold uppercase tracking-wider text-gray-500 first:pt-1"
          data-testid="side-menu-group-label"
        >
          {translatedGroupLabel}
        </div>
      )}
      {/* Main Menu Item */}
      <UILink
        className={`
          ${props.className || ""}
          group relative flex flex-wrap items-start justify-between gap-x-2
          pl-3 pr-2 py-1.5 rounded-md
          text-sm
          transition-colors duration-150 ease-out
          ${
            isActive
              ? "bg-indigo-50 text-indigo-700 font-semibold"
              : "font-medium text-gray-600 hover:bg-gray-50 hover:text-gray-900"
          }
        `}
        to={props.link.to}
        openInNewTab={props.link.openInNewTab}
        ariaCurrent={mainCurrent}
        onClick={() => {
          window.scrollTo({ top: 0, behavior: "smooth" });
        }}
      >
        {/*
         * The active rail. It sits inside the row's left padding rather than
         * outside it, so the row's background and the rail share one edge -
         * an accent bar floating in the gutter reads as a rendering artefact
         * once the row behind it is tinted. It runs the height of the title:
         * 16 pixels on a row of one line, as it always was, and down the
         * second line of a title that takes two.
         */}
        <div
          className={`
            absolute left-1
            w-0.5 rounded-full
            transition-all duration-150 ease-out
            ${isActive ? "top-2 bottom-2 bg-indigo-600" : "top-1/2 bottom-1/2 bg-transparent"}
          `}
        />

        {/*
         * Content Container: at its narrowest (its longest word) when the row
         * decides whether the badge shares the line, and as wide as the room
         * left beside the badge (grow) once it does.
         */}
        <div
          className="flex items-start w-min min-w-0 grow gap-2.5"
          data-testid={SIDE_MENU_ITEM_CONTENT_TEST_ID}
        >
          {props.icon && (
            <Icon
              icon={props.icon}
              className={`
                mt-0.5 h-4 w-4 flex-shrink-0
                transition-colors duration-150
                ${
                  isActive
                    ? "text-indigo-600"
                    : "text-gray-400 group-hover:text-gray-600"
                }
              `}
            />
          )}

          {/*
           * The title alone, without the badge's digits, which sit in the
           * same anchor: tests and the side-menu harness read a row's title
           * from this test id.
           */}
          <div className="min-w-0 flex-1">
            <span
              className={`block min-w-0 ${getMenuWordsBreakClassName({
                text: translatedTitle,
                lang: titleLanguage,
              })} transition-colors duration-150 ${PRODUCT_TEXT_CLASS_NAME}`}
              data-testid={SIDE_MENU_ITEM_TITLE_TEST_ID}
              lang={titleLanguage}
            >
              <HyphenatedWords
                text={translatedTitle}
                lang={titleLanguage}
                rule={SIDE_MENU_LONG_WORDS}
              />
            </span>
            {translatedSubtitle && (
              <span
                className="mt-0.5 block text-xs font-normal leading-snug text-gray-500"
                data-testid="side-menu-item-subtitle"
              >
                {translatedSubtitle}
              </span>
            )}
          </div>
        </div>

        {/*
         * Badge / Alert / Warning Container. One line tall, so a badge and
         * the indicators sit level with the title's first line - or, under a
         * title whose longest word needs the whole line, at the row's end
         * on the line below (ml-auto). Drawn only when it holds something:
         * a count of none draws no badge, and an empty container would take
         * the row's gap beside the title, or a line of its own below it.
         */}
        {(Boolean(props.badge) || props.showAlert || props.showWarning) && (
          <div
            className="flex h-5 items-center gap-1.5 ml-auto flex-shrink-0"
            data-testid={SIDE_MENU_ITEM_BADGES_TEST_ID}
          >
            {props.badge !== undefined && (
              <Badge
                badgeCount={props.badge}
                badgeType={props.badgeType}
                label={props.badgeLabel}
              />
            )}
            {props.showAlert && (
              <Icon icon={IconProp.Error} className="text-red-500 h-4 w-4" />
            )}
            {props.showWarning && (
              <Icon icon={IconProp.Alert} className="text-amber-500 h-4 w-4" />
            )}
          </div>
        )}
      </UILink>

      {/* Sub Item */}
      {props.subItemLink && (
        <div className="ml-5 border-l border-gray-200 pl-2">
          <UILink
            className={`
              ${props.className || ""}
              group relative flex items-start justify-between
              px-2 py-1.5 rounded-md
              text-sm font-medium
              transition-colors duration-150 ease-out
              ${
                isSubItemActive
                  ? "bg-indigo-50 text-indigo-700"
                  : "text-gray-500 hover:bg-gray-50 hover:text-gray-900"
              }
            `}
            to={props.subItemLink.to}
            ariaCurrent={subItemCurrent}
            onClick={() => {
              window.scrollTo({ top: 0, behavior: "smooth" });
            }}
          >
            <div className="flex items-start min-w-0 gap-2.5">
              <Icon
                icon={props.subItemIcon || IconProp.MinusSmall}
                className={`
                  mt-0.5 h-4 w-4 flex-shrink-0 transition-colors duration-150
                  ${
                    isSubItemActive
                      ? "text-indigo-600"
                      : "text-gray-400 group-hover:text-gray-600"
                  }
                `}
              />
              <span
                className={`min-w-0 ${getMenuWordsBreakClassName({
                  text: translatedSubItemTitle,
                  lang: subItemTitleLanguage,
                })}`}
                data-testid={SIDE_MENU_ITEM_TITLE_TEST_ID}
                lang={subItemTitleLanguage}
              >
                <HyphenatedWords
                  text={translatedSubItemTitle}
                  lang={subItemTitleLanguage}
                  rule={SIDE_MENU_LONG_WORDS}
                />
              </span>
            </div>
          </UILink>
        </div>
      )}
    </>
  );
};

export default SideMenuItem;
