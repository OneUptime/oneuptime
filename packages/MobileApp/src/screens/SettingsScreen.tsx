import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  View,
  ScrollView,
  Switch,
  Pressable,
  Alert,
  Platform,
  type StyleProp,
  type ViewStyle,
} from "react-native";
import { Ionicons } from "@expo/vector-icons";
import Constants from "expo-constants";
import { useFocusEffect, useNavigation } from "@react-navigation/native";
import { NativeStackNavigationProp } from "@react-navigation/native-stack";
import {
  darkColors,
  lightColors,
  useTheme,
  type AppearancePreference,
  type ColorTokens,
  type Theme,
} from "../theme";
import { radius, spacing, touchTarget } from "../theme/tokens";
import { useAuth } from "../hooks/useAuth";
import { useBiometric } from "../hooks/useBiometric";
import {
  useCriticalAlerts,
  type CriticalAlertsState,
} from "../hooks/useCriticalAlerts";
import { useCriticalAlertSoundChoice } from "../hooks/useCriticalAlertSoundChoice";
import {
  useRingUntilAnswered,
  type RingUntilAnswered,
} from "../hooks/useRingUntilAnswered";
import { useHaptics } from "../hooks/useHaptics";
import {
  useNotificationPermission,
  type NotificationPermission,
} from "../hooks/useNotificationPermission";
import {
  useOfflineMutationQueue,
  type UseOfflineMutationQueueResult,
} from "../hooks/useOfflineMutationQueue";
import { useOnCallCalendarFeedAvailability } from "../hooks/useOnCallCalendarFeedAvailability";
import {
  useTestPageFromApp,
  type TestPageFromApp,
} from "../hooks/useTestPageFromApp";
import {
  useUserNotificationChannels,
  type UseUserNotificationChannelsResult,
} from "../hooks/useUserNotificationChannels";
import { useScreenPadding } from "../hooks/useScreenPadding";
import { useContentGutters } from "../layout/WindowLayoutProvider";
import type { ContentGutters } from "../layout/windowLayout";
import type { FoldSplit } from "../layout/foldSplit";
import {
  FoldPaneScrollView,
  FoldSplitView,
  useFoldSplit,
} from "../layout/FoldSplitView";
import { clearOfflineMutationQueue } from "../api/offlineMutationQueue";
import { clearPersistedQueryCache } from "../api/queryClient";
import { getServerUrl } from "../storage/serverUrl";
import AppText from "../components/AppText";
import Card from "../components/Card";
import { ListGroup, ListItem } from "../components/ListGroup";
import NotificationChannelsSheet from "../components/NotificationChannelsSheet";
import ScreenIntro from "../components/ScreenIntro";
import { useToast } from "../components/Toast";
import type { SettingsStackParamList } from "../navigation/types";
import { getCriticalAlertSoundOption } from "../notifications/criticalAlertSounds";
import { getPhoneSettingsActionLabel } from "../notifications/criticalAlerts";
import {
  GET_READY_TEXT,
  NotificationPermissionState,
} from "../onboarding/getReady";
import type { CriticalAlertSoundChoice } from "../storage/preferences";
import { getInitials } from "../utils/text";

type SettingsNavigationProp = NativeStackNavigationProp<
  SettingsStackParamList,
  "SettingsList"
>;

type IconName = keyof typeof Ionicons.glyphMap;

/*
 * Native switches take their colours as props, so they cannot inherit the
 * theme. The "on" thumb uses the label colour of filled controls; the "off"
 * thumb stays light on light surfaces and becomes a mid-tone on dark ones, so
 * it never disappears into its track.
 */
function getSwitchColors(
  theme: Theme,
  value: boolean,
): {
  trackColor: { false: string; true: string };
  thumbColor: string;
  ios_backgroundColor: string;
} {
  return {
    trackColor: {
      false: theme.colors.borderDefault,
      true: theme.colors.actionPrimary,
    },
    thumbColor: value
      ? theme.colors.textInverse
      : theme.dark
        ? theme.colors.textSecondary
        : theme.colors.backgroundElevated,
    ios_backgroundColor: theme.colors.borderDefault,
  };
}

