import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import IconProp from "Common/Types/Icon/IconProp";
import Link from "Common/Types/Link";
import Icon from "Common/UI/Components/Icon/Icon";
import UILink from "Common/UI/Components/Link/Link";
import { getPoweredByLink } from "Common/UI/Utils/ProductBranding";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";
import LanguageSwitcher from "../LanguageSwitcher/LanguageSwitcher";
import ThemeSwitch from "../ThemeSwitch/ThemeSwitch";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { useStatusPageTheme } from "../../Utils/StatusPageTheme";
import { doesStatusPageThemeFollowDevice } from "Common/Types/StatusPage/StatusPageTheme";

export const FOOTER_VISITOR_CONTROLS_TEST_ID: string =
  "status-page-footer-visitor-controls";

export const FOOTER_VISITOR_CONTROLS_CLASS_NAME: string =
  "flex items-center justify-center gap-3 md:justify-start";

export const FOOTER_LINKS_CLASS_NAME: string =
  "flex flex-wrap items-center justify-center gap-x-5 gap-y-2 md:justify-start md:gap-x-6";

export interface ComponentProps {
  copyright?: string | undefined;
  links: Array<Link>;
  className?: string | undefined;
  innerClassName?: string | undefined;
  copyrightClassName?: string | undefined;
  linksClassName?: string | undefined;
  hidePoweredByOneUptimeBranding?: boolean | undefined;
  enabledLanguages?: Array<string> | null | undefined;
  isPrivateStatusPage?: boolean | undefined;
  isPreview?: boolean | undefined;
}

const StatusPageFooter: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  const { theme } = useStatusPageTheme();

  const customLinks: Array<Link> = (props.links || []).filter((link: Link) => {
    return Boolean(link.title);
  });
  const showRssLink: boolean = !props.isPrivateStatusPage;
  const rssRoute: Route | null = showRssLink
    ? RouteUtil.populateRouteParams(
        props.isPreview
          ? (RouteMap[PageMap.PREVIEW_RSS] as Route)
          : (RouteMap[PageMap.RSS] as Route),
      )
    : null;

  const hasNavigationLinks: boolean = customLinks.length > 0 || showRssLink;
  const showPoweredBy: boolean = !props.hidePoweredByOneUptimeBranding;
  /*
   * "Powered by" the product: OneUptime, linking to oneuptime.com, or the
   * name the installation goes by (ProductBranding - the sentence is
   * translated with it), linking to its website, or to nothing when it
   * has none.
   */
  const poweredBy: { name: string; url: string | null } | null = showPoweredBy
    ? getPoweredByLink()
    : null;
  const copyrightText: string = (props.copyright || "").trim();
  const hasBottomRow: boolean = Boolean(copyrightText) || showPoweredBy;

  return (
    <footer
      className={
        props.className ||
        "status-page-footer-band mt-auto w-full border-t border-gray-200 bg-white"
      }
    >
      <div
        className={
          props.innerClassName ||
          "mx-auto w-full max-w-5xl px-4 py-7 sm:px-6 sm:py-8"
        }
      >
        {/*
         * Top row: customer links + RSS feed utility on the start side,
         * compact visitor preferences (language picker + light/dark switch)
         * anchored on the end side. Centred on phones, cleanly split on md+.
         */}
        <div
          className={`flex flex-col items-center gap-4 md:flex-row md:items-center ${
            hasNavigationLinks ? "md:justify-between" : "md:justify-end"
          }`}
        >
          {hasNavigationLinks && (
            <div className={props.linksClassName || FOOTER_LINKS_CLASS_NAME}>
              {customLinks.map((link: Link, i: number) => {
                return (
                  <UILink
                    key={i}
                    className="status-page-footer-link rounded text-sm font-medium text-gray-600 transition-colors duration-150 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-gray-500 focus-visible:ring-offset-2"
                    to={link.to}
                    openInNewTab={link.openInNewTab}
                  >
                    {link.title}
                  </UILink>
                );
              })}

              {customLinks.length > 0 && rssRoute && (
                <span
                  aria-hidden="true"
                  className="status-page-footer-sep max-md:hidden h-3.5 w-px bg-gray-200 md:inline-block"
                />
              )}

              {rssRoute && (
                <UILink
                  className="status-page-footer-link inline-flex items-center gap-1.5 rounded text-sm font-medium text-gray-600 transition-colors duration-150 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-gray-500 focus-visible:ring-offset-2"
                  to={rssRoute}
                  openInNewTab={true}
                >
                  <Icon
                    icon={IconProp.RSS}
                    className="h-3.5 w-3.5 flex-none text-gray-500"
                  />
                  <span>{t("footer.rssFeed")}</span>
                </UILink>
              )}
            </div>
          )}

          {/*
           * The ways a visitor makes the page their own, as one footer entry: the
           * language switcher and, on a page that follows each visitor's device,
           * their light / dark switch beside it (ThemeSwitch draws nothing on a
           * Light or Dark page). Centred on a phone, as every other footer entry
           * is, and at the row's end from md up.
           */}
          <div className="text-center text-sm text-gray-500 md:text-start">
            <div
              className={FOOTER_VISITOR_CONTROLS_CLASS_NAME}
              data-testid={FOOTER_VISITOR_CONTROLS_TEST_ID}
              data-follows-device={
                doesStatusPageThemeFollowDevice(theme) ? "true" : "false"
              }
            >
              <LanguageSwitcher
                enabledLanguages={props.enabledLanguages || null}
              />
              <ThemeSwitch />
            </div>
          </div>
        </div>

        {/*
         * Bottom row: copyright and subtle attribution badge, cleanly
         * separated from links and visitor controls by a quiet hairline.
         */}
        {hasBottomRow && (
          <div className="status-page-footer-divider mt-5 flex flex-col items-center gap-3 border-t border-gray-200/80 pt-5 md:flex-row md:items-center md:justify-between">
            {copyrightText ? (
              <div className={props.copyrightClassName || ""}>
                <p
                  className="text-center text-xs font-medium text-gray-500 md:text-start"
                  dir="auto"
                >
                  &copy; {copyrightText}
                </p>
              </div>
            ) : (
              <div />
            )}

            {poweredBy &&
              (poweredBy.url ? (
                <UILink
                  className="status-page-footer-powered inline-flex items-center gap-1.5 rounded-full border px-3 py-1 text-xs font-medium transition-all duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-gray-500 focus-visible:ring-offset-2"
                  to={URL.fromString(poweredBy.url)}
                  openInNewTab={true}
                >
                  <span
                    aria-hidden="true"
                    className="h-1.5 w-1.5 flex-none rounded-full bg-emerald-500"
                  />
                  <span>{t("footer.poweredBy")}</span>
                </UILink>
              ) : (
                <span className="status-page-footer-powered inline-flex items-center gap-1.5 rounded-lg border px-3 py-1 text-xs font-medium">
                  <span
                    aria-hidden="true"
                    className="h-1.5 w-1.5 flex-none rounded-full bg-emerald-500"
                  />
                  <span>{t("footer.poweredBy")}</span>
                </span>
              ))}
          </div>
        )}
      </div>
    </footer>
  );
};

export default StatusPageFooter;
