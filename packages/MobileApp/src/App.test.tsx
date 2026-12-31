import React from "react";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react-native";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import App from "./App";
import * as PageAlarm from "./notifications/pageAlarm";
import { darkColors, lightColors, useTheme } from "./theme";

/*
 * App is the frame around everything: providers, the status bar, the
 * navigator and the offline banner above it. What it owns visually is
 * small and very visible - the status bar text must stay readable against
 * the canvas in both themes, and the canvas behind the navigator must match
 * the palette so nothing flashes white while screens mount.
 *
 * Everything below the frame is stubbed; auth, projects and navigation have
 * suites of their own.
 */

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
 * The real provider waits for native inset measurements that never arrive
 * under Jest, and renders nothing until they do.
 */
jest.mock("react-native-safe-area-context", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "react-native-safe-area-context",
  );
  return {
    ...actual,
    SafeAreaProvider: ({ children }: { children: React.ReactNode }) => {
      return children;
    },
  };
});

jest.mock("expo-status-bar", () => {
  const ReactModule: typeof React = jest.requireActual("react");
  const { Text } = jest.requireActual(
    "react-native",
  ) as typeof import("react-native");
  return {
    StatusBar: ({ style }: { style?: string }) => {
      return ReactModule.createElement(Text, { testID: "status-bar" }, style);
    },
  };
});

jest.mock("./hooks/useAuth", () => {
  return {
    AuthProvider: ({ children }: { children: React.ReactNode }) => {
      return children;
    },
  };
});

jest.mock("./hooks/useProject", () => {
  return {
    ProjectProvider: ({ children }: { children: React.ReactNode }) => {
      return children;
    },
  };
});

const mockThemeControl: {
  setPreference: ((preference: "system" | "light" | "dark") => void) | null;
} = { setPreference: null };

/*
 * What the app tells its activity tracker (auth/userActivity), counted:
 * the tracker itself has a suite of its own.
 */
const mockActivity: { touches: number; starts: number; stops: number } = {
  touches: 0,
  starts: 0,
  stops: 0,
};

// Who hears of an activity, and how many did when the noticing started.
const mockActivityListeners: {
  heard: Set<(atMs: number) => void>;
  atStart: number;
} = { heard: new Set(), atStart: 0 };

jest.mock("./auth/userActivity", () => {
  return {
    recordUserActivity: (): void => {
      mockActivity.touches++;
      mockActivityListeners.heard.forEach(
        (listener: (atMs: number) => void): void => {
          listener(0);
        },
      );
    },
    onUserActivity: (listener: (atMs: number) => void): (() => void) => {
      mockActivityListeners.heard.add(listener);
      return (): void => {
        mockActivityListeners.heard.delete(listener);
      };
    },
    startUserActivityTracking: (): (() => void) => {
      mockActivity.starts++;
      mockActivityListeners.atStart = mockActivityListeners.heard.size;
      return (): void => {
        mockActivity.stops++;
      };
    },
  };
});

// Whether react-query is told when the app leaves the screen or the network (api/queryManagers).
const mockQueryManagers: { starts: number; stops: number } = {
  starts: 0,
  stops: 0,
};

jest.mock("./api/queryManagers", () => {
  return {
    startQueryManagers: (): (() => void) => {
      mockQueryManagers.starts++;
      return (): void => {
        mockQueryManagers.stops++;
      };
    },
  };
});

// Whether the navigator stub has a sheet open over it (an RN Modal, as the app's sheets are).
const mockSheet: { open: boolean } = { open: false };

jest.mock("./navigation/RootNavigator", () => {
  const ReactModule: typeof React = jest.requireActual("react");
  const { Modal, Pressable, Text } = jest.requireActual(
    "react-native",
  ) as typeof import("react-native");
  const theme: { useTheme: typeof useTheme } = jest.requireActual("./theme");
  return {
    __esModule: true,
    default: function RootNavigatorStub(): React.JSX.Element {
      mockThemeControl.setPreference = theme.useTheme().setPreference;
      const navigator: React.JSX.Element = ReactModule.createElement(
        Text,
        { testID: "root-navigator" },
        "navigator",
      );

      if (!mockSheet.open) {
        return navigator;
      }

      return ReactModule.createElement(
        ReactModule.Fragment,
        null,
        navigator,
        ReactModule.createElement(
          Modal,
          { visible: true, transparent: true },
          ReactModule.createElement(
            Pressable,
            { testID: "sheet-button", accessibilityRole: "button" },
            ReactModule.createElement(Text, null, "Add note"),
          ),
        ),
      );
    },
  };
});

