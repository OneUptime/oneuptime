/**
 * Which status pages load Tailwind's runtime rather than the stylesheet the
 * status page app's build compiled (#12407).
 *
 * The build compiled every class OneUptime's code writes. A page's own
 * header and footer HTML, and its JavaScript, may write any Tailwind class,
 * which only the runtime styles - every page loaded the runtime before - and
 * that code runs only on the page's own, verified domain, never in a
 * preview. So a page with code of its own, served there, loads the runtime;
 * every other page links the stylesheet.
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

const pageData: (hasCustomCode: boolean | undefined) => StatusPageData = (
  hasCustomCode: boolean | undefined,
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
  };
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
      }),
    ).resolves.toBe(false);

    // OneUptime's own host never serves a page's code.
    await expect(
      statusPageLoadsTailwindRuntime({
        req: requestTo(APPLICATION_HOST),
        statusPageData: pageData(true),
        isPreviewPage: false,
      }),
    ).resolves.toBe(false);
  });

  it("links the stylesheet for a page that does not exist", async () => {
    await expect(
      statusPageLoadsTailwindRuntime({
        req: requestTo(CUSTOM_DOMAIN),
        statusPageData: PUBLIC_PAGE_NOT_FOUND,
        isPreviewPage: false,
      }),
    ).resolves.toBe(false);
  });

  it("loads it on a domain of a page's own whose lookup failed - the page may have code - and never on OneUptime's host", async () => {
    await expect(
      statusPageLoadsTailwindRuntime({
        req: requestTo(CUSTOM_DOMAIN),
        statusPageData: null,
        isPreviewPage: false,
      }),
    ).resolves.toBe(true);

    for (const host of [APPLICATION_HOST, "localhost:3000", undefined]) {
      await expect(
        statusPageLoadsTailwindRuntime({
          req: requestTo(host),
          statusPageData: null,
          isPreviewPage: false,
        }),
      ).resolves.toBe(false);
    }

    await expect(
      statusPageLoadsTailwindRuntime({
        req: requestTo(APPLICATION_HOST, `/status-page/${STATUS_PAGE_ID}`),
        statusPageData: null,
        isPreviewPage: true,
      }),
    ).resolves.toBe(false);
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
});
