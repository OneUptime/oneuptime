import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React from "react";
import { I18nextProvider } from "react-i18next";
import { getJestSpyOn } from "../../Spy";
import ServerMessagingChannelStatusCard, {
  getServerMessagingChannelStatusLines,
} from "../../../../App/FeatureSet/AdminDashboard/src/Components/ServerSetup/ServerMessagingChannelStatusCard";
import { formatServerSetupTime } from "../../../../App/FeatureSet/AdminDashboard/src/Components/ServerSetup/ServerSetupChecklist";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPMethod from "../../../Types/API/HTTPMethod";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import {
  parseServerMessagingChannelStatusAnswer,
  SERVER_MESSAGING_CHANNEL_STATUS_ROUTE,
  SERVER_MESSAGING_CHANNEL_STATUS_WORDS,
  ServerMessagingChannelStatus,
} from "../../../Types/ServerSending/ServerMessagingChannelStatus";
import {
  ServerExtendedSendingChannel,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import { SERVER_SETUP_CHECKED_WORDS } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { SERVER_SETUP_CREDENTIALS_WORDS } from "../../../Types/ServerSetup/ServerSetupCredentialsWords";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import API from "../../../UI/Utils/API/API";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

/*
 * WHETHER WHATSAPP OR TELEGRAM WORKS, ON ITS OWN SETTINGS PAGE (#12951).
 *
 * Settings > WhatsApp and Settings > Telegram showed their settings and a
 * test send, and nothing of whether a message goes out, while Admin Health
 * said "Telegram notifications are failing". Each page now starts with a
 * card that says it: failing since when, and what the provider last
 * answered; working, and when a message last went out; set up and not
 * tried yet; or not set up - read from the server, to master admins only.
 */

jest.setTimeout(60000);

const EARLIER: string = "2026-11-10T09:30:00.000Z";
const LATER: string = "2026-11-11T10:00:00.000Z";

const LOCALES_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "AdminDashboard",
  "src",
  "Locales",
);

type Locale = Record<string, unknown>;

function readLocale(locale: string): Locale {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Locale;
}

function status(
  channel: ServerExtendedSendingChannel,
  state: ServerSendingState,
  more: Partial<ServerMessagingChannelStatus> = {},
): ServerMessagingChannelStatus {
  return {
    channel: channel,
    state: state,
    lastWorkedAt: null,
    failingSince: null,
    lastFailure: null,
    ...more,
  };
}

const TELEGRAM_FAILING: ServerMessagingChannelStatus = status(
  ServerExtendedSendingChannel.Telegram,
  ServerSendingState.Failing,
  {
    lastWorkedAt: EARLIER,
    failingSince: LATER,
    lastFailure: "Unauthorized",
  },
);

const WHATSAPP_WORKING: ServerMessagingChannelStatus = status(
  ServerExtendedSendingChannel.WhatsApp,
  ServerSendingState.Working,
  { lastWorkedAt: EARLIER },
);

let answered: Array<ServerMessagingChannelStatus> = [];
let fetchSpy: jest.SpyInstance;

async function settle(): Promise<void> {
  for (let index: number = 0; index < 20; index++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

async function renderCard(
  channel: ServerExtendedSendingChannel,
  reloadKey: number = 0,
): Promise<{ rerender: (reloadKey: number) => Promise<void> }> {
  const translation: i18n = createInstance();

  await translation.init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: readLocale("en") } },
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });

  const draw: (key: number) => React.ReactElement = (
    key: number,
  ): React.ReactElement => {
    return (
      <I18nextProvider i18n={translation}>
        <ServerMessagingChannelStatusCard channel={channel} reloadKey={key} />
      </I18nextProvider>
    );
  };

  const result: ReturnType<typeof render> = render(draw(reloadKey));

  await settle();

  return {
    rerender: async (key: number): Promise<void> => {
      result.rerender(draw(key));
      await settle();
    },
  };
}

