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
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * ONEUPTIME HEALTH > NETWORK & DOMAINS (#12982), ON EVERY EDITION.
 *
 * Opening the page reads what the checks last found
 * (GET /admin/health/network); when none ran in the last day it runs them
 * once (POST, with the address check), and Run again runs them now. Four
 * cards: your address, visitor addresses, custom domains and outbound. A
 * row that failed is red and carries its finding: the words and the fix
 * `npm run doctor` and diagnose.sh print, for the proxy the check named.
 * Copy for support copies all of it.
 *
 * The admin API is a stand-in; the page's answer is built as the server
 * builds it (NetworkPageUtil), and the locale files are the real ones.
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

import HealthNetwork, {
  NETWORK_PAGE_COPY,
  NetworkAndDomains,
  isNothingChecked,
  readNetworkPage,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Network";
import { NETWORK_CHECK_API_ROUTE } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/NetworkCheckWords";
import HealthSideMenu from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/SideMenu";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import AddressCheckUtil, {
  AddressCheckOutcome,
  AddressCheckProxy,
  AddressCheckReason,
  AddressCheckResult,
  AddressCheckStep,
} from "../../../Types/InstallationHealth/AddressCheck";
import {
  NetworkCheckOutcome,
  NetworkCheckResult,
  NetworkCheckService,
} from "../../../Types/InstallationHealth/NetworkCheck";
import NetworkPageUtil, {
  NETWORK_PAGE_FAILURE_CAUSE_TITLES,
  NetworkPageAnswer,
  NetworkPageFacts,
} from "../../../Types/InstallationHealth/NetworkPage";
import { CertificateOrderFailureCause } from "../../../Types/CustomDomain/CertificateOrderFailureCause";
import {
  PROXY_FIXES,
  ProxyFixKind,
} from "../../../Types/InstallationHealth/ProxyFixes";
import { JSONObject } from "../../../Types/JSON";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

const ADDRESS: string = "https://oneuptime.example.com";
const ACME: string = "acme-v02.api.letsencrypt.org";

// Behind Nginx that passes no Upgrade header on: everything else gets through.
const NGINX_DROPS_UPGRADE: AddressCheckResult = {
  checkedAt: new Date().toISOString(),
  address: ADDRESS,
  proxy: AddressCheckProxy.Nginx,
  server: "nginx/1.24.0",
  proxyHeaders: [],
  forwardedForCount: 2,
  steps: [
    AddressCheckUtil.stepOf({
      step: AddressCheckStep.Dns,
      outcome: AddressCheckOutcome.Ok,
      value: "203.0.113.10",
    }),
    AddressCheckUtil.stepOf({
      step: AddressCheckStep.Reach,
      outcome: AddressCheckOutcome.Ok,
      status: 200,
    }),
    AddressCheckUtil.stepOf({
      step: AddressCheckStep.WebSocket,
      outcome: AddressCheckOutcome.Failed,
      reason: AddressCheckReason.UpgradeDropped,
      status: 400,
    }),
  ],
};

// Let's Encrypt dropped by a firewall; the update check reached.
const ACME_BLOCKED: NetworkCheckResult = {
  checkedAt: new Date().toISOString(),
  resolvers: ["127.0.0.11"],
  hosts: [
    {
      service: NetworkCheckService.Certificates,
      host: ACME,
      port: 443,
      isTls: true,
      usesProxy: true,
      outcome: NetworkCheckOutcome.TimedOut,
      via: null,
      latencyMs: null,
      addresses: ["172.65.32.248"],
      issuer: null,
      error: "ETIMEDOUT",
    },
    {
      service: NetworkCheckService.Updates,
      host: "api.github.com",
      port: 443,
      isTls: true,
      usesProxy: true,
      outcome: NetworkCheckOutcome.Reachable,
      via: null,
      latencyMs: 84,
      addresses: ["140.82.112.6"],
      issuer: "Sectigo",
      error: null,
    },
  ],
};

const pageWith: (facts?: Partial<NetworkPageFacts>) => NetworkPageAnswer = (
  facts: Partial<NetworkPageFacts> = {},
): NetworkPageAnswer => {
  return NetworkPageUtil.build({
    facts: {
      installKind: ServerInstallKind.DockerCompose,
      publicAddress: ADDRESS,
      address: null,
      servedCertificate: null,
      visitors: { trustedProxyHops: 1, windowDays: 30, sharedAddresses: [] },
      customDomainCounts: { total: 0, verified: 0, issued: 0, uploaded: 0 },
      customDomainCertificates: {
        failing: 0,
        expiring: 0,
        uploadedExpiring: 0,
        reasons: [],
      },
      tlsCertificateIssues: [],
      network: null,
      ...facts,
    },
    readAt: new Date(),
  });
};

const CHECKED: NetworkPageAnswer = pageWith({
  address: NGINX_DROPS_UPGRADE,
  network: ACME_BLOCKED,
});

const answerWith: (page: NetworkPageAnswer) => HTTPResponse<JSONObject> = (
  page: NetworkPageAnswer,
): HTTPResponse<JSONObject> => {
  return new HTTPResponse<JSONObject>(
    200,
    JSON.parse(
      JSON.stringify({ result: page.network, page: page }),
    ) as JSONObject,
    {},
  );
};

function readLocale(locale: string): Record<string, unknown> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, unknown>;
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 10; i++) {
      await Promise.resolve();
    }
  });
}

