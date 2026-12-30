import React, { useState } from "react";
import { AppState, Text, type AppStateStatus } from "react-native";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react-native";
import AsyncStorage from "@react-native-async-storage/async-storage";
import {
  afterEach,
  describe,
  expect,
  test,
  jest,
  beforeEach,
} from "@jest/globals";
import {
  DarkTheme,
  DefaultTheme,
  type Theme as NavigationTheme,
} from "@react-navigation/native";
import RootNavigator from "./RootNavigator";
import {
  ThemeProvider,
  darkColors,
  lightColors,
  type ColorTokens,
} from "../theme";
import { AuthProvider, useAuth } from "../hooks/useAuth";
import {
  login as apiLogin,
  logout as apiLogout,
  type LoginResponse,
} from "../api/auth";
import { hasServerUrl } from "../storage/serverUrl";
import { getTokens } from "../storage/keychain";
import {
  clearAllSsoTokens,
  getGlobalSsoToken,
  getSsoTokens,
} from "../storage/ssoTokens";
import { consumeInitialSsoCallbackUrl } from "../sso/deepLink";
import { unregisterPushToken } from "../hooks/pushTokenUtils";
import apiClient from "../api/client";
import OfflineBanner from "../components/OfflineBanner";
import {
  executeOrQueueMutation,
  OFFLINE_MUTATION_QUEUE_KEY,
  resetOfflineMutationQueueForTesting,
  setOfflineMutationExecutor,
  type OfflineMutationPayload,
} from "../api/offlineMutationQueue";

let mockSystemScheme: "light" | "dark" | null = "light";

/*
 * react-native exposes useColorScheme through a getter, which cannot be spied
 * on, so the module behind it is replaced instead.
 */
jest.mock("react-native/Libraries/Utilities/useColorScheme", () => {
  return {
    __esModule: true,
    default: (): "light" | "dark" | null => {
      return mockSystemScheme;
    },
  };
});

/*
 * What the NavigationContainer handed down, as the screen inside it sees it.
 * The lock-screen stub publishes it on every render.
 */
const mockNavigationThemeProbe: { current: NavigationTheme | null } = {
  current: null,
};

jest.mock("../hooks/useProject", () => {
  return {
    useProject: () => {
      return { activeProject: null };
    },
  };
});

/*
 * The biometric lock is the last thing between a found or borrowed handset and
 * a live on-call session, and RootNavigator is the only thing that decides
 * whether it is shown.
 *
 * Two pieces of state meet here and they have different lifetimes.
 * `biometric.isEnabled` is a DEVICE preference read from storage - it survives
 * a sign-out on purpose, because someone who turned the lock on wants the next
 * sign-in guarded too. `biometricPassed` is the record that this session's
 * user actually unlocked, and it is the only guard in front of
 * MainTabNavigator. If it outlives the session that earned it, the lock is
 * shown exactly once per process launch and never again - so a phone that is
 * signed out and signed back in, by the same person or by the next responder
 * on the rotation, walks straight into the dashboard. Phones are not
 * force-quit; that "process lifetime" is weeks.
 *
 * This file drives the real AuthProvider so the sign-out and the sign-in are
 * the ones the app performs, not a hand-set boolean. Everything else is a
 * stand-in: the two navigators and the lock screen are stubs, because what is
 * under test is WHICH of the three RootNavigator renders, and mounting the
 * real tab navigator would drag every screen and query in the app into a test
 * about one flag.
 *
 * The suite runs under both the ios and android Jest projects, which is the
 * point - the lock is the same promise to the user on both.
 */

jest.mock("./MainTabNavigator", () => {
  const ReactModule: typeof React = jest.requireActual("react");
  const { Text: TextComponent } = jest.requireActual("react-native") as {
    Text: React.ComponentType<Record<string, unknown>>;
  };

  return {
    __esModule: true,
    default: function MainTabNavigatorStub(): React.JSX.Element {
      return ReactModule.createElement(
        TextComponent,
        { testID: "main-tabs" },
        "signed in",
      );
    },
  };
});

