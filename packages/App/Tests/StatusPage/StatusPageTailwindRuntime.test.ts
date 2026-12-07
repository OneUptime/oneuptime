/**
 * Which status pages load Tailwind's runtime rather than the stylesheet the
 * status page app's build compiled (#12407).
 *
 * The build compiled every class OneUptime's code writes. A page's own
 * header and footer HTML, and its JavaScript, may write any Tailwind class,
 * which only the runtime styles - every page loaded the runtime before - and
 * that code runs only on the page's own, verified domain, never in a
 * preview. So a page with code of its own, served there, loads the runtime;
 * every other page links the stylesheet. Unless the stylesheet holds every
 * class the page's HTML writes, and it has no JavaScript: the stylesheet
 * styles that HTML as the runtime would, and the page links it alone
 * (#12502).
 */

import StatusPageAPI from "Common/Server/API/StatusPageAPI";
import StatusPageDomain from "Common/Models/DatabaseModels/StatusPageDomain";
import StatusPageDomainService from "Common/Server/Services/StatusPageDomainService";
import { ExpressRequest } from "Common/Server/Utils/Express";
import { PUBLIC_PAGE_NOT_FOUND } from "Common/Server/Utils/PublicPageNotFound";
import { clearStatusPageCustomizationHosts } from "Common/Server/Utils/StatusPageCustomizationAccess";
import ObjectID from "Common/Types/ObjectID";
import StatusPageTheme from "Common/Types/StatusPage/StatusPageTheme";
import StatusPageVisualTheme from "Common/Types/StatusPage/StatusPageVisualTheme";
import {
  getStatusPageData,
  StatusPageData,
  statusPageLoadsTailwindRuntime,
  stylesheetHoldsCustomCodeClasses,
} from "../../FeatureSet/Frontend/Utils/StatusPage";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";

const STATUS_PAGE_ID: string = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const APPLICATION_HOST: string = "oneuptime.example";
const CUSTOM_DOMAIN: string = "status.acme.example";

const requestTo: (host: string | undefined, path?: string) => ExpressRequest = (
  host: string | undefined,
  path: string = "/",
): ExpressRequest => {
  const headers: Record<string, string> = {};

  if (host !== undefined) {
    headers["host"] = host;
  }

  return {
    path: path,
    hostname: host,
    headers: headers,
    get: (name: string): string | undefined => {
      return headers[name.toLowerCase()];
    },
  } as unknown as ExpressRequest;
};

const pageData: (
  hasCustomCode: boolean | undefined,
  customCodeClasses?: Array<string> | null,
) => StatusPageData = (
  hasCustomCode: boolean | undefined,
  customCodeClasses?: Array<string> | null,
): StatusPageData => {
  return {
    id: STATUS_PAGE_ID,
    title: "Acme Status",
    description: "",
    faviconUrl: "",
    isSearchEngineIndexingEnabled: true,
    theme: StatusPageTheme.Light,
    visualTheme: StatusPageVisualTheme.Modern,
    defaultLanguage: null,
    hasCustomCode: hasCustomCode,
    ...(customCodeClasses === undefined
      ? {}
      : { customCodeClasses: customCodeClasses }),
  };
};

// The classes the status page app's stylesheet styles, in these tests.
const STYLESHEET_CLASSES: ReadonlySet<string> = new Set<string>([
  "flex",
  "items-center",
  "mx-auto",
  "max-w-5xl",
  "md:flex",
  "py-8",
  "text-sm",
]);

const stylesheetClasses: () => ReadonlySet<string> | null =
  (): ReadonlySet<string> | null => {
    return STYLESHEET_CLASSES;
  };

let originalHost: string | undefined;

beforeEach(() => {
  originalHost = process.env["HOST"];
  process.env["HOST"] = APPLICATION_HOST;
  clearStatusPageCustomizationHosts();
});

afterEach(() => {
  jest.restoreAllMocks();
  clearStatusPageCustomizationHosts();

  if (originalHost === undefined) {
    delete process.env["HOST"];
  } else {
    process.env["HOST"] = originalHost;
  }
});

const verifiedDomain: () => ReturnType<typeof jest.spyOn> = (): ReturnType<
  typeof jest.spyOn
> => {
  const domain: StatusPageDomain = new StatusPageDomain();
  domain.id = ObjectID.generate();

  return jest
    .spyOn(StatusPageDomainService, "findOneBy")
    .mockResolvedValue(domain);
};

