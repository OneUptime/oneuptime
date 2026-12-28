import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * What the shared visitor address's finding says, on What needs attention
 * (VisitorAddressesInFinding). The landing page's card that said it a second
 * time is gone (#13558).
 *
 * OneUptime counts a visitor by their address. When several people signed in
 * from one private network address in the last 30 days
 * (GET /admin/health/visitor-addresses), it counts them as one visitor, and
 * only the operator can change what hands it that address. The finding:
 *
 *   - says its own fix while there is nothing more to say: nothing checked,
 *     nothing shared, an error, an answer that is not one;
 *   - lists the shared addresses, how many people each, and how many more
 *     there are;
 *   - names the settings that change it - IPv6 for OneUptime's network in
 *     docker-compose.override.yml with Docker Compose, and behind a proxy
 *     of the operator's own TRUSTED_PROXY_HOPS=2, never without making the
 *     proxy the only way in first (OneUptime's ports on 127.0.0.1 when the
 *     proxy is on the same server); nginx.service.externalTrafficPolicy:
 *     Local with the Helm chart, and externalTrafficPolicy: Local on the
 *     ingress controller's own Service behind one (#12792); and behind a
 *     load balancer that ends the connection itself, the PROXY protocol,
 *     INGRESS_PROXY_PROTOCOL=true or nginx.proxyProtocol.enabled: true
 *     (#12980) - and opens the guides that say how;
 *   - reads in every language the Admin Dashboard speaks, with the settings
 *     exactly as written.
 *
 * The admin API is a stand-in; the locale files are the real ones.
 */

const mockGet: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockGet(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return err instanceof Error ? err.message : String(err);
      },
    },
  };
});