jest.mock("./AuthStackNavigator", () => {
  const ReactModule: typeof React = jest.requireActual("react");
  const { Text: TextComponent } = jest.requireActual("react-native") as {
    Text: React.ComponentType<Record<string, unknown>>;
  };

  return {
    __esModule: true,
    default: function AuthStackNavigatorStub(): React.JSX.Element {
      return ReactModule.createElement(
        TextComponent,
        { testID: "auth-stack" },
        "signed out",
      );
    },
  };
});

/*
 * The stub stands in for the real lock screen's successful unlock: pressing it
 * is what the Face ID prompt resolving successfully does. The real screen's
 * own behaviour (prompting on mount, refusing to call onSuccess on a failed
 * scan) belongs to BiometricLockScreen, not here.
 */
jest.mock("../screens/BiometricLockScreen", () => {
  const ReactModule: typeof React = jest.requireActual("react");
  const { Text: TextComponent } = jest.requireActual("react-native") as {
    Text: React.ComponentType<Record<string, unknown>>;
  };

  return {
    __esModule: true,
    default: function BiometricLockScreenStub({
      onSuccess,
    }: {
      onSuccess: () => void;
    }): React.JSX.Element {
      const { useTheme: useNavigationTheme } = jest.requireActual(
        "@react-navigation/native",
      ) as { useTheme: () => NavigationTheme };
      mockNavigationThemeProbe.current = useNavigationTheme();
      return ReactModule.createElement(
        TextComponent,
        { testID: "biometric-lock", onPress: onSuccess },
        "locked",
      );
    },
  };
});

/*
 * The device says the lock is switched on, for every test in this file. That
 * is the whole premise: a preference that outlives the session it was read
 * for.
 */
jest.mock("../hooks/useBiometric", () => {
  return {
    useBiometric: () => {
      return {
        isAvailable: true,
        isEnabled: true,
        biometricType: "Face ID",
        authenticate: jest.fn(),
        setEnabled: jest.fn(),
      };
    },
  };
});

/*
 * Push registration reads useProject and talks to the network on every auth
 * change; none of that is what this file is about.
 */
jest.mock("../hooks/usePushNotifications", () => {
  return {
    usePushNotifications: jest.fn(),
  };
});

jest.mock("../notifications/handlers", () => {
  return {
    processPendingNotification: jest.fn(),
    setNavigationRef: jest.fn(),
    handleNotificationResponse: jest.fn(),
  };
});

jest.mock("expo-splash-screen", () => {
  return {
    hideAsync: jest.fn(),
    preventAutoHideAsync: jest.fn(),
  };
});

jest.mock("expo-linking", () => {
  return {
    createURL: () => {
      return "oneuptime://";
    },
  };
});

jest.mock("../api/auth", () => {
  return {
    login: jest.fn(),
    logout: jest.fn(),
  };
});

jest.mock("../storage/serverUrl", () => {
  return {
    hasServerUrl: jest.fn(),
  };
});

jest.mock("../storage/keychain", () => {
  return {
    getTokens: jest.fn(),
  };
});

jest.mock("../storage/ssoTokens", () => {
  return {
    getSsoTokens: jest.fn(),
    getGlobalSsoToken: jest.fn(),
    clearAllSsoTokens: jest.fn(),
  };
});

jest.mock("../sso/deepLink", () => {
  return {
    startSsoCallbackCapture: jest.fn(),
    stopSsoCallbackCapture: jest.fn(),
    consumeInitialSsoCallbackUrl: jest.fn(),
  };
});

jest.mock("../sso/session", () => {
  return {
    completeSsoLoginFromUrl: jest.fn(),
  };
});

