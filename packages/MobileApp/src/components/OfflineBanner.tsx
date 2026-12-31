import React, { useContext, useEffect, useMemo, useRef, useState } from "react";
import {
  Pressable,
  View,
  type LayoutChangeEvent,
  type ViewStyle,
} from "react-native";
import { StatusBar } from "expo-status-bar";
import { Ionicons } from "@expo/vector-icons";
import { focusManager } from "@tanstack/react-query";
import {
  SafeAreaInsetsContext,
  type EdgeInsets,
} from "react-native-safe-area-context";
import { useTheme } from "../theme";
import { spacing } from "../theme/tokens";
import { AppTopContext } from "../layout/appTop";
import { useNetworkStatus } from "../hooks/useNetworkStatus";
import { useServerAnswers } from "../hooks/useServerAnswers";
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

interface BannerLine {
  message: string;
  icon: keyof typeof Ionicons.glyphMap;
  color: string;
  testID: string;
  /** What a press does, on a line that has something to press. */
  press?: { label: string; hint: string; run: () => void; closes?: boolean };
}

function queuedChanges(count: number): string {
  return `${count} queued ${count === 1 ? "change" : "changes"}`;
}

/*
 * Says that the app cannot reach its server, that it sends what waited for
 * one, or that something could not be sent. The app is what is inside it: the
 * message has a line of its own above the app. Laid over it, it hid the project
 * switcher and the back button for as long as it was there (#22236).
 */
export default function OfflineBanner({
  isOpen,
  children,
}: {
  /**
   * Somebody is signed in and has the app unlocked. Until then the server is
   * not asked, and nothing is said of what waits.
   */
  isOpen: boolean;
  children: React.ReactNode;
}): React.JSX.Element {
  const { theme } = useTheme();
  const { isConnected, isInternetReachable } = useNetworkStatus();
  const queue: UseOfflineMutationQueueResult = useOfflineMutationQueue();
  const insets: EdgeInsets | null = useContext(SafeAreaInsetsContext);
  const [height, setHeight] = useState<number>(0);

  /*
   * On a network without the internet, which to an iPhone is every network
   * (hooks/useNetworkStatus), what counts is whether the OneUptime server
   * answers. Where it does, as on an air-gapped site, nothing is wrong and
   * nothing is said, all day long.
   */
  const isWithoutInternet: boolean =
    isConnected && isInternetReachable === false;
  const serverAnswers: boolean | null = useServerAnswers(
    isWithoutInternet && isOpen,
  );
  const reachesServer: boolean =
    isConnected && (!isWithoutInternet || serverAnswers === true);

  const speaksOfQueue: boolean = isConnected && isOpen;
  const isWaitingToRetry: boolean = speaksOfQueue && queue.waitingToRetry;
  const isOffline: boolean =
    !isConnected || (isWithoutInternet && serverAnswers === false);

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

  // The server is back within reach, as after signing in to a Wi-Fi: try once more.
  const reachedServer: React.MutableRefObject<boolean> = useRef(reachesServer);
  useEffect(() => {
    const isBack: boolean = reachesServer && !reachedServer.current;
    reachedServer.current = reachesServer;
    if (isBack) {
      void flushOfflineMutationQueue({ queryClient });
    }
  }, [reachesServer]);

  // Nor does anybody who comes back to the app wait for the next try.
  useEffect((): (() => void) => {
    return focusManager.subscribe((isOnScreen: boolean): void => {
      if (isOnScreen) {
        void flushOfflineMutationQueue({ queryClient });
      }
    });
  }, []);

  let line: BannerLine | null = null;

  if (speaksOfQueue && queue.lastRejection) {
    line = {
      message: `${queue.lastRejection.label}: ${queue.lastRejection.message}`,
      icon: "alert-circle-outline",
      color: theme.colors.statusError,
      testID: "offline-rejection-banner",
      press: {
        label: `Dismiss sync error: ${queue.lastRejection.label}`,
        hint: "Double tap to dismiss this notice",
        run: queue.dismissRejection,
        closes: true,
      },
    };
  } else if (isWaitingToRetry) {
    const message: string = `${queuedChanges(queue.queuedCount)} · Tap to retry`;
    line = {
      message,
      icon: "refresh-outline",
      color: theme.colors.statusWarning,
      testID: "offline-retry-banner",
      press: {
        label: message,
        hint: "Retries syncing queued offline changes",
        run: queue.retryFlush,
      },
    };
  } else if (speaksOfQueue && queue.isFlushing) {
    line = {
      message: `Syncing ${queuedChanges(queue.queuedCount || 1)}…`,
      icon: "cloud-upload-outline",
      color: theme.colors.actionPrimary,
      testID: "offline-banner",
    };
  } else if (isOffline) {
    const reason: string = isConnected
      ? "Can't reach OneUptime"
      : "No internet connection";
    line = {
      message:
        isOpen && queue.queuedCount > 0
          ? `${reason} · ${queue.queuedCount} queued — will sync when online`
          : reason,
      icon: "cloud-offline-outline",
      color: theme.colors.statusError,
      testID: "offline-banner",
    };
  }

  const isShown: boolean = line !== null;

  // The line reaches up behind the status bar, so the app under it has none to keep clear of.
  const insetsBelow: EdgeInsets | null = useMemo((): EdgeInsets | null => {
    return insets && isShown ? { ...insets, top: 0 } : insets;
  }, [insets, isShown]);

  const row: ViewStyle = {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "center",
    gap: spacing.sm,
    paddingTop: spacing.sm,
    paddingBottom: spacing.sm + 2,
    paddingHorizontal: spacing.lg,
  };

  const content: React.JSX.Element | null = line ? (
    <>
      <Ionicons name={line.icon} size={16} color={theme.colors.textInverse} />
      <AppText
        variant="subhead"
        weight="600"
        color={theme.colors.textInverse}
        style={{ flexShrink: 1 }}
      >
        {line.message}
      </AppText>
      {line.press?.closes ? (
        <Ionicons
          name="close-outline"
          size={18}
          color={theme.colors.textInverse}
        />
      ) : null}
    </>
  ) : null;

  return (
    <>
      {line ? (
        <View
          testID={line.testID}
          accessibilityRole="alert"
          accessibilityLiveRegion={isWaitingToRetry ? "polite" : "assertive"}
          onLayout={(event: LayoutChangeEvent): void => {
            setHeight(event.nativeEvent.layout.height);
          }}
          style={{
            paddingTop: insets?.top ?? 0,
            backgroundColor: line.color,
          }}
        >
          {/* The clock and the battery stand on this line, and take the colour of its words. */}
          <StatusBar style={theme.dark ? "dark" : "light"} />
          {line.press ? (
            <Pressable
              accessibilityRole="button"
              accessibilityLabel={line.press.label}
              accessibilityHint={line.press.hint}
              onPress={line.press.run}
              style={{ ...row, minHeight: 44 }}
            >
              {content}
            </Pressable>
          ) : (
            <View style={row}>{content}</View>
          )}
        </View>
      ) : null}
      <AppTopContext.Provider value={isShown ? height : 0}>
        <SafeAreaInsetsContext.Provider value={insetsBelow}>
          {children}
        </SafeAreaInsetsContext.Provider>
      </AppTopContext.Provider>
    </>
  );
}
