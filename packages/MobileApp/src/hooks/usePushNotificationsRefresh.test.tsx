import React from "react";
import { Text } from "react-native";
import * as Notifications from "expo-notifications";
import { act, render, screen, waitFor } from "@testing-library/react-native";
import { QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { usePushNotifications } from "./usePushNotifications";
import { useInboxBadgeCount } from "./useInboxBadgeCount";
import { queryClient } from "../api/queryClient";
import * as setupModule from "../notifications/setup";
import { resetPushRefreshWindows } from "../notifications/pushRefresh";

/*
 * A new incident that pages a responder arrives as a push. With the app open,
 * the tab bar's badge counted it only at its next timer - up to two minutes
 * later now that the timer asks less often. The push itself refreshes the
 * badge's counts for its project, at once.
 */

const mockFetchIncidents: jest.Mock = jest.fn();
const mockFetchAlerts: jest.Mock = jest.fn();
const mockFetchIncidentStates: jest.Mock = jest.fn();
const mockFetchAlertStates: jest.Mock = jest.fn();

jest.mock("../api/pushDevice", () => {
  return {
    registerPushDevice: jest.fn(async () => {
      return undefined;
    }),
    unregisterPushDevice: jest.fn(),
    setCriticalAlertsEnabledOnServer: jest.fn(),
  };
});

// Signed out, so nothing registers: this is about what a push refreshes.
jest.mock("./useAuth", () => {
  return {
    useAuth: () => {
      return { isAuthenticated: false };
    },
  };
});

jest.mock("./useProject", () => {
  return {
    useProject: () => {
      return { projectList: [] };
    },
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

// The app with its tab bar's badge, listening for pushes as the app does.
function AppWithBadge(): React.JSX.Element {
  usePushNotifications(null);
  const count: number = useInboxBadgeCount();
  return <Text testID="badge-count">{String(count)}</Text>;
}

function badge(): string {
  return screen.getByTestId("badge-count").props.children as string;
}

function lastListener(listenerAdder: unknown): (event: unknown) => void {
  const calls: Array<Array<unknown>> = (listenerAdder as jest.Mock).mock.calls;
  expect(calls.length).toBeGreaterThan(0);
  return calls[calls.length - 1]![0] as (event: unknown) => void;
}

function notificationAbout(data: Record<string, unknown>): unknown {
  return { request: { identifier: "push-1", content: { data: data } } };
}

async function renderApp(): Promise<void> {
  await render(
    <QueryClientProvider client={queryClient}>
      <AppWithBadge />
    </QueryClientProvider>,
  );

  await waitFor(() => {
    expect(badge()).toBe("7");
  });
  expect(mockFetchIncidents).toHaveBeenCalledTimes(1);
  expect(mockFetchAlerts).toHaveBeenCalledTimes(1);
}

beforeEach(() => {
  resetPushRefreshWindows();
  mockFetchIncidents.mockResolvedValue({ data: [], count: 3 });
  mockFetchAlerts.mockResolvedValue({ data: [], count: 4 });
  mockFetchIncidentStates.mockResolvedValue([]);
  mockFetchAlertStates.mockResolvedValue([]);
  jest
    .spyOn(setupModule, "setupNotificationChannels")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(setupModule, "setupNotificationCategories")
    .mockResolvedValue(undefined as never);
});

afterEach(() => {
  resetPushRefreshWindows();
  queryClient.clear();
});

describe("A push that arrives with the app open", () => {
  test("a new incident is counted at once, without waiting for the badge's timer", async () => {
    await renderApp();

    mockFetchIncidents.mockResolvedValue({ data: [], count: 4 });
    await act(async (): Promise<void> => {
      lastListener(Notifications.addNotificationReceivedListener)(
        notificationAbout({
          type: "incident-created",
          entityType: "incident",
          entityId: "inc-9",
          projectId: "proj-1",
        }),
      );
    });

    await waitFor(() => {
      expect(badge()).toBe("8");
    });
    expect(mockFetchIncidents).toHaveBeenCalledTimes(2);
    // An incident leaves the alert count alone.
    expect(mockFetchAlerts).toHaveBeenCalledTimes(1);
  });

  test("an alert in another project leaves this project's counts alone", async () => {
    await renderApp();

    await act(async (): Promise<void> => {
      lastListener(Notifications.addNotificationReceivedListener)(
        notificationAbout({
          type: "alert-created",
          entityType: "alert",
          entityId: "alert-9",
          projectId: "proj-2",
        }),
      );
    });

    expect(mockFetchIncidents).toHaveBeenCalledTimes(1);
    expect(mockFetchAlerts).toHaveBeenCalledTimes(1);
    expect(badge()).toBe("7");
  });
});

describe("A tap on a push that arrived while the app was away", () => {
  test("counts what it is about, as the app opens", async () => {
    await renderApp();

    mockFetchAlerts.mockResolvedValue({ data: [], count: 5 });
    await act(async (): Promise<void> => {
      lastListener(Notifications.addNotificationResponseReceivedListener)({
        actionIdentifier: "expo.modules.notifications.actions.DEFAULT",
        notification: notificationAbout({
          type: "alert-created",
          entityType: "alert",
          entityId: "alert-9",
          projectId: "proj-1",
        }),
      });
    });

    await waitFor(() => {
      expect(badge()).toBe("8");
    });
    expect(mockFetchAlerts).toHaveBeenCalledTimes(2);
    expect(mockFetchIncidents).toHaveBeenCalledTimes(1);
  });
});
