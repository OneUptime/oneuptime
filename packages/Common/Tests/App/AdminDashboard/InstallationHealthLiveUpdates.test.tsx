import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * LIVE UPDATES, TESTED FROM THE ADMIN'S BROWSER, ON THE HEALTH PAGE (#12776).
 *
 * The Health page's What needs attention opens a live updates connection
 * of its own a moment after it opens (Common/UI/Utils/LiveUpdatesCheck,
 * here a stand-in the test answers for), and says what went wrong beside
 * the server's findings - even when the server's answer cannot be read. A
 * connection that opens and stays open is nothing to say. Re-check tests
 * again; leaving the page closes the test's connection.
 */

const mockGet: MockFunction = getJestMockFunction();
const mockRun: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  const actual: { getFriendlyMessage: (err: unknown) => string } =
    jest.requireActual<{
      default: { getFriendlyMessage: (err: unknown) => string };
    }>("../../../UI/Utils/API/API").default;

  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockGet(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return actual.getFriendlyMessage(err);
      },
    },
  };
});

jest.mock("../../../UI/Utils/LiveUpdatesCheck", () => {
  return {
    __esModule: true,
    runLiveUpdatesCheck: (...args: Array<unknown>): unknown => {
      return mockRun(...args);
    },
  };
});

// Opened at http://localhost, where HOST and HTTP_PROTOCOL point; self-hosted.
jest.mock("../../../UI/Config", () => {
  const actualConfig: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  const mockedConfig: Record<string, unknown> = { ...actualConfig };

  Object.defineProperty(mockedConfig, "BILLING_ENABLED", {
    get: (): boolean => {
      return false;
    },
  });
  Object.defineProperty(mockedConfig, "HOST", {
    get: (): string => {
      return "localhost";
    },
  });
  Object.defineProperty(mockedConfig, "HTTP_PROTOCOL", {
    get: (): string => {
      return "http://";
    },
  });

  return mockedConfig;
});

import InstallationHealthSummary from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstallationHealthSummary";
import { LIVE_UPDATES_CHECK_START_DELAY_MS } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/UseLiveUpdatesCheck";
import { RealtimeRoute } from "../../../ServiceRoute";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_LIVE_UPDATES_CONNECTIONS,
  INSTALLATION_HEALTH_REALTIME_CONNECTION_ERRORS_WORDS,
  INSTALLATION_HEALTH_SECONDS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthFacts,
  InstallationHealthFindingId,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  LIVE_UPDATES_GUIDE_ON_KUBERNETES,
  ONEUPTIME_HEALTH_GUIDES,
} from "../../../Types/InstallationHealth/InstallationHealthGuides";
import { SERVER_INSTALL_KIND_ENVIRONMENT_KEY } from "../../../Types/InstallationHealth/InstallKindWords";
import {
  LiveUpdatesCheckOutcome,
  LiveUpdatesCheckResult,
} from "../../../Types/InstallationHealth/LiveUpdatesCheck";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { JSONObject } from "../../../Types/JSON";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import User from "../../../UI/Utils/User";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

const ADDRESS: string = "http://localhost/realtime/socket";

const BLOCKED_ROW: string = `installation-health-${InstallationHealthFindingId.LiveUpdatesWebSocketBlocked}`;

// The test the card starts, answered by each test when it chooses.
let finish: (result: LiveUpdatesCheckResult | null) => void = (): void => {
  return undefined;
};
const mockCancel: MockFunction = getJestMockFunction();

function readLocale(locale: string): Record<string, unknown> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, unknown>;
}

async function settle(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

async function renderCard(checkLiveUpdates: boolean = true): Promise<void> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    resources: { en: { translation: readLocale("en") } },
    interpolation: { escapeValue: false },
  });

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>
        <InstallationHealthSummary checkLiveUpdates={checkLiveUpdates} />
      </MemoryRouter>
    </I18nextProvider>,
  );

  await settle();
}

// The moment after the card opens, when its test starts.
async function startTheTest(): Promise<void> {
  await act(async () => {
    jest.advanceTimersByTime(LIVE_UPDATES_CHECK_START_DELAY_MS);
  });
  await settle();
}

async function testFinds(
  outcome: LiveUpdatesCheckOutcome,
  closedAfterMs: number | null = null,
): Promise<void> {
  await act(async () => {
    finish({
      outcome: outcome,
      address: ADDRESS,
      firstMessageInMs: outcome === LiveUpdatesCheckOutcome.Working ? 40 : null,
      closedAfterMs: closedAfterMs,
      reason: null,
    });
  });
  await settle();
}

function healthyAnswer(): JSONObject {
  const facts: InstallationHealthFacts = {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "1.0.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
  };
  const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
    facts: facts,
    addressProof: null,
    checkedAt: "2026-12-04T09:30:00.000Z",
  });

  return JSON.parse(JSON.stringify(answer)) as JSONObject;
}

