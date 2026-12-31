import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React, { ReactElement, ReactNode } from "react";
import { I18nextProvider } from "react-i18next";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * ADMIN DASHBOARD > SETTINGS > MONITOR THIS ONEUPTIME (#12833).
 *
 * One switch, saved the moment it is flipped, without a question: on sets
 * up a project that watches this OneUptime - its key, a dashboard and the
 * alerts to start from - and says so in a toast. Under it, what it made,
 * each a link into the project, and which of OneUptime's services have sent
 * to it. What stops it working is said only while it applies. Beside it,
 * the heartbeat to someone outside, which it recommends.
 *
 * The real page is rendered with the Admin Dashboard's English locale; only
 * its two routes (SelfMonitoringApi), the page chrome and the side menu are
 * stand-ins.
 */

const mockFetch: MockFunction = getJestMockFunction();
const mockPostSwitched: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/SelfMonitoring/SelfMonitoringApi",
  () => {
    return {
      __esModule: true,
      fetchSelfMonitoring: (...args: Array<unknown>): unknown => {
        return mockFetch(...args);
      },
      postSelfMonitoringSwitched: (...args: Array<unknown>): unknown => {
        return mockPostSwitched(...args);
      },
    };
  },
);

interface MockPageProps {
  title?: string | undefined;
  breadcrumbLinks?: Array<{ title: string; to: { toString: () => string } }>;
  children?: ReactNode | undefined;
}

const mockPageRenders: Array<MockPageProps> = [];

jest.mock("../../../UI/Components/Page/Page", () => {
  return {
    __esModule: true,
    default: (props: MockPageProps): ReactElement => {
      mockPageRenders.push(props);
      return <main data-testid="admin-page">{props.children}</main>;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/SideMenu",
  () => {
    return {
      __esModule: true,
      default: (): null => {
        return null;
      },
    };
  },
);

import SettingsSelfMonitoring from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/SelfMonitoring/Index";
import {
  SELF_MONITORING_CHANGED_TEST_ID,
  SELF_MONITORING_ENVIRONMENT_TEST_ID,
  SELF_MONITORING_GUIDE,
  SELF_MONITORING_HEARTBEAT_TEST_ID,
  SELF_MONITORING_INGESTION_STOPPED_TEST_ID,
  SELF_MONITORING_KEY_UNUSABLE_TEST_ID,
  SELF_MONITORING_MADE_TEST_ID,
  SELF_MONITORING_ON_CLOUD_TEST_ID,
  SELF_MONITORING_SERVICES_TEST_ID,
  SELF_MONITORING_SWITCH_TEST_ID,
  SelfMonitoringCopy,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/SelfMonitoring/SelfMonitoringCopy";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import { SelfMonitoringStatus } from "../../../Types/SelfMonitoring/SelfMonitoring";
import Toast from "../../../UI/Utils/Toast";

const ADMIN_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "AdminDashboard",
  "src",
);

const ENGLISH: Record<string, unknown> = JSON.parse(
  fs.readFileSync(path.join(ADMIN_SRC, "Locales", "en.json"), "utf8"),
) as Record<string, unknown>;

const PROJECT_ID: string = "8a9b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const DASHBOARD_ID: string = "1b2c3d4e-5f6a-4b7c-8d9e-0f1a2b3c4d5e";

const off: SelfMonitoringStatus = {
  isAvailable: true,
  enabled: false,
  changedAt: null,
  changedBy: null,
  project: null,
  dashboard: null,
  monitors: [],
  ingestionKey: null,
  isIngestionKeyUsable: false,
  services: [],
  isEnvironmentEndpointSet: false,
  isTelemetryIngestionDisabled: false,
  heartbeat: {
    host: null,
    lastSentAt: null,
    lastAnswered: null,
    lastStatusCode: null,
  },
};

const on: (extra?: Partial<SelfMonitoringStatus>) => SelfMonitoringStatus = (
  extra?: Partial<SelfMonitoringStatus>,
): SelfMonitoringStatus => {
  return {
    ...off,
    enabled: true,
    changedAt: "2026-12-04T10:00:00.000Z",
    changedBy: "Ada Admin",
    project: { id: PROJECT_ID, name: "OneUptime (this instance)" },
    dashboard: { id: DASHBOARD_ID, name: "OneUptime" },
    monitors: [
      { id: "m1", name: "OneUptimeServerErrors" },
      { id: "m2", name: "OneUptimeCronFailing" },
    ],
    ingestionKey: { id: "k1", name: "OneUptime (this instance)" },
    isIngestionKeyUsable: true,
    ...extra,
  };
};

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

async function renderPage(): Promise<void> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: ENGLISH } },
    interpolation: { escapeValue: false },
    keySeparator: ".",
  });

  render(
    <I18nextProvider i18n={instance}>
      <SettingsSelfMonitoring />
    </I18nextProvider>,
  );

  await flush();
}

