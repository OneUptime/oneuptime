import React from "react";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react-native";
import SettingsScreen from "./SettingsScreen";
import type { CriticalAlertsState } from "../hooks/useCriticalAlerts";
import * as PageAlarm from "../notifications/pageAlarm";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * The Ring Until Answered switch under the alarm sound: offered while
 * critical alerts are on, on a phone that has the choice, and showing what
 * the phone holds.
 */

const mockCriticalAlertsState: { current: CriticalAlertsState } = {
  current: {} as CriticalAlertsState,
};

jest.mock("../hooks/useCriticalAlerts", () => {
  return {
    useCriticalAlerts: () => {
      return mockCriticalAlertsState.current;
    },
  };
});

jest.mock("../hooks/useOnCallCalendarFeedAvailability", () => {
  return {
    useOnCallCalendarFeedAvailability: () => {
      return { isAvailable: false, isChecking: false };
    },
  };
});

jest.mock("../hooks/useAuth", () => {
  return {
    useAuth: () => {
      return { logout: jest.fn() };
    },
  };
});

jest.mock("../hooks/useBiometric", () => {
  return {
    useBiometric: () => {
      return {
        isAvailable: false,
        isEnabled: false,
        biometricType: "Biometrics",
        authenticate: jest.fn(),
        setEnabled: jest.fn(),
      };
    },
  };
});

jest.mock("../hooks/useHaptics", () => {
  return {
    useHaptics: () => {
      return {
        successFeedback: jest.fn(),
        errorFeedback: jest.fn(),
        lightImpact: jest.fn(),
        mediumImpact: jest.fn(),
        selectionFeedback: jest.fn(),
      };
    },
  };
});

jest.mock("../storage/serverUrl", () => {
  return {
    getServerUrl: async () => {
      return "https://oneuptime.com";
    },
  };
});

jest.mock("@react-navigation/native", () => {
  return {
    useNavigation: () => {
      return { navigate: jest.fn() };
    },
    useFocusEffect: jest.fn(),
  };
});

function stateWith(
  overrides: Partial<CriticalAlertsState> = {},
): CriticalAlertsState {
  return {
    isSupported: true,
    isPermissionGranted: true,
    isEnabled: true,
    isBusy: false,
    error: "",
    statusMessage: "On-call pages will play a sound even when silenced.",
    phoneNotice: null,
    openPhoneSettings: jest.fn(async () => {
      return undefined;
    }) as unknown as CriticalAlertsState["openPhoneSettings"],
    setEnabled: jest.fn(async () => {
      return undefined;
    }) as unknown as (enabled: boolean) => Promise<void>,
    refresh: jest.fn(async () => {
      return undefined;
    }) as unknown as () => Promise<void>,
    ...overrides,
  };
}

const ROW: string = "settings-row-ring-until-answered";

let save: jest.SpyInstance;

function phoneHolds(isOn: boolean | null): void {
  jest.spyOn(PageAlarm, "readRingsUntilAnswered").mockResolvedValue(isOn);
}

// React Native's switch says it as `on` on Android and as `value` on iOS.
function switchIsOn(): unknown {
  const { on, value }: Record<string, unknown> = screen.getByLabelText(
    "Ring Until Answered",
  ).props;

  return on ?? value;
}

beforeEach(() => {
  mockCriticalAlertsState.current = stateWith();
  save = jest
    .spyOn(PageAlarm, "saveRingsUntilAnswered")
    .mockResolvedValue(undefined);
  phoneHolds(false);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the Ring Until Answered switch", () => {
  test("says what it does, how it ends, and when it gives up", async () => {
    await render(<SettingsScreen />);

    await waitFor(() => {
      expect(screen.getByTestId(ROW)).toBeTruthy();
    });
    expect(screen.getByText("Ring Until Answered")).toBeTruthy();
    expect(
      screen.getByText(
        "A page keeps ringing until you open or dismiss it, for up to 10 minutes.",
      ),
    ).toBeTruthy();
    expect(switchIsOn()).toBe(false);
  });

  test("shows a choice made before", async () => {
    phoneHolds(true);

    await render(<SettingsScreen />);

    await waitFor(() => {
      expect(switchIsOn()).toBe(true);
    });
  });

  test("is not offered on a phone that has no such choice", async () => {
    phoneHolds(null);

    await render(<SettingsScreen />);

    await waitFor(() => {
      expect(screen.getByTestId("settings-row-alarm-sound")).toBeTruthy();
    });
    expect(screen.queryByTestId(ROW)).toBeNull();
  });

  test.each<[string, Partial<CriticalAlertsState>]>([
    ["are off", { isEnabled: false }],
    ["are not supported", { isSupported: false }],
  ])(
    "is not offered while critical alerts %s",
    async (_state: string, overrides: Partial<CriticalAlertsState>) => {
      mockCriticalAlertsState.current = stateWith(overrides);

      await render(<SettingsScreen />);

      await waitFor(() => {
        expect(screen.getByText("Sign Out")).toBeTruthy();
      });
      expect(screen.queryByTestId(ROW)).toBeNull();
    },
  );

  test("is turned on and off by the switch", async () => {
    await render(<SettingsScreen />);
    await waitFor(() => {
      expect(switchIsOn()).toBe(false);
    });

    await act(async () => {
      fireEvent(
        screen.getByLabelText("Ring Until Answered"),
        "valueChange",
        true,
      );
    });
    expect(save).toHaveBeenLastCalledWith(true);
    expect(switchIsOn()).toBe(true);

    await act(async () => {
      fireEvent(
        screen.getByLabelText("Ring Until Answered"),
        "valueChange",
        false,
      );
    });
    expect(save).toHaveBeenLastCalledWith(false);
    expect(switchIsOn()).toBe(false);
  });

  test("is turned on by a tap anywhere on its row", async () => {
    await render(<SettingsScreen />);
    await waitFor(() => {
      expect(screen.getByTestId(ROW)).toBeTruthy();
    });

    await act(async () => {
      fireEvent.press(screen.getByTestId(ROW));
    });

    expect(save).toHaveBeenCalledWith(true);
  });
});