jest.mock("../api/client", () => {
  return {
    __esModule: true,
    default: { post: jest.fn(), get: jest.fn() },
    setOnAuthFailure: jest.fn(),
  };
});

const mockNetwork: {
  current: { isConnected: boolean; isInternetReachable: boolean };
} = { current: { isConnected: true, isInternetReachable: true } };

jest.mock("../hooks/useNetworkStatus", () => {
  return {
    useNetworkStatus: () => {
      return mockNetwork.current;
    },
  };
});

jest.mock("../hooks/pushTokenUtils", () => {
  return {
    PUSH_TOKEN_KEY: "oneuptime_expo_push_token",
    unregisterPushToken: jest.fn(),
  };
});

const STORED_TOKENS: {
  accessToken: string;
  refreshToken: string;
  refreshTokenExpiresAt: string;
} = {
  accessToken: "stored-access",
  refreshToken: "stored-refresh",
  refreshTokenExpiresAt: "2030-01-01T00:00:00.000Z",
};

/*
 * The account that signs in second is deliberately a DIFFERENT one: handing
 * the phone over at the end of a shift is the case that matters most, and the
 * lock has to stand between the two of them.
 */
const NEXT_RESPONDER: LoginResponse["user"] = {
  _id: "user-2",
  email: "next-responder@example.com",
  name: "Next Responder",
  isMasterAdmin: false,
};

function apiLoginSpy(): jest.Mock {
  return apiLogin as unknown as jest.Mock;
}

function apiLogoutSpy(): jest.Mock {
  return apiLogout as unknown as jest.Mock;
}

function hasServerUrlSpy(): jest.Mock {
  return hasServerUrl as unknown as jest.Mock;
}

function getTokensSpy(): jest.Mock {
  return getTokens as unknown as jest.Mock;
}

function getSsoTokensSpy(): jest.Mock {
  return getSsoTokens as unknown as jest.Mock;
}

function getGlobalSsoTokenSpy(): jest.Mock {
  return getGlobalSsoToken as unknown as jest.Mock;
}

function clearAllSsoTokensSpy(): jest.Mock {
  return clearAllSsoTokens as unknown as jest.Mock;
}

function consumeInitialSpy(): jest.Mock {
  return consumeInitialSsoCallbackUrl as unknown as jest.Mock;
}

function unregisterPushTokenSpy(): jest.Mock {
  return unregisterPushToken as unknown as jest.Mock;
}

type AuthValue = ReturnType<typeof useAuth>;

const authProbe: { current: AuthValue | null } = { current: null };

/*
 * Sits inside the provider next to the navigator and publishes the context, so
 * a test can sign out and back in the way the app does rather than by poking
 * at state the navigator cannot see.
 */
function AuthProbe(): React.JSX.Element {
  const auth: AuthValue = useAuth();
  authProbe.current = auth;

  return (
    <Text testID="auth-probe">{auth.isLoading ? "loading" : "ready"}</Text>
  );
}

function currentAuth(): AuthValue {
  if (!authProbe.current) {
    throw new Error("AuthProvider was never rendered");
  }

  return authProbe.current;
}

/*
 * `render` is awaited because React 19's `act` is asynchronous, which makes
 * @testing-library/react-native return a promise here; not awaiting it leaves
 * the tree half-mounted and leaks into the next test.
 */
async function renderApp(): Promise<void> {
  await render(
    <AuthProvider>
      <AuthProbe />
      <RootNavigator />
    </AuthProvider>,
  );

  await waitFor((): void => {
    expect(authProbe.current?.isLoading).toBe(false);
  });
}

async function passTheLock(): Promise<void> {
  await waitFor((): void => {
    expect(screen.getByTestId("biometric-lock")).toBeTruthy();
  });

  await act(async (): Promise<void> => {
    fireEvent.press(screen.getByTestId("biometric-lock"));
  });

  await waitFor((): void => {
    expect(screen.getByTestId("main-tabs")).toBeTruthy();
  });
}

