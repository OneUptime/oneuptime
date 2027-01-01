import React, {
  useState,
  useEffect,
  useLayoutEffect,
  useCallback,
  useMemo,
  useRef,
} from "react";
import {
  NavigationContainer,
  DarkTheme,
  DefaultTheme,
  Theme,
  useNavigationContainerRef,
} from "@react-navigation/native";
import * as Linking from "expo-linking";
import * as SplashScreen from "expo-splash-screen";
import { useTheme } from "../theme";
import { useAuth } from "../hooks/useAuth";
import { useProject } from "../hooks/useProject";
import { usePushNotifications } from "../hooks/usePushNotifications";
import { useBiometric } from "../hooks/useBiometric";
import { processPendingNotification } from "../notifications/handlers";
import {
  processPendingDeepLink,
  setDeepLinkNavigationRef,
  setServerPairingHandler,
  subscribeToDeepLinks,
} from "./deepLinking";
import { getTokens, type StoredTokens } from "../storage/keychain";
import {
  getServerUrl,
  isSameServerUrl,
  setServerUrl,
} from "../storage/serverUrl";
import { validateServerUrl } from "../api/auth";
import {
  flushOfflineMutationQueue,
  hydrateOfflineMutationQueue,
  isNetworkOnline,
  type QueuedOfflineMutation,
} from "../api/offlineMutationQueue";
import { registerDefaultOfflineMutationExecutor } from "../api/offlineMutationReplay";
import { queryClient } from "../api/queryClient";
import { isFirstRunOfThisInstall } from "../onboarding/firstRun";
import AuthStackNavigator from "./AuthStackNavigator";
import MainTabNavigator from "./MainTabNavigator";
import BiometricLockScreen from "../screens/BiometricLockScreen";
import {
  View,
  ActivityIndicator,
  Alert,
  AppState,
  type AppStateStatus,
} from "react-native";

const prefix: string = Linking.createURL("/");

const linking: React.ComponentProps<typeof NavigationContainer>["linking"] = {
  prefixes: [prefix, "oneuptime://"],
  /*
   * Keep NavigationContainer's internal `useLinking` hook disabled to avoid
   * the Android Fabric blank-screen bug (async getInitialURL resolving inside
   * a microtask without re-rendering). Universal and custom-scheme deep links
   * are actively handled by `navigation/deepLinking.ts` via explicit
   * `Linking.getInitialURL()` + `Linking.addEventListener("url", ...)` below,
   * which also defers delivery across auth, biometric lock, and project switch.
   */
  enabled: false,
  config: {
    screens: {
      Home: "home",
      Monitors: {
        screens: {
          MonitorsList: "monitors",
          MonitorDetail: "monitor/:projectId/:monitorId",
        },
      },
      Inbox: {
        screens: {
          InboxList: "inbox",
          IncidentDetail: "incident/:projectId/:incidentId",
          IncidentEpisodeDetail: "incident-episode/:projectId/:episodeId",
          AlertDetail: "alert/:projectId/:alertId",
          AlertEpisodeDetail: "alert-episode/:projectId/:episodeId",
          SecurityCaseDetail: "security-case/:projectId/:caseId",
        },
      },
      OnCall: {
        screens: {
          OnCallOverview: "on-call",
          WhoIsOnCall: "on-call/schedules",
          OnCallOverrides: "on-call/overrides",
          OnCallList: "on-call/policies",
        },
      },
    },
  },
};

