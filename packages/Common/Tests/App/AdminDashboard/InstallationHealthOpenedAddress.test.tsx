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
 * THE ADMIN DASHBOARD OPENED AT ANOTHER ADDRESS THAN ITS LINKS (#12777).
 *
 * The page knows where it was opened (window.location.origin, here
 * http://localhost) and what HOST and HTTP_PROTOCOL are (its env.js). When
 * they disagree, What needs attention says so - even when the doctor's
 * answer never arrives, as it does not when the page's requests go to an
 * address the browser cannot reach - and sends where it was opened to the
 * server, whose finding, with the fix for how it was installed, takes the
 * browser's place.
 */

const mockGet: MockFunction = getJestMockFunction();

let mockHttpProtocol: string = "https://";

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

/*
 * HOST is localhost, where this page is opened; HTTP_PROTOCOL is whatever
 * the test sets - https, unless it says otherwise - and the server is
 * self-hosted.
 */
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
      return mockHttpProtocol;
    },
  });

  return mockedConfig;
});

import InstallationHealthSummary from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstallationHealthSummary";
import { InstallationHealthFindingsState } from "../../../../App/FeatureSet/AdminDashboard/src/Utils/InstallationHealthFindings";
import {
  getAddressFindings,
  getOpenedAt,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/BrowserHealthFindings";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthFacts,
  InstallationHealthFindingId,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { SERVER_INSTALL_KIND_ENVIRONMENT_KEY } from "../../../Types/InstallationHealth/InstallKindWords";
import OpenedAddressUtil from "../../../Types/InstallationHealth/OpenedAddress";
import { JSONObject } from "../../../Types/JSON";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import User from "../../../UI/Utils/User";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

const EARLIER: string = "2026-12-04T09:30:00.000Z";

const ADDRESS_ROW: string = `installation-health-${InstallationHealthFindingId.AddressMismatch}`;

function readLocale(locale: string): Record<string, unknown> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, unknown>;
}

async function renderCard(
  card: React.ReactElement = <InstallationHealthSummary />,
): Promise<void> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    resources: { en: { translation: readLocale("en") } },
    interpolation: { escapeValue: false },
  });

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>{card}</MemoryRouter>
    </I18nextProvider>,
  );

  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

function healthyFacts(): InstallationHealthFacts {
  return {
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
}

function answerOf(facts: InstallationHealthFacts): JSONObject {
  const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
    facts: facts,
    addressProof: null,
    checkedAt: EARLIER,
  });

  return JSON.parse(JSON.stringify(answer)) as JSONObject;
}

beforeEach(() => {
  mockGet.mockReset();
  mockHttpProtocol = "https://";
  jest.spyOn(User, "isMasterAdmin").mockReturnValue(true);
});

afterEach(() => {
  cleanup();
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

describe("the browser's own address check", () => {
  test("this page's address is its origin", () => {
    expect(getOpenedAt()).toBe("http://localhost");
  });

  test("opened over http while HTTP_PROTOCOL is https: one warning naming both", () => {
    const findings: ReturnType<typeof getAddressFindings> =
      getAddressFindings();

    expect(findings).toHaveLength(1);
    expect(findings[0]!.sentence).toBe(
      "You opened OneUptime at http://localhost (HOST localhost, HTTP_PROTOCOL http), but HOST is localhost and HTTP_PROTOCOL is https, so links in emails and SMS point to https://localhost.",
    );
    // The browser cannot tell how the server was installed: both fixes.
    expect(findings[0]!.fix).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.AddressMismatch]
        .fix,
    );
  });

  test("on the standalone quickstart, the fix names the .env beside compose.quickstart.yml", () => {
    process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY] =
      ServerInstallKind.DockerComposeQuickstart;

    try {
      const findings: ReturnType<typeof getAddressFindings> =
        getAddressFindings();

      expect(findings).toHaveLength(1);
      expect(findings[0]!.fix).toBe(
        INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX.dockerComposeQuickstart,
      );
      expect(findings[0]!.fixSentence).toContain(
        "in .env beside compose.quickstart.yml",
      );
      expect(findings[0]!.fixSentence).not.toMatch(/config\.env|npm|helm/i);
    } finally {
      delete process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY];
    }
  });

  test("opened where HOST and HTTP_PROTOCOL point: nothing", () => {
    mockHttpProtocol = "http://";

    expect(getAddressFindings()).toEqual([]);
  });
});