interface AppearanceOption {
  key: AppearancePreference;
  label: string;
  hint: string;
}

const appearanceOptions: ReadonlyArray<AppearanceOption> = [
  {
    key: "system",
    label: "System",
    hint: "Match your device's light or dark setting.",
  },
  { key: "light", label: "Light", hint: "Always use the light appearance." },
  { key: "dark", label: "Dark", hint: "Always use the dark appearance." },
];

/*
 * A miniature of the screen in each palette. It deliberately reads BOTH
 * palettes, whatever is showing now, so "Dark" previews dark even while the
 * app is light. "System" is split down the middle.
 */
function AppearanceSwatch({
  preference,
}: {
  preference: AppearancePreference;
}): React.JSX.Element {
  const { theme } = useTheme();
  const palettes: Array<ColorTokens> =
    preference === "system"
      ? [lightColors, darkColors]
      : [preference === "dark" ? darkColors : lightColors];

  return (
    <View
      accessibilityElementsHidden
      importantForAccessibility="no-hide-descendants"
      style={{
        width: "100%",
        maxWidth: 76,
        height: 46,
        flexDirection: "row",
        borderRadius: radius.sm,
        borderWidth: 1,
        borderColor: theme.colors.borderDefault,
        overflow: "hidden",
      }}
    >
      {palettes.map((palette: ColorTokens, index: number) => {
        return (
          <View
            key={index}
            style={{
              flex: 1,
              padding: spacing.xs + 1,
              gap: spacing.xs - 1,
              backgroundColor: palette.backgroundPrimary,
            }}
          >
            <View
              style={{
                width: "55%",
                height: 5,
                borderRadius: 3,
                backgroundColor: palette.actionPrimary,
              }}
            />
            <View
              style={{
                flex: 1,
                borderRadius: 3,
                borderWidth: 1,
                borderColor: palette.borderSubtle,
                backgroundColor: palette.backgroundElevated,
              }}
            />
          </View>
        );
      })}
    </View>
  );
}

function AppearancePicker({
  onChange,
}: {
  onChange: () => void;
}): React.JSX.Element {
  const { theme, preference, setPreference } = useTheme();

  return (
    <View
      testID="settings-appearance"
      accessibilityRole="radiogroup"
      accessibilityLabel="Appearance"
      style={{
        flexDirection: "row",
        gap: spacing.sm,
        padding: spacing.md,
      }}
    >
      {appearanceOptions.map((option: AppearanceOption) => {
        const selected: boolean = option.key === preference;
        return (
          <Pressable
            key={option.key}
            testID={`settings-appearance-${option.key}`}
            accessibilityRole="radio"
            accessibilityLabel={option.label}
            accessibilityHint={option.hint}
            accessibilityState={{ checked: selected }}
            aria-checked={selected}
            onPress={() => {
              if (selected) {
                return;
              }
              setPreference(option.key);
              onChange();
            }}
            style={({
              pressed,
            }: {
              pressed: boolean;
            }): StyleProp<ViewStyle> => {
              return {
                flex: 1,
                minWidth: 0,
                minHeight: 112,
                alignItems: "center",
                justifyContent: "center",
                gap: spacing.sm,
                paddingVertical: spacing.md,
                paddingHorizontal: spacing.sm,
                borderRadius: radius.md,
                borderWidth: 2,
                borderColor: selected
                  ? theme.colors.actionPrimary
                  : theme.colors.borderSubtle,
                backgroundColor: selected
                  ? theme.colors.cardAccent
                  : pressed
                    ? theme.colors.backgroundTertiary
                    : theme.colors.backgroundElevated,
              };
            }}
          >
            <AppearanceSwatch preference={option.key} />
            <AppText
              variant="subhead"
              weight={selected ? "600" : "500"}
              color={
                selected ? theme.colors.actionPrimary : theme.colors.textPrimary
              }
              numberOfLines={1}
              adjustsFontSizeToFit
              minimumFontScale={0.8}
            >
              {option.label}
            </AppText>
            <Ionicons
              name={selected ? "radio-button-on" : "radio-button-off"}
              size={18}
              color={
                selected
                  ? theme.colors.actionPrimary
                  : theme.colors.textTertiary
              }
            />
          </Pressable>
        );
      })}
    </View>
  );
}

