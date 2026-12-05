import React from "react";
import { AppState, Text } from "react-native";
import { act, render, screen } from "@testing-library/react-native";
import { QueryClient } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  BADGE_POLL_INTERVAL_MS,
  BADGE_STALE_AFTER_MS,
  BADGE_STATES_STALE_AFTER_MS,
  useInboxBadgeCount,
} from "./useInboxBadgeCount";
import { startQueryManagers, stopQueryManagers } from "../api/queryManagers";
import { queryClient as appQueryClient } from "../api/queryClient";
import { createQueryWrapper } from "../__tests__/testSupport";

/*
 * The tab bar's badge counts a project's unresolved incidents and alerts with
 * two requests, asked again on a timer. It asked every 30 seconds - four
 * requests a minute from every open app - from the background as well, and
 * offline too, with retries. Now it asks every two minutes, only while the
 * app is on the screen and the phone has a network, and catches up when the
 * app or the network comes back.
 */

const mockFetchIncidents: jest.Mock = jest.fn();
const mockFetchAlerts: jest.Mock = jest.fn();
const mockFetchIncidentStates: jest.Mock = jest.fn();
const mockFetchAlertStates: jest.Mock = jest.fn();

jest.mock("./useProject", () => {
  return {
    useSelectedProjectId: () => {
      return "proj-1";
    },
  };
});

jest.mock("../api/incidents", () => {
  return {
    fetchIncidents: (...args: unknown[]) => {
      return mockFetchIncidents(...args);
    },
    fetchIncidentStates: (...args: unknown[]) => {
      return mockFetchIncidentStates(...args);
    },
  };
});

jest.mock("../api/alerts", () => {
  return {
    fetchAlerts: (...args: unknown[]) => {
      return mockFetchAlerts(...args);
    },
    fetchAlertStates: (...args: unknown[]) => {
      return mockFetchAlertStates(...args);
    },
  };
});

const mockNetInfo: { listeners: Array<(state: unknown) => void> } = {
  listeners: [],
};

jest.mock("@react-native-community/netinfo", () => {
  return {
    __esModule: true,
    default: {
      addEventListener: jest.fn((listener: (state: unknown) => void) => {
        mockNetInfo.listeners.push(listener);
        return (): void => {
          mockNetInfo.listeners = mockNetInfo.listeners.filter(
            (other: (state: unknown) => void) => {
              return other !== listener;
            },
          );
        };
      }),
    },
  };
});

const ONE_MINUTE_MS: number = 60 * 1000;

let addAppStateListener: jest.SpyInstance;
let client: QueryClient;
let unmountBadge: (() => Promise<void>) | null = null;

function BadgeProbe(): React.JSX.Element {
  const count: number = useInboxBadgeCount();
  return <Text testID="badge-count">{String(count)}</Text>;
}

function badge(): string {
  return screen.getByTestId("badge-count").props.children as string;
}

async function advance(milliseconds: number): Promise<void> {
  await act(async (): Promise<void> => {
    await jest.advanceTimersByTimeAsync(milliseconds);
  });
}

async function appStateChangesTo(state: string): Promise<void> {
  const call: Array<unknown> | undefined = addAppStateListener.mock.calls.find(
    (args: Array<unknown>) => {
      return args[0] === "change";
    },
  );

  expect(call).toBeDefined();

  await act(async (): Promise<void> => {
    (call![1] as (state: string) => void)(state);
    await jest.advanceTimersByTimeAsync(0);
  });
}

async function netInfoSays(state: { isConnected: boolean }): Promise<void> {
  await act(async (): Promise<void> => {
    mockNetInfo.listeners.forEach((listener: (state: unknown) => void) => {
      listener(state);
    });
    await jest.advanceTimersByTimeAsync(0);
  });
}

// Renders the badge and lets its first two requests answer.
async function renderBadge(): Promise<void> {
  const Wrapper: React.ComponentType<{ children: React.ReactNode }> =
    createQueryWrapper(client);

  const rendered: Awaited<ReturnType<typeof render>> = await render(
    <Wrapper>
      <BadgeProbe />
    </Wrapper>,
  );
  unmountBadge = async (): Promise<void> => {
    await rendered.unmount();
  };
  await advance(0);

  expect(mockFetchIncidents).toHaveBeenCalledTimes(1);
  expect(mockFetchAlerts).toHaveBeenCalledTimes(1);
  expect(badge()).toBe("7");
}