export default function RootNavigator({
  onOpenChange,
}: {
  /** Hears whether somebody is signed in and has the app unlocked. */
  onOpenChange?: (isOpen: boolean) => void;
}): React.JSX.Element {
  const { theme } = useTheme();
  const {
    isAuthenticated,
    isLoading,
    needsServerUrl,
    setNeedsServerUrl,
    cancelTwoFactor,
    logout,
  } = useAuth();
  const { activeProject } = useProject();
  const navigationRef: ReturnType<typeof useNavigationContainerRef> =
    useNavigationContainerRef();
  const biometric: ReturnType<typeof useBiometric> = useBiometric();

  const [biometricPassed, setBiometricPassed] = useState(false);
  const biometricHydrated: boolean = biometric.isLoaded !== false;
  const prevBiometricEnabledRef: React.MutableRefObject<boolean | null> =
    useRef<boolean | null>(null);
  const waitingForBiometric: boolean = isAuthenticated && !biometricHydrated;
  const isLockedByBiometric: boolean =
    isAuthenticated &&
    (!biometricHydrated || (biometric.isEnabled && !biometricPassed));
  const wasBackgroundedRef: React.MutableRefObject<boolean> = useRef(false);

  /*
   * When an already-authenticated user enables Biometric Lock in Settings (which already
   * required biometric confirmation), keep the current foreground session open while
   * immediately arming the background/re-login lock listener.
   */
  useEffect((): void => {
    if (!biometricHydrated) {
      return;
    }
    const previous: boolean | null = prevBiometricEnabledRef.current;
    prevBiometricEnabledRef.current = biometric.isEnabled;
    if (previous === false && biometric.isEnabled && isAuthenticated) {
      setBiometricPassed(true);
    }
  }, [biometricHydrated, biometric.isEnabled, isAuthenticated]);

  // Before anything is painted, so that nothing shows for a moment on the lock screen.
  const isOpen: boolean = isAuthenticated && !isLockedByBiometric;
  useLayoutEffect((): void => {
    onOpenChange?.(isOpen);
  }, [onOpenChange, isOpen]);

  usePushNotifications(navigationRef);

  // Register navigation ref and listen for universal & custom-scheme deep links.
  useEffect((): (() => void) => {
    setDeepLinkNavigationRef(navigationRef);
    const unsubscribe: () => void = subscribeToDeepLinks(getServerUrl);
    return (): void => {
      unsubscribe();
      setDeepLinkNavigationRef(null);
    };
  }, [navigationRef]);

  /*
   * Handle `oneuptime://connect?server=<url>` QR / server pairing links.
   *
   * A session belongs to the server it was made on, so whoever is signed in
   * is asked to sign out of it before the app moves. Whether somebody is,
   * the store says: a sign-in is stored while the app still shows its
   * sign-in screens (its backup codes come first), and can finish while the
   * new server is being reached. A link that starts the app waits, parked
   * with the others, until the stored session has been read.
   */
  useEffect((): (() => void) | undefined => {
    if (isLoading) {
      return undefined;
    }

    const readSession: () => Promise<StoredTokens | null> =
      async (): Promise<StoredTokens | null> => {
        return await getTokens().catch((): null => {
          return null;
        });
      };

    const askToSwitch: (
      session: StoredTokens | null,
      serverUrl: string,
    ) => void = (session: StoredTokens | null, serverUrl: string): void => {
      // Theirs already: nobody is signed out for it.
      if (session && isSameServerUrl(session.serverUrl, serverUrl)) {
        Alert.alert("Server connected", `Connected to ${serverUrl}.`);
        return;
      }

      Alert.alert(
        "Switch server?",
        `Sign out of your current workspace and connect to ${serverUrl}?`,
        [
          { text: "Cancel", style: "cancel" },
          {
            text: "Switch Server",
            style: "destructive",
            onPress: (): void => {
              void logout().then((): Promise<void> => {
                return applyServerPairing(serverUrl);
              });
            },
          },
        ],
      );
    };

    const applyServerPairing: (serverUrl: string) => Promise<void> = async (
      serverUrl: string,
    ): Promise<void> => {
      const isReachable: boolean = await validateServerUrl(serverUrl);

      if (!isReachable) {
        setNeedsServerUrl(true);
        if (navigationRef.isReady()) {
          (
            navigationRef as unknown as {
              navigate: (name: string, params?: unknown) => void;
            }
          ).navigate("ServerUrl", { prefillServerUrl: serverUrl });
        }
        Alert.alert(
          "Could not connect",
          `We could not reach ${serverUrl}. Check the address and try again.`,
        );
        return;
      }

      // Somebody can have signed in while the server was being reached.
      const session: StoredTokens | null = await readSession();

      if (session) {
        askToSwitch(session, serverUrl);
        return;
      }

      // A second step still waiting holds a password for the last server.
      cancelTwoFactor();
      await setServerUrl(serverUrl);
      setNeedsServerUrl(false);

      if (navigationRef.isReady()) {
        (
          navigationRef as unknown as {
            navigate: (name: string, params?: unknown) => void;
          }
        ).navigate("Login");
      }

      Alert.alert(
        "Server connected",
        `Connected to ${serverUrl}. Sign in to continue.`,
      );
    };

    setServerPairingHandler((serverUrl: string): void => {
      void readSession().then((session: StoredTokens | null): void => {
        if (session || isAuthenticated) {
          askToSwitch(session, serverUrl);
          return;
        }

        Alert.alert(
          "Connect to server?",
          `Connect OneUptime to ${serverUrl}?`,
          [
            { text: "Cancel", style: "cancel" },
            {
              text: "Connect",
              onPress: (): void => {
                void applyServerPairing(serverUrl);
              },
            },
          ],
        );
      });
    });

    processPendingDeepLink();

    return (): void => {
      setServerPairingHandler(null);
    };
  }, [
    isAuthenticated,
    isLoading,
    cancelTwoFactor,
    logout,
    navigationRef,
    setNeedsServerUrl,
  ]);

  /*
   * Whether this is a new install's first launch, decided now - before
   * anybody signs in or the phone registers for pushes, which leave the
   * marks it reads (onboarding/firstRun.ts). GetReadyFirstRun reads the
   * answer once the person is signed in to a project.
   */
  useEffect((): void => {
    void isFirstRunOfThisInstall();
  }, []);

  /*
   * Passing the lock is a property of the SESSION, not of the process.
   *
   * `biometric.isEnabled` is a device preference: it survives a sign-out,
   * because the person who switched it on wants the NEXT sign-in guarded too.
   * `biometricPassed` used to survive one as well, and it is the only thing
   * standing between an authenticated render and MainTabNavigator - so once
   * anybody had unlocked once, every later sign-in on that handset walked
   * straight past the lock screen, including a sign-in by a different account.
   * The device protection the user deliberately turned on was then silently
   * off for the rest of the process lifetime, which on a phone that is never
   * force-quit is measured in weeks.
   */
  useEffect((): void => {
    if (!isAuthenticated) {
      setBiometricPassed(false);
    }
  }, [isAuthenticated]);

  /*
   * Re-lock whenever the app actually goes to the background and returns.
   * Only `"background"` (not `"inactive"`) arms the re-lock so Face ID sheets,
   * notification banners and system permission alerts do not lock the responder
   * out mid-prompt.
   */
  useEffect((): (() => void) | undefined => {
    if (!isAuthenticated || !biometric.isEnabled) {
      wasBackgroundedRef.current = false;
      return undefined;
    }

    const subscription: { remove: () => void } | undefined =
      AppState.addEventListener("change", (nextState: AppStateStatus): void => {
        if (nextState === "background") {
          wasBackgroundedRef.current = true;
        } else if (nextState === "active" && wasBackgroundedRef.current) {
          wasBackgroundedRef.current = false;
          setBiometricPassed(false);
        }
      });

    return (): void => {
      subscription?.remove();
    };
  }, [isAuthenticated, biometric.isEnabled]);

  useEffect((): (() => void) | void => {
    if (!isAuthenticated || isLoading || isLockedByBiometric) {
      return;
    }
    let active: boolean = true;
    registerDefaultOfflineMutationExecutor();
    void hydrateOfflineMutationQueue().then(
      (items: QueuedOfflineMutation[]): void => {
        if (active && isNetworkOnline() && items.length > 0) {
          void flushOfflineMutationQueue({ queryClient });
        }
      },
    );
    return (): void => {
      active = false;
    };
  }, [isAuthenticated, isLoading, isLockedByBiometric]);

  // Hide the native splash screen once initial loading completes
  useEffect(() => {
    if (!isLoading && !waitingForBiometric) {
      SplashScreen.hideAsync();
    }
  }, [isLoading, waitingForBiometric]);

  /*
   * Process pending notification and deep link when auth/biometric state
   * settles and MainTabNavigator mounts (covers the case where onReady already
   * fired for AuthStackNavigator before the user signed in, or after biometric unlock).
   */
  useEffect(() => {
    if (isAuthenticated && !isLoading && !isLockedByBiometric) {
      const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
        processPendingNotification();
        processPendingDeepLink();
      }, 100);
      return () => {
        return clearTimeout(timer);
      };
    }
    return undefined;
  }, [isAuthenticated, isLoading, isLockedByBiometric, biometricPassed]);

  const handleNavigationReady: () => void = useCallback((): void => {
    processPendingNotification();
    processPendingDeepLink();
  }, []);

  // Memoised so the container does not re-theme every screen on each render.
  const navigationTheme: Theme = useMemo((): Theme => {
    const baseNavigationTheme: Theme = theme.dark ? DarkTheme : DefaultTheme;
    return {
      ...baseNavigationTheme,
      dark: theme.dark,
      colors: {
        ...baseNavigationTheme.colors,
        primary: theme.colors.actionPrimary,
        background: theme.colors.backgroundPrimary,
        card: theme.colors.backgroundSecondary,
        text: theme.colors.textPrimary,
        border: theme.colors.borderDefault,
        notification: theme.colors.severityCritical,
      },
      fonts: baseNavigationTheme.fonts,
    };
  }, [theme]);

  if (isLoading || waitingForBiometric) {
    return (
      <View
        style={{
          flex: 1,
          alignItems: "center",
          justifyContent: "center",
          backgroundColor: theme.colors.backgroundPrimary,
        }}
      >
        <ActivityIndicator size="large" color={theme.colors.actionPrimary} />
      </View>
    );
  }

  const renderContent: () => React.JSX.Element = (): React.JSX.Element => {
    if (!isAuthenticated) {
      return (
        <AuthStackNavigator
          initialRoute={needsServerUrl ? "ServerUrl" : "Login"}
        />
      );
    }

    // Show biometric lock screen if enabled and not yet passed
    if (biometric.isEnabled && !biometricPassed) {
      return (
        <BiometricLockScreen
          onSuccess={() => {
            return setBiometricPassed(true);
          }}
          biometricType={biometric.biometricType}
        />
      );
    }

    return <MainTabNavigator />;
  };

  return (
    <NavigationContainer
      /*
       * A new container retires every old project route and replays pages onReady.
       * Keying only Tab.Navigator lets React Navigation reuse its parent state.
       */
      key={activeProject?._id ?? "no-project"}
      ref={navigationRef}
      theme={navigationTheme}
      linking={linking}
      onReady={handleNavigationReady}
    >
      {renderContent()}
    </NavigationContainer>
  );
}
