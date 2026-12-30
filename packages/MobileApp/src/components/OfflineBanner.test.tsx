import React, { useContext, useEffect } from "react";
import { StyleSheet, Text, type TextStyle, type ViewStyle } from "react-native";
import axios, { AxiosError, type AxiosResponse } from "axios";
import { focusManager } from "@tanstack/react-query";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react-native";
import {
  SafeAreaInsetsContext,
  type EdgeInsets,
} from "react-native-safe-area-context";
import {
  describe,
  expect,
  test,
  beforeEach,
  afterEach,
  jest,
} from "@jest/globals";
import OfflineBanner from "./OfflineBanner";
import { ThemeProvider, darkColors, lightColors } from "../theme";
import { AppTopContext } from "../layout/appTop";
import {
  clearOfflineMutationQueue,
  enqueueOfflineMutation,
  executeOrQueueMutation,
  flushOfflineMutationQueue,
  setNetworkOnline,
  setOfflineMutationExecutor,
  type OfflineMutationPayload,
} from "../api/offlineMutationQueue";
import { setServerUrl } from "../storage/serverUrl";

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

jest.mock("expo-status-bar", () => {
  const ReactModule: typeof React = jest.requireActual("react");
  const { Text: NativeText } = jest.requireActual(
    "react-native",
  ) as typeof import("react-native");
  return {
    StatusBar: ({ style }: { style: string }): React.JSX.Element => {
      return ReactModule.createElement(NativeText, { testID: "clock" }, style);
    },
  };
});

function flat(element: { props: { style?: unknown } }): ViewStyle & TextStyle {
  return (StyleSheet.flatten(element.props.style as ViewStyle) ??
    {}) as ViewStyle & TextStyle;
}

interface NetworkStatus {
  isConnected: boolean;
  isInternetReachable: boolean | null;
}

/*
 * The hook talks to NetInfo, which is native. The `mock` prefix is what lets
 * jest.mock's factory reach this despite hoisting.
 */
const mockNetworkStatus: { current: NetworkStatus } = {
  current: { isConnected: true, isInternetReachable: true },
};

jest.mock("../hooks/useNetworkStatus", () => {
  return {
    useNetworkStatus: () => {
      return mockNetworkStatus.current;
    },
  };
});

const ONLINE: NetworkStatus = { isConnected: true, isInternetReachable: true };
const NO_NETWORK: NetworkStatus = {
  isConnected: false,
  isInternetReachable: false,
};
const NO_INTERNET: NetworkStatus = {
  isConnected: true,
  isInternetReachable: false,
};

const askServer: jest.SpiedFunction<typeof axios.get> = jest.spyOn(
  axios,
  "get",
);

const INSETS: EdgeInsets = { top: 47, bottom: 34, left: 0, right: 0 };

let timesOpened: number = 0;

// The app inside the banner: the room it keeps clear at its top, and how far down it starts.
function App(): React.JSX.Element {
  const insets: EdgeInsets | null = useContext(SafeAreaInsetsContext);
  const appTop: number = useContext(AppTopContext);
  useEffect((): void => {
    timesOpened++;
  }, []);
  return <Text testID="app">{`${insets?.top}/${appTop}`}</Text>;
}

function appSees(): unknown {
  return screen.getByTestId("app").props.children;
}

function BannerWithApp({
  isOpen = true,
}: {
  isOpen?: boolean;
}): React.JSX.Element {
  return (
    <SafeAreaInsetsContext.Provider value={INSETS}>
      <OfflineBanner isOpen={isOpen}>
        <App />
      </OfflineBanner>
    </SafeAreaInsetsContext.Provider>
  );
}

type Banner = Awaited<ReturnType<typeof render>>;

async function changeNetwork(
  banner: Banner,
  network: NetworkStatus,
): Promise<void> {
  mockNetworkStatus.current = network;
  await banner.rerender(<BannerWithApp />);
}

beforeEach(() => {
  timesOpened = 0;
  mockNetworkStatus.current = ONLINE;
  askServer.mockReset().mockRejectedValue(new Error("Network Error"));
});

describe("When the banner is shown at all", () => {
  test("nothing is said while the device is online, and the server is not asked", async () => {
    await render(<BannerWithApp />);

    expect(screen.queryByText("No internet connection")).toBeNull();
    expect(askServer).not.toHaveBeenCalled();
  });

  test("it appears as soon as the connection drops", async () => {
    mockNetworkStatus.current = NO_NETWORK;

    await render(<BannerWithApp />);

    expect(screen.getByText("No internet connection")).toBeTruthy();
    expect(askServer).not.toHaveBeenCalled();
  });

  test("reachability that is merely unknown is not treated as offline", async () => {
    /*
     * NetInfo reports null before it has finished probing. Claiming the app is
     * offline on that would flash the banner on every launch.
     */
    mockNetworkStatus.current = {
      isConnected: true,
      isInternetReachable: null,
    };

    await render(<BannerWithApp />);

    expect(screen.queryByText("No internet connection")).toBeNull();
  });
});