describe("statusPageLoadsTailwindRuntime", () => {
  it("loads it for a page with code of its own, on its own verified domain", async () => {
    const lookup: ReturnType<typeof jest.spyOn> = verifiedDomain();

    await expect(
      statusPageLoadsTailwindRuntime({
        req: requestTo(CUSTOM_DOMAIN),
        statusPageData: pageData(true),
        isPreviewPage: false,
        getStylesheetClasses: stylesheetClasses,
      }),
    ).resolves.toBe(true);

    expect(lookup).toHaveBeenCalledTimes(1);
  });

  it("links the stylesheet for a page with no code of its own, without asking about its domain", async () => {
    const lookup: ReturnType<typeof jest.spyOn> = verifiedDomain();

    for (const hasCustomCode of [false, undefined]) {
      await expect(
        statusPageLoadsTailwindRuntime({
          req: requestTo(CUSTOM_DOMAIN),
          statusPageData: pageData(hasCustomCode),
          isPreviewPage: false,
          getStylesheetClasses: stylesheetClasses,
        }),
      ).resolves.toBe(false);
    }

    expect(lookup).not.toHaveBeenCalled();
  });

  it("links the stylesheet in a preview, where the page's code never runs", async () => {
    const lookup: ReturnType<typeof jest.spyOn> = verifiedDomain();

    await expect(
      statusPageLoadsTailwindRuntime({
        req: requestTo(APPLICATION_HOST, `/status-page/${STATUS_PAGE_ID}`),
        statusPageData: pageData(true),
        isPreviewPage: true,
        getStylesheetClasses: stylesheetClasses,
      }),
    ).resolves.toBe(false);

    expect(lookup).not.toHaveBeenCalled();
  });

  it("links the stylesheet where the domain is not the page's, or not verified", async () => {
    jest.spyOn(StatusPageDomainService, "findOneBy").mockResolvedValue(null);

    await expect(
      statusPageLoadsTailwindRuntime({
        req: requestTo(CUSTOM_DOMAIN),
        statusPageData: pageData(true),
        isPreviewPage: false,
        getStylesheetClasses: stylesheetClasses,
      }),
    ).resolves.toBe(false);

    // OneUptime's own host never serves a page's code.
    await expect(
      statusPageLoadsTailwindRuntime({
        req: requestTo(APPLICATION_HOST),
        statusPageData: pageData(true),
        isPreviewPage: false,
        getStylesheetClasses: stylesheetClasses,
      }),
    ).resolves.toBe(false);
  });

  it("links the stylesheet for a page that does not exist", async () => {
    await expect(
      statusPageLoadsTailwindRuntime({
        req: requestTo(CUSTOM_DOMAIN),
        statusPageData: PUBLIC_PAGE_NOT_FOUND,
        isPreviewPage: false,
        getStylesheetClasses: stylesheetClasses,
      }),
    ).resolves.toBe(false);
  });

  it("loads it on a domain of a page's own whose lookup failed - the page may have code - and never on OneUptime's host", async () => {
    await expect(
      statusPageLoadsTailwindRuntime({
        req: requestTo(CUSTOM_DOMAIN),
        statusPageData: null,
        isPreviewPage: false,
        getStylesheetClasses: stylesheetClasses,
      }),
    ).resolves.toBe(true);

    for (const host of [APPLICATION_HOST, "localhost:3000", undefined]) {
      await expect(
        statusPageLoadsTailwindRuntime({
          req: requestTo(host),
          statusPageData: null,
          isPreviewPage: false,
          getStylesheetClasses: stylesheetClasses,
        }),
      ).resolves.toBe(false);
    }

    await expect(
      statusPageLoadsTailwindRuntime({
        req: requestTo(APPLICATION_HOST, `/status-page/${STATUS_PAGE_ID}`),
        statusPageData: null,
        isPreviewPage: true,
        getStylesheetClasses: stylesheetClasses,
      }),
    ).resolves.toBe(false);
  });
});

