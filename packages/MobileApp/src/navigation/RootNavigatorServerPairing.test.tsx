import React from "react";
import { Alert, Text, type AlertButton } from "react-native";
import { act, render, screen, waitFor } from "@testing-library/react-native";
import AsyncStorage from "@react-native-async-storage/async-storage";
import axios, {
  type AxiosResponse,
  type InternalAxiosRequestConfig,
} from "axios";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { LoginResponse } from "../api/auth";
import apiClient, { resetSessionRenewalForTests } from "../api/client";
import { AuthProvider, useAuth } from "../hooks/useAuth";
import {
  clearTokens,
  getCachedAccessToken,
  getTokens,
  storeTokens,
} from "../storage/keychain";
import {
  getServerUrl,
  setServerUrl,
  subscribeServerUrlChange,
} from "../storage/serverUrl";
import { clearAllSsoTokens } from "../storage/ssoTokens";
import { clearPendingDeepLink } from "./deepLinking";
import RootNavigator from "./RootNavigator";

/*
 * CONNECTING THE APP TO ANOTHER SERVER (`oneuptime://connect?server=...`),
 * AND THE SESSION IT HOLDS.
 *
 * Anybody can send such a link, and its server only has to answer once. A
 * session belongs to the server it was made on, so the app asks whoever is
 * signed in to sign out of it first, and only then moves. "Signed in" is what
 * the store says and not what is on screen: the app shows nobody while it
 * starts, while a sign-in's backup codes are on screen, and while a sign-in
 * is still being answered.
 *
 * The provider, the stores, the link router and the client are the real
 * ones. The network below stands for both servers and writes down what each
 * was sent, so "the other server never received it" is read, not assumed.
 */

const HOME: string = "https://oneuptime.home.example";
const OTHER: string = "https://oneuptime.other.example";

const LINK_TO_OTHER: string = `oneuptime://connect?server=${encodeURIComponent(OTHER)}`;
const LINK_TO_HOME: string = `oneuptime://connect?server=${encodeURIComponent(HOME)}`;

const EMAIL: string = "on-call@example.com";
const PASSWORD: string = "home-password";

const HOME_SESSION: {
  accessToken: string;
  refreshToken: string;
  refreshTokenExpiresAt: string;
} = {
  accessToken: "home-access-token",
  refreshToken: "home-refresh-token",
  refreshTokenExpiresAt: "2099-01-01T00:00:00.000Z",
};

interface Hold {
  wait: Promise<void>;
  release: () => void;
}

function hold(): Hold {
  let release: () => void = (): void => {
    return undefined;
  };
  const wait: Promise<void> = new Promise<void>((resolve: () => void): void => {
    release = resolve;
  });

  return { wait, release };
}

// The link the app was started with, and where the next ones arrive.
const mockLinks: {
  initial: string | null;
  listener: ((event: { url: string }) => void) | null;
} = { initial: null, listener: null };

// Holds the app at "starting": its first step waits for this.
const mockStart: { held: Promise<void> | null } = { held: null };

jest.mock("expo-linking", () => {
  return {
    createURL: (): string => {
      return "oneuptime://";
    },
    getInitialURL: async (): Promise<string | null> => {
      return mockLinks.initial;
    },
    addEventListener: (
      _type: string,
      listener: (event: { url: string }) => void,
    ): { remove: () => void } => {
      mockLinks.listener = listener;
      return {
        remove: (): void => {
          mockLinks.listener = null;
        },
      };
    },
  };
});

jest.mock("../sso/deepLink", () => {
  return {
    startSsoCallbackCapture: jest.fn(),
    stopSsoCallbackCapture: jest.fn(),
    consumeInitialSsoCallbackUrl: async (): Promise<null> => {
      await mockStart.held;
      return null;
    },
  };
});

jest.mock("../hooks/useProject", () => {
  return {
    useProject: () => {
      return { activeProject: null };
    },
  };
});

jest.mock("../hooks/useBiometric", () => {
  return {
    useBiometric: () => {
      return {
        isAvailable: false,
        isEnabled: false,
        isLoaded: true,
        biometricType: "Biometrics",
        authenticate: jest.fn(),
        setEnabled: jest.fn(),
      };
    },
  };
});

jest.mock("../hooks/usePushNotifications", () => {
  return {
    usePushNotifications: jest.fn(),
  };
});

