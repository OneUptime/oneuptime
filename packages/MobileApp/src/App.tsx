import React, { useEffect, useState } from "react";
import { View } from "react-native";
import { SafeAreaProvider } from "react-native-safe-area-context";
import { StatusBar } from "expo-status-bar";
import { PersistQueryClientProvider } from "@tanstack/react-query-persist-client";
import { ThemeProvider, useTheme } from "./theme";
import { AuthProvider } from "./hooks/useAuth";
import { ProjectProvider } from "./hooks/useProject";
import { queryCachePersistOptions, queryClient } from "./api/queryClient";
import RootNavigator from "./navigation/RootNavigator";
import OfflineBanner from "./components/OfflineBanner";
import { ToastProvider } from "./components/Toast";
import { WindowLayoutProvider } from "./layout/WindowLayoutProvider";
import { ProjectSwitcherHost } from "./components/ProjectSwitcher";
import {
  onUserActivity,
  recordUserActivity,
  startUserActivityTracking,
} from "./auth/userActivity";
import { startQueryManagers } from "./api/queryManagers";
import { noteAppIsUsed } from "./notifications/pageAlarm";
import logger from "./utils/logger";

/*
 * A touch anywhere in the app is its person using it (auth/userActivity),
 * which the server's idle timeout counts from. Touch events bubble through
 * every view an element is in, sheets and modals included, so the frame
 * around everything hears them all, and never takes one from the view it
 * was meant for.
 */
function onAnyTouch(): void {
  recordUserActivity();
}

function AppContent(): React.JSX.Element {
  const { theme } = useTheme();
  const [isOpen, setIsOpen] = useState<boolean>(false);

  return (
    <View
      testID="app-frame"
      onTouchStart={onAnyTouch}
      style={{
        flex: 1,
        overflow: "hidden",
        backgroundColor: theme.colors.backgroundPrimary,
      }}
    >
      <StatusBar style={theme.dark ? "light" : "dark"} />
      {/*
       * Above the navigation, so the project sheet stays open while a fold
       * moves the header that opened it.
       */}
      <ProjectSwitcherHost>
        <OfflineBanner isOpen={isOpen}>
          <RootNavigator onOpenChange={setIsOpen} />
        </OfflineBanner>
      </ProjectSwitcherHost>
    </View>
  );
}

export default function App(): React.JSX.Element {
  /*
   * A page that rings until it is answered hears of all activity, the first
   * included: whoever uses the app is awake.
   */
  useEffect((): (() => void) => {
    return onUserActivity((): void => {
      noteAppIsUsed().catch((error: unknown): void => {
        logger.warn("[CriticalAlerts] Could not quiet a ringing page:", error);
      });
    });
  }, []);

  /*
   * From the first moment: the app opened is activity, coming back to the
   * screen is, and leaving it writes the newest activity down.
   */
  useEffect((): (() => void) => {
    return startUserActivityTracking();
  }, []);

  /*
   * And react-query hears it too: whether the app is on the screen, and
   * whether the phone has a network (api/queryManagers).
   */
  useEffect((): (() => void) => {
    return startQueryManagers();
  }, []);

  return (
    <SafeAreaProvider>
      {/*
       * Every layout decision reads the window through this: a fold, an
       * unfold or a split-screen resize re-lays the app out in place.
       */}
      <WindowLayoutProvider>
        <PersistQueryClientProvider
          client={queryClient}
          persistOptions={queryCachePersistOptions}
        >
          <ThemeProvider>
            <ToastProvider>
              <AuthProvider>
                <ProjectProvider>
                  <AppContent />
                </ProjectProvider>
              </AuthProvider>
            </ToastProvider>
          </ThemeProvider>
        </PersistQueryClientProvider>
      </WindowLayoutProvider>
    </SafeAreaProvider>
  );
}
