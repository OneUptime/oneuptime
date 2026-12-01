import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import StatusPageUtil from "../../Utils/StatusPage";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import UILink from "Common/UI/Components/Link/Link";
import Navigation from "Common/UI/Utils/Navigation";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";

export interface ComponentProps {
  isPreviewStatusPage: boolean;
  isPrivateStatusPage?: boolean | undefined;
  enableEmailSubscribers: boolean;
  enableSMSSubscribers: boolean;
  enableSlackSubscribers: boolean;
  enableMicrosoftTeamsSubscribers: boolean;
  enableWebhookSubscribers: boolean;
}

interface SubscribeChannelItem {
  id: string;
  title: string;
  to: Route;
  icon: IconProp;
  openInNewTab?: boolean | undefined;
}

/*
 * Responsive subscribe channel navigation:
 *  - Below md (phones): sleek 1-tap wrapping neutral pills above the form,
 *    eliminating the extra collapsible dropdown bar stacked below the nav bar.
 *  - From md up: clean neutral vertical sidebar beside the form card.
 */
const SubscribeSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  const isPrivateStatusPage: boolean = Boolean(
    props.isPrivateStatusPage ?? StatusPageUtil.isPrivateStatusPage?.(),
  );

  const items: Array<SubscribeChannelItem> = [];

  if (props.enableEmailSubscribers) {
    items.push({
      id: "email",
      title: t("subscribe.menu.email"),
      to: RouteUtil.populateRouteParams(
        props.isPreviewStatusPage
          ? (RouteMap[PageMap.PREVIEW_SUBSCRIBE_EMAIL] as Route)
          : (RouteMap[PageMap.SUBSCRIBE_EMAIL] as Route),
      ),
      icon: IconProp.Email,
    });
  }

  if (props.enableSMSSubscribers) {
    items.push({
      id: "sms",
      title: t("subscribe.menu.sms"),
      to: RouteUtil.populateRouteParams(
        props.isPreviewStatusPage
          ? (RouteMap[PageMap.PREVIEW_SUBSCRIBE_SMS] as Route)
          : (RouteMap[PageMap.SUBSCRIBE_SMS] as Route),
      ),
      icon: IconProp.SMS,
    });
  }

  if (props.enableSlackSubscribers) {
    items.push({
      id: "slack",
      title: t("subscribe.menu.slack"),
      to: RouteUtil.populateRouteParams(
        props.isPreviewStatusPage
          ? (RouteMap[PageMap.PREVIEW_SUBSCRIBE_SLACK] as Route)
          : (RouteMap[PageMap.SUBSCRIBE_SLACK] as Route),
      ),
      icon: IconProp.Slack,
    });
  }

  if (props.enableMicrosoftTeamsSubscribers) {
    items.push({
      id: "microsoft-teams",
      title: t("subscribe.menu.microsoftTeams"),
      to: RouteUtil.populateRouteParams(
        props.isPreviewStatusPage
          ? (RouteMap[PageMap.PREVIEW_SUBSCRIBE_MICROSOFT_TEAMS] as Route)
          : (RouteMap[PageMap.SUBSCRIBE_MICROSOFT_TEAMS] as Route),
      ),
      icon: IconProp.MicrosoftTeams,
    });
  }

  if (props.enableWebhookSubscribers) {
    items.push({
      id: "webhooks",
      title: t("subscribe.menu.webhooks"),
      to: RouteUtil.populateRouteParams(
        props.isPreviewStatusPage
          ? (RouteMap[PageMap.PREVIEW_SUBSCRIBE_WEBHOOKS] as Route)
          : (RouteMap[PageMap.SUBSCRIBE_WEBHOOKS] as Route),
      ),
      icon: IconProp.Webhook,
    });
  }

  if (!isPrivateStatusPage) {
    items.push({
      id: "rss",
      title: t("subscribe.menu.rss"),
      to: RouteUtil.populateRouteParams(
        props.isPreviewStatusPage
          ? (RouteMap[PageMap.PREVIEW_RSS] as Route)
          : (RouteMap[PageMap.RSS] as Route),
      ),
      icon: IconProp.RSS,
      openInNewTab: true,
    });
  }

  return (
    <nav
      aria-label={t("nav.subscribe")}
      data-testid="subscribe-channel-nav"
      className="mb-4 flex flex-wrap gap-1.5 rounded-xl border border-gray-200 bg-white p-2 shadow-sm md:mb-0 md:w-52 md:shrink-0 md:flex-col md:self-start md:gap-1"
    >
      {items.map((item: SubscribeChannelItem): ReactElement => {
        const isActive: boolean =
          !item.openInNewTab && Navigation.isOnThisPage(item.to);

        return (
          <UILink
            key={item.id}
            to={item.to}
            openInNewTab={item.openInNewTab}
            isCurrentPage={isActive}
            className={`inline-flex items-center gap-2 rounded-lg px-3 py-2 text-sm transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-gray-500 [@media(pointer:coarse)]:min-h-11 md:w-full ${
              isActive
                ? "bg-gray-100 font-semibold text-gray-900"
                : "font-medium text-gray-600 hover:bg-gray-50 hover:text-gray-900"
            }`}
          >
            <Icon
              icon={item.icon}
              className={`h-4 w-4 shrink-0 ${
                isActive ? "text-gray-900" : "text-gray-400"
              }`}
            />
            <span>{item.title}</span>
          </UILink>
        );
      })}
    </nav>
  );
};

export default SubscribeSideMenu;
