import AsyncStorage from "@react-native-async-storage/async-storage";
import * as Notifications from "expo-notifications";
import { AppState } from "react-native";
import { act, renderHook, waitFor } from "@testing-library/react-native";
import { afterEach, beforeEach, expect, test } from "@jest/globals";
import {
  requestPushRegistration,
  usePushNotifications,
} from "./usePushNotifications";
import * as pushDeviceApi from "../api/pushDevice";
import * as UnifiedPush from "../notifications/unifiedPush";

/*
 * WHO SAYS NO IS NOT ASKED AGAIN (#22236). The app tries three times for a
 * push token when it starts, and pulling Home down to refresh loads the
 * projects again, which registers again. Each asked for notifications anew:
 * somebody who had just refused them saw the question again five seconds later.
 */

jest.mock("../api/pushDevice", () => {
  return {
    registerPushDevice: jest.fn(async () => {
      return undefined;
    }),
    unregisterPushDevice: jest.fn(),
    setCriticalAlertsEnabledOnServer: jest.fn(),
  };
});

jest.mock("./useAuth", () => {
  return {
    useAuth: () => {
      return { isAuthenticated: true };
    },
  };
});

let mockProjects: Array<{ _id: string }>;

jest.mock("./useProject", () => {
  return {
    useProject: () => {
      return { projectList: mockProjects };
    },
  };
});

function mocked(method: unknown): jest.Mock {
  return method as jest.Mock;
}

const look: jest.Mock = mocked(Notifications.getPermissionsAsync);
const ask: jest.Mock = mocked(Notifications.requestPermissionsAsync);

type App = Awaited<ReturnType<typeof renderHook>>;

async function openTheApp(): Promise<App> {
  return await renderHook(() => {
    return usePushNotifications(null);
  });
}

// Home pulled down to refresh: the same projects, loaded again.
async function pullToRefresh(app: App): Promise<void> {
  mockProjects = [...mockProjects];
  await app.rerender(undefined);
}

beforeEach(async () => {
  await AsyncStorage.clear();
  mockProjects = [{ _id: "project-1" }];
  mocked(pushDeviceApi.registerPushDevice).mockClear();

  look.mockReset().mockResolvedValue({ status: "undetermined" });
  ask.mockReset().mockResolvedValue({ status: "denied" });

  jest
    .spyOn(AppState, "addEventListener")
    .mockReturnValue({ remove: jest.fn() } as never);

  // The five seconds between two tries are over at once.
  const wait: typeof setTimeout = global.setTimeout;
  jest.spyOn(global, "setTimeout").mockImplementation(((
    callback: () => void,
  ) => {
    return wait(callback, 0);
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  look.mockReset().mockResolvedValue({ status: "granted" });
  ask.mockReset().mockResolvedValue({ status: "granted" });
});

test("somebody who refuses notifications is asked once, however often the app tries", async () => {
  const app: App = await openTheApp();
  await waitFor(() => {
    expect(look).toHaveBeenCalledTimes(3);
  });
  expect(ask).toHaveBeenCalledTimes(1);

  await pullToRefresh(app);
  await waitFor(() => {
    expect(look).toHaveBeenCalledTimes(6);
  });
  expect(ask).toHaveBeenCalledTimes(1);
  expect(pushDeviceApi.registerPushDevice).not.toHaveBeenCalled();
});

test("notifications allowed in the phone's settings meanwhile are found without a question", async () => {
  await openTheApp();
  await waitFor(() => {
    expect(look).toHaveBeenCalledTimes(1);
  });
  look.mockResolvedValue({ status: "granted" });

  await waitFor(() => {
    expect(pushDeviceApi.registerPushDevice).toHaveBeenCalledTimes(1);
  });
  expect(ask).toHaveBeenCalledTimes(1);
});

// The question as it stands on the screen, until the test answers it.
function questionOnTheScreen(): (answer: { status: string }) => void {
  let answer: (answer: { status: string }) => void = (): void => {
    return undefined;
  };
  ask.mockReturnValueOnce(
    new Promise<{ status: string }>(
      (resolve: (answer: { status: string }) => void): void => {
        answer = resolve;
      },
    ),
  );
  return answer;
}

test("projects that load while the question is on the screen bring no second one", async () => {
  const answer: (answer: { status: string }) => void = questionOnTheScreen();
  const app: App = await openTheApp();
  await waitFor(() => {
    expect(ask).toHaveBeenCalledTimes(1);
  });

  await pullToRefresh(app);
  await waitFor(() => {
    expect(look).toHaveBeenCalledTimes(4);
  });
  await act(async () => {
    answer({ status: "denied" });
  });
  expect(ask).toHaveBeenCalledTimes(1);
});

test("Allow notifications asks again", async () => {
  await openTheApp();
  await waitFor(() => {
    expect(look).toHaveBeenCalledTimes(3);
  });

  ask.mockResolvedValue({ status: "granted" });
  await act(async () => {
    requestPushRegistration();
  });

  await waitFor(() => {
    expect(pushDeviceApi.registerPushDevice).toHaveBeenCalledTimes(1);
  });
  expect(ask).toHaveBeenCalledTimes(2);
});

test("which push app to use is asked once too", async () => {
  look.mockResolvedValue({ status: "granted" });
  jest.spyOn(UnifiedPush, "usesUnifiedPush").mockResolvedValue(true);
  const choose: jest.SpyInstance = jest
    .spyOn(UnifiedPush, "registerUnifiedPush")
    .mockResolvedValue(null);

  const app: App = await openTheApp();
  await waitFor(() => {
    expect(choose).toHaveBeenCalledTimes(3);
  });
  await pullToRefresh(app);
  await waitFor(() => {
    expect(choose).toHaveBeenCalledTimes(6);
  });

  expect(choose.mock.calls).toEqual([
    [true],
    [false],
    [false],
    [false],
    [false],
    [false],
  ]);
});
