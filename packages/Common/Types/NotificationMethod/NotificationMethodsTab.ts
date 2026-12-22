import Dictionary from "../Dictionary";

/*
 * WHICH TAB OF USER SETTINGS > NOTIFICATION METHODS A LINK OPENS.
 *
 * User Settings > Notification Methods holds a person's ways to be reached
 * on five tabs (NotificationMethodTabs): Direct Contact (email, SMS, calls,
 * WhatsApp, Telegram), Workspace Apps (Slack, Microsoft Teams, Mattermost),
 * Custom Channels, Push Notifications and Webhooks.
 *
 * Contextual links that send somebody to set up or verify a specific method —
 * Notification Settings' "Set up", Setup Checklist steps, Team Compliance
 * self-fixes, failed test-page delivery fixes, and admin-change notification
 * emails — open the exact tab that channel lives on via `?tab=<slug>` rather
 * than always dropping them on Direct Contact.
 *
 * Lives in Common so Dashboard, Enterprise UI (ee/), and Server email builders
 * all share one source of truth.
 */

export const NOTIFICATION_METHODS_TAB_QUERY_PARAM: string = "tab";

export enum NotificationMethodsTab {
  DirectContact = "direct-contact",
  WorkspaceApps = "workspace-apps",
  CustomChannels = "custom-channels",
  PushNotifications = "push-notifications",
  Webhooks = "webhooks",
}

/*
 * Each tab by the name NotificationMethodTabs gives it, which is also its
 * English key. NotificationMethodsTabQuery.test.tsx renders the tabs and
 * holds each name here to the tab it opens.
 */
export const NOTIFICATION_METHODS_TAB_NAMES: Readonly<
  Record<NotificationMethodsTab, string>
> = {
  [NotificationMethodsTab.DirectContact]: "Direct Contact",
  [NotificationMethodsTab.WorkspaceApps]: "Workspace Apps",
  [NotificationMethodsTab.CustomChannels]: "Custom Channels",
  [NotificationMethodsTab.PushNotifications]: "Push Notifications",
  [NotificationMethodsTab.Webhooks]: "Webhooks",
};

export const DEFAULT_NOTIFICATION_METHODS_TAB: NotificationMethodsTab =
  NotificationMethodsTab.DirectContact;

// The tab an address asks for, or null for one this build does not know.
export const readNotificationMethodsTab: (
  value: string | null | undefined,
) => NotificationMethodsTab | null = (
  value: string | null | undefined,
): NotificationMethodsTab | null => {
  if (!value) {
    return null;
  }

  return (
    (Object.values(NotificationMethodsTab) as Array<string>).includes(value)
      ? value
      : null
  ) as NotificationMethodsTab | null;
};

// The tab whose name this is, for the tab a reader opened.
export const getNotificationMethodsTabByName: (
  name: string,
) => NotificationMethodsTab | null = (
  name: string,
): NotificationMethodsTab | null => {
  const found: [string, string] | undefined = Object.entries(
    NOTIFICATION_METHODS_TAB_NAMES,
  ).find(([, tabName]: [string, string]): boolean => {
    return tabName === name;
  });

  return found ? (found[0] as NotificationMethodsTab) : null;
};

// The query that opens a tab: none for the first, which is the bare address.
export const getNotificationMethodsTabQuery: (
  tab: NotificationMethodsTab,
) => Dictionary<string> = (tab: NotificationMethodsTab): Dictionary<string> => {
  if (tab === DEFAULT_NOTIFICATION_METHODS_TAB) {
    return {};
  }

  return { [NOTIFICATION_METHODS_TAB_QUERY_PARAM]: tab };
};

/*
 * Maps a channel or method label (from ReadinessMethodType, OnCallPageChannel,
 * ComplianceNotificationChannel, or Notification Settings channel labels) to
 * the Notification Methods tab where that channel is configured.
 *
 * Returns null for unrecognized values so callers fall back cleanly to the
 * default tab.
 */
export const getNotificationMethodsTabForChannel: (
  channel: string | null | undefined,
) => NotificationMethodsTab | null = (
  channel: string | null | undefined,
): NotificationMethodsTab | null => {
  if (!channel) {
    return null;
  }

  const normalized: string = channel.trim().toLowerCase();

  switch (normalized) {
    case "email":
    case "sms":
    case "call":
    case "whatsapp":
    case "telegram":
      return NotificationMethodsTab.DirectContact;
    case "slack":
    case "microsoftteams":
    case "microsoft teams":
    case "mattermost":
      return NotificationMethodsTab.WorkspaceApps;
    case "push":
    case "push notification":
    case "push notifications":
      return NotificationMethodsTab.PushNotifications;
    case "webhook":
    case "webhooks":
      return NotificationMethodsTab.Webhooks;
    case "customchannel":
    case "custom channel":
    case "custom channels":
      return NotificationMethodsTab.CustomChannels;
    default:
      return null;
  }
};

export default NotificationMethodsTab;
