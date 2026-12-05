import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingTemplatePart,
  SettingType,
} from "../../../Types/Configuration/Setting";

const PushNotificationsSettings: SettingGroupDefinition = {
  id: "push-notifications",
  title: "Push notifications",
  template: SettingTemplatePart.Advanced,
  settings: [
    {
      name: "VAPID_PUBLIC_KEY",
      type: SettingType.String,
      isSecret: false,
      helm: "vapid.publicKey",
      template: {
        value: "",
        comment: [
          "VAPID keys for Web Push Notifications",
          "Generate using: npx web-push generate-vapid-keys",
        ],
      },
    },
    {
      name: "VAPID_PRIVATE_KEY",
      type: SettingType.Secret,
      helm: "vapid.privateKey",
      template: {
        value: "",
      },
    },
    {
      name: "VAPID_SUBJECT",
      type: SettingType.String,
      defaultValue: "mailto:support@oneuptime.com",
      helm: "vapid.subject",
      template: {
        value: "mailto:support@oneuptime.com",
      },
    },
    {
      name: "EXPO_ACCESS_TOKEN",
      type: SettingType.Secret,
      helm: "expo.accessToken",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Expo access token for sending mobile push notifications directly via Expo SDK.",
          "If not set, push notifications are relayed through the push notification relay URL below.",
        ],
      },
    },
    {
      name: "PUSH_NOTIFICATION_RELAY_URL",
      type: SettingType.String,
      defaultValue: "https://oneuptime.com/api/notification/push-relay/send",
      helm: "pushNotification.relayUrl",
      template: {
        value: "https://oneuptime.com/api/notification/push-relay/send",
        isNewBlock: true,
        comment: [
          "Push notification relay URL for self-hosted instances without Expo credentials.",
          "Self-hosted servers relay push notifications through this gateway.",
        ],
      },
    },
    {
      name: "PUSH_NOTIFICATION_RELAY_SERVER_ENABLED",
      type: SettingType.Boolean,
      isExact: true,
      helm: "pushNotification.relayServerEnabled",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Whether this server relays mobile push notifications for other OneUptime",
          "servers (/api/notification/push-relay), sending what they ask with its",
          "EXPO_ACCESS_TOKEN. Leave it empty: it is then on only where",
          "BILLING_ENABLED=true (OneUptime's cloud). Set it to true only if your other",
          "OneUptime servers send their pushes through this one (their",
          "PUSH_NOTIFICATION_RELAY_URL). EXPO_ACCESS_TOKEN alone sends this server's own",
          "pushes and relays nothing. Any value other than true or empty turns it off.",
        ],
      },
    },
    {
      name: "VAPID_PRIVATE_KEY_FILE",
      type: SettingType.String,
      isSecret: false,
    },
  ] as Array<SettingDefinition>,
};

export default PushNotificationsSettings;