/*
 * It used to lie over the top of every screen: on a network without the
 * internet the project switcher was hidden all day long (#22236).
 */
describe("The banner has a line of its own", () => {
  beforeEach(() => {
    mockNetworkStatus.current = NO_NETWORK;
  });

  test("it stands above the app, and not on it", async () => {
    await render(<BannerWithApp />);

    const banner: ReturnType<typeof screen.getByTestId> =
      screen.getByTestId("offline-banner");
    expect(flat(banner).position).toBeUndefined();
    expect(banner.parent?.children).toEqual([
      banner,
      screen.getByTestId("app"),
    ]);
  });

  test("it keeps clear of the status bar, so the app under it has nothing left to", async () => {
    const banner: Banner = await render(<BannerWithApp />);

    expect(flat(screen.getByTestId("offline-banner")).paddingTop).toBe(47);
    expect(appSees()).toBe("0/0");

    await changeNetwork(banner, ONLINE);

    expect(screen.queryByTestId("offline-banner")).toBeNull();
    expect(appSees()).toBe("47/0");
  });

  test("what is placed by the window is told how far down the app starts", async () => {
    const banner: Banner = await render(<BannerWithApp />);

    await fireEvent(screen.getByTestId("offline-banner"), "layout", {
      nativeEvent: { layout: { x: 0, y: 0, width: 360, height: 85 } },
    });
    expect(appSees()).toBe("0/85");

    await changeNetwork(banner, ONLINE);
    expect(appSees()).toBe("47/0");
  });

  test("the app stays as it is while the line comes and goes", async () => {
    const banner: Banner = await render(<BannerWithApp />);
    await changeNetwork(banner, ONLINE);
    await changeNetwork(banner, NO_NETWORK);

    expect(screen.getByText("No internet connection")).toBeTruthy();
    expect(timesOpened).toBe(1);
  });

  test("without a safe-area provider the app is still drawn", async () => {
    await render(
      <OfflineBanner isOpen>
        <App />
      </OfflineBanner>,
    );

    expect(flat(screen.getByTestId("offline-banner")).paddingTop).toBe(0);
    expect(appSees()).toBe("undefined/0");
  });
});

describe("How the banner is coloured", () => {
  beforeEach(() => {
    mockNetworkStatus.current = NO_NETWORK;
  });

  afterEach(() => {
    mockSystemScheme = "light";
  });

  async function expectColours(
    colors: typeof lightColors,
    clock: string,
  ): Promise<void> {
    await render(
      <ThemeProvider>
        <BannerWithApp />
      </ThemeProvider>,
    );

    expect(flat(screen.getByTestId("offline-banner")).backgroundColor).toBe(
      colors.statusError,
    );
    const message: ReturnType<typeof screen.getByText> = screen.getByText(
      "No internet connection",
    );
    expect(message).toHaveStyle({ color: colors.textInverse });
    const icon: { props: { style?: unknown } } = message.parent
      ?.children[0] as unknown as { props: { style?: unknown } };
    expect(flat(icon).color).toBe(colors.textInverse);
    expect(screen.getByTestId("clock").props.children).toBe(clock);
  }

  test("an error-coloured line with an inverse label, icon and clock", async () => {
    await expectColours(lightColors, "light");
  });

  test("in dark mode the line and what is on it use the dark palette", async () => {
    mockSystemScheme = "dark";
    await expectColours(darkColors, "dark");
  });
});

const acknowledge: OfflineMutationPayload = {
  type: "incident-state-change",
  projectId: "proj-1",
  incidentId: "inc-1",
  incidentStateId: "acknowledged",
  stateName: "Acknowledged",
};

const notReached: Error = Object.assign(new Error("Network Error"), {
  isAxiosError: true,
});

const refused: AxiosError = new AxiosError(
  "Request failed with status code 422",
  "ERR_BAD_REQUEST",
  undefined,
  undefined,
  {
    status: 422,
    data: { message: "You do not have permission." },
  } as AxiosResponse,
);

const send: jest.Mock<() => Promise<void>> = jest.fn<() => Promise<void>>();

