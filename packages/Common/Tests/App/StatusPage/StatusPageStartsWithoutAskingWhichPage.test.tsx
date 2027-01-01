import "@testing-library/jest-dom";
import { act, cleanup, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import {
  STATUS_PAGE_BOOTSTRAP_GLOBAL,
  StatusPageBootstrap,
} from "../../../Types/StatusPage/StatusPageBootstrap";
import StatusPageTheme from "../../../Types/StatusPage/StatusPageTheme";
import English from "../../../../App/FeatureSet/StatusPage/src/Locales/en.json";
import Navigation from "../../../UI/Utils/Navigation";
import { getJestSpyOn } from "../../Spy";

/*
 * A STATUS PAGE ON ITS OWN DOMAIN STARTS WITHOUT ASKING WHICH PAGE IT IS
 * (#12396).
 *
 * The app used to begin every view on a page's own domain by asking the
 * API which page the address is (POST /status-page-api/domain), and only
 * with that answer ask for the page's settings: a round trip to the App,
 * one after the other, on every view. The server that rendered the page's
 * HTML had found the page by the same address, and now writes it into the
 * HTML (Types/StatusPage/StatusPageBootstrap); the app asks for the page's
 * settings at once.
 *
 * Only at the address it was found by: anywhere else - and with nothing
 * written, as a standalone server's page is, or with anything that is not a
 * page's id - the app asks the API, as it always did.
 *
 * The real master page; only the network, the footer and the status page's
 * words are stubbed.
 */

jest.mock("react-i18next", () => {
  const english: Record<string, unknown> = jest.requireActual(
    "../../../../App/FeatureSet/StatusPage/src/Locales/en.json",
  ) as Record<string, unknown>;

  const translate: (
    key: string,
    options?: Record<string, unknown>,
  ) => string = (key: string, options?: Record<string, unknown>): string => {
    let node: unknown = english;

    for (const part of key.split(".")) {
      node =
        node !== null && typeof node === "object"
          ? (node as Record<string, unknown>)[part]
          : undefined;
    }

    if (typeof node === "string") {
      return node;
    }

    return typeof options?.["defaultValue"] === "string"
      ? (options["defaultValue"] as string)
      : key;
  };

  return {
    initReactI18next: {
      type: "3rdParty",
      init: () => {},
    },
    useTranslation: () => {
      return {
        t: translate,
        i18n: {
          resolvedLanguage: "en",
          language: "en",
          dir: (): string => {
            return "ltr";
          },
        },
      };
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/StatusPage/src/Components/Footer/Footer",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <footer />;
      },
    };
  },
);

import API from "../../../../App/FeatureSet/StatusPage/src/Utils/API";
import StatusPageUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPage";
import StatusPageThemeUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPageTheme";
import StatusPageMasterPage from "../../../../App/FeatureSet/StatusPage/src/Components/MasterPage/MasterPage";

// The page the HTML names, and the one the API answers for the address.
const PAGE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaa12396";
const API_PAGE_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbb12396";

type BootstrapWindow = Window & Record<string, unknown>;

// Where the tab is: the address bar, and the router's own idea of it.
const openAt: (address: string) => void = (address: string): void => {
  window.history.replaceState({}, "", address);
  Navigation.setLocation({
    pathname: address.split("?")[0] || "/",
    search: "",
    hash: "",
    state: null,
    key: "default",
  });
};

// What the page's HTML wrote, as the template writes it.
const htmlNames: (bootstrap: unknown) => void = (bootstrap: unknown): void => {
  (window as unknown as BootstrapWindow)[STATUS_PAGE_BOOTSTRAP_GLOBAL] =
    bootstrap;
};

const settingsOf: (id: string) => JSONObject = (id: string): JSONObject => {
  return {
    statusPage: {
      _id: id,
      pageTitle: "Acme Status",
      isPublicStatusPage: true,
      showIncidentsOnStatusPage: true,
    },
    headerLinks: [],
    footerLinks: [],
    hasEnabledSSO: 0,
    allowStatusPageCustomizations: false,
  };
};

// Every request the page sent, in order.
let requests: Array<{ method: "get" | "post"; url: string }> = [];

const answer: () => void = (): void => {
  getJestSpyOn(API, "post").mockImplementation(
    async (options: {
      url: { toString: () => string };
    }): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
      const url: string = options.url.toString();
      requests.push({ method: "post", url });

      if (url.endsWith("/domain")) {
        return new HTTPResponse<JSONObject>(
          200,
          { statusPageId: API_PAGE_ID },
          {},
        );
      }

      return new HTTPErrorResponse(404, { error: "Not found" }, {});
    },
  );

  getJestSpyOn(API, "get").mockImplementation(
    async (options: {
      url: { toString: () => string };
    }): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
      const url: string = options.url.toString();
      requests.push({ method: "get", url });

      for (const id of [PAGE_ID, API_PAGE_ID]) {
        if (url.endsWith(`/master-page/${id}`)) {
          return new HTTPResponse<JSONObject>(200, settingsOf(id), {});
        }
      }

      return new HTTPErrorResponse(404, { error: "Not found" }, {});
    },
  );
};

const mountMasterPage: () => Promise<void> = async (): Promise<void> => {
  await act(async () => {
    render(
      <MemoryRouter>
        <StatusPageMasterPage
          isPreview={false}
          isPrivateStatusPage={false}
          enableEmailSubscribers={false}
          enableSMSSubscribers={false}
          onLoadComplete={() => {}}
        >
          <div data-testid="content" />
        </StatusPageMasterPage>
      </MemoryRouter>,
    );
  });
};