jest.mock("../hooks/pushTokenUtils", () => {
  return {
    PUSH_TOKEN_KEY: "oneuptime_expo_push_token",
    unregisterPushToken: jest.fn(),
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

// Which of the navigators is shown is all that matters of them here.
function mockScreen(testID: string): { __esModule: true; default: React.FC } {
  const ReactModule: typeof React = jest.requireActual("react");
  const { Text: TextComponent } = jest.requireActual("react-native") as {
    Text: React.ComponentType<Record<string, unknown>>;
  };

  return {
    __esModule: true,
    default: function ScreenStub(): React.JSX.Element {
      return ReactModule.createElement(TextComponent, { testID }, testID);
    },
  };
}

jest.mock("./MainTabNavigator", () => {
  return mockScreen("signed-in");
});

jest.mock("./AuthStackNavigator", () => {
  return mockScreen("signed-out");
});

jest.mock("../screens/BiometricLockScreen", () => {
  return mockScreen("locked");
});

/*
 * The network: both servers, and what each was sent.
 */
interface Received {
  url: string;
  said: string;
}

let received: Array<Received> = [];

// What HOME answers a password with, and what waits before it is answered.
let signInAnswer: Record<string, unknown> = {};
let signInHeld: Promise<void> | null = null;
let otherHeld: Promise<void> | null = null;

async function network(
  config: InternalAxiosRequestConfig,
): Promise<AxiosResponse> {
  const url: string = axios.getUri(config);

  received.push({
    url,
    said: JSON.stringify([config.headers, config.data ?? null]),
  });

  let data: Record<string, unknown> = {};

  if (url === `${OTHER}/api/status`) {
    await otherHeld;
  } else if (url === `${HOME}/identity/login`) {
    await signInHeld;
    data = signInAnswer;
  } else if (url === `${HOME}/identity/verify-totp-enrolment`) {
    data = {
      ...signedIn(),
      _miscData: { ...HOME_SESSION, backupCodes: ["AAAA-BBBB", "CCCC-DDDD"] },
    };
  }

  return {
    data,
    status: 200,
    statusText: "OK",
    headers: {},
    config,
  } as AxiosResponse;
}

function signedIn(): Record<string, unknown> {
  return {
    _id: "11111111-1111-4111-8111-111111111111",
    email: EMAIL,
    name: "On Call",
    _miscData: HOME_SESSION,
  };
}

function askedForACode(): Record<string, unknown> {
  return {
    ...signedIn(),
    _miscData: {
      totpAuthList: [{ _id: "totp-1", name: "Phone" }],
      webAuthnList: [],
    },
  };
}

function urlsSentTo(serverUrl: string): Array<string> {
  return received
    .map((request: Received): string => {
      return request.url;
    })
    .filter((url: string): boolean => {
      return url.startsWith(`${serverUrl}/`);
    });
}

// Nothing HOME issued, nor the password of its account, may be in here.
function allSaidToOther(): string {
  return JSON.stringify(
    received.filter((request: Received): boolean => {
      return request.url.startsWith(`${OTHER}/`);
    }),
  );
}

/*
 * The questions the app asked, newest last.
 */
interface Asked {
  title: string;
  message: string;
  buttons: Array<AlertButton>;
}

let asked: Array<Asked> = [];

function titlesAsked(): Array<string> {
  return asked.map((question: Asked): string => {
    return question.title;
  });
}

async function answerLastWith(label: string): Promise<void> {
  const question: Asked = asked[asked.length - 1]!;
  const button: AlertButton | undefined = question.buttons.find(
    (candidate: AlertButton): boolean => {
      return candidate.text === label;
    },
  );

  if (!button) {
    throw new Error(`"${question.title}" has no "${label}" button`);
  }

  await act(async (): Promise<void> => {
    button.onPress?.();
    await settle();
  });
}

async function settle(): Promise<void> {
  for (let turn: number = 0; turn < 20; turn++) {
    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 0);
    });
  }
}

async function wait(): Promise<void> {
  await act(settle);
}

type AuthValue = ReturnType<typeof useAuth>;

const auth: { current: AuthValue | null } = { current: null };

function AuthProbe(): React.JSX.Element {
  auth.current = useAuth();
  return <Text testID="probe">probe</Text>;
}

async function startApp(): Promise<void> {
  await render(
    <AuthProvider>
      <AuthProbe />
      <RootNavigator />
    </AuthProvider>,
  );
  await wait();
}