describe("Retrying stalled offline sync", () => {
  afterEach(() => {
    clearOfflineMutationQueue();
    setNetworkOnline(true);
  });

  test("shows a tappable retry banner when a flush pauses on a transient error", async () => {
    setNetworkOnline(true);
    const networkError: Error & { isAxiosError: boolean } = Object.assign(
      new Error("Network Error"),
      { isAxiosError: true },
    );
    const executor: jest.Mock<() => Promise<void>> = jest
      .fn<() => Promise<void>>()
      .mockRejectedValueOnce(networkError)
      .mockResolvedValueOnce(undefined);
    setOfflineMutationExecutor(executor);

    await enqueueOfflineMutation({
      type: "incident-note",
      projectId: "proj-1",
      incidentId: "inc-1",
      note: "Checking logs",
    });

    await flushOfflineMutationQueue();

    await render(<BannerWithApp />);

    const retryButton: ReturnType<typeof screen.getByRole> = screen.getByRole(
      "button",
      { name: /1 queued change.*Tap to retry/i },
    );
    expect(screen.getByTestId("offline-retry-banner")).toBeTruthy();
    expect(flat(retryButton).minHeight).toBe(44);

    fireEvent.press(retryButton);
    await waitFor(() => {
      expect(executor).toHaveBeenCalledTimes(2);
    });
    setOfflineMutationExecutor(null);
  });
});

/*
 * What somebody did without a network must leave the phone once there is one:
 * an acknowledgement that stays behind lets the escalation go on.
 */
describe("What waits goes out with the next network", () => {
  beforeEach(() => {
    send.mockReset().mockResolvedValue(undefined);
    setOfflineMutationExecutor(send);
  });

  afterEach(() => {
    clearOfflineMutationQueue();
    setNetworkOnline(true);
    setOfflineMutationExecutor(null);
  });

  test("though nothing waited when the last one came, time after time", async () => {
    const banner: Banner = await render(<BannerWithApp />);

    for (const times of [1, 2]) {
      // A tunnel with nothing to send.
      await changeNetwork(banner, NO_NETWORK);
      await changeNetwork(banner, ONLINE);

      // The next one, with an acknowledgement.
      await changeNetwork(banner, NO_NETWORK);
      await executeOrQueueMutation(acknowledge, send);
      expect(
        screen.getByText(
          "No internet connection · 1 queued — will sync when online",
        ),
      ).toBeTruthy();
      await changeNetwork(banner, ONLINE);

      await waitFor(() => {
        expect(send).toHaveBeenCalledTimes(times);
      });
      await waitFor(() => {
        expect(screen.queryByText(/queued|Syncing/)).toBeNull();
      });
    }
  });

  test("though it was on its way when the last one went", async () => {
    let gives: (reason: Error) => void = (): void => {
      return undefined;
    };
    send.mockReturnValueOnce(
      new Promise<void>(
        (_resolve: () => void, reject: (reason: Error) => void): void => {
          gives = reject;
        },
      ),
    );
    const banner: Banner = await render(<BannerWithApp />);
    await changeNetwork(banner, NO_NETWORK);
    await executeOrQueueMutation(acknowledge, send);
    await changeNetwork(banner, ONLINE);
    await waitFor(() => {
      expect(send).toHaveBeenCalledTimes(1);
    });

    await changeNetwork(banner, NO_NETWORK);
    await changeNetwork(banner, ONLINE);
    await act(async () => {
      gives(notReached);
    });

    await waitFor(() => {
      expect(send).toHaveBeenCalledTimes(2);
    });
    await waitFor(() => {
      expect(screen.queryByText(/queued|Syncing/)).toBeNull();
    });
  });

  test("one tap sends once, and waits for the next where nothing answers", async () => {
    send.mockRejectedValue(notReached);
    await render(<BannerWithApp />);
    await executeOrQueueMutation(acknowledge, async (): Promise<void> => {
      throw notReached;
    });
    await waitFor(() => {
      expect(screen.getByTestId("offline-retry-banner")).toBeTruthy();
    });
    send.mockClear();

    await act(async () => {
      fireEvent.press(screen.getByRole("button", { name: /Tap to retry/i }));
    });

    await waitFor(() => {
      expect(screen.getByTestId("offline-retry-banner")).toBeTruthy();
    });
    expect(send).toHaveBeenCalledTimes(1);
  });

  test("and as soon as somebody comes back to the app, on the same network", async () => {
    send.mockRejectedValue(notReached);
    await render(<BannerWithApp />);
    await executeOrQueueMutation(acknowledge, send);
    await waitFor(() => {
      expect(screen.getByTestId("offline-retry-banner")).toBeTruthy();
    });
    send.mockReset().mockResolvedValue(undefined);

    await act(async () => {
      focusManager.setFocused(false);
    });
    expect(send).not.toHaveBeenCalled();
    await act(async () => {
      focusManager.setFocused(true);
    });

    await waitFor(() => {
      expect(screen.queryByText(/queued|Syncing/)).toBeNull();
    });
    expect(send).toHaveBeenCalledTimes(1);
    focusManager.setFocused(undefined);
  });

  test("what the server refused is told, though something else still waits", async () => {
    setNetworkOnline(false);
    await executeOrQueueMutation(acknowledge, send);
    await executeOrQueueMutation({ ...acknowledge, incidentId: "inc-2" }, send);
    send.mockRejectedValueOnce(refused).mockRejectedValueOnce(notReached);
    await render(<BannerWithApp />);

    fireEvent.press(
      await screen.findByRole("button", {
        name: "Dismiss sync error: Incident state change to Acknowledged",
      }),
    );
    expect(
      await screen.findByText("1 queued change · Tap to retry"),
    ).toBeTruthy();
  });
});