async function open(
  element: React.ReactElement = <NetworkAndDomains />,
): Promise<void> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: readLocale("en") } },
    interpolation: { escapeValue: false },
  });

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>{element}</MemoryRouter>
    </I18nextProvider>,
  );

  await flush();
}

const textOf: (element: HTMLElement) => string = (
  element: HTMLElement,
): string => {
  return withoutIsolateMarks(element.textContent || "").replace(/\s+/g, " ");
};

function pathOf(call: Array<unknown> | undefined): string {
  const url: URL = (call?.[0] as { url: URL }).url;
  const pathname: string = new globalThis.URL(url.toString()).pathname;

  return pathname.slice(pathname.indexOf("/admin/health/"));
}

let writeText: MockFunction;

beforeEach(() => {
  mockGet.mockReset();
  mockPost.mockReset();
  writeText = getJestMockFunction();
  Object.defineProperty(window.navigator, "clipboard", {
    configurable: true,
    value: { writeText: writeText },
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("reading the page", () => {
  test("an answer that is not the page is none; one checked in the last day is something checked", () => {
    expect(readNetworkPage(null)).toBeNull();
    expect(readNetworkPage({ result: null })).toBeNull();
    expect(readNetworkPage({ page: "network" })).toBeNull();
    expect(
      isNothingChecked(readNetworkPage(answerWith(pageWith()).data)!),
    ).toBe(true);
    expect(isNothingChecked(readNetworkPage(answerWith(CHECKED).data)!)).toBe(
      false,
    );
  });
});

describe("opening the page", () => {
  test("reads what the checks last found, and with one from the last day runs none", async () => {
    mockGet.mockResolvedValue(answerWith(CHECKED));

    await open();

    expect(mockGet).toHaveBeenCalledTimes(1);
    expect(pathOf(mockGet.mock.calls[0])).toBe(NETWORK_CHECK_API_ROUTE);
    expect(mockPost).not.toHaveBeenCalled();

    // Every section.
    for (const testId of [
      "network-address",
      "network-visitors",
      "network-custom-domains",
      "network-outbound",
    ]) {
      expect(screen.getByTestId(testId)).toBeVisible();
    }
  });

  test("with nothing checked in the last day, runs the checks once, the address check with them", async () => {
    mockGet.mockResolvedValue(answerWith(pageWith()));
    mockPost.mockResolvedValue(answerWith(CHECKED));

    await open();
    await flush();

    expect(mockPost).toHaveBeenCalledTimes(1);
    expect(pathOf(mockPost.mock.calls[0])).toBe(NETWORK_CHECK_API_ROUTE);
    expect((mockPost.mock.calls[0]?.[0] as { data: unknown }).data).toEqual({
      address: true,
    });
    expect(screen.getByTestId("network-row-address-websocket")).toHaveAttribute(
      "data-state",
      "failed",
    );
  });

  test("a page that cannot be read says so, in the server's words", async () => {
    mockGet.mockResolvedValue(
      new HTTPErrorResponse(500, { message: "Only master admins" }, {}),
    );

    await open();

    expect(document.body.textContent).toContain("Only master admins");
    expect(mockPost).not.toHaveBeenCalled();
  });
});

describe("what failed, with its fix", () => {
  test("a proxy that strips the Upgrade headers turns the WebSocket row red, with Nginx's fix, and names the proxy", async () => {
    mockGet.mockResolvedValue(answerWith(CHECKED));

    await open();

    const row: HTMLElement = screen.getByTestId(
      "network-row-address-websocket",
    );

    expect(row).toHaveAttribute("data-state", "failed");
    expect(textOf(row)).toContain(
      PROXY_FIXES[ProxyFixKind.WebSocket].byProxy[AddressCheckProxy.Nginx]!,
    );
    // Under the check it is about, its finding's fix is open from the start (#13560).
    expect(
      within(row).getByTestId("installation-health-finding-fold"),
    ).toBeVisible();
    expect(
      within(row).getByTestId("installation-health-finding-fold-toggle"),
    ).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByTestId("network-proxy")).toHaveTextContent(
      "In front of OneUptime: Nginx",
    );
    expect(screen.getByTestId("network-row-address-reach")).toHaveAttribute(
      "data-state",
      "ok",
    );
  });

  test("Let's Encrypt blocked turns its Outbound row red, naming the host, the route and the fix", async () => {
    mockGet.mockResolvedValue(answerWith(CHECKED));

    await open();

    const row: HTMLElement = screen.getByTestId(
      `network-row-outbound-${NetworkCheckService.Certificates}-${ACME}-443`,
    );

    expect(row).toHaveAttribute("data-state", "failed");
    expect(textOf(row)).toContain(`${ACME}:443`);
    expect(textOf(row)).toContain("Direct");
    expect(textOf(row)).toContain(
      `Allow OneUptime's server to connect to ${ACME} on port 443`,
    );

    const updates: HTMLElement = screen.getByTestId(
      `network-row-outbound-${NetworkCheckService.Updates}-api.github.com-443`,
    );

    expect(updates).toHaveAttribute("data-state", "ok");
    expect(textOf(updates)).toContain("84 ms");
  });
});

describe("Custom domains", () => {
  test("counted, with why renewals fail: no finding names a project's domain (#13012)", async () => {
    mockGet.mockResolvedValue(
      answerWith(
        pageWith({
          customDomainCounts: { total: 3, verified: 3, issued: 2, uploaded: 1 },
          customDomainCertificates: {
            failing: 2,
            expiring: 1,
            uploadedExpiring: 1,
            reasons: [
              { cause: CertificateOrderFailureCause.CnameRemoved, domains: 2 },
            ],
          },
        }),
      ),
    );

    await open();

    const card: HTMLElement = screen.getByTestId("network-custom-domains");

    expect(
      screen.getByTestId("network-custom-domains-failing"),
    ).toHaveTextContent("2");
    expect(
      screen.getByTestId("network-custom-domains-uploadedExpiring"),
    ).toHaveTextContent("1");
    expect(
      screen.getByTestId("network-custom-domains-reasons"),
    ).toHaveTextContent(
      NETWORK_PAGE_FAILURE_CAUSE_TITLES[
        CertificateOrderFailureCause.CnameRemoved
      ],
    );
    expect(
      card.querySelector("[data-testid^='installation-health-']"),
    ).toBeNull();
  });
});

describe("the buttons", () => {
  test("Run again runs both checks now, and cannot start a second while they run", async () => {
    mockGet.mockResolvedValue(answerWith(CHECKED));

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

    await open();

    const button: HTMLElement = screen.getByTestId("network-run-again");

    fireEvent.click(button);
    await flush();

    expect(mockPost).toHaveBeenCalledTimes(1);
    expect((mockPost.mock.calls[0]?.[0] as { data: unknown }).data).toEqual({
      address: true,
    });
    expect(button).toBeDisabled();
    expect(screen.getByTestId("network-read-at")).toHaveTextContent(
      NETWORK_PAGE_COPY.checking,
    );

    fireEvent.click(button);
    await flush();

    expect(mockPost).toHaveBeenCalledTimes(1);

    await act(async () => {
      finish(answerWith(CHECKED));
    });
    await flush();

    expect(button).toBeEnabled();
  });

  test("a check that cannot run says why, and keeps what was shown", async () => {
    mockGet.mockResolvedValue(answerWith(CHECKED));
    mockPost.mockResolvedValue(
      new HTTPErrorResponse(500, { message: "connect ECONNREFUSED" }, {}),
    );

    await open();

    fireEvent.click(screen.getByTestId("network-run-again"));
    await flush();

    expect(document.body.textContent).toContain("connect ECONNREFUSED");
    expect(screen.getByTestId("network-row-address-websocket")).toHaveAttribute(
      "data-state",
      "failed",
    );
  });

  test("Copy for support copies the whole page, each finding with its sentence and fix", async () => {
    mockGet.mockResolvedValue(answerWith(CHECKED));
    writeText.mockResolvedValue(undefined);

    await open();

    fireEvent.click(screen.getByTestId("network-copy-for-support"));
    await flush();

    expect(writeText).toHaveBeenCalledWith(
      NetworkPageUtil.toSupportText(readNetworkPage(answerWith(CHECKED).data)!),
    );
    expect(screen.getByTestId("network-copy-note")).toHaveTextContent(
      NETWORK_PAGE_COPY.copied,
    );
  });

  test("a browser that does not let the page copy: says to download the Support Bundle", async () => {
    mockGet.mockResolvedValue(answerWith(CHECKED));
    writeText.mockRejectedValue(new Error("NotAllowedError"));

    await open();

    fireEvent.click(screen.getByTestId("network-copy-for-support"));
    await flush();

    expect(screen.getByTestId("network-copy-note")).toHaveTextContent(
      NETWORK_PAGE_COPY.copyFailed,
    );
  });
});

describe("the page", () => {
  test("is OneUptime Health > Network & domains, and the Health menu opens it, after Global Probes", async () => {
    mockGet.mockResolvedValue(answerWith(CHECKED));

    await open(<HealthNetwork />);

    expect(screen.getByTestId("network-and-domains")).toBeVisible();
    expect((RouteMap[PageMap.HEALTH_NETWORK] as Route).toString()).toBe(
      "/admin/health/network",
    );

    cleanup();
    await open(<HealthSideMenu />);

    const network: HTMLElement = screen
      .getByText(NETWORK_PAGE_COPY.title)
      .closest("a") as HTMLElement;
    const probes: HTMLElement = screen
      .getByText("Global Probes")
      .closest("a") as HTMLElement;

    expect(network).toHaveAttribute("href", "/admin/health/network");
    expect(
      probes.compareDocumentPosition(network) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("each of its words has a key in every language of the Admin Dashboard, with the same placeholders", () => {
    const keys: Array<string> = [
      NETWORK_PAGE_COPY.title,
      NETWORK_PAGE_COPY.runAgain,
      NETWORK_PAGE_COPY.copyForSupport,
      NETWORK_PAGE_COPY.copied,
      NETWORK_PAGE_COPY.copyFailed,
      NETWORK_PAGE_COPY.checking,
      NETWORK_PAGE_COPY.readAt,
      NETWORK_PAGE_COPY.loadFailed,
      NETWORK_PAGE_COPY.addressTitle,
      NETWORK_PAGE_COPY.addressDescription,
      NETWORK_PAGE_COPY.proxyInFront,
      NETWORK_PAGE_COPY.visitorsTitle,
      NETWORK_PAGE_COPY.visitorsDescription,
      NETWORK_PAGE_COPY.customDomainsTitle,
      NETWORK_PAGE_COPY.customDomainsDescription,
      NETWORK_PAGE_COPY.noCustomDomains,
      NETWORK_PAGE_COPY.customDomainsNotRead,
      NETWORK_PAGE_COPY.reasons,
      NETWORK_PAGE_COPY.outboundTitle,
      NETWORK_PAGE_COPY.outboundDescription,
      ...Object.values(NETWORK_PAGE_COPY.counts),
      ...Object.values(NETWORK_PAGE_COPY.states),
    ];
    const locales: Array<string> = fs
      .readdirSync(LOCALES_DIR)
      .filter((file: string): boolean => {
        return file.endsWith(".json");
      })
      .map((file: string): string => {
        return file.replace(/\.json$/, "");
      });

    expect(locales.length).toBeGreaterThanOrEqual(18);

    for (const locale of locales) {
      const strings: Record<string, unknown> = readLocale(locale);

      for (const key of keys) {
        expect({ locale, key, has: typeof strings[key] }).toEqual({
          locale,
          key,
          has: "string",
        });
        expect(getTemplatePlaceholders(strings[key] as string).sort()).toEqual(
          getTemplatePlaceholders(key).sort(),
        );
      }
    }
  });
});
