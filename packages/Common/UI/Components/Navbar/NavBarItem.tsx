// Tailwind
import Navigation from "../../Utils/Navigation";
import useTranslateValue from "../../Utils/Translation";
import { withProductText } from "../../Utils/ProductText";
import Icon, { ThickProp } from "../Icon/Icon";
import Link from "../Link/Link";
import Tooltip from "../Tooltip/Tooltip";
import Route from "../../../Types/API/Route";
import IconProp from "../../../Types/Icon/IconProp";
import React, { FunctionComponent, ReactElement, ReactNode } from "react";

export interface ComponentProps {
  // In English, looked up here.
  title: string;
  /*
   * The title is in the reader's words already: a front end's own keyed
   * text, as the Dashboard's products and the status page's pages are.
   * Drawn as given, never looked up again (#7790).
   */
  isTitleTranslated?: boolean | undefined;
  icon?: undefined | IconProp;
  route?: undefined | Route;
  activeRoute?: undefined | Route;
  exact?: boolean;
  children?: undefined | ReactElement | Array<ReactElement>;
  isRenderedOnMobile?: boolean;
  onMouseOver?: (() => void) | undefined;
  onClick?: (() => void) | undefined;
  onMouseLeave?: (() => void) | undefined;
  id?: string | undefined;
  /*
   * Whether it is the page the user is on, when the caller knows better
   * than one route can say: a pinned product lights on every route the
   * products menu lights it on (isMoreMenuItemActive).
   */
  isActive?: boolean | undefined;
  /*
   * Classes for the label: a pinned product's name is read only by a screen
   * reader on a narrow bar (max-xl:sr-only), where its icon alone is drawn.
   */
  labelClassName?: string | undefined;
  // Classes for the icon, in place of the gap it keeps from its label.
  iconClassName?: string | undefined;
  /*
   * The name of an item drawn as its icon alone, or cut short: told beside
   * it to whoever points at it or reaches it with the keyboard. In the
   * caller's English, or in the reader's words already where
   * isTooltipTranslated says so. A screen reader has the label.
   */
  tooltip?: string | undefined;
  isTooltipTranslated?: boolean | undefined;
  // Drawn after the label, inside the link: a quiet mark such as "Not set up".
  trailing?: ReactNode | undefined;
  dataTestId?: string | undefined;
  /*
   * Use a brand-agnostic neutral active highlight (slate/charcoal) instead of
   * OneUptime's indigo accent, for customer-facing surfaces like public status
   * pages where indigo clashes with arbitrary customer brands.
   */
  isNeutral?: boolean | undefined;
  /*
   * "pill" (default): rounded background pill highlight.
   * "underline": sleek bottom-bordered tab strip for horizontal navigation bars.
   */
  variant?: "pill" | "underline" | undefined;
}

const NavBarItem: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const translatedTitle: string = props.isTitleTranslated
    ? props.title
    : translateString(props.title) ?? props.title;
  const activeRoute: Route | undefined = props.activeRoute || props.route;
  const isActive: boolean =
    props.isActive !== undefined
      ? props.isActive
      : Boolean(
          activeRoute &&
            (props.exact
              ? Navigation.isOnThisPage(activeRoute)
              : Navigation.isStartWith(activeRoute)),
        );

  const focusClassName: string = props.isNeutral
    ? " focus:outline-none focus-visible:ring-2 focus-visible:ring-gray-500"
    : " focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500";

  let classNames: string =
    "text-gray-600 hover:bg-gray-50 hover:text-gray-900 rounded-md py-2 px-3 inline-flex items-center text-sm font-medium transition-colors duration-150 ease-out" +
    focusClassName;

  if (props.variant === "underline") {
    const underlineBase: string =
      "-mb-px border-b-2 py-3 px-3 inline-flex items-center whitespace-nowrap flex-shrink-0 text-sm transition-colors duration-150 ease-out [@media(pointer:coarse)]:min-h-11 focus:outline-none focus-visible:ring-2 focus-visible:ring-inset " +
      (props.isNeutral
        ? "focus-visible:ring-gray-500"
        : "focus-visible:ring-indigo-500");

    if (isActive) {
      classNames =
        (props.isNeutral
          ? "border-gray-900 text-gray-900 font-semibold "
          : "border-indigo-500 text-indigo-600 font-semibold ") + underlineBase;
    } else {
      classNames =
        "border-transparent text-gray-500 hover:border-gray-300 hover:text-gray-900 font-medium " +
        underlineBase;
    }
  } else {
    if (isActive) {
      classNames =
        (props.isNeutral
          ? "bg-gray-100 text-gray-900 rounded-md py-2 px-3 inline-flex items-center text-sm font-semibold transition-colors duration-150 ease-out"
          : "bg-indigo-50 text-indigo-700 rounded-md py-2 px-3 inline-flex items-center text-sm font-medium transition-colors duration-150 ease-out") +
        focusClassName;
    }

    if (props.isRenderedOnMobile) {
      classNames =
        (props.isNeutral
          ? "text-gray-700 hover:bg-gray-50 hover:text-gray-900 inline-flex items-center rounded-md py-2 px-3 text-base font-medium transition-colors duration-150 ease-out"
          : "text-gray-900 hover:bg-gray-50 hover:text-gray-900 inline-flex items-center rounded-md py-2 px-3 text-base font-medium transition-colors duration-150 ease-out") +
        focusClassName;
      if (isActive) {
        classNames =
          (props.isNeutral
            ? "bg-gray-100 text-gray-900 inline-flex items-center rounded-md py-2 px-3 text-base font-semibold transition-colors duration-150 ease-out"
            : "bg-indigo-50 text-indigo-700 inline-flex items-center rounded-md py-2 px-3 text-base font-medium transition-colors duration-150 ease-out") +
          focusClassName;
      }
    }
  }

  const linkElement: ReactElement = (
    <Link
      id={props.id}
      className={classNames}
      isCurrentPage={isActive}
      to={props.route ? props.route : null}
      onMouseOver={props.onMouseOver}
      onClick={props.onClick}
      onMouseLeave={props.onMouseLeave}
      dataTestId={props.dataTestId}
    >
      {props.icon ? (
        /*
         * 6px from its label, as the product button beside it keeps, at
         * the label's side in either direction (mr- is the end of the
         * line, TailwindReadingDirection.js): letters that fill their
         * box, as Persian ones do, touched a narrower gap.
         */
        <Icon
          icon={props.icon}
          className={props.iconClassName || "mr-1.5 h-4 w-4"}
          thick={ThickProp.Thick}
        />
      ) : (
        <></>
      )}
      <span className={withProductText(props.labelClassName)}>
        {translatedTitle}
      </span>
      {props.trailing}
      {props.children ? <div className="arrow-down"></div> : <></>}
    </Link>
  );

  return (
    <>
      {props.tooltip ? (
        <Tooltip
          text={props.tooltip}
          isTextTranslated={props.isTooltipTranslated}
          isTriggerAlreadyDescribed={true}
          isShownOnFocusWithin={true}
          isShownOnKeyboardFocusOnly={true}
          placement="bottom"
        >
          <span className="inline-flex">{linkElement}</span>
        </Tooltip>
      ) : (
        linkElement
      )}
      {props.children}
    </>
  );
};

export default NavBarItem;