async function openLink(url: string): Promise<void> {
  await act(async (): Promise<void> => {
    mockLinks.listener?.({ url });
    await settle();
  });
}

// What the phone held at the moment its address changed: one entry a change.
let heldAtMove: Array<string | null> = [];
let stopListening: () => void = (): void => {
  return undefined;
};

beforeEach(async () => {
  apiClient.defaults.adapter = network;
  axios.defaults.adapter = network;
  received = [];
  signInAnswer = signedIn();
  signInHeld = null;
  otherHeld = null;

  asked = [];
  jest
    .spyOn(Alert, "alert")
    .mockImplementation(
      (title: string, message?: string, buttons?: Array<AlertButton>): void => {
        asked.push({ title, message: message ?? "", buttons: buttons ?? [] });
      },
    );

  auth.current = null;
  mockLinks.initial = null;
  mockStart.held = null;
  clearPendingDeepLink();
  resetSessionRenewalForTests();
  await AsyncStorage.clear();
  await clearAllSsoTokens();
  await clearTokens();
  await setServerUrl(HOME);

  heldAtMove = [];
  stopListening = subscribeServerUrlChange((): void => {
    heldAtMove.push(getCachedAccessToken());
  });
});

afterEach(() => {
  stopListening();
});

/*
 * The person agreed to switch: their session ended at its own server, was
 * gone from the phone before the address changed, and the new server never
 * saw any of it.
 */
async function expectSwitched(): Promise<void> {
  expect(urlsSentTo(HOME)).toContain(`${HOME}/identity/logout`);
  expect(await getServerUrl()).toBe(OTHER);
  expect(heldAtMove).toEqual([null]);
  expect(await getTokens()).toBeNull();
  expect(allSaidToOther()).not.toContain("home-");
  expect(screen.getByTestId("signed-out")).toBeTruthy();
}

describe("somebody is signed in", () => {
  test("the link that starts the app waits until their session has been read", async () => {
    await storeTokens({ ...HOME_SESSION, serverUrl: HOME });
    const start: Hold = hold();
    mockStart.held = start.wait;
    mockLinks.initial = LINK_TO_OTHER;

    await startApp();

    expect(auth.current?.isLoading).toBe(true);
    expect(titlesAsked()).toEqual([]);

    start.release();
    await wait();

    expect(titlesAsked()).toEqual(["Switch server?"]);
    expect(await getServerUrl()).toBe(HOME);

    await answerLastWith("Switch Server");

    await expectSwitched();
    expect(titlesAsked()).toEqual(["Switch server?", "Server connected"]);
  });

  test("their backup codes are on screen", async () => {
    signInAnswer = {
      ...signedIn(),
      _miscData: {
        twoFactorEnrolmentRequired: true,
        twoFactorAuthId: "22222222-2222-4222-8222-222222222222",
        twoFactorOtpUrl: "otpauth://totp/OneUptime",
      },
    };
    await startApp();
    await act(async (): Promise<void> => {
      await auth.current!.login(EMAIL, PASSWORD);
    });
    await act(async (): Promise<void> => {
      await auth.current!.verifyTotpEnrolment({ code: "123456" });
    });

    expect(auth.current?.isAuthenticated).toBe(false);
    expect(auth.current?.pendingBackupCodes).toHaveLength(2);

    await openLink(LINK_TO_OTHER);

    expect(titlesAsked()).toEqual(["Switch server?"]);

    await answerLastWith("Switch Server");

    await expectSwitched();
  });

  test("their sign-in finished while the new server was being reached", async () => {
    await startApp();
    const reached: Hold = hold();
    otherHeld = reached.wait;

    await openLink(LINK_TO_OTHER);
    expect(titlesAsked()).toEqual(["Connect to server?"]);
    await answerLastWith("Connect");

    await act(async (): Promise<void> => {
      await auth.current!.login(EMAIL, PASSWORD);
    });
    expect(auth.current?.isAuthenticated).toBe(true);

    reached.release();
    await wait();

    // Still where they signed in, and asked again with that in mind.
    expect(titlesAsked()).toEqual(["Connect to server?", "Switch server?"]);
    expect(await getServerUrl()).toBe(HOME);
    expect((await getTokens())?.accessToken).toBe("home-access-token");

    await answerLastWith("Switch Server");

    await expectSwitched();
  });

  test("they cancel, and nothing changes", async () => {
    await storeTokens({ ...HOME_SESSION, serverUrl: HOME });
    await startApp();

    await openLink(LINK_TO_OTHER);
    await answerLastWith("Cancel");

    expect(titlesAsked()).toEqual(["Switch server?"]);
    expect(await getServerUrl()).toBe(HOME);
    expect((await getTokens())?.accessToken).toBe("home-access-token");
    expect(urlsSentTo(OTHER)).toEqual([]);
    expect(screen.getByTestId("signed-in")).toBeTruthy();
  });

  test.each([
    ["as it is", LINK_TO_HOME],
    ["in capitals", LINK_TO_HOME.replace("oneuptime.home", "OneUptime.Home")],
  ])(
    "a link to their own server, %s, signs nobody out",
    async (_: string, link: string) => {
      await storeTokens({ ...HOME_SESSION, serverUrl: HOME });
      await startApp();

      await openLink(link);

      expect(titlesAsked()).toEqual(["Server connected"]);
      expect(asked[0]?.buttons).toEqual([]);
      expect(asked[0]?.message).not.toContain("Sign in");
      expect(heldAtMove).toEqual([]);
      expect((await getTokens())?.accessToken).toBe("home-access-token");
      expect(screen.getByTestId("signed-in")).toBeTruthy();
    },
  );
});