async function signOut(): Promise<void> {
  await act(async (): Promise<void> => {
    await currentAuth().logout();
  });

  await waitFor((): void => {
    expect(screen.getByTestId("auth-stack")).toBeTruthy();
  });
}

async function signInAsTheNextResponder(): Promise<void> {
  await act(async (): Promise<void> => {
    await currentAuth().login(NEXT_RESPONDER.email, "their-own-password");
  });
}

beforeEach(() => {
  authProbe.current = null;
  mockSystemScheme = "light";
  mockNavigationThemeProbe.current = null;

  /* A configured server, a stored session, nothing waiting from SSO. */
  hasServerUrlSpy().mockResolvedValue(true as never);
  consumeInitialSpy().mockResolvedValue(null as never);
  getTokensSpy().mockResolvedValue(STORED_TOKENS as never);
  getSsoTokensSpy().mockResolvedValue({} as never);
  getGlobalSsoTokenSpy().mockResolvedValue(null as never);
  clearAllSsoTokensSpy().mockResolvedValue(undefined as never);
  apiLogoutSpy().mockResolvedValue(undefined as never);
  unregisterPushTokenSpy().mockResolvedValue(undefined as never);
  apiLoginSpy().mockResolvedValue({
    accessToken: "next-responders-access",
    refreshToken: "next-responders-refresh",
    user: NEXT_RESPONDER,
  } as never);
});

describe("RootNavigator with the biometric lock switched on", () => {
  test("an authenticated launch lands on the lock screen, not the app", async () => {
    await renderApp();

    await waitFor((): void => {
      expect(screen.getByTestId("biometric-lock")).toBeTruthy();
    });
    expect(screen.queryByTestId("main-tabs")).toBeNull();
  });

  test("unlocking hands the session over to the tab navigator", async () => {
    await renderApp();

    await passTheLock();

    expect(screen.queryByTestId("biometric-lock")).toBeNull();
  });

  test("signing out replaces the app with the auth stack", async () => {
    await renderApp();
    await passTheLock();

    await signOut();

    expect(screen.queryByTestId("main-tabs")).toBeNull();
    expect(screen.queryByTestId("biometric-lock")).toBeNull();
  });

  test("the next sign in is locked again rather than walking into the app", async () => {
    /*
     * The regression. Before the reset, the unlock above set a flag that
     * belonged to the process rather than to the session: `isEnabled` is still
     * true (it is a device preference) and `biometricPassed` was still true
     * too, so renderContent went straight to MainTabNavigator and the lock
     * screen never appeared again for the life of the app. Whoever signs in
     * next - here, a different account entirely - inherits an unlock they
     * never performed.
     */
    await renderApp();
    await passTheLock();
    await signOut();

    await signInAsTheNextResponder();

    await waitFor((): void => {
      expect(screen.getByTestId("biometric-lock")).toBeTruthy();
    });
    expect(screen.queryByTestId("main-tabs")).toBeNull();
  });

  test("the second user can unlock and get in on their own scan", async () => {
    /*
     * The reset must lock the next session, not brick it: the guard has to
     * open again for the person who actually passes it.
     */
    await renderApp();
    await passTheLock();
    await signOut();
    await signInAsTheNextResponder();

    await passTheLock();

    expect(screen.queryByTestId("biometric-lock")).toBeNull();
  });

  test("returning from background re-locks the workspace when biometric lock is enabled", async () => {
    let appStateHandler: ((nextState: AppStateStatus) => void) | null = null;
    const addListenerSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(AppState, "addEventListener")
      .mockImplementation(
        (_type: string, listener: (state: AppStateStatus) => void) => {
          appStateHandler = listener;
          return { remove: jest.fn() } as never;
        },
      );

    try {
      await renderApp();
      await passTheLock();
      expect(screen.getByTestId("main-tabs")).toBeTruthy();

      await act(async (): Promise<void> => {
        appStateHandler?.("background");
        appStateHandler?.("active");
      });

      await waitFor((): void => {
        expect(screen.getByTestId("biometric-lock")).toBeTruthy();
      });
      expect(screen.queryByTestId("main-tabs")).toBeNull();
    } finally {
      addListenerSpy.mockRestore();
    }
  });
});

