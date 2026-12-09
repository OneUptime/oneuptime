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
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE HEALTH PAGE'S NETWORK CARD (#12778).
 *
 * Loading the page reads what the last Network check found
 * (GET /admin/health/network) and never runs one: until a check ran in
 * the last day, the card says it was not checked. Its button runs one
 * (POST) and shows, for each host the settings use, the feature it is
 * for, what happened - reachable and how fast, a name that does not
 * resolve, a connection refused, a certificate issued by someone the
 * server does not trust, the proxy it went through - and the DNS servers
 * asked. A check that cannot run says why.
 *
 * The admin API is a stand-in; the locale files are the real ones.
 */

const mockGet: MockFunction = getJestMockFunction();
const mockPost: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockGet(...args);
      },
      post: (...args: Array<unknown>): unknown => {
        return mockPost(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        const message: unknown = (err as { message?: unknown } | null)?.message;

        return typeof message === "string" ? message : "Something went wrong";
      },
    },
  };
});

import NetworkCheckCard, {
  NETWORK_CHECK_API_ROUTE,
  NETWORK_CHECK_COPY,
  readNetworkCheckAnswer,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/NetworkCheckCard";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { INSTALLATION_HEALTH_NETWORK_SERVICE_TITLES } from "../../../Types/InstallationHealth/InstallationHealth";
import {
  NetworkCheckOutcome,
  NetworkCheckResult,
  NetworkCheckService,
} from "../../../Types/InstallationHealth/NetworkCheck";
import { JSONObject } from "../../../Types/JSON";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

const RESULT: NetworkCheckResult = {
  checkedAt: "2026-12-04T10:00:00.000Z",
  resolvers: ["127.0.0.11", "10.0.0.2"],
  hosts: [
    {
      service: NetworkCheckService.SmsAndCalls,
      host: "api.twilio.com",
      port: 443,
      isTls: true,
      usesProxy: true,
      outcome: NetworkCheckOutcome.Refused,
      via: null,
      latencyMs: null,
      addresses: ["203.0.113.7"],
      issuer: null,
      error: "ECONNREFUSED",
    },
    {
      service: NetworkCheckService.Slack,
      host: "slack.com",
      port: 443,
      isTls: true,
      usesProxy: true,
      outcome: NetworkCheckOutcome.Reachable,
      via: "proxy.corp.example:3128",
      latencyMs: 42,
      addresses: [],
      issuer: null,
      error: null,
    },
    {
      service: NetworkCheckService.Certificates,
      host: "acme-v02.api.letsencrypt.org",
      port: 443,
      isTls: true,
      usesProxy: true,
      outcome: NetworkCheckOutcome.TlsFailed,
      via: null,
      latencyMs: null,
      addresses: ["198.51.100.4"],
      issuer: "Corp Inspection CA",
      error: "SELF_SIGNED_CERT_IN_CHAIN",
    },
    {
      service: NetworkCheckService.Telegram,
      host: "api.telegram.org",
      port: 443,
      isTls: true,
      usesProxy: true,
      outcome: NetworkCheckOutcome.DnsFailed,
      via: null,
      latencyMs: null,
      addresses: [],
      issuer: null,
      error: "ENOTFOUND",
    },
  ],
};

type Locale = Record<string, unknown>;

function readLocale(locale: string): Locale {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Locale;
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

const answer: (data: JSONObject) => HTTPResponse<JSONObject> = (
  data: JSONObject,
): HTTPResponse<JSONObject> => {
  return new HTTPResponse<JSONObject>(200, data, {});
};

const answerWith: (
  result: NetworkCheckResult | null,
) => HTTPResponse<JSONObject> = (
  result: NetworkCheckResult | null,
): HTTPResponse<JSONObject> => {
  return answer({
    result: result ? (JSON.parse(JSON.stringify(result)) as JSONObject) : null,
  });
};

async function renderCard(): Promise<HTMLElement> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    resources: { en: { translation: readLocale("en") } },
    interpolation: { escapeValue: false },
  });

  render(
    <I18nextProvider i18n={instance}>
      <NetworkCheckCard />
    </I18nextProvider>,
  );

  await flush();

  return screen.getByTestId("network-check");
}