import {
  summarizeVisitorAddresses,
  VISITOR_ADDRESSES_API_ROUTE,
  VISITOR_ADDRESSES_COMPOSE_GUIDE,
  VISITOR_ADDRESSES_COPY,
  VISITOR_ADDRESSES_KUBERNETES_GUIDE,
  VisitorAddressesInFinding,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/VisitorAddressesSummary";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import { withNoBreakSpacesInLocale } from "../../../Types/NoBreakSpaces";
import { isRightToLeftLanguage } from "../../../Types/ReadingDirection";
import { isolated, withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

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

const OTHER_LOCALES: Array<string> = [...ADMIN_DASHBOARD_LANGUAGES];

const PLACEHOLDER: RegExp = /\{\{\s*[\w.]+\s*\}\}/g;

// The suffix a locale's "one" form of a plural is kept under.
const ONE_FORM_SUFFIX: RegExp = /_one$/;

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

const answer: (data: JSONObject) => HTTPResponse<JSONObject> = (
  data: JSONObject,
): HTTPResponse<JSONObject> => {
  return new HTTPResponse<JSONObject>(200, data, {});
};

const SHARED: JSONObject = {
  checked: true,
  windowDays: 30,
  minimumPeople: 2,
  trustedProxyHops: 1,
  addressCount: 5,
  addresses: [
    {
      address: "172.18.0.1",
      people: 6,
      lastSeenAt: "2026-10-19T08:00:00.000Z",
    },
    {
      address: "10.244.1.1",
      people: 3,
      lastSeenAt: "2026-10-18T08:00:00.000Z",
    },
    {
      address: "fdf9:9ef6:88c2::1",
      people: 2,
      lastSeenAt: "2026-10-17T08:00:00.000Z",
    },
  ],
};

// The finding's own fix, which it says until the addresses are read.
const OWN_FIX: string = "Set what hands OneUptime each visitor's address.";

async function renderIn(locale: string): Promise<HTMLElement | null> {
  const instance: i18n = await instanceFor(locale);

  render(
    <I18nextProvider i18n={instance}>
      <VisitorAddressesInFinding>
        <p data-testid="finding-own-fix">{OWN_FIX}</p>
      </VisitorAddressesInFinding>
    </I18nextProvider>,
  );

  await flush();

  return screen.queryByTestId("visitor-addresses-in-finding");
}

beforeEach(() => {
  mockGet.mockReset();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("summarizeVisitorAddresses", () => {
  test("nothing to say without an answer, without a check, or with nothing shared", () => {
    expect(summarizeVisitorAddresses(null)).toBeNull();
    expect(summarizeVisitorAddresses(undefined)).toBeNull();
    expect(summarizeVisitorAddresses({})).toBeNull();
    expect(summarizeVisitorAddresses({ ...SHARED, checked: false })).toBeNull();
    expect(
      summarizeVisitorAddresses({ ...SHARED, checked: "true" }),
    ).toBeNull();
    expect(
      summarizeVisitorAddresses({ checked: true, addresses: [] }),
    ).toBeNull();
    expect(
      summarizeVisitorAddresses({ checked: true, addresses: "172.18.0.1" }),
    ).toBeNull();
  });

  test("keeps the rows that are an address with people", () => {
    expect(
      summarizeVisitorAddresses({
        checked: true,
        addressCount: 2,
        addresses: [
          { address: " 172.18.0.1 ", people: 4 },
          { address: "", people: 3 },
          { address: 10, people: 3 },
          { address: "10.0.0.1", people: 0 },
          { address: "10.0.0.2", people: "two" },
          null,
          { address: "10.0.0.3", people: "2" },
        ],
      }),
    ).toEqual({
      addresses: [
        { address: "172.18.0.1", people: 4 },
        { address: "10.0.0.3", people: 2 },
      ],
      addressCount: 2,
    });
  });

  test("counts at least the addresses it lists", () => {
    expect(
      summarizeVisitorAddresses({
        checked: true,
        addressCount: 1,
        addresses: [
          { address: "10.0.0.1", people: 2 },
          { address: "10.0.0.2", people: 2 },
        ],
      })?.addressCount,
    ).toBe(2);
    expect(summarizeVisitorAddresses(SHARED)?.addressCount).toBe(5);
  });
});

describe("the finding's advice", () => {
  test("asks the visitor addresses route", async () => {
    mockGet.mockResolvedValue(answer(SHARED));

    await renderIn("en");

    expect(mockGet).toHaveBeenCalledTimes(1);

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;
    const pathname: string = new globalThis.URL(url.toString()).pathname;

    expect(pathname.slice(pathname.indexOf("/admin/health/"))).toBe(
      VISITOR_ADDRESSES_API_ROUTE,
    );
  });

  test.each([
    ["nothing was checked", { ...SHARED, checked: false, addresses: [] }],
    ["nobody shares an address", { ...SHARED, addresses: [], addressCount: 0 }],
    ["the answer is not one", { message: "Unexpected" }],
  ])(
    "says only its own fix when %s",
    async (_label: string, data: JSONObject) => {
      mockGet.mockResolvedValue(answer(data));

      expect(await renderIn("en")).toBeNull();
      expect(screen.getByTestId("finding-own-fix")).toHaveTextContent(OWN_FIX);
    },
  );

  test("says only its own fix when the route answers with an error", async () => {
    mockGet.mockResolvedValue(
      new HTTPErrorResponse(422, { message: "Only master admins" }, {}),
    );

    expect(await renderIn("en")).toBeNull();
    expect(screen.getByTestId("finding-own-fix")).toBeInTheDocument();
  });

  test("says only its own fix when the request fails", async () => {
    mockGet.mockRejectedValue(new Error("Network Error"));

    expect(await renderIn("en")).toBeNull();
    expect(screen.getByTestId("finding-own-fix")).toBeInTheDocument();
  });

  test("lists each shared address with how many people, and how many more there are", async () => {
    mockGet.mockResolvedValue(answer(SHARED));

    const card: HTMLElement | null = await renderIn("en");

    expect(card).not.toBeNull();
    // Its addresses say more than its own fix, which steps aside.
    expect(screen.queryByTestId("finding-own-fix")).toBeNull();

    const list: HTMLElement = screen.getByTestId("visitor-addresses-list");
    const rows: Array<string> = within(list)
      .getAllByRole("listitem")
      .map((row: HTMLElement): string => {
        return row.textContent || "";
      });

    expect(rows).toEqual([
      "172.18.0.16 people",
      "10.244.1.13 people",
      "fdf9:9ef6:88c2::12 people",
      "2 more",
    ]);
  });

  test("names the settings that change it, exactly as written", async () => {
    mockGet.mockResolvedValue(answer(SHARED));

    const card: HTMLElement = (await renderIn("en")) as HTMLElement;
    const settings: Array<string> = Array.from(
      card.querySelectorAll("code"),
    ).map((element: Element): string => {
      return element.textContent || "";
    });

    expect(settings).toEqual([
      "docker-compose.override.yml",
      "TRUSTED_PROXY_HOPS=2",
      "127.0.0.1",
      "nginx.service.externalTrafficPolicy: Local",
      "externalTrafficPolicy: Local",
      "INGRESS_PROXY_PROTOCOL=true",
      "nginx.proxyProtocol.enabled: true",
    ]);
    expect(card.textContent).toContain(
      "Docker Compose: when people come over IPv6, turn IPv6 on for OneUptime's network in docker-compose.override.yml.",
    );
    expect(card.textContent).toContain(
      "Docker Compose behind a proxy of your own: make the proxy the only way in, then set TRUSTED_PROXY_HOPS=2. With the proxy on the same server, publish OneUptime's ports on 127.0.0.1 only.",
    );
    expect(card.textContent).toContain(
      "Kubernetes: set nginx.service.externalTrafficPolicy: Local in the Helm chart's values.",
    );
    // Not the gateway's Service, which the chart makes internal behind one.
    expect(card.textContent).toContain(
      "Kubernetes behind your own ingress controller: set externalTrafficPolicy: Local on the controller's own Service instead.",
    );
    // A load balancer that ends the connection: the PROXY protocol (#12980).
    expect(card.textContent).toContain(
      "Behind a load balancer that ends the connection itself (DigitalOcean, Hetzner, Linode, an AWS Classic Load Balancer): have it send the PROXY protocol, and set INGRESS_PROXY_PROTOCOL=true on Docker Compose or nginx.proxyProtocol.enabled: true in the Helm chart's values.",
    );
    expect(card.textContent).toContain(VISITOR_ADDRESSES_COPY.nothingToChange);
  });

  test("opens the Docker Compose and Kubernetes guides, each in a new tab", async () => {
    mockGet.mockResolvedValue(answer(SHARED));

    await renderIn("en");

    const guides: Array<[string | null, string | null]> = [
      screen.getByRole("link", { name: VISITOR_ADDRESSES_COPY.composeGuide }),
      screen.getByRole("link", {
        name: VISITOR_ADDRESSES_COPY.kubernetesGuide,
      }),
    ].map((link: HTMLElement): [string | null, string | null] => {
      return [link.getAttribute("href"), link.getAttribute("target")];
    });

    expect(guides).toEqual([
      [VISITOR_ADDRESSES_COMPOSE_GUIDE, "_blank"],
      [VISITOR_ADDRESSES_KUBERNETES_GUIDE, "_blank"],
    ]);
    expect(VISITOR_ADDRESSES_COMPOSE_GUIDE).toBe(
      "/docs/installation/docker-compose#visitor-addresses",
    );
    expect(VISITOR_ADDRESSES_KUBERNETES_GUIDE).toBe(
      "https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#visitor-addresses",
    );
  });
});

// Every sentence the advice looks up, by its English key.
const SENTENCES: Array<string> = [
  VISITOR_ADDRESSES_COPY.cause,
  VISITOR_ADDRESSES_COPY.composeIpv6,
  VISITOR_ADDRESSES_COPY.composeProxy,
  VISITOR_ADDRESSES_COPY.kubernetes,
  VISITOR_ADDRESSES_COPY.kubernetesIngress,
  VISITOR_ADDRESSES_COPY.loadBalancer,
  VISITOR_ADDRESSES_COPY.nothingToChange,
  VISITOR_ADDRESSES_COPY.composeGuide,
  VISITOR_ADDRESSES_COPY.kubernetesGuide,
];

const PLURAL_KEYS: Array<string> = [
  VISITOR_ADDRESSES_COPY.people.other,
  `${VISITOR_ADDRESSES_COPY.people.other}_one`,
  VISITOR_ADDRESSES_COPY.more.other,
  `${VISITOR_ADDRESSES_COPY.more.other}_one`,
];

describe("the advice in every language", () => {
  test("English has every key, as written", () => {
    const english: Locale = readLocale("en");

    for (const sentence of SENTENCES) {
      expect([sentence, english[sentence]]).toEqual([sentence, sentence]);
    }

    expect(english[`${VISITOR_ADDRESSES_COPY.people.other}_one`]).toBe(
      VISITOR_ADDRESSES_COPY.people.one,
    );
  });

  test.each(OTHER_LOCALES)(
    "%s words every sentence, keeping its placeholders",
    (locale: string) => {
      const entries: Locale = readLocale(locale);

      for (const key of [...SENTENCES, ...PLURAL_KEYS]) {
        const value: unknown = entries[key];

        expect([key, typeof value]).toEqual([key, "string"]);
        expect([
          key,
          ((value as string).match(PLACEHOLDER) || []).sort(),
        ]).toEqual([
          key,
          (key.replace(ONE_FORM_SUFFIX, "").match(PLACEHOLDER) || []).sort(),
        ]);
      }

      for (const sentence of SENTENCES) {
        if (
          sentence === VISITOR_ADDRESSES_COPY.composeGuide ||
          sentence === VISITOR_ADDRESSES_COPY.kubernetesGuide
        ) {
          continue;
        }

        expect([sentence, entries[sentence]]).not.toEqual([sentence, sentence]);
      }
    },
  );

  test.each(OTHER_LOCALES)(
    "renders in %s, the settings exactly as written",
    async (locale: string) => {
      mockGet.mockResolvedValue(answer(SHARED));

      // As the advice draws them: French's marks kept with their words.
      const entries: Locale = withNoBreakSpacesInLocale({
        locale: readLocale(locale),
        language: locale,
        english: readLocale("en"),
      }) as Locale;
      const card: HTMLElement = (await renderIn(locale)) as HTMLElement;
      const drawn: string = card.textContent || "";
      /*
       * The words as read. In a language read right to left each setting
       * is also set apart from the words around it, whole, so a setting in
       * Latin letters keeps its place in the sentence.
       */
      const text: string = withoutIsolateMarks(drawn);

      expect({
        locale,
        isSetApart: drawn.includes(isolated("docker-compose.override.yml")),
      }).toEqual({ locale, isSetApart: isRightToLeftLanguage(locale) });

      expect(
        screen.getByRole("link", {
          name: String(entries[VISITOR_ADDRESSES_COPY.composeGuide]).replace(
            /\s+/g,
            " ",
          ),
        }),
      ).toBeInTheDocument();
      expect(text).toContain(String(entries[VISITOR_ADDRESSES_COPY.cause]));
      expect(text).toContain(
        String(entries[VISITOR_ADDRESSES_COPY.nothingToChange]),
      );
      expect(text).toContain(
        String(entries[VISITOR_ADDRESSES_COPY.composeIpv6]).replace(
          "{{file}}",
          "docker-compose.override.yml",
        ),
      );
      expect(text).toContain(
        String(entries[VISITOR_ADDRESSES_COPY.composeProxy])
          .replace("{{hops}}", "TRUSTED_PROXY_HOPS=2")
          .replace("{{loopback}}", "127.0.0.1"),
      );
      expect(text).toContain(
        String(entries[VISITOR_ADDRESSES_COPY.kubernetes]).replace(
          "{{setting}}",
          "nginx.service.externalTrafficPolicy: Local",
        ),
      );
      expect(text).toContain(
        String(entries[VISITOR_ADDRESSES_COPY.kubernetesIngress]).replace(
          "{{setting}}",
          "externalTrafficPolicy: Local",
        ),
      );
      expect(text).toContain(
        String(entries[VISITOR_ADDRESSES_COPY.loadBalancer])
          .replace("{{compose}}", "INGRESS_PROXY_PROTOCOL=true")
          .replace("{{helm}}", "nginx.proxyProtocol.enabled: true"),
      );
      // No English sentence left behind.
      expect(text).not.toContain(VISITOR_ADDRESSES_COPY.cause);
      expect(text).not.toContain(VISITOR_ADDRESSES_COPY.nothingToChange);
    },
  );
});

/*
 * TRUSTED_PROXY_HOPS=2 has OneUptime read each visitor's address from what
 * the operator's proxy writes, which is the visitor's own only while that
 * proxy is the one way in. In no language does the advice name the setting
 * without the step that makes the proxy the only way in: the same item
 * shows 127.0.0.1, where OneUptime's ports go when the proxy runs on the
 * same server, and in English that step comes first.
 */
describe("the advice never names TRUSTED_PROXY_HOPS=2 on its own", () => {
  test("in English, the proxy is made the only way in before the setting is changed", () => {
    const sentence: string = VISITOR_ADDRESSES_COPY.composeProxy;

    expect(sentence.indexOf("make the proxy the only way in")).toBeGreaterThan(
      -1,
    );
    expect(sentence.indexOf("make the proxy the only way in")).toBeLessThan(
      sentence.indexOf("then set {{hops}}"),
    );
    expect(sentence).toContain(
      "With the proxy on the same server, publish OneUptime's ports on {{loopback}} only.",
    );
    // The IPv6 sentence names no proxy setting at all.
    expect(VISITOR_ADDRESSES_COPY.composeIpv6).not.toContain("{{hops}}");
  });

  test.each(["en", ...OTHER_LOCALES])(
    "in %s, the item that shows TRUSTED_PROXY_HOPS=2 shows 127.0.0.1 too",
    async (locale: string) => {
      mockGet.mockResolvedValue(answer(SHARED));

      const card: HTMLElement = (await renderIn(locale)) as HTMLElement;
      const settings: Array<Element> = Array.from(
        card.querySelectorAll("code"),
      );
      const hops: Array<Element> = settings.filter(
        (element: Element): boolean => {
          return element.textContent === "TRUSTED_PROXY_HOPS=2";
        },
      );

      expect(hops).toHaveLength(1);

      const item: Element | null = hops[0]!.closest("li");

      expect(item).not.toBeNull();
      expect(
        Array.from(item!.querySelectorAll("code")).map(
          (element: Element): string => {
            return element.textContent || "";
          },
        ),
      ).toEqual(expect.arrayContaining(["TRUSTED_PROXY_HOPS=2", "127.0.0.1"]));
    },
  );
});