/*
 * The project sheet host needs the real project context, which this suite
 * replaces; ProjectSwitcher.test.tsx covers it. Here it only has to be the
 * thing the navigator is drawn inside.
 */
const mockHostChildren: { current: React.ReactNode } = { current: null };
jest.mock("./components/ProjectSwitcher", () => {
  return {
    __esModule: true,
    default: () => {
      return null;
    },
    ProjectSwitcherHost: ({ children }: { children: React.ReactNode }) => {
      mockHostChildren.current = children;
      return children;
    },
  };
});

jest.mock("./components/OfflineBanner", () => {
  const ReactModule: typeof React = jest.requireActual("react");
  const { Text } = jest.requireActual(
    "react-native",
  ) as typeof import("react-native");
  return {
    __esModule: true,
    default: function OfflineBannerStub({
      children,
    }: {
      children: React.ReactNode;
    }): React.JSX.Element {
      return ReactModule.createElement(
        ReactModule.Fragment,
        null,
        ReactModule.createElement(
          Text,
          { testID: "offline-banner" },
          "offline",
        ),
        children,
      );
    },
  };
});

afterEach(() => {
  jest.restoreAllMocks();
  mockActivityListeners.atStart = 0;
  mockSystemScheme = "light";
  mockThemeControl.setPreference = null;
  mockSheet.open = false;
  mockActivity.touches = 0;
  mockActivity.starts = 0;
  mockActivity.stops = 0;
  mockQueryManagers.starts = 0;
  mockQueryManagers.stops = 0;
});

type RenderedElement = ReturnType<typeof screen.getByTestId>;

function componentName(node: React.ReactNode): string | undefined {
  return React.isValidElement(node)
    ? (node.type as { name?: string }).name
    : undefined;
}

function hostedChildren(): React.ReactNode {
  return mockHostChildren.current;
}

function frame(): RenderedElement {
  return screen.getByTestId("status-bar").parent as RenderedElement;
}

describe("The app frame", () => {
  test("draws the navigator inside the offline banner, which has its line above it", async () => {
    await render(<App />);

    const children: Array<unknown> = frame().children;
    expect(children).toContain(screen.getByTestId("offline-banner"));
    expect(children.indexOf(screen.getByTestId("offline-banner"))).toBeLessThan(
      children.indexOf(screen.getByTestId("root-navigator")),
    );
  });

  test("clips to the screen and fills it", async () => {
    await render(<App />);

    expect(frame()).toHaveStyle({ flex: 1, overflow: "hidden" });
  });

  test("draws the navigator inside the one project sheet host, so the sheet outlives a fold", async () => {
    /*
     * The sheet belongs above the navigation: a fold moves the header that
     * opened it, and a sheet owned by that header would close mid-choice.
     */
    mockHostChildren.current = null;
    await render(<App />);

    const banner: React.ReactNode = hostedChildren();
    expect(componentName(banner)).toBe("OfflineBannerStub");
    expect(
      componentName(
        (banner as React.ReactElement<{ children: React.ReactNode }>).props
          .children,
      ),
    ).toBe("RootNavigatorStub");
  });

  test("tells the line above the navigator whether somebody is signed in and has the app unlocked", async () => {
    await render(<App />);
    type Navigator = React.ReactElement<{
      onOpenChange: (isOpen: boolean) => void;
    }>;
    const banner: () => { isOpen: boolean; children: Navigator } = () => {
      return (
        hostedChildren() as React.ReactElement<{
          isOpen: boolean;
          children: Navigator;
        }>
      ).props;
    };
    expect(banner().isOpen).toBe(false);

    await act(async (): Promise<void> => {
      banner().children.props.onOpenChange(true);
    });
    expect(banner().isOpen).toBe(true);
  });
});