// Each host's row, as its reader sees it: one space between words.
function rows(): Array<string> {
  return screen
    .queryAllByTestId("network-check-host")
    .map((row: HTMLElement): string => {
      return withoutIsolateMarks(row.textContent || "")
        .replace(/\s+/g, " ")
        .trim();
    });
}

function textOf(element: HTMLElement): string {
  return withoutIsolateMarks(element.textContent || "").replace(/\s+/g, " ");
}

function pathOf(call: Array<unknown> | undefined): string {
  const url: URL = (call?.[0] as { url: URL }).url;
  const pathname: string = new globalThis.URL(url.toString()).pathname;

  return pathname.slice(pathname.indexOf("/admin/health/"));
}

beforeEach(() => {
  mockGet.mockReset();
  mockPost.mockReset();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("readNetworkCheckAnswer", () => {
  test("no check, or an answer that is not one, is none", () => {
    expect(readNetworkCheckAnswer(null)).toBeNull();
    expect(readNetworkCheckAnswer(undefined)).toBeNull();
    expect(readNetworkCheckAnswer({})).toBeNull();
    expect(readNetworkCheckAnswer({ result: null })).toBeNull();
    expect(readNetworkCheckAnswer({ result: "reachable" })).toBeNull();
  });

  test("reads what the check found", () => {
    expect(
      readNetworkCheckAnswer({
        result: JSON.parse(JSON.stringify(RESULT)) as JSONObject,
      }),
    ).toEqual(RESULT);
  });
});

describe("the card", () => {
  test("loading the page asks what the last check found, and runs none", async () => {
    mockGet.mockResolvedValue(answerWith(null));

    const card: HTMLElement = await renderCard();

    expect(mockGet).toHaveBeenCalledTimes(1);
    expect(pathOf(mockGet.mock.calls[0])).toBe(NETWORK_CHECK_API_ROUTE);
    expect(mockPost).not.toHaveBeenCalled();
    expect(card).toHaveTextContent(NETWORK_CHECK_COPY.notChecked);
    expect(screen.getByText(NETWORK_CHECK_COPY.title)).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: NETWORK_CHECK_COPY.check }),
    ).toBeEnabled();
  });

  test("a check from the last day: each host, the feature it is for and what happened, and the DNS servers asked", async () => {
    mockGet.mockResolvedValue(answerWith(RESULT));

    const card: HTMLElement = await renderCard();

    expect(mockPost).not.toHaveBeenCalled();
    expect(card).not.toHaveTextContent(NETWORK_CHECK_COPY.notChecked);
    expect(rows()).toEqual([
      "SMS and callsapi.twilio.com:443Connection refusedECONNREFUSED",
      "Slackslack.com:443Reachable42 msThrough the proxy proxy.corp.example:3128",
      "Let's Encryptacme-v02.api.letsencrypt.org:443TLS failedSELF_SIGNED_CERT_IN_CHAINCertificate issued by Corp Inspection CA",
      "Telegramapi.telegram.org:443Name does not resolveENOTFOUND",
    ]);
    expect(textOf(card)).toContain("DNS servers: 127.0.0.11, 10.0.0.2");
    expect(textOf(card)).toContain("Checked ");
  });

  test("nothing set up that connects outside the server: says so", async () => {
    mockGet.mockResolvedValue(
      answerWith({ ...RESULT, hosts: [], resolvers: [] }),
    );

    const card: HTMLElement = await renderCard();

    expect(card).toHaveTextContent(NETWORK_CHECK_COPY.nothingToCheck);
    expect(rows()).toEqual([]);
    expect(textOf(card)).not.toContain("DNS servers:");
  });

  test.each([
    ["the answer is not one", answer({ message: "Unexpected" })],
    [
      "the route answers with an error",
      new HTTPErrorResponse(422, { message: "Only master admins" }, {}),
    ],
  ])(
    "not checked, and no error, when %s",
    async (_label: string, response: HTTPResponse<JSONObject>) => {
      mockGet.mockResolvedValue(response);

      const card: HTMLElement = await renderCard();

      expect(card).toHaveTextContent(NETWORK_CHECK_COPY.notChecked);
      expect(card).not.toHaveTextContent("Only master admins");
    },
  );

  test("not checked, and no error, when the request fails", async () => {
    mockGet.mockRejectedValue(new Error("Network Error"));

    const card: HTMLElement = await renderCard();

    expect(card).toHaveTextContent(NETWORK_CHECK_COPY.notChecked);
    expect(card).not.toHaveTextContent("Network Error");
  });

  test("the button runs a check, cannot start a second while it runs, and shows what it found", async () => {
    mockGet.mockResolvedValue(answerWith(null));

    let finish: (response: HTTPResponse<JSONObject>) => void = (): void => {
      return undefined;
    };

    mockPost.mockReturnValue(
      new Promise<HTTPResponse<JSONObject>>(
        (resolve: (response: HTTPResponse<JSONObject>) => void): void => {
          finish = resolve;
        },
      ),
    );

    await renderCard();

    const button: HTMLElement = screen.getByRole("button", {
      name: NETWORK_CHECK_COPY.check,
    });

    fireEvent.click(button);
    await flush();

    expect(mockPost).toHaveBeenCalledTimes(1);
    expect(pathOf(mockPost.mock.calls[0])).toBe(NETWORK_CHECK_API_ROUTE);
    expect((mockPost.mock.calls[0]?.[0] as { data: unknown }).data).toEqual({});
    expect(button).toBeDisabled();

    fireEvent.click(button);
    await flush();

    expect(mockPost).toHaveBeenCalledTimes(1);

    await act(async () => {
      finish(answerWith(RESULT));
    });
    await flush();

    expect(button).toBeEnabled();
    expect(rows()).toHaveLength(4);
    expect(rows()[0]).toContain("Connection refused");
    // Loading the page asked once; the button asked nothing more of it.
    expect(mockGet).toHaveBeenCalledTimes(1);
  });

  test("a check that cannot run says why, and keeps what was shown", async () => {
    mockGet.mockResolvedValue(answerWith(RESULT));
    mockPost.mockResolvedValue(
      new HTTPErrorResponse(
        500,
        { message: "connect ECONNREFUSED 127.0.0.1:5432" },
        {},
      ),
    );

    const card: HTMLElement = await renderCard();

    fireEvent.click(
      screen.getByRole("button", { name: NETWORK_CHECK_COPY.check }),
    );
    await flush();

    expect(card).toHaveTextContent("connect ECONNREFUSED 127.0.0.1:5432");
    expect(rows()).toHaveLength(4);
    expect(
      screen.getByRole("button", { name: NETWORK_CHECK_COPY.check }),
    ).toBeEnabled();
  });

  test("a request that fails says why", async () => {
    mockGet.mockResolvedValue(answerWith(null));
    mockPost.mockRejectedValue(new Error("Network Error"));

    const card: HTMLElement = await renderCard();

    fireEvent.click(
      screen.getByRole("button", { name: NETWORK_CHECK_COPY.check }),
    );
    await flush();

    expect(card).toHaveTextContent("Network Error");
    expect(card).toHaveTextContent(NETWORK_CHECK_COPY.notChecked);
  });
});

