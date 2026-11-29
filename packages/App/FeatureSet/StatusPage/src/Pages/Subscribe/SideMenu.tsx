import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import StatusPageUtil from "../../Utils/StatusPage";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import SideMenu from "Common/UI/Components/SideMenu/SideMenu";
import SideMenuItem from "Common/UI/Components/SideMenu/SideMenuItem";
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

const SubscribeSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  const isPrivateStatusPage: boolean = Boolean(
    props.isPrivateStatusPage ?? StatusPageUtil.isPrivateStatusPage?.(),
  );
  return (
    <SideMenu>
      {props.enableEmailSubscribers ? (
        <SideMenuItem
          link={{
            title: t("subscribe.menu.email"),
            isTitleTranslated: true,
            to: RouteUtil.populateRouteParams(
              props.isPreviewStatusPage
                ? (RouteMap[PageMap.PREVIEW_SUBSCRIBE_EMAIL] as Route)
                : (RouteMap[PageMap.SUBSCRIBE_EMAIL] as Route),
            ),
          }}
          icon={IconProp.Email}
        />
      ) : (
        <></>
      )}
      {props.enableSMSSubscribers ? (
        <SideMenuItem
          link={{
            title: t("subscribe.menu.sms"),
            isTitleTranslated: true,
            to: RouteUtil.populateRouteParams(
              props.isPreviewStatusPage
                ? (RouteMap[PageMap.PREVIEW_SUBSCRIBE_SMS] as Route)
                : (RouteMap[PageMap.SUBSCRIBE_SMS] as Route),
            ),
          }}
          icon={IconProp.SMS}
        />
      ) : (
        <></>
      )}
      {props.enableSlackSubscribers ? (
        <SideMenuItem
          link={{
            title: t("subscribe.menu.slack"),
            isTitleTranslated: true,
            to: RouteUtil.populateRouteParams(
              props.isPreviewStatusPage
                ? (RouteMap[PageMap.PREVIEW_SUBSCRIBE_SLACK] as Route)
                : (RouteMap[PageMap.SUBSCRIBE_SLACK] as Route),
            ),
          }}
          icon={IconProp.Slack}
        />
      ) : (
        <></>
      )}
      {props.enableMicrosoftTeamsSubscribers ? (
        <SideMenuItem
          link={{
            title: t("subscribe.menu.microsoftTeams"),
            isTitleTranslated: true,
            to: RouteUtil.populateRouteParams(
              props.isPreviewStatusPage
                ? (RouteMap[PageMap.PREVIEW_SUBSCRIBE_MICROSOFT_TEAMS] as Route)
                : (RouteMap[PageMap.SUBSCRIBE_MICROSOFT_TEAMS] as Route),
            ),
          }}
          icon={IconProp.MicrosoftTeams}
        />
      ) : (
        <></>
      )}
      {props.enableWebhookSubscribers ? (
        <SideMenuItem
          link={{
            title: t("subscribe.menu.webhooks"),
            isTitleTranslated: true,
            to: RouteUtil.populateRouteParams(
              props.isPreviewStatusPage
                ? (RouteMap[PageMap.PREVIEW_SUBSCRIBE_WEBHOOKS] as Route)
                : (RouteMap[PageMap.SUBSCRIBE_WEBHOOKS] as Route),
            ),
          }}
          icon={IconProp.Webhook}
        />
      ) : (
        <></>
      )}
      {!isPrivateStatusPage ? (
        <SideMenuItem
          link={{
            title: t("subscribe.menu.rss"),
            isTitleTranslated: true,
            to: RouteUtil.populateRouteParams(
              props.isPreviewStatusPage
                ? (RouteMap[PageMap.PREVIEW_RSS] as Route)
                : (RouteMap[PageMap.RSS] as Route),
            ),
            openInNewTab: true,
          }}
          icon={IconProp.RSS}
        />
      ) : (
        <></>
      )}
    </SideMenu>
  );
};

export default SubscribeSideMenu;
