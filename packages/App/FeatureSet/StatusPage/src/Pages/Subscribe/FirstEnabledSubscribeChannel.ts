import PageMap from "../../Utils/PageMap";

/*
 * First enabled subscriber channel in menu order (Email -> SMS -> Slack ->
 * Microsoft Teams -> Webhook). Used by the top NavBar's Subscribe tab and
 * by EmailSubscribe when email subscriptions are disabled on the page.
 *
 * Kept React-free and lightweight so NavBar's first-load bundle stays small.
 */
export interface SubscribeChannelFlags {
  enableEmailSubscribers: boolean;
  enableSMSSubscribers: boolean;
  enableSlackSubscribers?: boolean | undefined;
  enableMicrosoftTeamsSubscribers?: boolean | undefined;
  enableWebhookSubscribers?: boolean | undefined;
}

export const getFirstEnabledSubscribePage: (data: {
  channels: SubscribeChannelFlags;
  isPreview: boolean;
}) => PageMap | null = (data: {
  channels: SubscribeChannelFlags;
  isPreview: boolean;
}): PageMap | null => {
  const { channels, isPreview } = data;

  if (channels.enableEmailSubscribers) {
    return isPreview
      ? PageMap.PREVIEW_SUBSCRIBE_EMAIL
      : PageMap.SUBSCRIBE_EMAIL;
  }

  if (channels.enableSMSSubscribers) {
    return isPreview ? PageMap.PREVIEW_SUBSCRIBE_SMS : PageMap.SUBSCRIBE_SMS;
  }

  if (channels.enableSlackSubscribers) {
    return isPreview
      ? PageMap.PREVIEW_SUBSCRIBE_SLACK
      : PageMap.SUBSCRIBE_SLACK;
  }

  if (channels.enableMicrosoftTeamsSubscribers) {
    return isPreview
      ? PageMap.PREVIEW_SUBSCRIBE_MICROSOFT_TEAMS
      : PageMap.SUBSCRIBE_MICROSOFT_TEAMS;
  }

  if (channels.enableWebhookSubscribers) {
    return isPreview
      ? PageMap.PREVIEW_SUBSCRIBE_WEBHOOKS
      : PageMap.SUBSCRIBE_WEBHOOKS;
  }

  return null;
};

export const getAllSubscribePages: (isPreview: boolean) => Array<PageMap> = (
  isPreview: boolean,
): Array<PageMap> => {
  return isPreview
    ? [
        PageMap.PREVIEW_SUBSCRIBE_EMAIL,
        PageMap.PREVIEW_SUBSCRIBE_SMS,
        PageMap.PREVIEW_SUBSCRIBE_SLACK,
        PageMap.PREVIEW_SUBSCRIBE_MICROSOFT_TEAMS,
        PageMap.PREVIEW_SUBSCRIBE_WEBHOOKS,
      ]
    : [
        PageMap.SUBSCRIBE_EMAIL,
        PageMap.SUBSCRIBE_SMS,
        PageMap.SUBSCRIBE_SLACK,
        PageMap.SUBSCRIBE_MICROSOFT_TEAMS,
        PageMap.SUBSCRIBE_WEBHOOKS,
      ];
};