/*
 * RootNavigator reads what waits from before the app was closed, and hands the
 * app what it sends with, once somebody is signed in and the app is unlocked.
 * The network can come back at any time before that.
 */
describe("What was done without a network goes out", () => {
  const acknowledge: OfflineMutationPayload = {
    type: "incident-state-change",
    projectId: "proj-1",
    incidentId: "inc-1",
    incidentStateId: "acknowledged",
    stateName: "Acknowledged",
  };

  type RenderedApp = Awaited<ReturnType<typeof render>>;

  function AppWithBanner(): React.JSX.Element {
    const [isOpen, setIsOpen] = useState<boolean>(false);
    return (
      <AuthProvider>
        <AuthProbe />
        <OfflineBanner isOpen={isOpen}>
          <RootNavigator onOpenChange={setIsOpen} />
        </OfflineBanner>
      </AuthProvider>
    );
  }

  async function theNetwork(
    app: RenderedApp,
    is: "gone" | "back",
  ): Promise<void> {
    mockNetwork.current = {
      isConnected: is === "back",
      isInternetReachable: is === "back",
    };
    await app.rerender(<AppWithBanner />);
  }

  const post: jest.Mock = apiClient.post as unknown as jest.Mock;

  async function untilAcknowledged(): Promise<void> {
    await waitFor((): void => {
      expect(post).toHaveBeenCalledTimes(1);
    });
    expect(post.mock.calls[0]?.[1]).toEqual({
      data: {
        projectId: "proj-1",
        incidentId: "inc-1",
        incidentStateId: "acknowledged",
      },
    });
  }

  beforeEach(async () => {
    await AsyncStorage.clear();
    resetOfflineMutationQueueForTesting();
    setOfflineMutationExecutor(null);
    mockNetwork.current = { isConnected: true, isInternetReachable: true };
    post.mockReset().mockResolvedValue(undefined as never);
  });

  afterEach(() => {
    resetOfflineMutationQueueForTesting();
    setOfflineMutationExecutor(null);
  });

  test("after a start, though the network came back while the app was locked", async () => {
    await AsyncStorage.setItem(
      OFFLINE_MUTATION_QUEUE_KEY,
      JSON.stringify([
        {
          id: "offline-1",
          createdAt: "2026-12-30T07:00:00.000Z",
          payload: acknowledge,
        },
      ]),
    );
    mockNetwork.current = { isConnected: false, isInternetReachable: false };
    const app: RenderedApp = await render(<AppWithBanner />);
    await waitFor((): void => {
      expect(screen.getByTestId("biometric-lock")).toBeTruthy();
    });

    await theNetwork(app, "back");
    expect(post).not.toHaveBeenCalled();

    await passTheLock();
    await untilAcknowledged();
  });

  test("after a sign-in, though the network came back while nobody was signed in", async () => {
    const app: RenderedApp = await render(<AppWithBanner />);
    await passTheLock();
    await signOut();
    await theNetwork(app, "gone");
    await theNetwork(app, "back");
    await signInAsTheNextResponder();
    await passTheLock();

    await theNetwork(app, "gone");
    await executeOrQueueMutation(acknowledge, jest.fn() as never);
    expect(post).not.toHaveBeenCalled();
    await theNetwork(app, "back");
    await untilAcknowledged();
  });

  test("while the app is locked too, and nothing is said of it on the lock screen", async () => {
    const listeners: Array<(state: AppStateStatus) => void> = [];
    const addListenerSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(AppState, "addEventListener")
      .mockImplementation(
        (_type: string, listener: (state: AppStateStatus) => void) => {
          listeners.push(listener);
          return { remove: jest.fn() } as never;
        },
      );
    let arrives: () => void = (): void => {
      return undefined;
    };
    post.mockReturnValueOnce(
      new Promise<void>((resolve: () => void): void => {
        arrives = resolve;
      }) as never,
    );

    try {
      const app: RenderedApp = await render(<AppWithBanner />);
      await passTheLock();
      await theNetwork(app, "gone");
      await act(async (): Promise<void> => {
        await executeOrQueueMutation(acknowledge, jest.fn() as never);
      });
      expect(screen.getByText(/1 queued/)).toBeTruthy();

      for (const state of ["background", "active"] as const) {
        await act(async (): Promise<void> => {
          listeners.forEach((listener: (now: AppStateStatus) => void): void => {
            listener(state);
          });
        });
      }
      expect(screen.getByTestId("biometric-lock")).toBeTruthy();
      expect(screen.getByText("No internet connection")).toBeTruthy();

      await theNetwork(app, "back");
      await untilAcknowledged();
      expect(screen.queryByText(/Syncing/)).toBeNull();

      await passTheLock();
      expect(screen.getByText("Syncing 1 queued change…")).toBeTruthy();
      await act(async (): Promise<void> => {
        arrives();
      });
      expect(screen.queryByText(/Syncing/)).toBeNull();
    } finally {
      addListenerSpy.mockRestore();
    }
  });
});

