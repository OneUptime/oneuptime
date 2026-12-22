import Logo from "../Logo/Logo";
import LogoPlate from "../Logo/LogoPlate";
import Route from "Common/Types/API/Route";
import Link from "Common/Types/Link";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import UILink from "Common/UI/Components/Link/Link";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import React, {
  FunctionComponent,
  ReactElement,
  useState,
  useEffect,
  useRef,
} from "react";
import { useTranslation } from "react-i18next";

export interface ComponentProps {
  links: Array<Link>;
  /*
   * Where the page's logo is read from (Utils/StatusPageImages): nothing
   * for a page with none.
   */
  logoUrl?: string | undefined;
  // The logo made for the dark theme, shown instead while the page is dark.
  darkLogoUrl?: string | undefined;
  logoAltText?: string | undefined;
  /*
   * The page's name as its visitors read it (Common/Types/StatusPage/
   * StatusPagePublicName), drawn where the logo would be on a page with
   * none (#7467).
   */
  name?: string | undefined;
  // The page's Overview, where its name leads, as its logo does.
  overviewRoute?: Route | undefined;
  /*
   * The first enabled subscribe channel route when subscriptions are enabled on
   * this status page; renders a neutral-accent Subscribe pill in the masthead.
   */
  subscribeRoute?: Route | undefined;
  isOnSubscribePage?: boolean | undefined;
  onLogoClicked: () => void;
}

// The page's name, where a page with no logo has its logo (#7467).
export const STATUS_PAGE_NAME_TEST_ID: string = "status-page-name";
export const STATUS_PAGE_HEADER_SUBSCRIBE_TEST_ID: string =
  "status-page-header-subscribe";

export const STATUS_PAGE_BRAND_MARK_TEST_ID: string = "status-page-brand-mark";

/*
 * The name, as large as a logo is tall beside the header's links, and a
 * link to the page's Overview, as the logo is. A long name wraps under
 * itself rather than pushing the links off the line.
 */
export const STATUS_PAGE_NAME_CLASS_NAME: string =
  "status-page-brand-title rounded break-words text-xl font-semibold leading-tight tracking-[-0.025em] text-gray-900 transition-colors duration-150 hover:text-gray-700 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-gray-500 sm:text-2xl";