describe("The status bar and canvas follow the theme", () => {
  test("a light device gets dark status bar text on the light canvas", async () => {
    await render(<App />);

    expect(screen.getByTestId("status-bar")).toHaveTextContent("dark");
    expect(frame()).toHaveStyle({
      backgroundColor: lightColors.backgroundPrimary,
    });
  });

  test("a dark device gets light status bar text on the dark canvas", async () => {
    mockSystemScheme = "dark";
    await render(<App />);

    expect(screen.getByTestId("status-bar")).toHaveTextContent("light");
    expect(frame()).toHaveStyle({
      backgroundColor: darkColors.backgroundPrimary,
    });
  });

  test("choosing Dark in Settings flips the status bar without a restart", async () => {
    await render(<App />);
    expect(screen.getByTestId("status-bar")).toHaveTextContent("dark");

    await act(async (): Promise<void> => {
      mockThemeControl.setPreference?.("dark");
    });

    await waitFor((): void => {
      expect(screen.getByTestId("status-bar")).toHaveTextContent("light");
    });
    expect(frame()).toHaveStyle({
      backgroundColor: darkColors.backgroundPrimary,
    });
  });
});

/*
 * The idle timeout counts from the last time the person used the app
 * (auth/userActivity, issue #8187): a touch anywhere is that. The frame
 * around everything hears every touch - touch events bubble through every
 * view an element is in, a sheet's included - without taking any from the
 * view it was meant for.
 */
describe("Using the app is noticed", () => {
  test("a touch anywhere in the app counts", async () => {
    await render(<App />);

    await fireEvent(screen.getByTestId("root-navigator"), "touchStart");
    await fireEvent(screen.getByTestId("offline-banner"), "touchStart");

    expect(mockActivity.touches).toBe(2);
  });

  test("so does a touch inside a sheet drawn over the app, which still reaches its button", async () => {
    mockSheet.open = true;
    await render(<App />);

    await fireEvent(screen.getByTestId("sheet-button"), "touchStart");

    expect(mockActivity.touches).toBe(1);
    expect(screen.getByRole("button", { name: "Add note" })).toBeTruthy();
  });

  test("noticing starts once, when the app starts, and stops with it", async () => {
    const rendered: Awaited<ReturnType<typeof render>> = await render(<App />);

    expect(mockActivity.starts).toBe(1);
    expect(mockActivity.stops).toBe(0);

    await rendered.unmount();

    expect(mockActivity.stops).toBe(1);
  });
});

/*
 * The badge stops asking the server while the app is away or offline only
 * when react-query hears of it (api/queryManagers): told once, when the app
 * starts, for as long as it runs.
 */
describe("react-query hears when the app leaves the screen or the network", () => {
  test("from when the app starts until it stops", async () => {
    const rendered: Awaited<ReturnType<typeof render>> = await render(<App />);

    expect(mockQueryManagers.starts).toBe(1);
    expect(mockQueryManagers.stops).toBe(0);

    await rendered.unmount();

    expect(mockQueryManagers.stops).toBe(1);
  });
});

/*
 * With Ring Until Answered on, a page that arrives keeps ringing
 * (notifications/pageAlarm), and using the app answers it.
 */
describe("Using the app quiets a page that rings", () => {
  test("at every touch", async () => {
    const note: jest.SpiedFunction<typeof PageAlarm.noteAppIsUsed> = jest
      .spyOn(PageAlarm, "noteAppIsUsed")
      .mockResolvedValue(undefined);
    await render(<App />);

    await fireEvent(screen.getByTestId("root-navigator"), "touchStart");
    expect(note).toHaveBeenCalledTimes(1);

    await fireEvent(screen.getByTestId("offline-banner"), "touchStart");
    expect(note).toHaveBeenCalledTimes(2);
  });

  test("from the first moment, before the opening of the app is noticed", async () => {
    await render(<App />);

    expect(mockActivityListeners.atStart).toBe(1);
  });

  test("a phone that cannot do it keeps the app usable", async () => {
    jest
      .spyOn(PageAlarm, "noteAppIsUsed")
      .mockRejectedValue(new Error("no module"));
    const warned: jest.SpiedFunction<typeof console.warn> = jest
      .spyOn(console, "warn")
      .mockImplementation(() => {
        return undefined;
      });
    await render(<App />);

    await fireEvent(screen.getByTestId("root-navigator"), "touchStart");

    await waitFor((): void => {
      expect(warned).toHaveBeenCalledTimes(1);
    });
    expect(screen.getByTestId("root-navigator")).toBeTruthy();
  });

  test("and no longer once the app is gone", async () => {
    const rendered: Awaited<ReturnType<typeof render>> = await render(<App />);
    await rendered.unmount();

    expect(mockActivityListeners.heard.size).toBe(0);
  });
});
