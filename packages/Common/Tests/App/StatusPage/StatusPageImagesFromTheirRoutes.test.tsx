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
import ObjectID from "../../../Types/ObjectID";
import StatusPageTheme from "../../../Types/StatusPage/StatusPageTheme";
import Navigation from "../../../UI/Utils/Navigation";
import { getJestSpyOn } from "../../Spy";
import type { Mock } from "jest-mock";

/*
 * A STATUS PAGE'S IMAGES COME FROM THEIR OWN ROUTES, NOT FROM ITS SETTINGS
 * (#12390).
 *
 * The first thing a status page view loaded was its settings, with POST,
 * and they carried the page's logo, its dark theme logo, its cover image
 * and its favicon as arrays of numbers - several times each image's size,
 * on every view, kept by nothing (a POST never is). A cover photo of a few
 * MB made every view download MBs of JSON, and made the server read the
 * images from Postgres and encode them again on each one.
 *
 * The page now reads its settings with GET - which a browser, and a cache
 * in front of OneUptime, can keep for a page that is for everyone - and
 * they name each image's file without its bytes. The header and the cover
 * draw each image from its own route, where the browser keeps it with its
 * ETag. The address carries the file's id, so a new upload shows on the
 * next view; and the sign-in pages ask for the logo at the same address,
 * so a browser fetches it once.
 *
 * The real master page, header, logo and cover; only the network, the
 * footer and the status page's words are stubbed.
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
import PageLogo from "../../../../App/FeatureSet/StatusPage/src/Components/Logo/PageLogo";
import { STATUS_PAGE_COVER_BANNER_TEST_ID } from "../../../../App/FeatureSet/StatusPage/src/Components/Banner/Banner";
import { STATUS_PAGE_NAME_TEST_ID } from "../../../../App/FeatureSet/StatusPage/src/Components/Header/Header";
import {
  getStatusPageImageUrl,
  StatusPageImageRoute,
} from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPageImages";

const PAGE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaa12390";
const LOGO_FILE_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbb10a00";
const DARK_THEME_LOGO_FILE_ID: string = "cccccccc-cccc-4ccc-8ccc-ccccccc0da00";
const COVER_IMAGE_FILE_ID: string = "dddddddd-dddd-4ddd-8ddd-ddddddd0c000";
const FAVICON_FILE_ID: string = "eeeeeeee-eeee-4eee-8eee-eeeeeee0fa00";

// An id as the server's JSON carries it (BaseModel.toJSON).
const objectIdJson: (id: string) => JSONObject = (id: string): JSONObject => {
  return { _type: "ObjectID", value: id };
};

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

/*
 * The page's settings, as GET /master-page answers them: each image named
 * by its file and its route, none of their bytes.
 */
const settingsOf: (statusPage: JSONObject) => JSONObject = (
  statusPage: JSONObject,
): JSONObject => {
  return {
    statusPage: {
      _id: PAGE_ID,
      pageTitle: "Acme Status",
      isPublicStatusPage: true,
      showIncidentsOnStatusPage: true,
      ...statusPage,
    },
    headerLinks: [],
    footerLinks: [],
    hasEnabledSSO: 0,
    allowStatusPageCustomizations: false,
  };
};

const WITH_EVERY_IMAGE: JSONObject = {
  logoFileId: objectIdJson(LOGO_FILE_ID),
  darkThemeLogoFileId: objectIdJson(DARK_THEME_LOGO_FILE_ID),
  coverImageFileId: objectIdJson(COVER_IMAGE_FILE_ID),
  faviconFileId: objectIdJson(FAVICON_FILE_ID),
  logoAltText: "Acme",
  coverImageAltText: "Acme's offices",
};

// Every request the page sent, by method.
let requests: Array<{ method: "get" | "post"; url: string }> = [];

const answerWith: (
  settings: HTTPResponse<JSONObject> | HTTPErrorResponse,
) => void = (settings: HTTPResponse<JSONObject> | HTTPErrorResponse): void => {
  getJestSpyOn(API, "post").mockImplementation(
    async (options: {
      url: { toString: () => string };
    }): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
      const url: string = options.url.toString();
      requests.push({ method: "post", url });

      if (url.endsWith("/domain")) {
        return new HTTPResponse<JSONObject>(200, { statusPageId: PAGE_ID }, {});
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

      if (url.endsWith(`/master-page/${PAGE_ID}`)) {
        return settings;
      }

      return new HTTPErrorResponse(404, { error: "Not found" }, {});
    },
  );
};