describe("What needs attention", () => {
  test("sends the server where the page was opened", async () => {
    mockGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(200, answerOf(healthyFacts()), {}),
    );

    await renderCard();

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;

    expect(
      new globalThis.URL(url.toString()).searchParams.get("openedAt"),
    ).toBe("http://localhost");
  });

  test("says the mismatch even when the doctor's answer cannot be read", async () => {
    mockGet.mockResolvedValue(
      new HTTPErrorResponse(502, { message: "Bad Gateway" }, {}),
    );

    await renderCard();

    const card: HTMLElement = screen.getByTestId("installation-health");

    expect(
      within(card).getByTestId("installation-health-load-failed"),
    ).toBeVisible();
    expect(within(card).getByTestId(ADDRESS_ROW)).toHaveTextContent(
      "You opened OneUptime at http://localhost (HOST localhost, HTTP_PROTOCOL http), but HOST is localhost and HTTP_PROTOCOL is https",
    );
    // The guide is in the fold, with the fix (#13560).
    openFold(within(card).getByTestId(ADDRESS_ROW));
    expect(
      within(within(card).getByTestId(ADDRESS_ROW)).getByRole("link", {
        name: "Read the guide",
      }),
    ).toHaveAttribute(
      "href",
      "/docs/installation/self-hosting-guide#turn-on-https",
    );
  });

  test("a server with nothing else to say is not all right: the mismatch is counted", async () => {
    mockGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(200, answerOf(healthyFacts()), {}),
    );

    await renderCard();

    expect(screen.queryByTestId("installation-health-all-right")).toBeNull();
    expect(screen.getAllByRole("listitem")).toHaveLength(1);
    // Counted in the card's verdict, in its words (#12795).
    expect(
      screen.getByTestId("installation-health-warn-count"),
    ).toHaveTextContent("1 to watch");
  });

  test("the cards under it are told the mismatch with the server's findings (#12795)", async () => {
    mockGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(200, answerOf(healthyFacts()), {}),
    );
    const told: Array<InstallationHealthFindingsState> = [];

    await renderCard(
      <InstallationHealthSummary
        onFindings={(state: InstallationHealthFindingsState): void => {
          told.push(state);
        }}
      />,
    );

    const last: InstallationHealthFindingsState | undefined =
      told[told.length - 1];

    expect(last?.kind).toBe("answer");
    expect(
      last?.kind === "answer"
        ? last.findings.map((finding: { id: string }): string => {
            return finding.id;
          })
        : null,
    ).toEqual([InstallationHealthFindingId.AddressMismatch]);
  });

  test("the server's own finding, with the fix for how it was installed, takes the browser's place", async () => {
    mockGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        answerOf({
          ...healthyFacts(),
          addressMismatch: OpenedAddressUtil.getMismatch({
            openedAt: "http://localhost",
            host: "localhost",
            httpProtocol: "https",
            installKind: ServerInstallKind.DockerCompose,
          }),
        }),
        {},
      ),
    );

    await renderCard();

    const rows: Array<HTMLElement> = screen.getAllByTestId(ADDRESS_ROW);

    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveTextContent(
      "If people open OneUptime at http://localhost, set HOST=localhost and HTTP_PROTOCOL=http in config.env, then run npm start. Otherwise, open OneUptime at https://localhost.",
    );
  });

  test("opened where HOST and HTTP_PROTOCOL point: everything looks right", async () => {
    mockHttpProtocol = "http://";
    mockGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(200, answerOf(healthyFacts()), {}),
    );

    await renderCard();

    expect(screen.getByTestId("installation-health-all-right")).toBeVisible();
    expect(screen.queryByTestId(ADDRESS_ROW)).toBeNull();
  });
});

describe("its words", () => {
  const WORDS: Array<string> = [
    INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.AddressMismatch]
      .title,
    INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.AddressMismatch]
      .words,
    INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.AddressMismatch].fix,
    INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX.dockerCompose,
    INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX.kubernetes,
    INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX.dockerComposeQuickstart,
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

    for (const key of WORDS) {
      expect({ locale, key, has: typeof words[key] }).toEqual({
        locale,
        key,
        has: "string",
      });
      expect(getTemplatePlaceholders(String(words[key])).sort()).toEqual(
        getTemplatePlaceholders(key).sort(),
      );
    }
  });
});