beforeEach(() => {
  jest.useFakeTimers({ doNotFake: ["nextTick", "queueMicrotask"] });
  mockGet.mockReset();
  mockGet.mockResolvedValue(
    new HTTPResponse<JSONObject>(200, healthyAnswer(), {}),
  );
  mockCancel.mockReset();
  mockRun.mockReset();
  mockRun.mockImplementation((): unknown => {
    return {
      result: new Promise<LiveUpdatesCheckResult | null>(
        (resolve: (result: LiveUpdatesCheckResult | null) => void): void => {
          finish = resolve;
        },
      ),
      cancel: (): void => {
        mockCancel();
      },
    };
  });
  jest.spyOn(User, "isMasterAdmin").mockReturnValue(true);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
});
// Opens a finding's fold, where its fix and its guide are (#13560).
const openFold: (row: HTMLElement) => void = (row: HTMLElement): void => {
  const toggle: HTMLElement = within(row).getByTestId(
    "installation-health-finding-fold-toggle",
  );

  expect(toggle).toHaveAttribute("aria-expanded", "false");
  act(() => {
    toggle.click();
  });
  expect(toggle).toHaveAttribute("aria-expanded", "true");
};

describe("live updates, tested from the Health page", () => {
  test("a moment after the card opens, it tests where every page opens its live updates", async () => {
    await renderCard();

    // Its own requests first.
    expect(mockRun).not.toHaveBeenCalled();

    await startTheTest();

    expect(mockRun).toHaveBeenCalledTimes(1);
    expect(mockRun.mock.calls[0]?.[0]).toEqual({
      url: expect.stringMatching(/^http:\/\/localhost\/?$/),
      path: RealtimeRoute.toString(),
    });
  });

  test("a WebSocket a proxy does not forward: said beside the server's findings, with the proxy guide", async () => {
    // The proxy guide is Docker Compose's (#12794).
    process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY] =
      ServerInstallKind.DockerCompose;

    try {
      await renderCard();
      await startTheTest();

      // Until the test says, the server's answer stands.
      expect(screen.getByTestId("installation-health-all-right")).toBeVisible();

      await testFinds(LiveUpdatesCheckOutcome.WebSocketBlocked);

      const row: HTMLElement = screen.getByTestId(BLOCKED_ROW);

      expect(screen.queryByTestId("installation-health-all-right")).toBeNull();
      // Counted in the card's verdict, in its words (#12795).
      expect(
        screen.getByTestId("installation-health-warn-count"),
      ).toHaveTextContent("1 to watch");
      expect(row).toHaveTextContent("Live updates");
      expect(row).toHaveTextContent(
        "Live updates cannot use WebSocket from this browser: a proxy in front of OneUptime does not forward the Upgrade header for /realtime/. Pages use long-polling meanwhile",
      );
      expect(row).toHaveTextContent(
        "Have the proxy forward the Upgrade and Connection headers for /realtime/, as the proxy guide shows.",
      );
      // The guide is in the fold, with the fix (#13560).
      openFold(row);
      expect(
        within(row).getByRole("link", { name: "Read the guide" }),
      ).toHaveAttribute(
        "href",
        "/docs/installation/docker-compose#configure-the-proxy",
      );
    } finally {
      delete process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY];
    }
  });

  test.each([
    {
      install: "Kubernetes",
      installKind: ServerInstallKind.Kubernetes,
      guide: LIVE_UPDATES_GUIDE_ON_KUBERNETES,
    },
    {
      install: "an install it cannot tell",
      installKind: undefined,
      guide: ONEUPTIME_HEALTH_GUIDES.liveUpdates,
    },
  ])(
    "a WebSocket a proxy does not forward, on $install: links the guide for it",
    async (data: {
      install: string;
      installKind: ServerInstallKind | undefined;
      guide: string;
    }) => {
      if (data.installKind) {
        process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY] = data.installKind;
      }

      try {
        await renderCard();
        await startTheTest();
        await testFinds(LiveUpdatesCheckOutcome.WebSocketBlocked);

        openFold(screen.getByTestId(BLOCKED_ROW));
        expect(
          within(screen.getByTestId(BLOCKED_ROW)).getByRole("link", {
            name: "Read the guide",
          }),
        ).toHaveAttribute("href", data.guide);
      } finally {
        delete process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY];
      }
    },
  );

  test("a connection cut off: says after how long, in the reader's words", async () => {
    await renderCard();
    await startTheTest();
    await testFinds(LiveUpdatesCheckOutcome.CutOff, 60_000);

    expect(
      screen.getByTestId(
        `installation-health-${InstallationHealthFindingId.LiveUpdatesCutOff}`,
      ),
    ).toHaveTextContent(
      "A live updates connection from this browser to /realtime/ was closed after 60 seconds",
    );
  });

  test("behind a proxy that passes live updates on, nothing about them is said", async () => {
    await renderCard();
    await startTheTest();
    await testFinds(LiveUpdatesCheckOutcome.Working);

    const card: HTMLElement = screen.getByTestId("installation-health");

    expect(screen.getByTestId("installation-health-all-right")).toBeVisible();
    expect(card).not.toHaveTextContent("Live updates");
    expect(card).not.toHaveTextContent("live updates");
  });

  test("said even when the server's answer cannot be read", async () => {
    mockGet.mockResolvedValue(
      new HTTPErrorResponse(502, { message: "Bad Gateway" }, {}),
    );

    await renderCard();
    await startTheTest();
    await testFinds(LiveUpdatesCheckOutcome.Unreachable);

    const card: HTMLElement = screen.getByTestId("installation-health");

    expect(
      within(card).getByTestId("installation-health-load-failed"),
    ).toBeVisible();
    expect(
      within(card).getByTestId(
        `installation-health-${InstallationHealthFindingId.LiveUpdatesUnreachable}`,
      ),
    ).toHaveTextContent(
      `This browser could not open a live updates connection to ${ADDRESS}`,
    );
  });

  test("Re-check tests again: the last test's finding goes until the new one says", async () => {
    await renderCard();
    await startTheTest();
    await testFinds(LiveUpdatesCheckOutcome.WebSocketBlocked);

    expect(screen.getByTestId(BLOCKED_ROW)).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Re-check" }));
    await settle();

    expect(screen.queryByTestId(BLOCKED_ROW)).toBeNull();
    expect(mockRun).toHaveBeenCalledTimes(1);

    await startTheTest();

    expect(mockRun).toHaveBeenCalledTimes(2);

    await testFinds(LiveUpdatesCheckOutcome.Working);

    expect(screen.queryByTestId(BLOCKED_ROW)).toBeNull();
    expect(screen.getByTestId("installation-health-all-right")).toBeVisible();
  });

  test("leaving the page closes the test's connection, and a test that has not started never starts", async () => {
    await renderCard();
    await startTheTest();

    expect(mockCancel).not.toHaveBeenCalled();

    cleanup();

    expect(mockCancel).toHaveBeenCalledTimes(1);

    await renderCard();
    cleanup();
    await act(async () => {
      jest.advanceTimersByTime(LIVE_UPDATES_CHECK_START_DELAY_MS * 2);
    });

    expect(mockRun).toHaveBeenCalledTimes(1);
  });

  test("a card not asked to test live updates opens no connection", async () => {
    await renderCard(false);
    await act(async () => {
      jest.advanceTimersByTime(LIVE_UPDATES_CHECK_START_DELAY_MS * 10);
    });

    expect(mockRun).not.toHaveBeenCalled();
    expect(screen.getByTestId("installation-health-all-right")).toBeVisible();
  });
});