/*
 * An air-gapped site, or Wi-Fi that has not been signed in to: a network, and
 * no internet on it. Only asking says whether the OneUptime server answers.
 */
describe("On a network without the internet", () => {
  function theServerAnswers(): void {
    askServer.mockReset().mockResolvedValue({ data: { status: "ok" } });
  }

  beforeEach(() => {
    mockNetworkStatus.current = NO_INTERNET;
    send.mockReset().mockResolvedValue(undefined);
    setOfflineMutationExecutor(send);
  });

  afterEach(() => {
    clearOfflineMutationQueue();
    setNetworkOnline(true);
    setOfflineMutationExecutor(null);
  });

  test("nothing is said where the server answers", async () => {
    theServerAnswers();
    await render(<BannerWithApp />);

    await waitFor(() => {
      expect(askServer).toHaveBeenCalledWith(
        "https://oneuptime.com/api/status",
        expect.anything(),
      );
    });
    expect(screen.queryByTestId("offline-banner")).toBeNull();
    expect(appSees()).toBe("47/0");
  });

  test("nobody is asked before somebody is signed in, and nothing is said", async () => {
    await render(<BannerWithApp isOpen={false} />);

    expect(screen.queryByTestId("offline-banner")).toBeNull();
    expect(askServer).not.toHaveBeenCalled();
  });

  test("nothing is said before it is known", async () => {
    askServer.mockReset().mockReturnValue(new Promise<never>(() => {}));
    await render(<BannerWithApp />);

    await waitFor(() => {
      expect(askServer).toHaveBeenCalled();
    });
    expect(screen.queryByTestId("offline-banner")).toBeNull();
  });

  test("the banner appears where it does not", async () => {
    await render(<BannerWithApp />);

    expect(await screen.findByText("Can't reach OneUptime")).toBeTruthy();
  });

  test("the page a Wi-Fi shows to be signed in to is no answer", async () => {
    askServer.mockReset().mockResolvedValue({
      status: 200,
      data: "<html><body>Welcome to our Wi-Fi</body></html>",
    });
    await render(<BannerWithApp />);

    expect(await screen.findByText("Can't reach OneUptime")).toBeTruthy();
  });

  test("an acknowledgement goes to the server at once", async () => {
    await render(<BannerWithApp />);

    expect(await executeOrQueueMutation(acknowledge, send)).toEqual({
      status: "completed",
    });
    expect(send).toHaveBeenCalledTimes(1);
  });

  test("what waited for a network goes out on it", async () => {
    mockNetworkStatus.current = NO_NETWORK;
    const banner: Banner = await render(<BannerWithApp />);
    await executeOrQueueMutation(acknowledge, send);
    expect(send).not.toHaveBeenCalled();

    await changeNetwork(banner, NO_INTERNET);

    expect(await screen.findByText("Can't reach OneUptime")).toBeTruthy();
    expect(send).toHaveBeenCalledTimes(1);
  });

  // An acknowledgement that did not arrive, and the line that offers to send it by hand.
  async function sendInVain(): Promise<Banner> {
    send.mockRejectedValue(notReached);
    const banner: Banner = await render(<BannerWithApp />);

    expect((await executeOrQueueMutation(acknowledge, send)).status).toBe(
      "queued",
    );
    await waitFor(() => {
      expect(screen.getByTestId("offline-retry-banner")).toBeTruthy();
    });
    send.mockReset().mockResolvedValue(undefined);
    return banner;
  }

  async function expectSent(): Promise<void> {
    await waitFor(() => {
      expect(send).toHaveBeenCalledTimes(1);
    });
    expect(screen.queryByTestId("offline-retry-banner")).toBeNull();
  }

  test("what does not arrive can be sent again by hand, and goes out by itself once there is internet", async () => {
    await changeNetwork(await sendInVain(), ONLINE);
    await expectSent();
  });

  test("and once the server answers again", async () => {
    await sendInVain();
    theServerAnswers();
    await act(async () => {
      await setServerUrl("https://oneuptime.internal.example");
    });
    await expectSent();
  });
});