describe("a page whose own HTML writes only classes the stylesheet holds (#12502)", () => {
  it("links the stylesheet alone, without asking about its domain", async () => {
    const lookup: ReturnType<typeof jest.spyOn> = verifiedDomain();

    for (const classes of [
      ["flex", "items-center"],
      ["md:flex", "max-w-5xl", "mx-auto", "py-8", "text-sm"],
      [],
    ]) {
      await expect(
        statusPageLoadsTailwindRuntime({
          req: requestTo(CUSTOM_DOMAIN),
          statusPageData: pageData(true, classes),
          isPreviewPage: false,
          getStylesheetClasses: stylesheetClasses,
        }),
      ).resolves.toBe(false);
    }

    expect(lookup).not.toHaveBeenCalled();
  });

  it("loads the runtime where the HTML writes a class the stylesheet lacks, on its own verified domain", async () => {
    const lookup: ReturnType<typeof jest.spyOn> = verifiedDomain();

    for (const classes of [
      ["flex", "w-[13px]"],
      ["lg:grid-cols-7"],
      ["dark:bg-gray-900", "items-center"],
      // A class of the page's own CSS: only the runtime could tell it styles nothing.
      ["acme-logo"],
    ]) {
      await expect(
        statusPageLoadsTailwindRuntime({
          req: requestTo(CUSTOM_DOMAIN),
          statusPageData: pageData(true, classes),
          isPreviewPage: false,
          getStylesheetClasses: stylesheetClasses,
        }),
      ).resolves.toBe(true);
    }

    expect(lookup).toHaveBeenCalled();
  });

  it("loads the runtime where the classes are not known: JavaScript, HTML that runs script, or a lookup that did not say", async () => {
    verifiedDomain();

    for (const classes of [null, undefined]) {
      await expect(
        statusPageLoadsTailwindRuntime({
          req: requestTo(CUSTOM_DOMAIN),
          statusPageData: pageData(true, classes),
          isPreviewPage: false,
          getStylesheetClasses: stylesheetClasses,
        }),
      ).resolves.toBe(true);
    }
  });

  it("loads the runtime where no stylesheet was read", async () => {
    verifiedDomain();

    await expect(
      statusPageLoadsTailwindRuntime({
        req: requestTo(CUSTOM_DOMAIN),
        statusPageData: pageData(true, ["flex"]),
        isPreviewPage: false,
        getStylesheetClasses: (): ReadonlySet<string> | null => {
          return null;
        },
      }),
    ).resolves.toBe(true);
  });

  it("still links the stylesheet where the page's code is not served", async () => {
    jest.spyOn(StatusPageDomainService, "findOneBy").mockResolvedValue(null);

    await expect(
      statusPageLoadsTailwindRuntime({
        req: requestTo(CUSTOM_DOMAIN),
        statusPageData: pageData(true, ["w-[13px]"]),
        isPreviewPage: false,
        getStylesheetClasses: stylesheetClasses,
      }),
    ).resolves.toBe(false);
  });

  it("holds the classes to the stylesheet's, each whole and as written", () => {
    const holds: (classes: Array<string> | null | undefined) => boolean = (
      classes: Array<string> | null | undefined,
    ): boolean => {
      return stylesheetHoldsCustomCodeClasses({
        customCodeClasses: classes,
        stylesheetClasses: STYLESHEET_CLASSES,
      });
    };

    expect(holds([])).toBe(true);
    expect(holds(["flex", "md:flex"])).toBe(true);
    expect(holds(["Flex"])).toBe(false);
    expect(holds(["flex "])).toBe(false);
    expect(holds(["md"])).toBe(false);
    expect(holds(["flex", "hover:flex"])).toBe(false);
    expect(holds(null)).toBe(false);
    expect(holds(undefined)).toBe(false);
    expect(
      stylesheetHoldsCustomCodeClasses({
        customCodeClasses: [],
        stylesheetClasses: null,
      }),
    ).toBe(false);
  });
});

describe("getStatusPageData (combined App container)", () => {
  it.each([
    [true, true],
    [false, false],
    [undefined, false],
  ])(
    "says whether the page has code of its own: %s from the lookup is %s",
    async (said: boolean | undefined, expected: boolean) => {
      jest.spyOn(StatusPageAPI, "getSeoByIdOrDomain").mockResolvedValue({
        status: "ok",
        data: { _id: STATUS_PAGE_ID, title: "Acme Status" },
        statusPageId: new ObjectID(STATUS_PAGE_ID),
        ...(said === undefined ? {} : { hasCustomCode: said }),
      });

      const data: StatusPageData | typeof PUBLIC_PAGE_NOT_FOUND | null =
        await getStatusPageData(requestTo(CUSTOM_DOMAIN));

      expect(data).not.toBeNull();
      expect(data).not.toBe(PUBLIC_PAGE_NOT_FOUND);
      expect((data as StatusPageData).hasCustomCode).toBe(expected);
    },
  );

  it.each([
    [
      ["flex", "py-8"],
      ["flex", "py-8"],
    ],
    [[], []],
    [null, null],
    [undefined, null],
  ])(
    "hands on the classes the page's code writes: %j from the lookup is %j (#12502)",
    async (
      said: Array<string> | null | undefined,
      expected: Array<string> | null,
    ) => {
      jest.spyOn(StatusPageAPI, "getSeoByIdOrDomain").mockResolvedValue({
        status: "ok",
        data: { _id: STATUS_PAGE_ID, title: "Acme Status" },
        statusPageId: new ObjectID(STATUS_PAGE_ID),
        hasCustomCode: true,
        ...(said === undefined ? {} : { customCodeClasses: said }),
      });

      const data: StatusPageData | typeof PUBLIC_PAGE_NOT_FOUND | null =
        await getStatusPageData(requestTo(CUSTOM_DOMAIN));

      expect((data as StatusPageData).customCodeClasses).toEqual(expected);
    },
  );
});
