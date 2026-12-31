import React from "react";
import {
  render,
  screen,
  fireEvent,
  waitFor,
  within,
} from "@testing-library/react-native";
import SettingsScreen from "./SettingsScreen";
import type { CriticalAlertsState } from "../hooks/useCriticalAlerts";
import { Platform, StyleSheet } from "react-native";
import {
  ANDROID_CRITICAL_ALERTS_OFF_IN_SETTINGS,
  ANDROID_HELD_BACK_NOTICES,
  IOS_CRITICAL_ALERTS_NOT_OFFERED,
  IOS_CRITICAL_ALERTS_OFF_IN_SETTINGS,
  IOS_NOTIFICATIONS_OFF_IN_SETTINGS,
  type CriticalAlertsPhoneNotice,
} from "../notifications/criticalAlerts";
import { PageHeldBackBy } from "../notifications/pageAlarm";
import { lightColors } from "../theme";
import { touchTarget } from "../theme/tokens";
import { describe, expect, test, beforeEach, afterEach } from "@jest/globals";

/*
 * The settings screen is where a responder decides to be woken. Two things
 * about it are worth a test rather than a glance:
 *
 *   - the switch must not be OFFERED where the OS cannot honour it. A toggle
 *     that flips and does nothing is worse than no toggle, because the
 *     responder walks away believing they are covered.
 *   - the error text must be SHOWN. On Android it is not a failure message at
 *     all - it is the instruction that tells the responder they still have to
 *     grant Do Not Disturb access. Hiding it strands them on a switch that
 *     will not stay on with no explanation anywhere.
 *
 * The hook itself is covered in useCriticalAlerts.test.tsx; here it is a
 * stand-in whose state each test sets, so the screen's rendering decisions can
 * be driven directly. The `mock` prefix is what lets jest.mock's factory reach
 * it despite hoisting.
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
      return { isAvailable: true, isChecking: false };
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

/*
 * The screen's focus effect, kept so a test can show Settings again: React
 * Navigation runs it each time the screen comes into focus.
 */
const mockFocusEffect: { current: (() => void) | null } = { current: null };

jest.mock("@react-navigation/native", () => {
  return {
    useNavigation: () => {
      return { navigate: jest.fn() };
    },
    useFocusEffect: (effect: () => void) => {
      mockFocusEffect.current = effect;
    },
  };
});