describe("nobody is signed in", () => {
  test.each([
    [
      "opened later",
      async (): Promise<void> => {
        await startApp();
        await openLink(LINK_TO_OTHER);
      },
    ],
    [
      "that starts the app",
      async (): Promise<void> => {
        mockLinks.initial = LINK_TO_OTHER;
        await startApp();
      },
    ],
  ])(
    "a link %s: one question, and the app is connected",
    async (_: string, open: () => Promise<void>) => {
      await open();

      expect(titlesAsked()).toEqual(["Connect to server?"]);
      expect(await getServerUrl()).toBe(HOME);

      await answerLastWith("Connect");

      expect(titlesAsked()).toEqual(["Connect to server?", "Server connected"]);
      expect(await getServerUrl()).toBe(OTHER);
    },
  );

  test.each([
    ["a session", signedIn],
    ["a second step", askedForACode],
  ])(
    "the last server answers a sign-in with %s too late",
    async (_: string, answers: () => Record<string, unknown>) => {
      signInAnswer = answers();
      await startApp();
      const signIn: Hold = hold();
      signInHeld = signIn.wait;
      let outcome: LoginResponse | Error | null = null;

      await act(async (): Promise<void> => {
        void auth.current!.login(EMAIL, PASSWORD).then(
          (response: LoginResponse): void => {
            outcome = response;
          },
          (error: Error): void => {
            outcome = error;
          },
        );
        await settle();
      });
      await openLink(LINK_TO_OTHER);
      await answerLastWith("Connect");
      expect(await getServerUrl()).toBe(OTHER);

      signIn.release();
      await waitFor((): void => {
        expect(outcome).not.toBeNull();
      });
      await wait();

      expect(outcome).toBeInstanceOf(Error);
      expect((outcome as unknown as Error).message).toBe(
        "Your server changed during sign-in. Please try again on the selected server.",
      );
      expect(await getTokens()).toBeNull();
      expect(auth.current?.isAuthenticated).toBe(false);
      // Nor a second step, which would be answered with the password.
      expect(auth.current?.pendingTwoFactor).toBeNull();
      expect(allSaidToOther()).not.toContain("home-");
    },
  );

  test("a second step still waiting ends with its server, its password unsent", async () => {
    signInAnswer = askedForACode();
    await startApp();
    await act(async (): Promise<void> => {
      await auth.current!.login(EMAIL, PASSWORD);
    });
    expect(auth.current?.pendingTwoFactor).not.toBeNull();

    await openLink(LINK_TO_OTHER);
    await answerLastWith("Connect");

    expect(await getServerUrl()).toBe(OTHER);
    expect(auth.current?.pendingTwoFactor).toBeNull();
    await expect(
      auth.current!.verifyTotpAuth({ twoFactorAuthId: "totp-1", code: "1" }),
    ).rejects.toThrow("There is no sign-in waiting for a code.");
    expect(allSaidToOther()).not.toContain("home-");
  });
});
