import React, { useContext, useEffect, useRef } from "react";
import { View, Text, Animated, Pressable } from "react-native";
import { Ionicons } from "@expo/vector-icons";
import {
  SafeAreaInsetsContext,
  type EdgeInsets,
} from "react-native-safe-area-context";
import { useTheme } from "../theme";
import { elevation, typography } from "../theme/tokens";
import { useNetworkStatus } from "../hooks/useNetworkStatus";
import {
  useOfflineMutationQueue,
  type UseOfflineMutationQueueResult,
} from "../hooks/useOfflineMutationQueue";
import {
  flushOfflineMutationQueue,
  setNetworkOnline,
} from "../api/offlineMutationQueue";
import { queryClient } from "../api/queryClient";

export default function OfflineBanner(): React.JSX.Element | null {
  const { theme } = useTheme();
  const { isConnected, isInternetReachable } = useNetworkStatus();
  const queue: UseOfflineMutationQueueResult = useOfflineMutationQueue();
  const insets: EdgeInsets | null = useContext(SafeAreaInsetsContext);
  const slideAnim: Animated.Value = useRef(new Animated.Value(-60)).current;

  const isOffline: boolean = !isConnected || isInternetReachable === false;
  const isSyncing: boolean =
    !isOffline && (queue.isFlushing || queue.queuedCount > 0);
  const hasRejection: boolean =
    !isOffline && !isSyncing && Boolean(queue.lastRejection);
  const isVisible: boolean = isOffline || isSyncing || hasRejection;

  useEffect(() => {
    setNetworkOnline(!isOffline);
    if (!isOffline && queue.queuedCount > 0) {
      void flushOfflineMutationQueue({ queryClient });
    }
  }, [isOffline, queue.queuedCount]);

  useEffect(() => {
    Animated.spring(slideAnim, {
      toValue: isVisible ? 0 : -60,
      useNativeDriver: true,
      tension: 80,
      friction: 12,
    }).start();
  }, [isVisible, slideAnim]);

  if (!isVisible) {
    return null;
  }

  if (hasRejection && queue.lastRejection) {
    return (
      <Animated.View
        testID="offline-rejection-banner"
        style={{
          position: "absolute",
          top: 0,
          left: 0,
          right: 0,
          zIndex: 100,
          paddingTop: (insets?.top ?? 0) + 8,
          paddingBottom: 10,
          paddingHorizontal: 16,
          backgroundColor: theme.colors.statusError,
          transform: [{ translateY: slideAnim }],
          ...elevation("raised", theme.dark),
        }}
      >
        <Pressable
          accessibilityRole="button"
          accessibilityLabel="Dismiss sync error"
          onPress={queue.dismissRejection}
          style={{
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "center",
          }}
        >
          <Ionicons
            name="alert-circle-outline"
            size={16}
            color={theme.colors.textInverse}
            style={{ marginRight: 8 }}
          />
          <Text
            style={{
              ...typography.subhead,
              fontWeight: "600",
              color: theme.colors.textInverse,
              flexShrink: 1,
            }}
          >
            {`${queue.lastRejection.label}: ${queue.lastRejection.message}`}
          </Text>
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
      style={{
        position: "absolute",
        top: 0,
        left: 0,
        right: 0,
        zIndex: 100,
        /* Clear the status bar and notch on any device, not a guessed 50 points. */
        paddingTop: (insets?.top ?? 0) + 8,
        paddingBottom: 10,
        paddingHorizontal: 16,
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
          style={{ marginRight: 8 }}
        />
        <Text
          style={{
            ...typography.subhead,
            fontWeight: "600",
            color: theme.colors.textInverse,
          }}
        >
          {message}
        </Text>
      </View>
    </Animated.View>
  );
}
