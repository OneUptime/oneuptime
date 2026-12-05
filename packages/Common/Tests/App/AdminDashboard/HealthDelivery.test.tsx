import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * ONEUPTIME HEALTH > DELIVERY (#12948), on every edition: whether pages go
 * out across every project - each channel's success in the last hour and
 * the last 24 hours, its sent, failed and undelivered counts, how many
 * projects a failure reached on the server's settings and on their own
 * apart, and why messages failed: each provider's code, what it means and
 * a link to its page. Read from GET /admin/health/delivery, counted in
 * Valkey, so it needs no OpenTelemetry exporter; and beside each channel
 * the server sends through itself, where its settings stand, from the
 * records Settings reads (GET /global-config/sending-status and
 * /global-config/messaging-channel-status). Counts that could not be read
 * say so, never that nothing failed.
 */

const mockGet: MockFunction = getJestMockFunction();
const mockFetch: MockFunction = getJestMockFunction();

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
      fetch: (...args: Array<unknown>): unknown => {
        return mockFetch(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return actual.getFriendlyMessage(err);
      },
    },
  };
});

// A self-hosted server, whatever config.env says.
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

  return mockedConfig;
});

import HealthDelivery from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Delivery";
import HealthSideMenu from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/SideMenu";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import NotificationDeliveryLedgerUtil, {
  NOTIFICATION_DELIVERY_CHANNELS,
  NotificationDeliveryAnswer,
  NotificationDeliveryChannelSummary,
  NotificationDeliveryCounts,
  NotificationDeliveryLedgerChannel,
  NotificationDeliveryLedgerConfig,
  NotificationDeliveryReasonSummary,
} from "../../../Types/NotificationDelivery/NotificationDeliveryLedger";
import {
  ServerExtendedSendingChannel,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../../Types/ServerSending/ServerSendingStatus";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import ServerSendingStatusLoader from "../../../UI/Utils/ServerSending";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

type Locale = Record<string, unknown>;

function readLocale(locale: string): Locale {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Locale;
}

async function instanceFor(locale: string): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: locale,
    fallbackLng: "en",
    resources: {
      en: { translation: readLocale("en") },
      [locale]: { translation: readLocale(locale) },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

const CHECKED_AT: string = "2026-12-04T10:30:00.000Z";

function counts(
  overrides: Partial<NotificationDeliveryCounts> = {},
): NotificationDeliveryCounts {
  return {
    sent: 0,
    failed: 0,
    notSent: 0,
    delivered: 0,
    undelivered: 0,
    answered: 0,
    notAnswered: 0,
    ...overrides,
  };
}

function channel(
  name: NotificationDeliveryLedgerChannel,
  data: {
    lastHour?: Partial<NotificationDeliveryCounts>;
    lastDay?: Partial<NotificationDeliveryCounts>;
    serverProjects?: number;
    ownProjects?: number;
  } = {},
): NotificationDeliveryChannelSummary {
  return {
    channel: name,
    lastHour: NotificationDeliveryLedgerUtil.toWindow(counts(data.lastHour)),
    lastDay: NotificationDeliveryLedgerUtil.toWindow(counts(data.lastDay)),
    projectsAffected: {
      lastHour: {
        server: data.serverProjects || 0,
        project: data.ownProjects || 0,
      },
      lastDay: {
        server: data.serverProjects || 0,
        project: data.ownProjects || 0,
      },
    },
  };
}

const TWILIO_20003: NotificationDeliveryReasonSummary = {
  channel: NotificationDeliveryLedgerChannel.SMS,
  config: NotificationDeliveryLedgerConfig.Server,
  reason: "twilio:20003",
  label: "Twilio 20003",
  meaning: "Twilio did not accept the account's credentials.",
  url: "https://www.twilio.com/docs/api/errors/20003",
  lastHour: 10,
  lastDay: 10,
};

const SMTP_535: NotificationDeliveryReasonSummary = {
  channel: NotificationDeliveryLedgerChannel.Email,
  config: NotificationDeliveryLedgerConfig.Project,
  reason: "smtp:535",
  label: "SMTP 535",
  meaning: "The mail server did not accept the username or the password.",
  url: "/docs/emails/smtp#troubleshooting",
  lastHour: 3,
  lastDay: 4,
};

const NO_CODE: NotificationDeliveryReasonSummary = {
  channel: NotificationDeliveryLedgerChannel.Push,
  config: NotificationDeliveryLedgerConfig.Server,
  reason: "",
  label: "",
  meaning: null,
  url: null,
  lastHour: 0,
  lastDay: 1,
};

// Ten on-call SMS Twilio refused, and an email server refusing a project's sign-in.
const ANSWER: NotificationDeliveryAnswer = {
  isChecked: true,
  checkedAt: CHECKED_AT,
  channels: NOTIFICATION_DELIVERY_CHANNELS.map(
    (
      name: NotificationDeliveryLedgerChannel,
    ): NotificationDeliveryChannelSummary => {
      if (name === NotificationDeliveryLedgerChannel.SMS) {
        return channel(name, {
          lastHour: { sent: 2, failed: 10 },
          lastDay: { sent: 2, failed: 10, notSent: 3 },
          serverProjects: 1,
        });
      }

      if (name === NotificationDeliveryLedgerChannel.Email) {
        return channel(name, {
          lastHour: { sent: 37, failed: 3 },
          lastDay: { sent: 196, failed: 4 },
          ownProjects: 2,
        });
      }

      if (name === NotificationDeliveryLedgerChannel.Push) {
        return channel(name, { lastDay: { sent: 8, undelivered: 1 } });
      }

      return channel(name);
    },
  ),
  reasons: [TWILIO_20003, SMTP_535, NO_CODE],
  onCallPages: {
    lastHour: NotificationDeliveryLedgerUtil.toWindow(
      counts({ sent: 2, failed: 10 }),
    ),
    lastDay: NotificationDeliveryLedgerUtil.toWindow(
      counts({ sent: 10, failed: 10, undelivered: 1 }),
    ),
  },
  policyRunsNotStarted: { lastHour: 0, lastDay: 1 },
};

const SENDING_STATUS: ServerSendingStatusAnswer = {
  channels: [
    {
      channel: ServerSendingChannel.SMS,
      state: ServerSendingState.Failing,
      hasWorked: true,
      lastWorkedAt: "2026-12-04T08:00:00.000Z",
      failingSince: "2026-12-04T10:05:00.000Z",
      lastFailure: "Authenticate",
      setUpProblem: null,
    },
    {
      channel: ServerSendingChannel.Email,
      state: ServerSendingState.Working,
      hasWorked: true,
      lastWorkedAt: "2026-12-04T10:29:00.000Z",
      failingSince: null,
      lastFailure: null,
      setUpProblem: null,
    },
  ],
  globalProbes: null,
} as unknown as ServerSendingStatusAnswer;

const MESSAGING_STATUS: JSONObject = {
  channels: [
    {
      channel: ServerExtendedSendingChannel.WhatsApp,
      state: ServerSendingState.Failing,
      lastWorkedAt: null,
      failingSince: "2026-12-04T09:00:00.000Z",
      lastFailure: "Meta did not accept the WhatsApp access token.",
    },
  ],
};

const respond: (answer: NotificationDeliveryAnswer) => void = (
  answer: NotificationDeliveryAnswer,
): void => {
  mockGet.mockResolvedValue(
    new HTTPResponse<JSONObject>(
      200,
      JSON.parse(JSON.stringify(answer)) as JSONObject,
      {},
    ),
  );
};

async function renderIn(
  locale: string,
  element: React.ReactElement = <HealthDelivery />,
): Promise<void> {
  const instance: i18n = await instanceFor(locale);

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>{element}</MemoryRouter>
    </I18nextProvider>,
  );

  await flush();
}

function pageText(): string {
  // An empty table's title keeps its last words together with a no-break space.
  return withoutIsolateMarks(document.body.textContent || "").replace(
    /\s/g,
    " ",
  );
}

function rowsOf(tableText: string): Array<HTMLElement> {
  return screen.getAllByRole("row").filter((row: HTMLElement): boolean => {
    return withoutIsolateMarks(row.textContent || "").includes(tableText);
  });
}

beforeEach(() => {
  mockGet.mockReset();
  mockFetch.mockReset();
  mockFetch.mockResolvedValue(
    new HTTPResponse<JSONObject>(200, MESSAGING_STATUS, {}),
  );
  jest
    .spyOn(ServerSendingStatusLoader, "load")
    .mockResolvedValue(SENDING_STATUS);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("how every project's notifications went", () => {
  test("are asked of the delivery route, and the server's channels of the records Settings reads", async () => {
    respond(ANSWER);

    await renderIn("en");

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;

    expect(new globalThis.URL(url.toString()).pathname).toMatch(
      /\/admin\/health\/delivery$/,
    );
    expect(ServerSendingStatusLoader.load).toHaveBeenCalled();
    expect(
      new globalThis.URL(
        (mockFetch.mock.calls[0]?.[0] as { url: URL }).url.toString(),
      ).pathname,
    ).toMatch(/\/global-config\/messaging-channel-status$/);
  });

  test("on-call pages: how many succeeded and failed in the last hour and the last 24 hours, and runs that never started", async () => {
    respond(ANSWER);

    await renderIn("en");

    const onCall: string = withoutIsolateMarks(
      screen.getByTestId("admin-health-delivery-on-call").textContent || "",
    );

    expect(onCall).toContain("16.7% succeeded");
    expect(onCall).toContain("10 failed or were not delivered");
    expect(onCall).toContain("11 failed or were not delivered");
    expect(
      screen.getByTestId("admin-health-delivery-policy-runs"),
    ).toHaveTextContent(
      "1 on-call policy run did not start in the last 24 hours, so it paged nobody.",
    );
  });

  test("each channel with messages: its success, its counts, and the projects a failure reached, on the server's settings and their own apart", async () => {
    respond(ANSWER);

    await renderIn("en");

    const sms: string = withoutIsolateMarks(
      rowsOf("SMS")[0]!.textContent || "",
    );

    expect(sms).toContain("16.7% succeeded");
    expect(sms).toContain("2 sent, 10 failed, 0 not delivered");
    expect(sms).toContain("3 not sent on purpose");
    expect(sms).toContain("On server settings: 1");
    expect(sms).not.toContain("On their own settings");

    const email: string = withoutIsolateMarks(
      rowsOf("Email")[0]!.textContent || "",
    );

    expect(email).toContain("92.5% succeeded");
    expect(email).toContain("98% succeeded");
    expect(email).toContain("On their own settings: 2");

    expect(
      withoutIsolateMarks(rowsOf("Push notification")[0]!.textContent || ""),
    ).toContain("8 sent, 0 failed, 1 not delivered");
  });

  test("beside a channel the server sends through itself, where its settings stand; a failing one is listed with no messages", async () => {
    respond(ANSWER);

    await renderIn("en");

    const states: Array<string> = screen
      .getAllByTestId("admin-health-delivery-server-state")
      .map((state: HTMLElement): string => {
        return withoutIsolateMarks(state.textContent || "");
      });

    expect(states).toEqual(
      expect.arrayContaining([
        "Server settings: Failing",
        "Server settings: Working",
      ]),
    );
    // WhatsApp sent nothing, and its settings fail: listed all the same.
    expect(
      withoutIsolateMarks(rowsOf("WhatsApp")[0]!.textContent || ""),
    ).toContain("Server settings: Failing");
    // A channel with nothing sent and settings that do not fail is not.
    expect(rowsOf("Telegram")).toEqual([]);
  });

  test("why messages failed: each code links to its provider's page, with what it means", async () => {
    respond(ANSWER);

    await renderIn("en");

    const links: Array<HTMLElement> = screen.getAllByTestId(
      "admin-health-delivery-reason-link",
    );

    expect(
      links.map((link: HTMLElement): Array<string | null> => {
        return [
          withoutIsolateMarks(link.textContent || ""),
          link.getAttribute("href"),
          link.getAttribute("target"),
        ];
      }),
    ).toEqual([
      [
        "Twilio 20003",
        "https://www.twilio.com/docs/api/errors/20003",
        "_blank",
      ],
      ["SMTP 535", "/docs/emails/smtp#troubleshooting", "_blank"],
    ]);
    expect(
      screen
        .getAllByTestId("admin-health-delivery-reason-meaning")
        .map((meaning: HTMLElement): string => {
          return withoutIsolateMarks(meaning.textContent || "");
        }),
    ).toEqual([
      "Twilio did not accept the account's credentials.",
      "The mail server did not accept the username or the password.",
    ]);

    const smtp: HTMLElement = rowsOf("SMTP 535")[0]!;

    expect(within(smtp).getByText("Project's own settings")).toBeTruthy();
    expect(pageText()).toContain("No error code");
  });

  test("counts that could not be read say so, and list nothing", async () => {
    respond(NotificationDeliveryLedgerUtil.getUncheckedAnswer(new Date()));

    await renderIn("en");

    expect(
      screen.getByTestId("admin-health-delivery-not-checked"),
    ).toHaveTextContent(
      "Valkey, which keeps the counts, could not be read. Check that Valkey is running, then refresh.",
    );
    expect(pageText()).not.toContain("succeeded");
    expect(pageText()).not.toContain("No failed messages");
  });

  test("a read that fails says what failed, never that nothing failed", async () => {
    mockGet.mockResolvedValue(
      new HTTPErrorResponse(
        500,
        { message: "Valkey is not connected" } as JSONObject,
        {},
      ),
    );

    await renderIn("en");

    expect(pageText()).toContain("Valkey is not connected");
    expect(pageText()).not.toContain(
      "No failed messages in the last 24 hours yet",
    );
  });

  test("a quiet server says nothing was sent yet", async () => {
    jest.spyOn(ServerSendingStatusLoader, "load").mockResolvedValue(null);
    mockFetch.mockResolvedValue(
      new HTTPErrorResponse(403, {} as JSONObject, {}),
    );
    respond(
      NotificationDeliveryLedgerUtil.summarize(
        { minutes: [], hours: [], projects: [] },
        new Date(CHECKED_AT),
      ),
    );

    await renderIn("en");

    expect(pageText()).toContain("No notifications in the last 24 hours yet");
    expect(pageText()).toContain("No failed messages in the last 24 hours yet");
  });
});

describe("the page", () => {
  /*
   * The Health menu is the way to it on every edition: the landing page
   * links no other page (#12795).
   */
  test("is OneUptime Health > Delivery, and the Health menu opens it", async () => {
    expect((RouteMap[PageMap.HEALTH_DELIVERY] as Route).toString()).toBe(
      "/admin/health/delivery",
    );

    await renderIn("en", <HealthSideMenu />);

    expect(screen.getByText("Delivery").closest("a")).toHaveAttribute(
      "href",
      "/admin/health/delivery",
    );
  });
});

/*
 * Every word the page draws. The integrator translates new words (until
 * then each holds its English text): here, each is in every language, with
 * its placeholders.
 */
const PAGE_WORDS: Array<string> = [
  "Delivery",
  "Notification delivery",
  "How every project's notifications went in the last hour and the last 24 hours.",
  "Valkey, which keeps the counts, could not be read. Check that Valkey is running, then refresh.",
  "On-call pages",
  "Every project's on-call pages together, on every channel, counted on this server as each was sent.",
  "Last hour",
  "Last 24 hours",
  "{{success}} succeeded",
  "{{count}} failed or were not delivered",
  "{{count}} failed or were not delivered_one",
  "{{count}} on-call policy runs did not start in the last 24 hours, so they paged nobody.",
  "{{count}} on-call policy runs did not start in the last 24 hours, so they paged nobody._one",
  "Channels",
  "How each channel's messages went, every project's together. Succeeded is the share of those handed to the provider that it took, and did not later say were not delivered.",
  "Channel",
  "Last Hour",
  "Last 24 Hours",
  "Projects Affected",
  "Server settings: {{state}}",
  "{{sent}} sent, {{failed}} failed, {{undelivered}} not delivered",
  "{{count}} not sent on purpose",
  "On server settings: {{count}}",
  "On their own settings: {{count}}",
  "No notifications in the last 24 hours yet.",
  "Why messages failed",
  "The codes the providers answered with in the last 24 hours, the most in the last hour first. Server settings are the ones under Settings; a project's own are its own Twilio account, SMTP server or workspace connection.",
  "Reason",
  "No failed messages in the last 24 hours yet.",
  "No error code",
  "The provider gave no code, or the message failed before it was sent: the app and worker logs say why.",
  "What {{code}} means",
  "Server settings",
  "Project's own settings",
  "Not set up",
  "Untested",
  "Working",
  "Failing",
  "SMS",
  "Phone call",
  "Push notification",
  "On-call policy",
];

describe("in every language the Admin Dashboard speaks", () => {
  test.each([...ADMIN_DASHBOARD_LANGUAGES])(
    "%s has every word, with its placeholders",
    (language: string) => {
      const locale: Locale = readLocale(language);

      for (const words of PAGE_WORDS) {
        expect({ language, words, has: typeof locale[words] }).toEqual({
          language,
          words,
          has: "string",
        });
        expect(getTemplatePlaceholders(String(locale[words])).sort()).toEqual(
          getTemplatePlaceholders(words.replace(/_one$/, "")).sort(),
        );
      }
    },
  );
});