/*
 * Help or status text under a group, with an icon that repeats its tone: a
 * lead in bold when it has one (what is in the way), and an action under the
 * text when it names one (the phone's settings), as tall to tap as a
 * Banner's.
 */
function GroupFootnote({
  tone,
  icon,
  isAlert = false,
  testID,
  title,
  actionLabel,
  onAction,
  children,
}: {
  tone: "danger" | "success" | "warning";
  icon: IconName;
  isAlert?: boolean;
  testID?: string;
  title?: string | undefined;
  actionLabel?: string | undefined;
  onAction?: (() => void) | undefined;
  children: React.ReactNode;
}): React.JSX.Element {
  const { theme } = useTheme();
  const toneColor: string =
    tone === "danger"
      ? theme.colors.statusError
      : tone === "warning"
        ? theme.colors.statusWarning
        : theme.colors.statusSuccess;

  return (
    <View
      testID={testID}
      style={{
        flexDirection: "row",
        alignItems: "flex-start",
        gap: spacing.xs + 2,
        marginHorizontal: spacing.xs,
      }}
    >
      <Ionicons
        name={icon}
        size={15}
        color={toneColor}
        style={{ marginTop: 2 }}
      />
      <View style={{ flex: 1, gap: spacing.xs }}>
        <AppText
          variant="footnote"
          tone={tone}
          accessibilityRole={isAlert ? "alert" : undefined}
          accessibilityLiveRegion="polite"
        >
          {title ? (
            <AppText
              testID={testID ? `${testID}-title` : undefined}
              variant="footnote"
              tone={tone}
              weight="700"
            >
              {title}{" "}
            </AppText>
          ) : null}
          {children}
        </AppText>
        {actionLabel && onAction ? (
          <Pressable
            testID={testID ? `${testID}-action` : undefined}
            accessibilityRole="button"
            accessibilityLabel={actionLabel}
            onPress={onAction}
            hitSlop={8}
            style={({ pressed }: { pressed: boolean }): ViewStyle => {
              return {
                alignSelf: "flex-start",
                minHeight: touchTarget - 12,
                justifyContent: "center",
                opacity: pressed ? 0.7 : 1,
              };
            }}
          >
            <AppText variant="footnote" weight="700" color={toneColor}>
              {actionLabel}
            </AppText>
          </Pressable>
        ) : null}
      </View>
    </View>
  );
}