beforeEach(() => {
  jest.useFakeTimers();
  mockNetInfo.listeners = [];
  mockFetchIncidents.mockResolvedValue({ data: [], count: 3 });
  mockFetchAlerts.mockResolvedValue({ data: [], count: 4 });
  mockFetchIncidentStates.mockResolvedValue([]);
  mockFetchAlertStates.mockResolvedValue([]);
  addAppStateListener = jest
    .spyOn(AppState, "addEventListener")
    .mockReturnValue({ remove: jest.fn() } as never);
  startQueryManagers();
  /*
   * The app's own defaults - every other query asks whatever NetInfo says,
   * and refetches on nothing - so what the badge does is what it asks for. A
   * query nothing shows stays until the test clears it, as it stays a day in
   * the app (a day-long timer would outlive the test run).
   */
  client = new QueryClient({
    defaultOptions: {
      queries: {
        ...appQueryClient.getDefaultOptions().queries,
        retry: false,
        gcTime: Infinity,
      },
    },
  });
});

afterEach(async () => {
  await unmountBadge?.();
  unmountBadge = null;
  client.clear();
  stopQueryManagers();
  addAppStateListener.mockRestore();
  jest.useRealTimers();
});

describe("While the app is on the screen", () => {
  test("the badge asks once every two minutes: its two counts are one request a minute", async () => {
    expect(BADGE_POLL_INTERVAL_MS).toBeGreaterThanOrEqual(2 * ONE_MINUTE_MS);

    await renderBadge();

    await advance(10 * ONE_MINUTE_MS + 1000);

    // Five more of each in ten minutes: ten requests, one a minute.
    expect(mockFetchIncidents).toHaveBeenCalledTimes(1 + 5);
    expect(mockFetchAlerts).toHaveBeenCalledTimes(1 + 5);
  });

  test("the project's states the counts are by are asked once every ten minutes, not with every count", async () => {
    expect(BADGE_STATES_STALE_AFTER_MS).toBe(10 * ONE_MINUTE_MS);

    await renderBadge();
    expect(mockFetchIncidentStates).toHaveBeenCalledTimes(1);
    expect(mockFetchAlertStates).toHaveBeenCalledTimes(1);

    // Four more asks of each count before the states are ten minutes old.
    await advance(9 * ONE_MINUTE_MS);
    expect(mockFetchIncidents).toHaveBeenCalledTimes(1 + 4);
    expect(mockFetchIncidentStates).toHaveBeenCalledTimes(1);
    expect(mockFetchAlertStates).toHaveBeenCalledTimes(1);

    // The ask at ten minutes reads them again.
    await advance(ONE_MINUTE_MS + 1000);
    expect(mockFetchIncidentStates).toHaveBeenCalledTimes(2);
    expect(mockFetchAlertStates).toHaveBeenCalledTimes(2);
  });

  test("a count that changed shows at the next ask", async () => {
    await renderBadge();

    mockFetchIncidents.mockResolvedValue({ data: [], count: 5 });
    await advance(BADGE_POLL_INTERVAL_MS);

    expect(badge()).toBe("9");
  });
});

describe("While the app is in the background", () => {
  test("the badge asks nothing, however long the app is away", async () => {
    await renderBadge();

    await appStateChangesTo("background");
    await advance(30 * ONE_MINUTE_MS);

    expect(mockFetchIncidents).toHaveBeenCalledTimes(1);
    expect(mockFetchAlerts).toHaveBeenCalledTimes(1);
  });

  test("coming back catches the badge up at once, without waiting for its timer", async () => {
    await renderBadge();
    await appStateChangesTo("background");
    await advance(10 * ONE_MINUTE_MS);

    mockFetchIncidents.mockResolvedValue({ data: [], count: 5 });
    await appStateChangesTo("active");

    expect(mockFetchIncidents).toHaveBeenCalledTimes(2);
    expect(mockFetchAlerts).toHaveBeenCalledTimes(2);
    expect(badge()).toBe("9");
  });

  test("coming back within half a minute asks nothing: the counts are that fresh", async () => {
    await renderBadge();

    await appStateChangesTo("background");
    await advance(BADGE_STALE_AFTER_MS / 2);
    await appStateChangesTo("active");

    expect(mockFetchIncidents).toHaveBeenCalledTimes(1);
    expect(mockFetchAlerts).toHaveBeenCalledTimes(1);
  });
});

describe("While the phone has no network", () => {
  test("the badge asks nothing - no request, no retry - and keeps the counts it had", async () => {
    await renderBadge();

    await netInfoSays({ isConnected: false });
    await advance(10 * ONE_MINUTE_MS);

    expect(mockFetchIncidents).toHaveBeenCalledTimes(1);
    expect(mockFetchAlerts).toHaveBeenCalledTimes(1);
    expect(badge()).toBe("7");
  });

  test("the network coming back catches the badge up at once", async () => {
    await renderBadge();
    await netInfoSays({ isConnected: false });
    await advance(10 * ONE_MINUTE_MS);

    mockFetchAlerts.mockResolvedValue({ data: [], count: 6 });
    await netInfoSays({ isConnected: true });

    expect(mockFetchIncidents).toHaveBeenCalledTimes(2);
    expect(mockFetchAlerts).toHaveBeenCalledTimes(2);
    expect(badge()).toBe("9");
  });
});