describe("its words", () => {
  const keys: Array<string> = [
    NETWORK_CHECK_COPY.title,
    NETWORK_CHECK_COPY.description,
    NETWORK_CHECK_COPY.check,
    NETWORK_CHECK_COPY.notChecked,
    NETWORK_CHECK_COPY.nothingToCheck,
    NETWORK_CHECK_COPY.checkedAt,
    NETWORK_CHECK_COPY.resolvers,
    NETWORK_CHECK_COPY.via,
    NETWORK_CHECK_COPY.issuer,
    ...Object.values(NETWORK_CHECK_COPY.outcomes),
    ...Object.values(INSTALLATION_HEALTH_NETWORK_SERVICE_TITLES),
  ];

  test("every outcome has its words", () => {
    for (const outcome of Object.values(NetworkCheckOutcome)) {
      expect(NETWORK_CHECK_COPY.outcomes[outcome].length).toBeGreaterThan(0);
    }
  });

  test.each(["en", ...ADMIN_DASHBOARD_LANGUAGES])(
    "%s has each, with its placeholders",
    (locale: string) => {
      const words: Locale = readLocale(locale);

      for (const key of keys) {
        expect({ locale, key, has: typeof words[key] }).toEqual({
          locale,
          key,
          has: "string",
        });
        expect(getTemplatePlaceholders(String(words[key])).sort()).toEqual(
          getTemplatePlaceholders(key).sort(),
        );
      }
    },
  );
});