let toasts: Array<string>;

beforeEach(() => {
  mockFetch.mockReset();
  mockPostSwitched.mockReset();
  mockPageRenders.length = 0;
  toasts = [];

  jest.spyOn(Toast, "success").mockImplementation((title: string): string => {
    toasts.push(title);
    return "toast";
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the page", () => {
  test("lives at /admin/settings/monitor-this-oneuptime, with a trail to it", async () => {
    mockFetch.mockResolvedValue(off);
    await renderPage();

    expect(RouteMap[PageMap.SETTINGS_SELF_MONITORING]?.toString()).toBe(
      "/admin/settings/monitor-this-oneuptime",
    );

    const trail: Array<string> = (
      mockPageRenders[mockPageRenders.length - 1]?.breadcrumbLinks || []
    ).map((link: { title: string }): string => {
      return link.title;
    });

    expect(trail).toEqual([
      "Admin Dashboard",
      "Settings",
      "Monitor This OneUptime",
    ]);
  });

  test("a read that fails says so", async () => {
    mockFetch.mockRejectedValue(
      new Error("Master admins only: sign in again."),
    );
    await renderPage();

    expect(
      screen.getByText("Master admins only: sign in again."),
    ).toBeInTheDocument();
    expect(screen.queryByTestId(SELF_MONITORING_SWITCH_TEST_ID)).toBeNull();
  });

  test("on OneUptime Cloud, says it is for a self-hosted OneUptime, with no switch", async () => {
    mockFetch.mockResolvedValue({ ...off, isAvailable: false });
    await renderPage();

    expect(
      screen.getByTestId(SELF_MONITORING_ON_CLOUD_TEST_ID),
    ).toHaveTextContent(SelfMonitoringCopy.onCloud);
    expect(screen.queryByTestId(SELF_MONITORING_SWITCH_TEST_ID)).toBeNull();
  });
});

describe("the switch", () => {
  test("off on a fresh install: what turning it on does, and nothing made yet", async () => {
    mockFetch.mockResolvedValue(off);
    await renderPage();

    const toggle: HTMLElement = screen.getByTestId(
      SELF_MONITORING_SWITCH_TEST_ID,
    );

    expect(toggle).toHaveAttribute("role", "switch");
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(
      screen.getByText(SelfMonitoringCopy.switchOffDescription),
    ).toBeInTheDocument();
    expect(screen.queryByTestId(SELF_MONITORING_MADE_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(SELF_MONITORING_SERVICES_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(SELF_MONITORING_CHANGED_TEST_ID)).toBeNull();
  });

  test("turned on, it saves at once, says so in a toast, and shows what it made", async () => {
    mockFetch.mockResolvedValue(off);
    mockPostSwitched.mockResolvedValue(on());
    await renderPage();

    fireEvent.click(screen.getByTestId(SELF_MONITORING_SWITCH_TEST_ID));
    await flush();

    expect(mockPostSwitched).toHaveBeenCalledWith(true);
    expect(toasts).toEqual([SelfMonitoringCopy.turnedOn]);
    expect(screen.getByTestId(SELF_MONITORING_SWITCH_TEST_ID)).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(
      screen.getByText(SelfMonitoringCopy.switchOnDescription),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId(SELF_MONITORING_CHANGED_TEST_ID),
    ).toHaveTextContent("Last changed by Ada Admin on");

    // Each a link into the project, in the Dashboard.
    expect(
      screen.getByTestId(`${SELF_MONITORING_MADE_TEST_ID}-project`),
    ).toHaveTextContent("OneUptime (this instance)");
    expect(
      screen
        .getByTestId(`${SELF_MONITORING_MADE_TEST_ID}-project`)
        .getAttribute("href"),
    ).toContain(`/dashboard/${PROJECT_ID}/home/`);
    expect(
      screen
        .getByTestId(`${SELF_MONITORING_MADE_TEST_ID}-dashboard`)
        .getAttribute("href"),
    ).toContain(`/dashboard/${PROJECT_ID}/dashboards/${DASHBOARD_ID}`);
    expect(
      screen.getByTestId(`${SELF_MONITORING_MADE_TEST_ID}-monitors`),
    ).toHaveTextContent("2 monitors");
    expect(
      screen
        .getByTestId(`${SELF_MONITORING_MADE_TEST_ID}-monitors`)
        .getAttribute("href"),
    ).toContain(`/dashboard/${PROJECT_ID}/monitors`);
    expect(screen.getByTestId(SELF_MONITORING_MADE_TEST_ID)).toHaveTextContent(
      SelfMonitoringCopy.keyUsable,
    );

    // Nothing has sent yet: it says so, and that it is not a fault.
    expect(
      screen.getByTestId(SELF_MONITORING_SERVICES_TEST_ID),
    ).toHaveTextContent(SelfMonitoringCopy.noServicesYet);
  });

  test("turned off, it saves at once and says so; what it made is kept", async () => {
    mockFetch.mockResolvedValue(on());
    mockPostSwitched.mockResolvedValue(on({ enabled: false }));
    await renderPage();

    fireEvent.click(screen.getByTestId(SELF_MONITORING_SWITCH_TEST_ID));
    await flush();

    expect(mockPostSwitched).toHaveBeenCalledWith(false);
    expect(toasts).toEqual([SelfMonitoringCopy.turnedOff]);
    expect(screen.getByTestId(SELF_MONITORING_SWITCH_TEST_ID)).toHaveAttribute(
      "aria-checked",
      "false",
    );
    expect(
      screen.getByTestId(`${SELF_MONITORING_MADE_TEST_ID}-project`),
    ).toBeInTheDocument();
  });

  test("a refusal says why, and the switch stays as it was", async () => {
    mockFetch.mockResolvedValue(off);
    mockPostSwitched.mockRejectedValue(
      new Error(
        "Monitor This OneUptime is being turned on or off by another master admin right now. Try again in a minute.",
      ),
    );
    await renderPage();

    fireEvent.click(screen.getByTestId(SELF_MONITORING_SWITCH_TEST_ID));
    await flush();

    expect(
      screen.getByText(
        "Monitor This OneUptime is being turned on or off by another master admin right now. Try again in a minute.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByTestId(SELF_MONITORING_SWITCH_TEST_ID)).toHaveAttribute(
      "aria-checked",
      "false",
    );
    expect(toasts).toEqual([]);
  });
});

describe("the services sending to it", () => {
  test("one heard from in the last minutes is sending; one long silent is said so", async () => {
    mockFetch.mockResolvedValue(
      on({
        services: [
          { name: "app", lastSeenAt: new Date().toISOString() },
          { name: "probe", lastSeenAt: "2026-01-01T00:00:00.000Z" },
        ],
      }),
    );
    await renderPage();

    const services: HTMLElement = screen.getByTestId(
      SELF_MONITORING_SERVICES_TEST_ID,
    );
    const rows: Array<HTMLElement> = Array.from(
      services.querySelectorAll("li"),
    );

    expect(rows).toHaveLength(2);
    expect(rows[0]).toHaveTextContent("app");
    expect(rows[0]).toHaveTextContent(SelfMonitoringCopy.sending);
    expect(rows[1]).toHaveTextContent("probe");
    expect(rows[1]).toHaveTextContent(SelfMonitoringCopy.silent);
  });
});

describe("what stops it working, said only while it applies", () => {
  test("none of it on a working install", async () => {
    mockFetch.mockResolvedValue(on());
    await renderPage();

    expect(
      screen.queryByTestId(SELF_MONITORING_ENVIRONMENT_TEST_ID),
    ).toBeNull();
    expect(
      screen.queryByTestId(SELF_MONITORING_INGESTION_STOPPED_TEST_ID),
    ).toBeNull();
    expect(
      screen.queryByTestId(SELF_MONITORING_KEY_UNUSABLE_TEST_ID),
    ).toBeNull();
  });

  test("an OTLP endpoint the environment names, ingestion stopped, a key that cannot be sent with", async () => {
    mockFetch.mockResolvedValue(
      on({
        isEnvironmentEndpointSet: true,
        isTelemetryIngestionDisabled: true,
        isIngestionKeyUsable: false,
      }),
    );
    await renderPage();

    expect(
      screen.getByTestId(SELF_MONITORING_ENVIRONMENT_TEST_ID),
    ).toHaveTextContent("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT");
    expect(
      screen.getByTestId(SELF_MONITORING_INGESTION_STOPPED_TEST_ID),
    ).toHaveTextContent("DISABLE_TELEMETRY_INGESTION");
    expect(
      screen.getByTestId(SELF_MONITORING_KEY_UNUSABLE_TEST_ID),
    ).toHaveTextContent(SelfMonitoringCopy.keyUnusableNote);
    expect(screen.getByTestId(SELF_MONITORING_MADE_TEST_ID)).toHaveTextContent(
      SelfMonitoringCopy.keyUnusable,
    );
  });

  test("nothing of it while it is off", async () => {
    mockFetch.mockResolvedValue(
      on({
        enabled: false,
        isEnvironmentEndpointSet: true,
        isTelemetryIngestionDisabled: true,
        isIngestionKeyUsable: false,
      }),
    );
    await renderPage();

    expect(
      screen.queryByTestId(SELF_MONITORING_ENVIRONMENT_TEST_ID),
    ).toBeNull();
    expect(
      screen.queryByTestId(SELF_MONITORING_INGESTION_STOPPED_TEST_ID),
    ).toBeNull();
    expect(
      screen.queryByTestId(SELF_MONITORING_KEY_UNUSABLE_TEST_ID),
    ).toBeNull();
  });
});

describe("the heartbeat to someone outside", () => {
  test("none set up: says what to set, with the guide", async () => {
    const opened: Array<Array<unknown>> = [];
    jest
      .spyOn(window, "open")
      .mockImplementation((...args: Array<unknown>): null => {
        opened.push(args);
        return null;
      });
    mockFetch.mockResolvedValue(off);
    await renderPage();

    expect(
      screen.getByTestId(SELF_MONITORING_HEARTBEAT_TEST_ID),
    ).toHaveTextContent("SELF_HEARTBEAT_URL");

    fireEvent.click(
      screen.getByRole("button", { name: SelfMonitoringCopy.readTheGuide }),
    );

    expect(opened).toEqual([
      [SELF_MONITORING_GUIDE, "_blank", "noopener,noreferrer"],
    ]);
  });

  /*
   * A OneUptime project that requires a secret answers 401 without one
   * (#16330): what it answered and what to set, not "Not Answered".
   */
  test.each([
    [true, 200, "Answered", false],
    [false, 401, "Answered 401", true],
    [false, 403, "Answered 403", true],
    [false, 404, "Answered 404", false],
    [false, null, "Not Answered", false],
    [null, null, "None Sent Yet", false],
  ] as Array<[boolean | null, number | null, string, boolean]>)(
    "set up, last answered %s with %s: %s",
    async (
      lastAnswered: boolean | null,
      lastStatusCode: number | null,
      pill: string,
      needsSecret: boolean,
    ) => {
      mockFetch.mockResolvedValue({
        ...off,
        heartbeat: {
          host: "oneuptime.com",
          lastSentAt: lastAnswered === null ? null : "2026-12-04T10:00:00.000Z",
          lastAnswered,
          lastStatusCode,
        },
      });
      await renderPage();

      const heartbeat: HTMLElement = screen.getByTestId(
        SELF_MONITORING_HEARTBEAT_TEST_ID,
      );

      expect(heartbeat).toHaveTextContent("Heartbeats go to oneuptime.com.");
      expect(within(heartbeat).getByText(pill)).toBeInTheDocument();
      expect(heartbeat.textContent?.includes("SELF_HEARTBEAT_SECRET")).toBe(
        needsSecret,
      );
    },
  );
});

describe("the page's words", () => {
  test("every one is a key of the Admin Dashboard's English locale, as written", () => {
    for (const [name, value] of Object.entries(SelfMonitoringCopy)) {
      const sentences: Array<string> =
        typeof value === "string"
          ? [value]
          : [`${value.other}`, `${value.other}_one`];

      for (const sentence of sentences) {
        expect([name, typeof ENGLISH[sentence]]).toEqual([name, "string"]);
      }
    }
  });
});