const StatusPageHeader: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  const [isMobileMenuOpen, setIsMobileMenuOpen] = useState<boolean>(false);
  const mobileMenuRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);

  /*
   * Close the mobile menu on outside click or Escape. Keeping both handlers
   * scoped to `isMobileMenuOpen` ensures keyboard users can dismiss the
   * dropdown cleanly and return focus to the menu toggle button.
   */
  useEffect(() => {
    if (!isMobileMenuOpen) {
      return undefined;
    }

    const handleClickOutside: (event: MouseEvent) => void = (
      event: MouseEvent,
    ): void => {
      if (
        mobileMenuRef.current &&
        event.target instanceof Node &&
        !mobileMenuRef.current.contains(event.target)
      ) {
        setIsMobileMenuOpen(false);
      }
    };

    const handleKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (event.key === "Escape") {
        event.preventDefault();
        setIsMobileMenuOpen(false);
        const toggleButton: HTMLElement | null =
          mobileMenuRef.current?.querySelector<HTMLElement>(
            '[data-testid="mobile-header-toggle"]',
          ) || null;
        toggleButton?.focus();
      }
    };

    document.addEventListener("mousedown", handleClickOutside);
    document.addEventListener("keydown", handleKeyDown);

    return () => {
      document.removeEventListener("mousedown", handleClickOutside);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [isMobileMenuOpen]);

  const hasLinks: boolean = Boolean(props.links && props.links.length > 0);
  const hasSubscribe: boolean = Boolean(props.subscribeRoute);
  const hasLogo: boolean = Boolean(props.logoUrl || props.darkLogoUrl);

  /*
   * A page with no logo names itself here: a new page has none, and its
   * header was empty - a visitor could not tell whose status it was
   * (#7467). A page with a logo is named by the logo, and its alt text.
   */
  const name: string = (props.name || "").trim();
  const hasName: boolean = !hasLogo && Boolean(name);

  if (!hasLogo && !hasLinks && !hasName && !hasSubscribe) {
    return <></>;
  }

  /*
   * This deliberately does not use Common's <Header>. That component used to wrap its
   * rightComponents in "hidden lg:flex", which hid this header's links — and
   * the mobile menu button meant to replace them — on every viewport under
   * 1024px. The status page header is a logo, a row of links, and an optional
   * Subscribe CTA; a plain flex row with md: breakpoints is both simpler and
   * correct.
   */
  return (
    <div className="status-page-header flex items-center justify-between gap-3 pb-2.5 pt-4 sm:gap-4 sm:pb-3 sm:pt-5">
      <div className="flex min-h-[2.5rem] min-w-0 items-center">
        {hasName ? (
          <div className="flex min-w-0 items-center gap-2.5 sm:gap-3">
            {/*
             * Brand-agnostic geometric signal emblem for pages without an
             * uploaded logo: anchors the title lockup with crisp architectural
             * presence while keeping status-page-name pure text for visitors
             * and screen readers.
             */}
            <span
              aria-hidden="true"
              data-testid={STATUS_PAGE_BRAND_MARK_TEST_ID}
              className="status-page-brand-mark flex h-7 w-7 flex-none items-center justify-center rounded-[8px] sm:h-9 sm:w-9 sm:rounded-[10px]"
            >
              <svg
                viewBox="0 0 20 20"
                fill="none"
                className="h-3.5 w-3.5 sm:h-[18px] sm:w-[18px]"
                aria-hidden="true"
              >
                <path
                  d="M2.5 10.5H5.5L7.6 5.25L10.75 14.75L13.1 8.5L14.6 10.5H17.5"
                  stroke="currentColor"
                  strokeWidth="1.9"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                />
              </svg>
            </span>
            <UILink
              className={STATUS_PAGE_NAME_CLASS_NAME}
              dataTestId={STATUS_PAGE_NAME_TEST_ID}
              {...(props.overviewRoute
                ? { to: props.overviewRoute }
                : { onClick: props.onLogoClicked })}
            >
              {/* The page owner's words, read the way they are written. */}
              <IsolatedText text={name} />
            </UILink>
          </div>
        ) : (
          <></>
        )}
        {hasLogo && (
          <LogoPlate
            id="status-page-logo"
            className="flex items-center"
            darkLogo={
              props.darkLogoUrl ? (
                <Logo
                  imageUrl={props.darkLogoUrl}
                  alt={props.logoAltText}
                  onClick={() => {
                    props.onLogoClicked();
                  }}
                />
              ) : undefined
            }
          >
            {props.logoUrl ? (
              <Logo
                imageUrl={props.logoUrl}
                alt={props.logoAltText}
                onClick={() => {
                  props.onLogoClicked();
                }}
              />
            ) : undefined}
          </LogoPlate>
        )}
      </div>

      {(hasLinks || hasSubscribe) && (
        <div className="relative flex min-h-[2.75rem] flex-none items-center gap-1.5 sm:gap-3">
          {/* Desktop: every link inline. */}
          {hasLinks && (
            <div className="max-md:hidden md:flex md:items-center md:gap-1">
              {props.links.map((link: Link, i: number) => {
                return (
                  <UILink
                    key={i}
                    className="status-page-header-link rounded-lg px-2.5 py-1.5 text-sm font-medium text-gray-600 transition-colors duration-150 hover:bg-gray-100/80 hover:text-gray-900 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-gray-500"
                    to={link.to}
                    openInNewTab={link.openInNewTab}
                  >
                    {link.title}
                  </UILink>
                );
              })}
            </div>
          )}

          {hasSubscribe && props.subscribeRoute && (
            <UILink
              to={props.subscribeRoute}
              dataTestId={STATUS_PAGE_HEADER_SUBSCRIBE_TEST_ID}
              ariaCurrent={props.isOnSubscribePage ? "page" : undefined}
              className={
                props.isOnSubscribePage
                  ? "status-page-header-subscribe-active inline-flex items-center gap-1.5 rounded-full border border-gray-300 bg-gray-100 px-3 py-1.5 text-xs font-semibold text-gray-900 transition-all duration-150 hover:bg-gray-200 focus:outline-none focus-visible:ring-2 focus-visible:ring-gray-500 focus-visible:ring-offset-2 sm:px-4 sm:text-sm"
                  : "status-page-header-subscribe inline-flex items-center gap-1.5 rounded-full bg-gray-900 px-3 py-1.5 text-xs font-semibold text-white transition-all duration-150 hover:bg-gray-800 active:scale-[0.98] focus:outline-none focus-visible:ring-2 focus-visible:ring-gray-500 focus-visible:ring-offset-2 sm:px-4 sm:text-sm"
              }
            >
              <Icon icon={IconProp.Bell} className="h-3.5 w-3.5 flex-none" />
              <span>{t("nav.subscribe")}</span>
            </UILink>
          )}

          {/*
           * Mobile: collapse the same links behind a menu button. Rendered
           * unconditionally and hidden with md:hidden — deciding in JS from
           * window.innerWidth made the button pop in after the first paint.
           */}
          {hasLinks && (
            <div className="md:hidden" ref={mobileMenuRef}>
              <Button
                buttonStyle={ButtonStyleType.OUTLINE}
                onClick={() => {
                  return setIsMobileMenuOpen(!isMobileMenuOpen);
                }}
                className="p-2"
                icon={isMobileMenuOpen ? IconProp.Close : IconProp.More}
                dataTestId="mobile-header-toggle"
                /*
                 * An icon alone: named for what it opens, open or closed, so a
                 * screen reader hears more than "button".
                 */
                ariaLabel={t("a11y.moreLinks")}
                isAriaLabelTranslated={true}
                ariaExpanded={isMobileMenuOpen}
              />

              {isMobileMenuOpen && (
                <div className="status-page-header-mobile-menu animate-slide-down absolute end-0 top-full z-50 mt-2 min-w-48 rounded-xl border border-gray-200 bg-white py-1.5 shadow-lg">
                  {props.links.map((link: Link, i: number) => {
                    return (
                      <div key={i} className="block">
                        <UILink
                          className="flex min-h-[44px] items-center px-4 py-2 text-sm font-medium text-gray-700 transition-colors hover:bg-gray-50 hover:text-gray-900"
                          to={link.to}
                          openInNewTab={link.openInNewTab}
                          onClick={() => {
                            return setIsMobileMenuOpen(false);
                          }}
                        >
                          {link.title}
                        </UILink>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          )}
        </div>
      )}
    </div>
  );
};

export default StatusPageHeader;
