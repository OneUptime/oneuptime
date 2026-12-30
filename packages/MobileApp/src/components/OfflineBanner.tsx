import React, { useContext, useEffect, useRef } from "react";
import { View, Animated, Pressable } from "react-native";
import { Ionicons } from "@expo/vector-icons";
import {
  SafeAreaInsetsContext,
  type EdgeInsets,
} from "react-native-safe-area-context";
import { useTheme } from "../theme";
import { elevation, spacing } from "../theme/tokens";
import { useNetworkStatus } from "../hooks/useNetworkStatus";
import { useReduceMotion } from "../hooks/useReduceMotion";
import {
  useOfflineMutationQueue,
  type UseOfflineMutationQueueResult,
} from "../hooks/useOfflineMutationQueue";
import {
  flushOfflineMutationQueue,
  setNetworkOnline,
} from "../api/offlineMutationQueue";
import { queryClient } from "../api/queryClient";
import AppText from "./AppText";

export default function OfflineBanner(): React.JSX.Element | null {
  const { theme } = useTheme();
  const { isConnected, isInternetReachable } = useNetworkStatus();
  const reduceMotion: boolean = Boolean(useReduceMotion());
  const queue: UseOfflineMutationQueueResult = useOfflineMutationQueue();
  const insets: EdgeInsets | null = useContext(SafeAreaInsetsContext);
  const offscreenOffset: number = -((insets?.top ?? 0) + 80);
  const slideAnim: Animated.Value = useRef(
    new Animated.Value(offscreenOffset),
  ).current;

  const isWaitingToRetry: boolean =
    isConnected &&
    !queue.isFlushing &&
    queue.queuedCount > 0 &&
    queue.waitingToRetry;
  const isSyncing: boolean =
    isConnected &&
    !isWaitingToRetry &&
    (queue.isFlushing || queue.queuedCount > 0);
  const hasRejection: boolean =
    isConnected &&
    !isSyncing &&
    !isWaitingToRetry &&
    Boolean(queue.lastRejection);
  const hasInternet: boolean = isConnected && isInternetReachable !== false;
  const isOffline: boolean = !hasInternet && !isSyncing;
  const isVisible: boolean =
    isOffline || isSyncing || isWaitingToRetry || hasRejection;

  /*
   * What a person does is sent whenever a network is connected, and waits in
   * the queue only if it did not arrive. Whether there is internet is not
   * asked: a OneUptime server on a network without it answers all the same
   * (api/queryManagers.ts), and an acknowledgement kept back there would never
   * be sent.
   */
  useEffect(() => {
    setNetworkOnline(isConnected);
    if (isConnected && queue.queuedCount > 0 && !queue.waitingToRetry) {
      void flushOfflineMutationQueue({ queryClient });
    }
  }, [isConnected, queue.queuedCount, queue.waitingToRetry]);

  // The internet is back, as after signing in to a Wi-Fi: try once more.
  const hadInternet: React.MutableRefObject<boolean> = useRef(hasInternet);
  useEffect(() => {
    const isBack: boolean = hasInternet && !hadInternet.current;
    hadInternet.current = hasInternet;
    if (isBack) {
      void flushOfflineMutationQueue({ queryClient });
    }
  }, [hasInternet]);

  useEffect(() => {
    if (reduceMotion) {
      slideAnim.setValue(isVisible ? 0 : offscreenOffset);
      return;
    }
    Animated.spring(slideAnim, {
      toValue: isVisible ? 0 : offscreenOffset,
      useNativeDriver: true,
      tension: 80,
      friction: 12,
    }).start();
  }, [isVisible, offscreenOffset, reduceMotion, slideAnim]);

  if (!isVisible) {
    return null;
  }

  if (hasRejection && queue.lastRejection) {
    return (
      <Animated.View
        testID="offline-rejection-banner"
        accessibilityRole="alert"
        accessibilityLiveRegion="assertive"
        style={{
          position: "absolute",
          top: 0,
          left: 0,
          right: 0,
          zIndex: 100,
          paddingTop: (insets?.top ?? 0) + spacing.sm,
          paddingBottom: spacing.sm + 2,
          paddingHorizontal: spacing.lg,
          backgroundColor: theme.colors.statusError,
          transform: [{ translateY: slideAnim }],
          ...elevation("raised", theme.dark),
        }}
      >
        <Pressable
          accessibilityRole="button"
          accessibilityLabel={`Dismiss sync error: ${queue.lastRejection.label}`}
          accessibilityHint="Double tap to dismiss this notice"
          onPress={queue.dismissRejection}
          style={{
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "center",
            gap: spacing.sm,
          }}
        >
          <Ionicons
            name="alert-circle-outline"
            size={16}
            color={theme.colors.textInverse}
          />
          <AppText
            variant="subhead"
            weight="600"
            color={theme.colors.textInverse}
            style={{ flexShrink: 1 }}
          >
            {`${queue.lastRejection.label}: ${queue.lastRejection.message}`}
          </AppText>
          <Ionicons
            name="close-outline"
            size={18}
            color={theme.colors.textInverse}
          />
        </Pressable>
      </Animated.View>
    );
  }

  if (isWaitingToRetry) {
    const retryMessage: string = `${queue.queuedCount} queued ${
      queue.queuedCount === 1 ? "change" : "changes"
    } · Tap to retry`;

    return (
      <Animated.View
        testID="offline-retry-banner"
        accessibilityRole="alert"
        accessibilityLiveRegion="polite"
        style={{
          position: "absolute",
          top: 0,
          left: 0,
          right: 0,
          zIndex: 100,
          paddingTop: (insets?.top ?? 0) + spacing.sm,
          paddingBottom: spacing.sm + 2,
          paddingHorizontal: spacing.lg,
          backgroundColor: theme.colors.statusWarning,
          transform: [{ translateY: slideAnim }],
          ...elevation("raised", theme.dark),
        }}
      >
        <Pressable
          accessibilityRole="button"
          accessibilityLabel={retryMessage}
          accessibilityHint="Retries syncing queued offline changes"
          onPress={queue.retryFlush}
          style={{
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "center",
            gap: spacing.sm,
          }}
        >
          <Ionicons
            name="refresh-outline"
            size={16}
            color={theme.colors.textInverse}
          />
          <AppText
            variant="subhead"
            weight="600"
            color={theme.colors.textInverse}
            style={{ flexShrink: 1 }}
          >
            {retryMessage}
          </AppText>
        </Pressable>
      </Animated.View>
    );
  }

  const message: string = isOffline
    ? queue.queuedCount > 0
      ? `No internet connection · ${queue.queuedCount} queued — will sync when online`
      : "No internet connection"
    : `Syncing ${queue.queuedCount || 1} queued ${
        (queue.queuedCount || 1) === 1 ? "change" : "changes"
      }…`;

  const backgroundColor: string = isOffline
    ? theme.colors.statusError
    : theme.colors.actionPrimary;

  const iconName: keyof typeof Ionicons.glyphMap = isOffline
    ? "cloud-offline-outline"
    : "cloud-upload-outline";

  return (
    <Animated.View
      /*
       * The banner is an absolutely positioned strip across the very top of
       * the screen - App.tsx renders it above the whole navigator - and it is
       * purely informational: there is nothing on it to press. Without this it
       * is still a touch target, so for as long as the device is offline it
       * eats every tap that lands in that strip, the navigation header's back
       * button included. Being offline is exactly when a responder jabs at the
       * screen hardest, so a banner that silently deadens the top of the app
       * reads as the app having frozen.
       */
      pointerEvents="none"
      accessibilityRole="alert"
      accessibilityLiveRegion="assertive"
      style={{
        position: "absolute",
        top: 0,
        left: 0,
        right: 0,
        zIndex: 100,
        /* Clear the status bar and notch on any device, not a guessed 50 points. */
        paddingTop: (insets?.top ?? 0) + spacing.sm,
        paddingBottom: spacing.sm + 2,
        paddingHorizontal: spacing.lg,
        backgroundColor,
        transform: [{ translateY: slideAnim }],
        ...elevation("raised", theme.dark),
      }}
    >
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "center",
        }}
      >
        <Ionicons
          name={iconName}
          size={16}
          color={theme.colors.textInverse}
          style={{ marginRight: spacing.sm }}
        />
        <AppText
          variant="subhead"
          weight="600"
          color={theme.colors.textInverse}
          style={{ flexShrink: 1 }}
        >
          {message}
        </AppText>
      </View>
    </Animated.View>
  );
}