const renderMasterPage: () => Promise<void> = async (): Promise<void> => {
  await mountMasterPage();

  await screen.findByTestId("content");
};

const askedWhichPage: () => boolean = (): boolean => {
  return requests.some((request: { url: string }): boolean => {
    return request.url.endsWith("/domain");
  });
};

// The page whose settings the app read.
const settingsReadFor: () => Array<string> = (): Array<string> => {
  return requests
    .filter((request: { url: string }): boolean => {
      return request.url.includes("/master-page/");
    })
    .map((request: { url: string }): string => {
      return request.url.split("/master-page/")[1] || "";
    });
};

beforeEach(() => {
  requests = [];
  window.localStorage.clear();
  window.sessionStorage.clear();
  StatusPageUtil.setStatusPageId(null);
  delete (window as unknown as BootstrapWindow)[STATUS_PAGE_BOOTSTRAP_GLOBAL];
  // The page's own domain: the root of the address the tab is at.
  openAt("/");

  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: (query: string) => {
      return {
        media: query,
        matches: false,
        addEventListener: (): void => {},
        removeEventListener: (): void => {},
      };
    },
  });

  answer();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.localStorage.clear();
  window.sessionStorage.clear();
  StatusPageUtil.setStatusPageId(null);
  delete (window as unknown as BootstrapWindow)[STATUS_PAGE_BOOTSTRAP_GLOBAL];
  StatusPageThemeUtil.setPageTheme(StatusPageTheme.Light);
  openAt("/");
});

describe("a status page on its own domain, whose HTML names it", () => {
  test("reads its settings at once, without asking the API which page it is", async () => {
    const bootstrap: StatusPageBootstrap = {
      statusPageId: PAGE_ID,
      host: window.location.hostname,
      isOpenToEveryone: false,
    };
    htmlNames(bootstrap);

    await renderMasterPage();

    expect(askedWhichPage()).toBe(false);
    expect(requests[0]).toEqual({
      method: "get",
      url: expect.stringContaining(`/master-page/${PAGE_ID}`),
    });
    expect(settingsReadFor()).toEqual([PAGE_ID]);
    expect(StatusPageUtil.getStatusPageId()?.toString()).toBe(PAGE_ID);
  });

  test("whatever the case the server wrote the address in", async () => {
    htmlNames({
      statusPageId: PAGE_ID,
      host: window.location.hostname.toUpperCase(),
    });

    await renderMasterPage();

    expect(askedWhichPage()).toBe(false);
    expect(settingsReadFor()).toEqual([PAGE_ID]);
  });
});

describe("the app asks the API which page the address is, as it always did", () => {
  test("when the HTML names nothing (a standalone server's page)", async () => {
    await renderMasterPage();

    expect(askedWhichPage()).toBe(true);
    expect(settingsReadFor()).toEqual([API_PAGE_ID]);
  });

  test("when the HTML names a page for another address: a copy kept for a request that named it", async () => {
    htmlNames({ statusPageId: PAGE_ID, host: "status.other.example" });

    await renderMasterPage();

    expect(askedWhichPage()).toBe(true);
    expect(settingsReadFor()).toEqual([API_PAGE_ID]);
  });

  test.each([
    [
      "an id that is not one",
      { statusPageId: "not-an-id", host: window.location.hostname },
    ],
    ["no address", { statusPageId: PAGE_ID }],
    ["a string", PAGE_ID],
    ["null", null],
  ])(
    "when what the HTML wrote is %s",
    async (_label: string, bootstrap: unknown) => {
      htmlNames(bootstrap);

      await renderMasterPage();

      expect(askedWhichPage()).toBe(true);
      expect(settingsReadFor()).toEqual([API_PAGE_ID]);
    },
  );
});

/*
 * OneUptime's own address shows every status page at /status-page/<id>, and
 * the id goes into the path of every request the page sends. The ingress
 * and the browser decode and resolve that path before they pick who answers
 * it, so anything but an id there could ask another route than the page's
 * own, and the page takes the answer for its settings.
 */
describe("an address on OneUptime's own host names its page by a real id only", () => {
  test.each([
    ["as the API writes it", PAGE_ID, PAGE_ID],
    ["in capitals", PAGE_ID.toUpperCase(), PAGE_ID.toUpperCase()],
    ["percent-encoded", `%61${PAGE_ID.slice(1)}`, PAGE_ID],
    ["with a space after it", `${PAGE_ID}%20`, PAGE_ID],
  ])(
    "an id %s opens that page",
    async (_label: string, segment: string, id: string) => {
      openAt(`/status-page/${segment}`);

      await mountMasterPage();

      expect(askedWhichPage()).toBe(false);
      expect(settingsReadFor()).toEqual([id]);
      expect(StatusPageUtil.getStatusPageId()?.toString()).toBe(PAGE_ID);
    },
  );

  test.each([
    `..%2Felsewhere%2F${PAGE_ID}`,
    `%2e%2e%2felsewhere%2f${PAGE_ID}`,
    `..%252Felsewhere%252F${PAGE_ID}`,
    `${PAGE_ID}%2F..%2F..%2Felsewhere%2F${PAGE_ID}`,
    `${PAGE_ID}%3F`,
    `${PAGE_ID}%`,
    "status.example.com",
    "not-an-id",
  ])(
    "/status-page/%s is not found, and sends no request",
    async (segment: string) => {
      openAt(`/status-page/${segment}`);

      await mountMasterPage();

      expect(
        await screen.findByText(English.errors.notFound.title),
      ).toBeInTheDocument();
      expect(screen.queryByTestId("content")).toBeNull();
      expect(requests).toEqual([]);
      expect(StatusPageUtil.getStatusPageId()).toBeNull();
    },
  );
});
