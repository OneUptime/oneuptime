import React from "react";
import { ActivityIndicator, View } from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { radius, spacing } from "../theme/tokens";
import type {
  UserNotificationChannelItem,
  UserNotificationConfig,
  UserNotificationRuleSummary,
} from "../api/userNotifications";
import AppText from "./AppText";
import GradientButton from "./GradientButton";
import StatusPill from "./StatusPill";
import CaseSheet from "./security/CaseSheet";

interface NotificationChannelsSheetProps {
  visible: boolean;
  config: UserNotificationConfig;
  isLoading: boolean;
  onRefresh: () => void;
  onClose: () => void;
}

const CHANNEL_ICONS: Record<
  UserNotificationChannelItem["kind"],
  keyof typeof Ionicons.glyphMap
> = {
  push: "phone-portrait-outline",
  email: "mail-outline",
  sms: "chatbox-ellipses-outline",
  call: "call-outline",
};

const CHANNEL_TITLES: Record<UserNotificationChannelItem["kind"], string> = {
  push: "Push",
  email: "Email",
  sms: "SMS",
  call: "Phone Call",
};

export default function NotificationChannelsSheet({
  visible,
  config,
  isLoading,
  onRefresh,
  onClose,
}: NotificationChannelsSheetProps): React.JSX.Element {
  const { theme } = useTheme();

  return (
    <CaseSheet
      visible={visible}
      title="Notification Rules & Channels"
      description="Read-only summary of where on-call pages reach you in this project. Edit rules in the OneUptime web dashboard."
      icon="notifications-outline"
      iconColor={theme.colors.actionPrimary}
      onClose={onClose}
      testID="notification-channels-sheet"
      footer={
        <>
          <GradientButton
            testID="notification-channels-refresh"
            label="Refresh"
            variant="secondary"
            disabled={isLoading}
            onPress={onRefresh}
            style={{ flex: 1, minHeight: 48 }}
          />
          <GradientButton
            testID="notification-channels-done"
            label="Done"
            onPress={onClose}
            style={{ flex: 1, minHeight: 48 }}
          />
        </>
      }
    >
      {isLoading ? (
        <View
          style={{
            paddingVertical: spacing.xxl,
            alignItems: "center",
            gap: spacing.sm,
          }}
        >
          <ActivityIndicator color={theme.colors.actionPrimary} />
          <AppText variant="subhead" tone="secondary">
            Loading notification channels…
          </AppText>
        </View>
      ) : (
        <View style={{ gap: spacing.lg }}>
          <View style={{ gap: spacing.sm }}>
            <AppText variant="overline" tone="secondary">
              Contact channels ({config.channels.length})
            </AppText>
            {config.channels.length === 0 ? (
              <AppText variant="subhead" tone="secondary">
                No verified notification channels found for this project yet.
              </AppText>
            ) : (
              config.channels.map((channel: UserNotificationChannelItem) => {
                return (
                  <View
                    key={`${channel.kind}-${channel._id}`}
                    testID={`notification-channel-${channel.kind}-${channel._id}`}
                    style={{
                      flexDirection: "row",
                      alignItems: "center",
                      gap: spacing.md,
                      padding: spacing.md,
                      borderRadius: radius.md,
                      borderWidth: 1,
                      borderColor: theme.colors.borderSubtle,
                      backgroundColor: theme.colors.backgroundElevated,
                    }}
                  >
                    <Ionicons
                      name={CHANNEL_ICONS[channel.kind]}
                      size={18}
                      color={theme.colors.actionPrimary}
                    />
                    <View style={{ flex: 1, gap: 2 }}>
                      <AppText variant="subhead" weight="600" numberOfLines={1}>
                        {channel.label}
                      </AppText>
                      <AppText variant="caption" tone="secondary">
                        {CHANNEL_TITLES[channel.kind]}
                        {channel.isCriticalAlertEnabled
                          ? " · Critical alerts on"
                          : ""}
                      </AppText>
                    </View>
                    <StatusPill
                      label={channel.isVerified ? "Verified" : "Unverified"}
                      tone={channel.isVerified ? "success" : "warning"}
                      size="sm"
                    />
                  </View>
                );
              })
            )}
          </View>

          <View style={{ gap: spacing.sm }}>
            <AppText variant="overline" tone="secondary">
              Active rules ({config.rules.length})
            </AppText>
            {config.rules.length === 0 ? (
              <AppText variant="subhead" tone="secondary">
                No notification rules configured for this project yet.
              </AppText>
            ) : (
              config.rules.map((rule: UserNotificationRuleSummary) => {
                return (
                  <View
                    key={rule._id}
                    testID={`notification-rule-${rule._id}`}
                    style={{
                      padding: spacing.md,
                      borderRadius: radius.md,
                      borderWidth: 1,
                      borderColor: theme.colors.borderSubtle,
                      backgroundColor: theme.colors.backgroundElevated,
                      gap: 2,
                    }}
                  >
                    <AppText variant="subhead" weight="600">
                      {rule.ruleType}
                    </AppText>
                    <AppText variant="footnote" tone="secondary">
                      {rule.channelLabel}
                    </AppText>
                  </View>
                );
              })
            )}
          </View>
        </View>
      )}
    </CaseSheet>
  );
}