const answerWithSettings: (statusPage: JSONObject) => void = (
  statusPage: JSONObject,
): void => {
  answerWith(new HTTPResponse<JSONObject>(200, settingsOf(statusPage), {}));
};

const renderMasterPage: () => Promise<void> = async (): Promise<void> => {
  await act(async () => {
    render(
      <MemoryRouter>
        <StatusPageMasterPage
          isPreview={true}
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

const imageSources: () => Array<string> = (): Array<string> => {
  return Array.from(document.querySelectorAll("img")).map(
    (image: HTMLImageElement): string => {
      return image.getAttribute("src") || "";
    },
  );
};

let createObjectURL: Mock<() => string>;

beforeEach(() => {
  requests = [];
  window.localStorage.clear();
  window.sessionStorage.clear();
  StatusPageUtil.setStatusPageId(null);
  openAt(`/status-page/${PAGE_ID}`);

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

  // jsdom has no object URLs: the header used to draw each image from one.
  createObjectURL = jest.fn((): string => {
    return "blob:an-image";
  });
  Object.defineProperty(globalThis.URL, "createObjectURL", {
    configurable: true,
    writable: true,
    value: createObjectURL,
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.localStorage.clear();
  window.sessionStorage.clear();
  StatusPageUtil.setStatusPageId(null);
  // Nothing is drawn any more: the next test starts on the light page.
  StatusPageThemeUtil.setPageTheme(StatusPageTheme.Light);
  openAt("/");
});

describe("where a page's image is read from (getStatusPageImageUrl)", () => {
  test("its route on the page's own host, with its file's id", () => {
    const url: string = getStatusPageImageUrl({
      route: "logo",
      statusPageId: PAGE_ID,
      fileId: LOGO_FILE_ID,
    });

    expect(url).toBe(
      `${window.location.protocol}//${window.location.host}/status-page-api/logo/${PAGE_ID}?v=${LOGO_FILE_ID}`,
    );
  });

  test.each([
    ["logo" as const, "/status-page-api/logo/"],
    ["dark-theme-logo" as const, "/status-page-api/dark-theme-logo/"],
    ["cover-image" as const, "/status-page-api/cover-image/"],
  ])("the %s from %s", (route: StatusPageImageRoute, path: string) => {
    expect(
      new globalThis.URL(
        getStatusPageImageUrl({ route, statusPageId: PAGE_ID }),
      ).pathname,
    ).toBe(`${path}${PAGE_ID}`);
  });

  test("a new upload - a new file - is an address no browser has kept", () => {
    const before: string = getStatusPageImageUrl({
      route: "cover-image",
      statusPageId: PAGE_ID,
      fileId: COVER_IMAGE_FILE_ID,
    });
    const after: string = getStatusPageImageUrl({
      route: "cover-image",
      statusPageId: PAGE_ID,
      fileId: ObjectID.generate().toString(),
    });

    expect(after).not.toBe(before);
    expect(new globalThis.URL(after).pathname).toBe(
      new globalThis.URL(before).pathname,
    );
  });

  test("with no file named, the route alone", () => {
    for (const fileId of [undefined, null, "", "   "]) {
      expect(
        getStatusPageImageUrl({
          route: "logo",
          statusPageId: PAGE_ID,
          fileId: fileId,
        }),
      ).not.toContain("?");
    }
  });
});

describe("a status page's settings: read with GET, without its images' bytes", () => {
  test("are read with GET from the page's /master-page route - never with POST", async () => {
    answerWithSettings(WITH_EVERY_IMAGE);

    await renderMasterPage();
    await screen.findByTestId("content");

    const settingsReads: Array<{ method: string; url: string }> =
      requests.filter((request: { url: string }): boolean => {
        return request.url.includes("/master-page/");
      });

    expect(settingsReads).toHaveLength(1);
    expect(settingsReads[0]!.method).toBe("get");
    expect(new globalThis.URL(settingsReads[0]!.url).pathname).toBe(
      `/status-page-api/master-page/${PAGE_ID}`,
    );
    // Nothing in the address but the page: one copy for every visitor.
    expect(new globalThis.URL(settingsReads[0]!.url).search).toBe("");
  });

  test("the header draws the logo from its route, at its file's address, decoded off the main thread", async () => {
    answerWithSettings(WITH_EVERY_IMAGE);

    await renderMasterPage();
    await screen.findByTestId("content");

    const logo: HTMLImageElement = document
      .getElementById("status-page-logo")!
      .querySelector("img")!;

    expect(logo).toHaveAttribute(
      "src",
      getStatusPageImageUrl({
        route: "logo",
        statusPageId: PAGE_ID,
        fileId: LOGO_FILE_ID,
      }),
    );
    expect(logo).toHaveAttribute("alt", "Acme");
    expect(logo).toHaveAttribute("decoding", "async");
  });

  test("the cover image is drawn from its route, at its file's address, with its words", async () => {
    answerWithSettings(WITH_EVERY_IMAGE);

    await renderMasterPage();
    await screen.findByTestId("content");

    const cover: HTMLImageElement = screen
      .getByTestId(STATUS_PAGE_COVER_BANNER_TEST_ID)
      .querySelector("img")!;

    expect(cover).toHaveAttribute(
      "src",
      getStatusPageImageUrl({
        route: "cover-image",
        statusPageId: PAGE_ID,
        fileId: COVER_IMAGE_FILE_ID,
      }),
    );
    expect(cover).toHaveAttribute("alt", "Acme's offices");
    expect(cover).toHaveAttribute("decoding", "async");
  });

  test("a light page asks for its logo and cover, and neither the dark theme logo nor the favicon", async () => {
    answerWithSettings({ ...WITH_EVERY_IMAGE, theme: StatusPageTheme.Light });

    await renderMasterPage();
    await screen.findByTestId("content");

    expect(imageSources().sort()).toEqual(
      [
        getStatusPageImageUrl({
          route: "logo",
          statusPageId: PAGE_ID,
          fileId: LOGO_FILE_ID,
        }),
        getStatusPageImageUrl({
          route: "cover-image",
          statusPageId: PAGE_ID,
          fileId: COVER_IMAGE_FILE_ID,
        }),
      ].sort(),
    );
  });

  test("a dark page's header draws its dark theme logo from its own route", async () => {
    answerWithSettings({ ...WITH_EVERY_IMAGE, theme: StatusPageTheme.Dark });

    await renderMasterPage();
    await screen.findByTestId("content");

    const logo: HTMLImageElement = document
      .getElementById("status-page-logo")!
      .querySelector("img")!;

    expect(logo).toHaveAttribute(
      "src",
      getStatusPageImageUrl({
        route: "dark-theme-logo",
        statusPageId: PAGE_ID,
        fileId: DARK_THEME_LOGO_FILE_ID,
      }),
    );
  });

  test("no image is made from bytes: no object URL, which the page never let go of", async () => {
    answerWithSettings(WITH_EVERY_IMAGE);

    await renderMasterPage();
    await screen.findByTestId("content");

    expect(imageSources().length).toBeGreaterThan(0);
    expect(createObjectURL).not.toHaveBeenCalled();

    for (const source of imageSources()) {
      expect(source.startsWith("blob:")).toBe(false);
      expect(source.startsWith("data:")).toBe(false);
    }
  });

  test("a page with no images draws none, and is named by its name", async () => {
    answerWithSettings({});

    await renderMasterPage();
    await screen.findByTestId("content");

    expect(imageSources()).toEqual([]);
    expect(screen.queryByTestId(STATUS_PAGE_COVER_BANNER_TEST_ID)).toBeNull();
    expect(screen.getByTestId(STATUS_PAGE_NAME_TEST_ID)).toHaveTextContent(
      "Acme Status",
    );
  });

  test("settings that could not be read say why, instead of an empty page", async () => {
    answerWith(
      new HTTPErrorResponse(400, { error: "Status Page not found" }, {}),
    );

    await renderMasterPage();

    expect(
      await screen.findByText(/Status Page not found/),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("content")).toBeNull();
  });

  test("the sign-in pages ask for the logo at the header's address: a browser fetches it once", async () => {
    answerWithSettings(WITH_EVERY_IMAGE);

    await renderMasterPage();
    await screen.findByTestId("content");

    const headerLogo: string =
      document
        .getElementById("status-page-logo")!
        .querySelector("img")!
        .getAttribute("src") || "";

    cleanup();

    render(
      <PageLogo
        logoFileId={new ObjectID(LOGO_FILE_ID)}
        darkThemeLogoFileId={new ObjectID(DARK_THEME_LOGO_FILE_ID)}
        altText="Acme"
      />,
    );

    expect(imageSources()).toEqual([headerLogo]);
  });
});