describe("its words", () => {
  const sentences: Array<string> = [
    ...[
      InstallationHealthFindingId.LiveUpdatesWebSocketBlocked,
      InstallationHealthFindingId.LiveUpdatesCutOff,
      InstallationHealthFindingId.LiveUpdatesUnreachable,
      InstallationHealthFindingId.RealtimeConnectionErrors,
    ].flatMap((id: InstallationHealthFindingId): Array<string> => {
      const words: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[id];

      return [words.title, words.words, words.fix];
    }),
    ...Object.values(
      INSTALLATION_HEALTH_REALTIME_CONNECTION_ERRORS_WORDS,
    ).flatMap((words: { words: string; fix: string }): Array<string> => {
      return [words.words, words.fix];
    }),
    INSTALLATION_HEALTH_SECONDS.other,
    INSTALLATION_HEALTH_LIVE_UPDATES_CONNECTIONS.other,
  ];

  test.each(
    fs
      .readdirSync(LOCALES_DIR)
      .filter((file: string): boolean => {
        return file.endsWith(".json");
      })
      .map((file: string): string => {
        return file.replace(/\.json$/, "");
      }),
  )("%s has each, with its placeholders", (locale: string) => {
    const words: Record<string, unknown> = readLocale(locale);

    for (const key of sentences) {
      expect({ locale, key, has: typeof words[key] }).toEqual({
        locale,
        key,
        has: "string",
      });
      expect(getTemplatePlaceholders(String(words[key])).sort()).toEqual(
        getTemplatePlaceholders(key).sort(),
      );
    }

    // A count's one, beside its other.
    for (const plural of [
      INSTALLATION_HEALTH_SECONDS,
      INSTALLATION_HEALTH_LIVE_UPDATES_CONNECTIONS,
    ]) {
      expect(typeof words[`${plural.other}_one`]).toBe("string");
    }

    expect(readLocale("en")[`${INSTALLATION_HEALTH_SECONDS.other}_one`]).toBe(
      INSTALLATION_HEALTH_SECONDS.one,
    );
  });
});