beforeEach(() => {
  answered = [
    status(ServerExtendedSendingChannel.WhatsApp, ServerSendingState.NotSetUp),
    TELEGRAM_FAILING,
  ];

  fetchSpy = getJestSpyOn(API, "fetch").mockImplementation(
    async (): Promise<unknown> => {
      return new HTTPResponse<JSONObject>(
        200,
        JSON.parse(JSON.stringify({ channels: answered })) as JSONObject,
        {},
      );
    },
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the card on Settings > Telegram and Settings > WhatsApp", () => {
  test("while Telegram fails: failing since when, and what Telegram last answered", async () => {
    await renderCard(ServerExtendedSendingChannel.Telegram);

    const card: HTMLElement = screen.getByTestId(
      "server-messaging-channel-status-telegram",
    );

    expect(card).toHaveTextContent("Status");
    expect(
      screen.getByTestId("server-messaging-channel-status-telegram-status"),
    ).toHaveTextContent(
      `Failing since ${formatServerSetupTime(LATER)}: Telegram messages are not getting through.`,
    );
    expect(card).toHaveTextContent("Telegram said: Unauthorized");
    expect(
      screen.getByTestId("server-messaging-channel-status-telegram-icon"),
    ).toHaveTextContent("Failing");

    // Asked once, of the route only master admins may read.
    expect(fetchSpy).toHaveBeenCalledTimes(1);
    const request: { method: HTTPMethod; url: { toString: () => string } } =
      fetchSpy.mock.calls[0]![0] as {
        method: HTTPMethod;
        url: { toString: () => string };
      };
    expect(request.method).toBe(HTTPMethod.GET);
    expect(request.url.toString()).toContain(
      SERVER_MESSAGING_CHANNEL_STATUS_ROUTE,
    );
  });

  test("while WhatsApp works: working, and when WhatsApp last accepted a message", async () => {
    answered = [WHATSAPP_WORKING];

    await renderCard(ServerExtendedSendingChannel.WhatsApp);

    const card: HTMLElement = screen.getByTestId(
      "server-messaging-channel-status-whatsapp",
    );

    expect(card).toHaveTextContent(
      "Set up: OneUptime sends on-call alerts by WhatsApp.",
    );
    expect(card).toHaveTextContent(
      `WhatsApp accepted a message on ${formatServerSetupTime(EARLIER)}.`,
    );
    expect(card).not.toHaveTextContent("said:");
    expect(
      screen.getByTestId("server-messaging-channel-status-whatsapp-icon"),
    ).toHaveTextContent("Done");
  });

  test("set up and not tried yet, or not set up: says which, and nothing went wrong", async () => {
    answered = [
      status(
        ServerExtendedSendingChannel.WhatsApp,
        ServerSendingState.Untested,
      ),
      status(
        ServerExtendedSendingChannel.Telegram,
        ServerSendingState.NotSetUp,
      ),
    ];

    await renderCard(ServerExtendedSendingChannel.WhatsApp);

    expect(
      screen.getByTestId("server-messaging-channel-status-whatsapp"),
    ).toHaveTextContent(
      "Set up, but not tested yet: send a test message to make sure it arrives.",
    );
    expect(
      screen.getByTestId("server-messaging-channel-status-whatsapp-icon"),
    ).toHaveTextContent("Still to do");

    cleanup();
    await renderCard(ServerExtendedSendingChannel.Telegram);

    expect(
      screen.getByTestId("server-messaging-channel-status-telegram"),
    ).toHaveTextContent(
      "Not set up yet: on-call alerts do not go out by Telegram.",
    );
  });

  test("reads again after a test message, and says what it reads now", async () => {
    answered = [WHATSAPP_WORKING, TELEGRAM_FAILING];

    const card: { rerender: (reloadKey: number) => Promise<void> } =
      await renderCard(ServerExtendedSendingChannel.Telegram, 0);

    answered = [
      WHATSAPP_WORKING,
      status(
        ServerExtendedSendingChannel.Telegram,
        ServerSendingState.Working,
        {
          lastWorkedAt: LATER,
        },
      ),
    ];

    await card.rerender(1);

    expect(fetchSpy).toHaveBeenCalledTimes(2);
    expect(
      screen.getByTestId("server-messaging-channel-status-telegram"),
    ).toHaveTextContent("Set up: OneUptime sends on-call alerts by Telegram.");
    expect(
      screen.getByTestId("server-messaging-channel-status-telegram"),
    ).not.toHaveTextContent("Unauthorized");
  });

  test("a server that cannot be asked: says so, and why, and claims nothing", async () => {
    fetchSpy.mockImplementation(async (): Promise<unknown> => {
      return new HTTPErrorResponse(
        403,
        { message: "You do not have permission to access this resource." },
        {},
      );
    });

    await renderCard(ServerExtendedSendingChannel.Telegram);

    expect(
      screen.getByTestId("server-messaging-channel-status-telegram-error"),
    ).toHaveTextContent("Couldn't read whether Telegram messages go out.");
    expect(
      screen.queryByTestId("server-messaging-channel-status-telegram-status"),
    ).toBeNull();
  });
});

describe("what the card says, by where the channel stands", () => {
  test("failing without a time or an answer still says it fails, and nothing more", () => {
    expect(
      getServerMessagingChannelStatusLines(
        status(
          ServerExtendedSendingChannel.Telegram,
          ServerSendingState.Failing,
        ),
      ),
    ).toEqual({
      isFinished: false,
      isFailing: true,
      status: {
        template: SERVER_MESSAGING_CHANNEL_STATUS_WORDS.failingWithoutTime,
        values: { channel: "Telegram" },
      },
      checked: [],
    });
  });

  test("what the provider said uses the Setup page's words", () => {
    expect(
      getServerMessagingChannelStatusLines(TELEGRAM_FAILING).checked,
    ).toEqual([
      {
        template: SERVER_SETUP_CHECKED_WORDS.providerSaid,
        values: { sentThrough: "Telegram", reason: "Unauthorized" },
      },
    ]);
  });

  /*
   * #12949: when the credentials were last checked, without sending -
   * refused, the status line says so and when; taken, or a check that
   * could not tell, a line under it.
   */
  test("refused when the credentials were checked: failing, when they were checked, and what Telegram said", () => {
    const refusal: string =
      "Telegram did not accept the bot token: HTTP 401 (Unauthorized).";

    expect(
      getServerMessagingChannelStatusLines(
        status(
          ServerExtendedSendingChannel.Telegram,
          ServerSendingState.Failing,
          {
            failingSince: EARLIER,
            lastFailure: refusal,
            credentialsCheckedAt: LATER,
            isCredentialsRefused: true,
          },
        ),
      ),
    ).toEqual({
      isFinished: false,
      isFailing: true,
      status: {
        template: SERVER_SETUP_CREDENTIALS_WORDS.refused,
        values: {
          sentThrough: "Telegram",
          time: formatServerSetupTime(LATER),
        },
      },
      checked: [
        {
          template: SERVER_SETUP_CHECKED_WORDS.providerSaid,
          values: { sentThrough: "Telegram", reason: refusal },
        },
      ],
    });
  });

  test("working, and the credentials taken when they were last checked", () => {
    expect(
      getServerMessagingChannelStatusLines({
        ...WHATSAPP_WORKING,
        credentialsCheckedAt: LATER,
      }).checked,
    ).toEqual([
      {
        template: SERVER_MESSAGING_CHANNEL_STATUS_WORDS.acceptedOn,
        values: {
          channel: "WhatsApp",
          time: formatServerSetupTime(EARLIER),
        },
      },
      {
        template: SERVER_SETUP_CREDENTIALS_WORDS.accepted,
        values: {
          sentThrough: "WhatsApp",
          time: formatServerSetupTime(LATER),
        },
      },
    ]);
  });

  test("set up and not tried yet, and a check that could not tell: still untested, and why the check could not tell", () => {
    const why: string =
      "Meta answered the check with HTTP 403: Meta error 200: Permissions error";
    const lines: ReturnType<typeof getServerMessagingChannelStatusLines> =
      getServerMessagingChannelStatusLines(
        status(
          ServerExtendedSendingChannel.WhatsApp,
          ServerSendingState.Untested,
          { credentialsCheckedAt: LATER, credentialsUnchecked: why },
        ),
      );

    expect(lines.status.template).toBe(
      SERVER_MESSAGING_CHANNEL_STATUS_WORDS.untested,
    );
    expect(lines.checked).toEqual([
      {
        template: SERVER_SETUP_CREDENTIALS_WORDS.unchecked,
        values: { time: formatServerSetupTime(LATER), reason: why },
      },
    ]);
  });

  test("not set up: says nothing of a check", () => {
    expect(
      getServerMessagingChannelStatusLines(
        status(
          ServerExtendedSendingChannel.Telegram,
          ServerSendingState.NotSetUp,
          { credentialsCheckedAt: LATER },
        ),
      ).checked,
    ).toEqual([]);
  });
});

describe("the answer, as a browser reads it", () => {
  test("keeps what it knows, and leaves out a channel or a state it does not", () => {
    expect(
      parseServerMessagingChannelStatusAnswer({
        channels: [
          JSON.parse(JSON.stringify(TELEGRAM_FAILING)),
          { channel: "slack", state: ServerSendingState.Failing },
          { channel: "whatsapp", state: "on fire" },
          "not a row",
        ],
      }),
    ).toEqual({ channels: [TELEGRAM_FAILING] });
  });

  test("a channel that does not fail carries no failure, and a time that is none is null", () => {
    expect(
      parseServerMessagingChannelStatusAnswer({
        channels: [
          {
            channel: "whatsapp",
            state: ServerSendingState.Working,
            lastWorkedAt: "yesterday-ish",
            failingSince: EARLIER,
            lastFailure: "old news",
          },
        ],
      }),
    ).toEqual({
      channels: [
        status(
          ServerExtendedSendingChannel.WhatsApp,
          ServerSendingState.Working,
        ),
      ],
    });
  });

  test("keeps when the credentials were checked and what was found; a refusal only of a channel that fails (#12949)", () => {
    const refused: ServerMessagingChannelStatus = status(
      ServerExtendedSendingChannel.Telegram,
      ServerSendingState.Failing,
      {
        failingSince: LATER,
        lastFailure: "Unauthorized",
        credentialsCheckedAt: LATER,
        isCredentialsRefused: true,
      },
    );
    const unchecked: ServerMessagingChannelStatus = status(
      ServerExtendedSendingChannel.WhatsApp,
      ServerSendingState.Working,
      {
        lastWorkedAt: EARLIER,
        credentialsCheckedAt: LATER,
        credentialsUnchecked: "Meta did not answer within 20 seconds.",
      },
    );

    expect(
      parseServerMessagingChannelStatusAnswer(
        JSON.parse(JSON.stringify({ channels: [refused, unchecked] })),
      ),
    ).toEqual({ channels: [refused, unchecked] });

    expect(
      parseServerMessagingChannelStatusAnswer({
        channels: [
          {
            ...WHATSAPP_WORKING,
            credentialsCheckedAt: "not a time",
            credentialsUnchecked: "no time, no reason",
            isCredentialsRefused: true,
          },
          {
            ...WHATSAPP_WORKING,
            credentialsCheckedAt: LATER,
            credentialsUnchecked: null,
            isCredentialsRefused: true,
          },
        ],
      }),
    ).toEqual({
      channels: [
        WHATSAPP_WORKING,
        { ...WHATSAPP_WORKING, credentialsCheckedAt: LATER },
      ],
    });
  });

  test("is none when it is not an answer at all", () => {
    expect(parseServerMessagingChannelStatusAnswer(null)).toBeNull();
    expect(
      parseServerMessagingChannelStatusAnswer({ channels: "x" }),
    ).toBeNull();
    expect(parseServerMessagingChannelStatusAnswer([])).toBeNull();
  });
});

describe("in every language the Admin Dashboard speaks", () => {
  test.each(["en", ...ADMIN_DASHBOARD_LANGUAGES])(
    "%s has the card's words, with their placeholders",
    (language: string) => {
      const locale: Locale = readLocale(language);

      for (const words of [
        ...Object.values(SERVER_MESSAGING_CHANNEL_STATUS_WORDS),
        // What the card says of the last check of the credentials (#12949).
        ...Object.values(SERVER_SETUP_CREDENTIALS_WORDS),
      ]) {
        expect({ language, words, has: typeof locale[words] }).toEqual({
          language,
          words,
          has: "string",
        });
        expect(getTemplatePlaceholders(String(locale[words])).sort()).toEqual(
          getTemplatePlaceholders(words).sort(),
        );
      }
    },
  );
});