export default function SettingsScreen(): React.JSX.Element {
  const { theme } = useTheme();
  const { logout, user } = useAuth();
  const navigation: SettingsNavigationProp =
    useNavigation<SettingsNavigationProp>();
  const biometric: ReturnType<typeof useBiometric> = useBiometric();
  const criticalAlerts: CriticalAlertsState = useCriticalAlerts();
  const alarmSoundChoice: CriticalAlertSoundChoice | null =
    useCriticalAlertSoundChoice();
  const ringUntilAnswered: RingUntilAnswered = useRingUntilAnswered();
  const calendarFeed: ReturnType<typeof useOnCallCalendarFeedAvailability> =
    useOnCallCalendarFeedAvailability();
  const notificationPermission: NotificationPermission =
    useNotificationPermission();
  const [channelsSheetVisible, setChannelsSheetVisible] =
    useState<boolean>(false);
  const notificationChannels: UseUserNotificationChannelsResult =
    useUserNotificationChannels(channelsSheetVisible);
  const testPage: TestPageFromApp = useTestPageFromApp({
    projectId: notificationChannels.projectId,
    userId: notificationChannels.userId,
  });
  const offlineQueue: UseOfflineMutationQueueResult = useOfflineMutationQueue();
  const { showToast } = useToast();
  const { selectionFeedback } = useHaptics();
  const paddingBottom: number = useScreenPadding();
  const gutters: ContentGutters = useContentGutters();
  // Half open on a table: where the fold splits Settings, or null for one scroll.
  const foldSplit: FoldSplit | null = useFoldSplit();
  const [serverUrl, setServerUrlState] = useState("");

  useEffect(() => {
    getServerUrl().then(setServerUrlState);
  }, []);

  /*
   * Get Ready for On-Call and Alarm sound open over Settings, which stays
   * mounted under them, and either can change what critical alerts do: the
   * switch is read again each time Settings is shown again (#9461), so it
   * says what is in force. Its first showing is read as it mounts
   * (useCriticalAlerts).
   */
  const hasBeenShown: React.MutableRefObject<boolean> = useRef<boolean>(false);
  const refreshCriticalAlerts: () => Promise<void> = criticalAlerts.refresh;

  useFocusEffect(
    useCallback((): void => {
      if (!hasBeenShown.current) {
        hasBeenShown.current = true;
        return;
      }

      refreshCriticalAlerts().catch((): void => {
        // A read that fails leaves the switch as it was read last.
      });
    }, [refreshCriticalAlerts]),
  );

  const handleBiometricToggle: (value: boolean) => Promise<void> = async (
    value: boolean,
  ): Promise<void> => {
    await biometric.setEnabled(value);
    if (value) {
      selectionFeedback();
    }
  };

  const handleCriticalAlertsToggle: (value: boolean) => Promise<void> = async (
    value: boolean,
  ): Promise<void> => {
    await criticalAlerts.setEnabled(value);
    if (value) {
      selectionFeedback();
    }
  };

  const handleRingUntilAnsweredToggle: (
    value: boolean,
  ) => Promise<void> = async (value: boolean): Promise<void> => {
    await ringUntilAnswered.setIsOn(value);
    if (value) {
      selectionFeedback();
    }
  };

  const confirmLogout: () => void = (): void => {
    Alert.alert(
      "Sign out of OneUptime?",
      "You will need to sign in again to access your workspace.",
      [
        { text: "Cancel", style: "cancel" },
        {
          text: "Sign Out",
          style: "destructive",
          onPress: () => {
            void logout();
          },
        },
      ],
    );
  };

  const confirmClearQueue: () => void = (): void => {
    Alert.alert(
      "Discard pending offline actions?",
      `This will permanently drop ${offlineQueue.queuedCount} queued ${offlineQueue.queuedCount === 1 ? "change" : "changes"} that have not synced yet.`,
      [
        { text: "Cancel", style: "cancel" },
        {
          text: "Discard",
          style: "destructive",
          onPress: () => {
            clearOfflineMutationQueue();
            showToast({ message: "Offline queue cleared", tone: "info" });
          },
        },
      ],
    );
  };

  const confirmClearCache: () => void = (): void => {
    Alert.alert(
      "Clear cached data?",
      "Stored incidents, alerts, and monitors on this device will be refreshed from OneUptime.",
      [
        { text: "Cancel", style: "cancel" },
        {
          text: "Clear Cache",
          style: "destructive",
          onPress: () => {
            clearPersistedQueryCache();
            showToast({ message: "Cached data cleared", tone: "success" });
          },
        },
      ],
    );
  };

  const pushPermissionSummary: string = (() => {
    switch (notificationPermission.state) {
      case NotificationPermissionState.Granted:
        return notificationChannels.hasRegisteredPushToken === false
          ? "Allowed · Waiting for device registration"
          : "Allowed · Device ready for push pages";
      case NotificationPermissionState.NoPushApp:
        return "Allowed · Install a push app, such as ntfy, to get pages";
      case NotificationPermissionState.Denied:
        return "Off in device settings · Tap to open Settings";
      case NotificationPermissionState.NotAsked:
        return "Not enabled yet · Tap to allow notifications";
      case NotificationPermissionState.Checking:
        return "Checking notification permissions…";
      default:
        return "Not available on this device";
    }
  })();

  const canConfigurePushPermission: boolean =
    notificationPermission.state === NotificationPermissionState.NotAsked ||
    notificationPermission.state === NotificationPermissionState.Denied;

  const testPageSubtitle: string = (() => {
    switch (testPage.state.kind) {
      case "sending":
        return "Sending a test page to your devices…";
      case "paging":
        return testPage.state.statusMessage || GET_READY_TEXT.waiting;
      case "acknowledged":
        return `${testPage.state.statusMessage} Tap to send another.`;
      case "ended":
        return `${testPage.state.statusMessage} Tap to try again.`;
      case "failed":
        return testPage.state.message;
      default:
        return "Verify push delivery and alarm sound right now.";
    }
  })();

  const canSendTestPage: boolean =
    Boolean(notificationChannels.projectId) &&
    Boolean(notificationChannels.userId);

  const initials: string = getInitials(user?.name?.trim() || user?.email);

  /*
   * The alarm the row below the switch names, and on an iPhone its volume -
   * which only an iPhone takes from the page.
   */
  const alarmSoundSummary: string | undefined = alarmSoundChoice
    ? Platform.OS === "ios"
      ? `${getCriticalAlertSoundOption(alarmSoundChoice.sound).title} · ${alarmSoundChoice.volume}% volume`
      : getCriticalAlertSoundOption(alarmSoundChoice.sound).title
    : undefined;

  const accountCard: React.JSX.Element = (
    <Card testID="settings-account-identity">
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          gap: spacing.md + 2,
        }}
      >
        <View
          testID="settings-account-avatar"
          accessibilityElementsHidden
          importantForAccessibility="no-hide-descendants"
          style={{
            width: 56,
            height: 56,
            borderRadius: 28,
            alignItems: "center",
            justifyContent: "center",
            backgroundColor: theme.colors.actionPrimary,
          }}
        >
          {initials ? (
            <AppText variant="title3" weight="600" tone="inverse">
              {initials}
            </AppText>
          ) : (
            <Ionicons
              name="person"
              size={26}
              color={theme.colors.textInverse}
            />
          )}
        </View>
        <View style={{ flex: 1, minWidth: 0, gap: spacing.xs }}>
          <AppText variant="title3" numberOfLines={2}>
            {user?.name || "Your account"}
          </AppText>
          <AppText variant="subhead" tone="secondary" selectable>
            {user?.email || "Signed in to OneUptime"}
          </AppText>
          {user?.timezone ? (
            <View
              style={{
                flexDirection: "row",
                alignItems: "center",
                alignSelf: "flex-start",
                gap: spacing.xs,
                marginTop: 2,
                paddingHorizontal: spacing.sm,
                paddingVertical: 2,
                borderRadius: radius.pill,
                backgroundColor: theme.colors.backgroundTertiary,
              }}
            >
              <Ionicons
                name="time-outline"
                size={12}
                color={theme.colors.textTertiary}
              />
              <AppText
                testID="settings-account-timezone"
                variant="caption"
                tone="secondary"
              >
                Timezone: {user.timezone}
              </AppText>
            </View>
          ) : null}
        </View>
      </View>
    </Card>
  );

  const workspace: React.JSX.Element = (
    <ListGroup title="Workspace" testID="settings-workspace-section">
      <ListItem
        title="Manage Projects"
        subtitle="Project access and single sign-on"
        icon="grid-outline"
        onPress={() => {
          navigation.navigate("ProjectsList");
        }}
      />
      <ListItem
        title="Server URL"
        value={serverUrl || "Loading server…"}
        icon="globe-outline"
        selectableValue
      />
    </ListGroup>
  );

  const appearance: React.JSX.Element = (
    <ListGroup
      title="Appearance"
      testID="settings-section-appearance"
      footer="System follows your device's light or dark setting."
    >
      <AppearancePicker onChange={selectionFeedback} />
    </ListGroup>
  );

  const notifications: React.JSX.Element = (
    <View testID="settings-section-notifications" style={{ gap: spacing.sm }}>
      <ListGroup title="Notifications">
        <ListItem
          testID="settings-row-push-status"
          title="Push Notifications"
          subtitle={pushPermissionSummary}
          icon="notifications-outline"
          iconColor={
            notificationPermission.state ===
              NotificationPermissionState.Denied ||
            notificationPermission.state ===
              NotificationPermissionState.NoPushApp
              ? theme.colors.statusWarning
              : notificationPermission.state ===
                  NotificationPermissionState.Granted
                ? theme.colors.statusSuccess
                : theme.colors.actionPrimary
          }
          onPress={
            canConfigurePushPermission
              ? () => {
                  selectionFeedback();
                  void notificationPermission.allow();
                }
              : undefined
          }
        />
        {criticalAlerts.isSupported ? (
          <ListItem
            testID="settings-row-critical-alerts"
            title="Critical On-Call Alerts"
            icon="alert-circle-outline"
            subtitle={
              Platform.OS === "android"
                ? "Urgent on-call pages ring as an alarm, even in Do Not Disturb."
                : "Only urgent on-call notifications override silent mode or Do Not Disturb."
            }
            accessibleContainer={false}
            disabled={criticalAlerts.isBusy}
            showChevron={false}
            onPress={() => {
              void handleCriticalAlertsToggle(!criticalAlerts.isEnabled);
            }}
            trailing={
              <Switch
                accessibilityLabel="Critical On-Call Alerts"
                accessibilityHint={
                  Platform.OS === "android"
                    ? "Let urgent on-call pages ring as an alarm."
                    : "Allow urgent on-call notifications to override silent mode."
                }
                value={criticalAlerts.isEnabled}
                onValueChange={handleCriticalAlertsToggle}
                disabled={criticalAlerts.isBusy}
                {...getSwitchColors(theme, criticalAlerts.isEnabled)}
              />
            }
          />
        ) : null}
        {criticalAlerts.isSupported && criticalAlerts.isEnabled ? (
          <ListItem
            testID="settings-row-alarm-sound"
            title="Alarm Sound"
            value={alarmSoundSummary}
            icon="musical-notes-outline"
            accessibilityHint="Choose the sound critical on-call pages play on this phone."
            onPress={() => {
              navigation.navigate("CriticalAlertSound");
            }}
          />
        ) : null}
        {criticalAlerts.isSupported &&
        criticalAlerts.isEnabled &&
        ringUntilAnswered.isOn !== null ? (
          <ListItem
            testID="settings-row-ring-until-answered"
            title="Ring Until Answered"
            subtitle="A page keeps ringing until you open or dismiss it, for up to 10 minutes."
            icon="repeat-outline"
            accessibleContainer={false}
            showChevron={false}
            onPress={() => {
              void handleRingUntilAnsweredToggle(!ringUntilAnswered.isOn);
            }}
            trailing={
              <Switch
                accessibilityLabel="Ring Until Answered"
                accessibilityHint="Keep an urgent on-call page ringing until you open or dismiss it."
                value={ringUntilAnswered.isOn}
                onValueChange={handleRingUntilAnsweredToggle}
                {...getSwitchColors(theme, ringUntilAnswered.isOn)}
              />
            }
          />
        ) : null}
        {canSendTestPage ? (
          <ListItem
            testID="settings-row-send-test-page"
            title="Send Test Page"
            subtitle={testPageSubtitle}
            icon="paper-plane-outline"
            disabled={testPage.state.kind === "sending"}
            onPress={() => {
              selectionFeedback();
              void testPage.send();
            }}
          />
        ) : null}
        {canSendTestPage ? (
          <ListItem
            testID="settings-row-notification-channels"
            title="My Notification Rules & Channels"
            subtitle="Inspect your verified push, email, SMS, and call channels"
            icon="list-outline"
            onPress={() => {
              selectionFeedback();
              setChannelsSheetVisible(true);
            }}
          />
        ) : null}
      </ListGroup>
      {criticalAlerts.isSupported && criticalAlerts.error ? (
        <GroupFootnote
          testID="settings-critical-alerts-error"
          tone="danger"
          icon="alert-circle"
          isAlert
        >
          {criticalAlerts.error}
        </GroupFootnote>
      ) : criticalAlerts.isSupported && criticalAlerts.phoneNotice ? (
        <GroupFootnote
          testID="settings-critical-alerts-phone-notice"
          tone={criticalAlerts.phoneNotice.tone}
          icon={
            criticalAlerts.phoneNotice.tone === "danger"
              ? "alert-circle"
              : "warning"
          }
          title={criticalAlerts.phoneNotice.title}
          actionLabel={getPhoneSettingsActionLabel(
            criticalAlerts.phoneNotice.place,
          )}
          onAction={() => {
            void criticalAlerts.openPhoneSettings();
          }}
        >
          {criticalAlerts.phoneNotice.message}
        </GroupFootnote>
      ) : criticalAlerts.isSupported &&
        criticalAlerts.isEnabled &&
        criticalAlerts.statusMessage ? (
        <GroupFootnote
          testID="settings-critical-alerts-status"
          tone="success"
          icon="checkmark-circle"
        >
          {criticalAlerts.statusMessage}
        </GroupFootnote>
      ) : null}
    </View>
  );

  /*
   * The app's first steps (#7041) open from here whenever the person wants:
   * the app opens them by itself only once, on a new install's first launch.
   */
  const onCall: React.JSX.Element = (
    <ListGroup title="On-Call" testID="settings-section-oncall">
      <ListItem
        testID="settings-row-get-ready"
        title={GET_READY_TEXT.settingsRowTitle}
        subtitle="Notifications, critical alerts and a test page"
        icon="checkmark-done-outline"
        onPress={() => {
          navigation.navigate("GetReady");
        }}
      />
      {calendarFeed.isAvailable ? (
        <ListItem
          testID="settings-row-calendar-feed"
          title="Calendar Feed"
          subtitle="Subscribe to your on-call shifts from Google, Outlook or Apple Calendar"
          icon="calendar-outline"
          onPress={() => {
            navigation.navigate("OnCallCalendarFeed");
          }}
        />
      ) : null}
    </ListGroup>
  );

  const offlineStorage: React.JSX.Element = (
    <ListGroup title="Offline & Cache" testID="settings-section-offline">
      <ListItem
        testID="settings-row-offline-queue"
        title="Offline Action Queue"
        subtitle={
          offlineQueue.queuedCount === 0
            ? "All offline changes are synced."
            : offlineQueue.isFlushing
              ? `Syncing ${offlineQueue.queuedCount} queued ${offlineQueue.queuedCount === 1 ? "action" : "actions"}…`
              : `${offlineQueue.queuedCount} pending ${offlineQueue.queuedCount === 1 ? "action" : "actions"} · Tap to sync now`
        }
        icon="cloud-upload-outline"
        iconColor={
          offlineQueue.queuedCount > 0
            ? theme.colors.statusWarning
            : theme.colors.statusSuccess
        }
        onPress={
          offlineQueue.queuedCount > 0 && !offlineQueue.isFlushing
            ? () => {
                selectionFeedback();
                offlineQueue.retryFlush();
                showToast({ message: "Syncing queued actions…", tone: "info" });
              }
            : undefined
        }
      />
      {offlineQueue.queuedCount > 0 ? (
        <ListItem
          testID="settings-row-clear-queue"
          title="Clear Offline Queue"
          subtitle="Discard queued actions that have not been sent"
          icon="trash-outline"
          destructive
          onPress={confirmClearQueue}
        />
      ) : null}
      <ListItem
        testID="settings-row-clear-cache"
        title="Clear Cached Data"
        subtitle="Refresh stored incidents, alerts, and monitors"
        icon="refresh-outline"
        onPress={confirmClearCache}
      />
    </ListGroup>
  );

  const account: React.JSX.Element = (
    <ListGroup title="Account" testID="settings-section-account">
      {biometric.isAvailable ? (
        <ListItem
          testID="settings-row-biometric"
          title="Biometric Unlock"
          subtitle="Require biometrics to unlock the app"
          icon="finger-print-outline"
          accessibleContainer={false}
          showChevron={false}
          onPress={() => {
            void handleBiometricToggle(!biometric.isEnabled);
          }}
          trailing={
            <Switch
              accessibilityLabel="Biometric Unlock"
              accessibilityHint="Require your fingerprint, face, or device passcode when opening OneUptime."
              value={biometric.isEnabled}
              onValueChange={handleBiometricToggle}
              {...getSwitchColors(theme, biometric.isEnabled)}
            />
          }
        />
      ) : null}
      <ListItem
        title="Sign Out"
        subtitle="Sign out of this device."
        icon="log-out-outline"
        onPress={confirmLogout}
        destructive
      />
    </ListGroup>
  );

  const footer: React.JSX.Element = (
    <View
      testID="settings-footer"
      style={{ alignItems: "center", gap: spacing.xs }}
    >
      <AppText variant="footnote" tone="secondary" align="center">
        OneUptime · Version {Constants.expoConfig?.version || "unknown"}
      </AppText>
      <AppText variant="footnote" tone="tertiary" align="center">
        Built with care by the open source community.
      </AppText>
    </View>
  );

  const channelsSheet: React.JSX.Element = (
    <NotificationChannelsSheet
      visible={channelsSheetVisible}
      config={notificationChannels.config}
      isLoading={notificationChannels.isLoading}
      onRefresh={() => {
        void notificationChannels.refetch();
      }}
      onClose={() => {
        setChannelsSheetVisible(false);
      }}
    />
  );

  /*
   * Half open on a table: who is signed in and to which OneUptime stand above
   * the fold, where they read as they do on a phone's lock screen; the
   * settings to change lie below it, under the hand. Each half scrolls on its
   * own, so no row or switch sits in the crease. Half a screen has no room
   * for the screen's title: the tab says this is Settings.
   */
  if (foldSplit) {
    return (
      <>
        <FoldSplitView
          split={foldSplit}
          testID="settings-fold"
          above={
            <FoldPaneScrollView
              testID="settings-above-fold"
              contentInsetAdjustmentBehavior="automatic"
            >
              {accountCard}
              {workspace}
            </FoldPaneScrollView>
          }
          below={
            <FoldPaneScrollView
              testID="settings-below-fold"
              contentInsetAdjustmentBehavior="automatic"
            >
              {appearance}
              {notifications}
              {onCall}
              {offlineStorage}
              {account}
              {footer}
            </FoldPaneScrollView>
          }
        />
        {channelsSheet}
      </>
    );
  }

  return (
    <>
      <ScrollView
        testID="settings-scroll"
        contentInsetAdjustmentBehavior="automatic"
        style={{ backgroundColor: theme.colors.backgroundPrimary }}
        contentContainerStyle={{
          padding: spacing.xl,
          ...gutters,
          paddingBottom,
          gap: spacing.xxl,
        }}
      >
        <ScreenIntro
          title="Settings"
          description="Your account, workspace and preferences."
          compact
          style={{ marginBottom: 0 }}
        />
        {accountCard}
        {workspace}
        {appearance}
        {notifications}
        {onCall}
        {offlineStorage}
        {account}
        {footer}
      </ScrollView>
      {channelsSheet}
    </>
  );
}