function stateWith(
  overrides: Partial<CriticalAlertsState> = {},
): CriticalAlertsState {
  return {
    isSupported: true,
    isPermissionGranted: true,
    isEnabled: false,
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

const PROJECT_PLATFORM: string = Platform.OS;

afterEach(() => {
  (Platform as unknown as { OS: string }).OS = PROJECT_PLATFORM;
});

describe("The critical alerts setting is offered where it can work", () => {
  beforeEach(() => {
    mockCriticalAlertsState.current = stateWith();
  });

  test("the row is shown on a supported device", async () => {
    await render(<SettingsScreen />);

    await waitFor(() => {
      expect(screen.getByText("Critical On-Call Alerts")).toBeTruthy();
    });
  });

  /*
   * The scope matters. A responder who thinks every OneUptime notification
   * will now ring through Do Not Disturb turns the whole app's notifications
   * off instead. And so does the promise: a Samsung phone on Mute plays no
   * notification at all (#21022), so Android's row does not say "silent mode".
   */
  test.each<["ios" | "android", string, string]>([
    [
      "ios",
      "Only urgent on-call notifications override silent mode or Do Not Disturb.",
      "Allow urgent on-call notifications to override silent mode.",
    ],
    [
      "android",
      "Urgent on-call pages ring as an alarm, even in Do Not Disturb.",
      "Let urgent on-call pages ring as an alarm.",
    ],
  ])(
    "on %s it says which pages ring, and through what",
    async (os: "ios" | "android", subtitle: string, hint: string) => {
      (Platform as unknown as { OS: string }).OS = os;

      await render(<SettingsScreen />);

      await waitFor(() => {
        expect(screen.getByText(subtitle)).toBeTruthy();
      });
      expect(
        (
          screen.getByLabelText("Critical On-Call Alerts").props as {
            accessibilityHint?: string;
          }
        ).accessibilityHint,
      ).toBe(hint);
    },
  );

  test("the row sits under a Notifications heading", async () => {
    await render(<SettingsScreen />);

    await waitFor(() => {
      expect(screen.getByText("Notifications")).toBeTruthy();
    });
  });
});

describe("The setting is hidden where the OS cannot honour it", () => {
  beforeEach(() => {
    mockCriticalAlertsState.current = stateWith({ isSupported: false });
  });

  test("no row is rendered on an unsupported device", async () => {
    await render(<SettingsScreen />);

    await waitFor(() => {
      expect(screen.queryByText("Critical On-Call Alerts")).toBeNull();
    });
  });

  test("the Notifications section keeps only the push row", async () => {
    /*
     * The section used to hold this switch alone, and went with it. It holds
     * the push permission row as well now (Settings diagnostics, #12021), so
     * it stays: without the switch, and without the alarm sound that only
     * the switch's alerts play.
     */
    await render(<SettingsScreen />);

    const section: ReturnType<typeof screen.getByTestId> =
      await screen.findByTestId("settings-section-notifications");
    expect(within(section).getByText("Push Notifications")).toBeTruthy();
    expect(within(section).queryByText("Critical On-Call Alerts")).toBeNull();
    expect(within(section).queryByText("Alarm Sound")).toBeNull();
  });
});

describe("What the responder is told", () => {
  test("an error is shown verbatim, because it is the instruction", async () => {
    mockCriticalAlertsState.current = stateWith({
      error:
        "Android has not granted Do Not Disturb access to this app. Allow it in Settings.",
    });

    await render(<SettingsScreen />);

    await waitFor(() => {
      expect(
        screen.getByText(/Do Not Disturb access to this app/i),
      ).toBeTruthy();
    });
  });

  test("the confirmation is shown once the setting is actually on", async () => {
    mockCriticalAlertsState.current = stateWith({
      isEnabled: true,
      statusMessage: "On-call pages will play a sound even when silenced.",
    });

    await render(<SettingsScreen />);

    await waitFor(() => {
      expect(screen.getByText(/play a sound even when silenced/i)).toBeTruthy();
    });
  });

  test("no confirmation is shown while the setting is off", async () => {
    mockCriticalAlertsState.current = stateWith({
      isEnabled: false,
      statusMessage: "On-call pages will play a sound even when silenced.",
    });

    await render(<SettingsScreen />);

    await waitFor(() => {
      expect(screen.queryByText(/play a sound even when silenced/i)).toBeNull();
    });
  });

  test("an error takes precedence over the confirmation", async () => {
    mockCriticalAlertsState.current = stateWith({
      isEnabled: true,
      error: "Could not save this setting.",
      statusMessage: "On-call pages will play a sound even when silenced.",
    });

    await render(<SettingsScreen />);

    await waitFor(() => {
      expect(screen.getByText("Could not save this setting.")).toBeTruthy();
      expect(screen.queryByText(/play a sound even when silenced/i)).toBeNull();
    });
  });
});

/*
 * The maintainer's screenshot: Critical On-Call Alerts read off on a phone
 * whose critical alerts had been switched off in iOS Settings, with no
 * reason anywhere. A footnote under the switch says why, what pages do
 * meanwhile, and opens the place to turn them back on.
 */
type HostElement = ReturnType<typeof screen.getByTestId>;

describe("Turned off in the phone's settings", () => {
  test("the footnote says why the switch reads off, under it", async () => {
    mockCriticalAlertsState.current = stateWith({
      isEnabled: false,
      phoneNotice: IOS_CRITICAL_ALERTS_OFF_IN_SETTINGS,
    });

    await render(<SettingsScreen />);

    const footnote: HostElement = await screen.findByTestId(
      "settings-critical-alerts-phone-notice",
    );

    // One sentence to a screen reader: the lead, then what to do.
    expect(
      within(footnote).getByText(
        `${IOS_CRITICAL_ALERTS_OFF_IN_SETTINGS.title} ${IOS_CRITICAL_ALERTS_OFF_IN_SETTINGS.message}`,
      ),
    ).toBeTruthy();
    expect(
      within(footnote).getByRole("button", { name: "Open iOS Settings" }),
    ).toBeTruthy();
  });

  /*
   * What turned the switch off is what the responder looks for when their
   * own choice reads off: it comes first, in bold, in the footnote's tone.
   */
  test("it leads with what turned it off, in bold", async () => {
    mockCriticalAlertsState.current = stateWith({
      phoneNotice: IOS_CRITICAL_ALERTS_OFF_IN_SETTINGS,
    });

    await render(<SettingsScreen />);

    const lead: HostElement = await screen.findByTestId(
      "settings-critical-alerts-phone-notice-title",
    );

    expect(lead).toHaveTextContent("Off in iOS Settings.", { exact: false });
    expect(StyleSheet.flatten(lead.props.style)).toMatchObject({
      fontWeight: "700",
      color: lightColors.statusWarning,
    });
  });

  /*
   * Notifications off for the app is worse than critical alerts off: pages
   * do not come at all. Said in red, with the error's icon - amber is for
   * pages that still come, as ordinary notifications.
   */
  test("notifications off for the app is said in red", async () => {
    mockCriticalAlertsState.current = stateWith({
      phoneNotice: IOS_NOTIFICATIONS_OFF_IN_SETTINGS,
    });

    await render(<SettingsScreen />);

    const lead: HostElement = await screen.findByTestId(
      "settings-critical-alerts-phone-notice-title",
    );

    expect(lead).toHaveTextContent("Notifications are off in iOS Settings.", {
      exact: false,
    });
    expect(StyleSheet.flatten(lead.props.style)).toMatchObject({
      color: lightColors.statusError,
    });
    expect(
      screen.getByText(
        `${IOS_NOTIFICATIONS_OFF_IN_SETTINGS.title} ${IOS_NOTIFICATIONS_OFF_IN_SETTINGS.message}`,
      ),
    ).toBeTruthy();
    expect(
      within(
        screen.getByTestId("settings-critical-alerts-phone-notice"),
      ).getByRole("button", { name: "Open iOS Settings" }),
    ).toBeTruthy();
  });

  test("its button opens the phone's settings, and is as tall to tap as a banner's", async () => {
    const openPhoneSettings: jest.Mock = jest.fn(async () => {
      return undefined;
    });
    mockCriticalAlertsState.current = stateWith({
      phoneNotice: IOS_CRITICAL_ALERTS_OFF_IN_SETTINGS,
      openPhoneSettings:
        openPhoneSettings as unknown as CriticalAlertsState["openPhoneSettings"],
    });

    await render(<SettingsScreen />);

    const button: HostElement = await screen.findByRole("button", {
      name: "Open iOS Settings",
    });

    expect(
      StyleSheet.flatten(
        typeof button.props.style === "function"
          ? button.props.style({ pressed: false })
          : button.props.style,
      ),
    ).toMatchObject({ minHeight: touchTarget - 12 });

    fireEvent.press(button);

    expect(openPhoneSettings).toHaveBeenCalledTimes(1);
  });

  test("on Android, the button names Do Not Disturb access", async () => {
    mockCriticalAlertsState.current = stateWith({
      phoneNotice: ANDROID_CRITICAL_ALERTS_OFF_IN_SETTINGS,
    });

    await render(<SettingsScreen />);

    expect(
      await screen.findByRole("button", {
        name: "Open Do Not Disturb access",
      }),
    ).toBeTruthy();
    expect(
      screen.getByText(
        `${ANDROID_CRITICAL_ALERTS_OFF_IN_SETTINGS.title} ${ANDROID_CRITICAL_ALERTS_OFF_IN_SETTINGS.message}`,
      ),
    ).toBeTruthy();
  });

  /*
   * #21022: critical alerts on, access granted, and the phone on Mute. The
   * switch is right to read on - the next page rings once the phone is off
   * Mute - so the footnote is what keeps the screen from promising a sound.
   */
  test("on, with something else keeping pages silent: the switch reads on, and the footnote says what, instead of the promise", async () => {
    const notice: CriticalAlertsPhoneNotice =
      ANDROID_HELD_BACK_NOTICES[PageHeldBackBy.SamsungMute];
    mockCriticalAlertsState.current = stateWith({
      isEnabled: true,
      statusMessage: "On-call pages will play a sound even when silenced.",
      phoneNotice: notice,
    });

    await render(<SettingsScreen />);

    const footnote: HostElement = await screen.findByTestId(
      "settings-critical-alerts-phone-notice",
    );

    expect(
      within(footnote).getByText(`${notice.title} ${notice.message}`),
    ).toBeTruthy();
    expect(
      within(footnote).getByRole("button", { name: "Open Sound Settings" }),
    ).toBeTruthy();
    expect(
      (
        screen.getByLabelText("Critical On-Call Alerts").props as {
          value?: boolean;
        }
      ).value,
    ).toBe(true);
    expect(screen.queryByText(/play a sound even when silenced/i)).toBeNull();
  });

  test("an app the App Store has to update gets the words and no button", async () => {
    mockCriticalAlertsState.current = stateWith({
      phoneNotice: IOS_CRITICAL_ALERTS_NOT_OFFERED,
    });

    await render(<SettingsScreen />);

    const footnote: HostElement = await screen.findByTestId(
      "settings-critical-alerts-phone-notice",
    );

    expect(
      within(footnote).getByText(
        `${IOS_CRITICAL_ALERTS_NOT_OFFERED.title} ${IOS_CRITICAL_ALERTS_NOT_OFFERED.message}`,
      ),
    ).toBeTruthy();
    expect(within(footnote).queryByRole("button")).toBeNull();
  });

  test("an error the responder caused comes first", async () => {
    mockCriticalAlertsState.current = stateWith({
      error: "Could not save this setting.",
      phoneNotice: IOS_CRITICAL_ALERTS_OFF_IN_SETTINGS,
    });

    await render(<SettingsScreen />);

    await waitFor(() => {
      expect(screen.getByText("Could not save this setting.")).toBeTruthy();
    });
    expect(
      screen.queryByTestId("settings-critical-alerts-phone-notice"),
    ).toBeNull();
  });

  test("nothing is said while the phone's settings allow it", async () => {
    mockCriticalAlertsState.current = stateWith({
      isEnabled: true,
      phoneNotice: null,
    });

    await render(<SettingsScreen />);

    await waitFor(() => {
      expect(screen.getByText(/play a sound even when silenced/i)).toBeTruthy();
    });
    expect(
      screen.queryByTestId("settings-critical-alerts-phone-notice"),
    ).toBeNull();
  });
});

describe("Toggling the switch", () => {
  test("asks the hook to turn the setting on", async () => {
    const setEnabled: jest.Mock = jest.fn(async () => {
      return undefined;
    });

    mockCriticalAlertsState.current = stateWith({
      setEnabled: setEnabled as unknown as (enabled: boolean) => Promise<void>,
    });

    await render(<SettingsScreen />);

    const toggle: unknown = await waitFor(() => {
      return screen.getByRole("switch");
    });

    fireEvent(toggle as never, "valueChange", true);

    await waitFor(() => {
      expect(setEnabled).toHaveBeenCalledWith(true);
    });
  });

  test("the switch is disabled while a change is in flight", async () => {
    mockCriticalAlertsState.current = stateWith({ isBusy: true });

    await render(<SettingsScreen />);

    const toggle: { props: { disabled?: boolean } } = (await waitFor(() => {
      return screen.getByRole("switch");
    })) as unknown as { props: { disabled?: boolean } };

    expect(toggle.props.disabled).toBe(true);
  });
});

/*
 * Get Ready for On-Call and Alarm sound open over Settings, which stays
 * mounted under them, and either can change what critical alerts do (#9461):
 * shown again, Settings reads the switch again, so it never says off for a
 * setting just turned on above it.
 */
describe("Shown again after a screen above it", () => {
  beforeEach(() => {
    mockFocusEffect.current = null;
    mockCriticalAlertsState.current = stateWith();
  });

  test("its first showing reads nothing twice: the hook read it as it mounted", async () => {
    await render(<SettingsScreen />);

    mockFocusEffect.current?.();

    expect(mockCriticalAlertsState.current.refresh).not.toHaveBeenCalled();
  });

  test("shown again, it reads critical alerts again", async () => {
    await render(<SettingsScreen />);

    // Settings opens; then Get Ready for On-Call over it, and back.
    mockFocusEffect.current?.();
    mockFocusEffect.current?.();

    expect(mockCriticalAlertsState.current.refresh).toHaveBeenCalledTimes(1);
  });

  test("a read that fails leaves the switch as it was", async () => {
    mockCriticalAlertsState.current = stateWith({
      isEnabled: true,
      refresh: jest.fn(async () => {
        throw new Error("The phone's settings could not be read.");
      }) as unknown as () => Promise<void>,
    });

    await render(<SettingsScreen />);

    mockFocusEffect.current?.();
    mockFocusEffect.current?.();

    const toggle: { props: { value?: boolean } } = (await waitFor(() => {
      return screen.getByRole("switch");
    })) as unknown as { props: { value?: boolean } };

    expect(mockCriticalAlertsState.current.refresh).toHaveBeenCalledTimes(1);
    expect(toggle.props.value).toBe(true);
  });
});
