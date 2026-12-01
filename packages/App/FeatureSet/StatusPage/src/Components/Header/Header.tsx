import Logo from "../Logo/Logo";
import LogoPlate from "../Logo/LogoPlate";
import Route from "Common/Types/API/Route";
import Link from "Common/Types/Link";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import UILink from "Common/UI/Components/Link/Link";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import IconProp from "Common/Types/Icon/IconProp";
import File from "Common/Models/DatabaseModels/File";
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
  logo?: File | undefined;
  // The logo made for the dark theme, shown instead while the page is dark.
  darkLogo?: File | undefined;
  logoAltText?: string | undefined;
  /*
   * The page's name as its visitors read it (Common/Types/StatusPage/
   * StatusPagePublicName), drawn where the logo would be on a page with
   * none (#7467).
   */
  name?: string | undefined;
  // The page's Overview, where its name leads, as its logo does.
  overviewRoute?: Route | undefined;
  onLogoClicked: () => void;
}

// The page's name, where a page with no logo has its logo (#7467).
export const STATUS_PAGE_NAME_TEST_ID: string = "status-page-name";

/*
 * The name, as large as a logo is tall beside the header's links, and a
 * link to the page's Overview, as the logo is. A long name wraps under
 * itself rather than pushing the links off the line.
 */
export const STATUS_PAGE_NAME_CLASS_NAME: string =
  "rounded break-words text-xl font-semibold tracking-tight text-gray-900 hover:text-gray-700 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-gray-500 sm:text-2xl";

const StatusPageHeader: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  const [isMobileMenuOpen, setIsMobileMenuOpen] = useState<boolean>(false);
  const mobileMenuRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);

  /*
   * Close the mobile menu when clicking outside it. This used to look the
   * toggle and the menu up with document.querySelector on data attributes
   * passed to <Button>, which never reach the DOM — Button has an explicit
   * prop list and spreads nothing — so both lookups returned null and the
   * menu never closed. A ref on the wrapper that holds both is what actually
   * works.
   */
  useEffect(() => {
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

    if (isMobileMenuOpen) {
      document.addEventListener("mousedown", handleClickOutside);
      return () => {
        return document.removeEventListener("mousedown", handleClickOutside);
      };
    }

    return () => {}; // Return cleanup function for all paths
  }, [isMobileMenuOpen]);

  const hasLinks: boolean = Boolean(props.links && props.links.length > 0);

  const hasLogo: boolean = Boolean(props.logo || props.darkLogo);

  /*
   * A page with no logo names itself here: a new page has none, and its
   * header was empty - a visitor could not tell whose status it was
   * (#7467). A page with a logo is named by the logo, and its alt text.
   */
  const name: string = (props.name || "").trim();
  const hasName: boolean = !hasLogo && Boolean(name);

  if (!hasLogo && !hasLinks && !hasName) {
    return <></>;
  }

  /*
   * This deliberately does not use Common's <Header>. That component used to wrap its
   * rightComponents in "hidden lg:flex", which hid this header's links — and
   * the mobile menu button meant to replace them — on every viewport under
   * 1024px. The status page header is a logo and a row of links; a plain flex
   * row with md: breakpoints is both simpler and correct.
   */
  return (
    <div className="flex items-center justify-between gap-4 pb-3 pt-5 sm:pb-4 sm:pt-7">
      <div className="flex min-h-[2.75rem] min-w-0 items-center">
        {hasName ? (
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
        ) : (
          <></>
        )}
        {hasLogo && (
          <LogoPlate
            id="status-page-logo"
            className="flex"
            darkLogo={
              props.darkLogo ? (
                <Logo
                  file={props.darkLogo}
                  alt={props.logoAltText}
                  onClick={() => {
                    props.onLogoClicked();
                  }}
                  style={{
                    height: "50px",
                  }}
                />
              ) : undefined
            }
          >
            {props.logo ? (
              <Logo
                file={props.logo}
                alt={props.logoAltText}
                onClick={() => {
                  props.onLogoClicked();
                }}
                style={{
                  height: "50px",
                }}
              />
            ) : undefined}
          </LogoPlate>
        )}
      </div>

      {hasLinks && (
        <div className="relative flex min-h-[3rem] items-center">
          {/* Desktop: every link inline. */}
          <div className="max-md:hidden md:flex md:items-center md:gap-5">
            {props.links.map((link: Link, i: number) => {
              return (
                <UILink
                  key={i}
                  className="rounded text-sm font-medium text-gray-500 transition-colors duration-200 hover:text-gray-900 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-gray-500"
                  to={link.to}
                  openInNewTab={link.openInNewTab}
                >
                  {link.title}
                </UILink>
              );
            })}
          </div>

          {/*
           * Mobile: collapse the same links behind a menu button. Rendered
           * unconditionally and hidden with md:hidden — deciding in JS from
           * window.innerWidth made the button pop in after the first paint.
           */}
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
              <div className="animate-slide-down absolute right-0 top-full z-50 mt-2 min-w-48 rounded-xl border border-gray-200 bg-white py-1.5 shadow-lg">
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
        </div>
      )}
    </div>
  );
};

export default StatusPageHeader;
