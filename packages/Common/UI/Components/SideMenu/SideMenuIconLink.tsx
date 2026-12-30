import { Translator } from "../../Utils/TranslateTemplate";
import useTranslateValue from "../../Utils/Translation";
import useTranslator from "../../Utils/UseTranslator";
import Badge, { BADGE_TONES, BadgeType } from "../Badge/Badge";
import Icon from "../Icon/Icon";
import UILink, { LinkAriaCurrent } from "../Link/Link";
import { getPillLoneDotStyle } from "../Pill/PillColors";
import { getPillToneColor, PillTone } from "../Pill/PillTone";
import Tooltip from "../Tooltip/Tooltip";
import IconProp from "../../../Types/Icon/IconProp";
import Link from "../../../Types/Link";
import {
  getReadingDirection,
  RIGHT_TO_LEFT,
} from "../../../Types/ReadingDirection";
import { SIDE_MENU_ITEM_TITLE_TEST_ID } from "./SideMenuEntryState";
import React, { FunctionComponent, ReactElement } from "react";

export const SIDE_MENU_ICON_MARK_TEST_ID: string = "side-menu-icon-mark";

export interface TooltipProps {
  // In the reader's words already.
  title: string;
  titleLanguage?: string | undefined;
  badge?: number | undefined;
  badgeType?: BadgeType | undefined;
  isHidden?: boolean | undefined;
  children: ReactElement;
}

/*
 * What an icon of the collapsed menu stands for, beside it: the row as the
 * open menu draws it, its name and its count. To the side, so that it never
 * covers the icon above or below. The icon's link says the same to a screen
 * reader by itself.
 */
export const SideMenuIconTooltip: FunctionComponent<TooltipProps> = (
  props: TooltipProps,
): ReactElement => {
  const { language } = useTranslateValue();

  return (
    <Tooltip
      richContent={
        <span className="flex items-center gap-2 text-sm font-medium text-gray-900">
          <span lang={props.titleLanguage}>{props.title}</span>
          {props.badge ? (
            <Badge badgeCount={props.badge} badgeType={props.badgeType} />
          ) : (
            <></>
          )}
        </span>
      }
      interactive={false}
      placement={
        getReadingDirection(language) === RIGHT_TO_LEFT ? "left" : "right"
      }
      isShownOnFocusWithin={true}
      isShownOnKeyboardFocusOnly={true}
      isTriggerAlreadyDescribed={true}
      isHidden={props.isHidden}
    >
      <div>{props.children}</div>
    </Tooltip>
  );
};

export interface ComponentProps {
  link: Link;
  // In the reader's words already, as the open menu draws them.
  title: string;
  titleLanguage?: string | undefined;
  icon?: IconProp | undefined;
  ariaCurrent?: LinkAriaCurrent | undefined;
  className?: string | undefined;
  badge?: number | undefined;
  badgeType?: BadgeType | undefined;
  badgeLabel?: string | undefined;
  showAlert?: boolean | undefined;
  showWarning?: boolean | undefined;
}

/*
 * What an icon is marked with: the tone of a count that asks to be looked
 * at - what broke, what needs a look - or of the entry's own alert. A count
 * that only says how many there are (Pods, Volumes) gets no mark: most of a
 * cluster's icons would carry one, and none would stand out. Its number is
 * in the tooltip, as every count's is.
 */
export function getSideMenuIconMark(
  entry: Pick<
    ComponentProps,
    "badge" | "badgeType" | "showAlert" | "showWarning"
  >,
): PillTone | undefined {
  const tone: PillTone | undefined =
    entry.badge && entry.badgeType !== undefined
      ? BADGE_TONES[entry.badgeType]
      : undefined;

  if (entry.showAlert || tone === PillTone.Danger) {
    return PillTone.Danger;
  }

  if (entry.showWarning || tone === PillTone.Warning) {
    return PillTone.Warning;
  }

  return tone === PillTone.Success ? tone : undefined;
}

/*
 * One entry of the collapsed menu: its icon, which leads where the open
 * menu's row does, lit as that row is on its own page. Its name and its
 * count are in the tooltip, and its name is the link's to a screen reader.
 */
const SideMenuIconLink: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isActive: boolean = props.ariaCurrent !== undefined;
  const mark: PillTone | undefined = getSideMenuIconMark({
    badge: props.badge,
    badgeType: props.badgeType,
    showAlert: props.showAlert,
    showWarning: props.showWarning,
  });

  return (
    <SideMenuIconTooltip
      title={props.title}
      titleLanguage={props.titleLanguage}
      badge={props.badge}
      badgeType={props.badgeType}
    >
      <UILink
        className={`
          ${props.className || ""}
          group relative flex h-9 items-center justify-center rounded-md
          transition-colors duration-150 ease-out
          focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500
          [@media(pointer:coarse)]:h-11
          ${isActive ? "bg-indigo-50" : "hover:bg-gray-50"}
        `}
        to={props.link.to}
        openInNewTab={props.link.openInNewTab}
        ariaCurrent={props.ariaCurrent}
        onClick={() => {
          window.scrollTo({ top: 0, behavior: "smooth" });
        }}
      >
        {isActive && (
          <span
            aria-hidden="true"
            className="absolute left-1 top-2 bottom-2 w-0.5 rounded-full bg-indigo-600"
          />
        )}
        <span className="relative flex">
          {props.icon ? (
            <Icon
              icon={props.icon}
              className={`h-5 w-5 transition-colors duration-150 ${
                isActive
                  ? "text-indigo-600"
                  : "text-gray-500 group-hover:text-gray-700"
              }`}
            />
          ) : (
            <span aria-hidden="true" className="text-sm font-semibold">
              {Array.from(props.title.trim())[0]}
            </span>
          )}
          {mark && (
            <span
              aria-hidden="true"
              data-testid={SIDE_MENU_ICON_MARK_TEST_ID}
              data-tone={mark}
              data-ou-pill-dot=""
              className="absolute -right-1 -top-1 h-2 w-2 rounded-full ring-2 ring-white"
              style={getPillLoneDotStyle(getPillToneColor(mark))}
            />
          )}
        </span>
        {/* The entry's name and its count, as the open menu's row says them. */}
        <span className="sr-only">
          <span
            data-testid={SIDE_MENU_ITEM_TITLE_TEST_ID}
            lang={props.titleLanguage}
          >
            {props.title}
          </span>
          {props.badge
            ? ` ${props.badgeLabel || translator.formatNumber(props.badge)}`
            : ""}
        </span>
      </UILink>
    </SideMenuIconTooltip>
  );
};

export default SideMenuIconLink;