describe("The navigation theme RootNavigator provides", () => {
  /*
   * React Navigation paints its own chrome - native stack backgrounds, the
   * card behind a pushed screen, the default header and tab colours - from
   * this theme, not from ours. Left on DefaultTheme in dark mode, a push
   * flashes a white card across a dark app, which at 3am is the brightest
   * thing in the room.
   */
  async function renderThemedApp(
    scheme: "light" | "dark",
  ): Promise<NavigationTheme> {
    mockSystemScheme = scheme;

    await render(
      <ThemeProvider>
        <AuthProvider>
          <AuthProbe />
          <RootNavigator />
        </AuthProvider>
      </ThemeProvider>,
    );

    await waitFor((): void => {
      expect(screen.getByTestId("biometric-lock")).toBeTruthy();
      expect(mockNavigationThemeProbe.current).not.toBeNull();
    });

    return mockNavigationThemeProbe.current as NavigationTheme;
  }

  function expectPaletteColours(
    theme: NavigationTheme,
    colors: ColorTokens,
  ): void {
    expect(theme.colors).toEqual({
      primary: colors.actionPrimary,
      background: colors.backgroundPrimary,
      card: colors.backgroundSecondary,
      text: colors.textPrimary,
      border: colors.borderDefault,
      notification: colors.severityCritical,
    });
  }

  test("a light device gets a light navigation theme in the app's colours", async () => {
    const theme: NavigationTheme = await renderThemedApp("light");

    expect(theme.dark).toBe(false);
    expectPaletteColours(theme, lightColors);
    expect(theme.fonts).toEqual(DefaultTheme.fonts);
  });

  test("a dark device gets a dark navigation theme in the app's dark colours", async () => {
    const theme: NavigationTheme = await renderThemedApp("dark");

    expect(theme.dark).toBe(true);
    expectPaletteColours(theme, darkColors);
    expect(theme.fonts).toEqual(DarkTheme.fonts);
    expect(theme.colors.background).not.toBe(DefaultTheme.colors.background);
  });

  test("without a ThemeProvider it falls back to the light theme", async () => {
    await renderApp();

    await waitFor((): void => {
      expect(mockNavigationThemeProbe.current).not.toBeNull();
    });

    expect(mockNavigationThemeProbe.current?.dark).toBe(false);
    expect(mockNavigationThemeProbe.current?.colors.background).toBe(
      lightColors.backgroundPrimary,
    );
  });
});
