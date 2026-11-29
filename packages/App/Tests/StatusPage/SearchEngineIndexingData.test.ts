/**
 * getStatusPageData is where a status page's indexing preference is turned
 * from a field on an internal HTTP response into the boolean the renderers
 * act on. There are two copies of it - one in the standalone status-page
 * container, one in the combined App container - and a status page served by
 * one must not behave differently from the same page served by the other, so
 * every case below runs against both.
 *
 * The cases that matter most are the unhappy ones. The flag reaches these
 * functions over a network call to the status page API; when that call fails
 * the page still has to render, and on a custom domain it has to render
 * indexable, because the alternative is dropping pages out of search results
 * over a transient blip that nobody would ever see in a log. A preview URL is
 * never indexable, whatever the call returns.
 */

import StatusPageAPI from "Common/Server/API/StatusPageAPI";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { ExpressRequest } from "Common/Server/Utils/Express";
import { PublicPageNotFound } from "Common/Server/Utils/PublicPageNotFound";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import API from "Common/Utils/API";
import { getStatusPageData as getFrontendStatusPageData } from "../../FeatureSet/Frontend/Utils/StatusPage";
import { getStatusPageData as getStandaloneStatusPageData } from "../../FeatureSet/StatusPage/src/Server/Utils/StatusPage";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";

const STATUS_PAGE_ID: string = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

/*
 * A page the API does not know at all answers PUBLIC_PAGE_NOT_FOUND; that is
 * BlockedProjectStatusPageServers.test.ts. Here the API either answers or
 * fails.
 */
type GetStatusPageData = (req: ExpressRequest) => Promise<
  | {
      id: string;
      title: string;
      description: string;
      isSearchEngineIndexingEnabled: boolean;
    }
  | PublicPageNotFound
  | null
>;

/*
 * The two servers are the same function twice over. Naming them here means a
 * case added below is automatically run against both - which is the only way
 * this stays true as the copies are edited.
 */
const IMPLEMENTATIONS: Array<[string, GetStatusPageData]> = [
  ["standalone status-page container", getStandaloneStatusPageData],
  ["combined App container", getFrontendStatusPageData],
];

function customDomainRequest(host: string = "status.acme.com"): ExpressRequest {
  return {
    path: "/",
    hostname: host,
    headers: { host },
  } as unknown as ExpressRequest;
}

function previewRequest(statusPageId: string = STATUS_PAGE_ID): ExpressRequest {
  return {
    path: `/status-page/${statusPageId}`,
    hostname: "oneuptime.com",
    headers: { host: "oneuptime.com" },
  } as unknown as ExpressRequest;
}

function seoResponse(body: JSONObject): HTTPResponse<JSONObject> {
  return new HTTPResponse<JSONObject>(200, body, {});
}

/*
 * API.get is generic over half a dozen response shapes, and neither jest
 * typing dialect in this repo can express a spy on it without a cast. This is
 * the narrow surface the tests below actually use.
 */
type SpiedApiGet = {
  mockResolvedValue: (value: unknown) => void;
  mockRejectedValue: (value: unknown) => void;
  mock: { calls: Array<Array<{ url: unknown }>> };
};

function spyOnApiGet(): SpiedApiGet {
  return jest.spyOn(API, "get") as unknown as SpiedApiGet;
}

function mockSeoApi(
  response: HTTPResponse<JSONObject> | HTTPErrorResponse,
): SpiedApiGet {
  const get: SpiedApiGet = spyOnApiGet();
  get.mockResolvedValue(response);

  jest
    .spyOn(StatusPageAPI, "getSeoByIdOrDomain")
    .mockImplementation(async () => {
      if (response instanceof HTTPErrorResponse) {
        if (response.statusCode === 404) {
          return { status: "not_found" as const };
        }
        return { status: "error" as const } as never;
      }

      const idRaw: string = String(response.data?.["_id"] || "");
      return {
        status: "ok" as const,
        data: response.data || {},
        statusPageId: ObjectID.isValidUUID(idRaw)
          ? new ObjectID(idRaw)
          : ObjectID.getZeroObjectID(),
      };
    });

  return get;
}

describe.each(IMPLEMENTATIONS)(
  "getStatusPageData (%s)",
  (_name: string, getStatusPageData: GetStatusPageData) => {
    beforeEach(() => {
      jest.clearAllMocks();
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    describe("a status page on a custom domain", () => {
      it("is indexable when the owner left the toggle on", async () => {
        mockSeoApi(
          seoResponse({
            _id: STATUS_PAGE_ID,
            title: "Acme Status",
            description: "How Acme is doing.",
            enableSearchEngineIndexing: true,
          }),
        );

        await expect(
          getStatusPageData(customDomainRequest()),
        ).resolves.toMatchObject({
          id: STATUS_PAGE_ID,
          isSearchEngineIndexingEnabled: true,
        });
      });

      it("is not indexable when the owner turned the toggle off", async () => {
        mockSeoApi(
          seoResponse({
            _id: STATUS_PAGE_ID,
            title: "Acme Status",
            enableSearchEngineIndexing: false,
          }),
        );

        await expect(
          getStatusPageData(customDomainRequest()),
        ).resolves.toMatchObject({
          isSearchEngineIndexingEnabled: false,
        });
      });

      it("is indexable when talking to an API that does not send the flag", async () => {
        /*
         * A rolling deploy runs a new frontend against an older API for a few
         * minutes. During that window every page must keep the behaviour it
         * had before this feature existed.
         */
        mockSeoApi(
          seoResponse({
            _id: STATUS_PAGE_ID,
            title: "Acme Status",
          }),
        );

        await expect(
          getStatusPageData(customDomainRequest()),
        ).resolves.toMatchObject({
          isSearchEngineIndexingEnabled: true,
        });
      });

      it("still cannot be resolved at all when the API errors", async () => {
        /*
         * Unchanged from before this feature: with no id there is no page to
         * render, so the caller falls back to the generic placeholder.
         */
        mockSeoApi(new HTTPErrorResponse(500, {}, {}));

        await expect(
          getStatusPageData(customDomainRequest()),
        ).resolves.toBeNull();
      });
    });

    describe("a status page on its preview URL", () => {
      /*
       * Every status page has a preview URL (/status-page/:id) on OneUptime's
       * own domain, from the moment it is created. Spam sites used them to put
       * pages for pirated films into search results under that domain, so a
       * preview URL is never indexable: a page that should be in search
       * results needs a custom domain.
       */
      it("looks the page up by id, for its title and description", async () => {
        const get: SpiedApiGet = mockSeoApi(
          seoResponse({
            _id: STATUS_PAGE_ID,
            title: "Acme Status",
            description: "How Acme is doing.",
            enableSearchEngineIndexing: true,
          }),
        );

        await expect(
          getStatusPageData(previewRequest()),
        ).resolves.toMatchObject({
          id: STATUS_PAGE_ID,
          title: "Acme Status",
          description: "How Acme is doing.",
        });

        if (getStatusPageData === getFrontendStatusPageData) {
          // Combined App container resolves SEO directly in-process (zero HTTP loopback).
          expect(get.mock.calls).toHaveLength(0);
          expect(StatusPageAPI.getSeoByIdOrDomain).toHaveBeenCalledWith(
            STATUS_PAGE_ID,
          );
        } else {
          expect(get.mock.calls).toHaveLength(1);
          expect(String(get.mock.calls[0]![0]!.url)).toContain(
            `/seo/${STATUS_PAGE_ID}`,
          );
        }
      });

      it("is not indexable even when the owner left the toggle on", async () => {
        mockSeoApi(
          seoResponse({
            _id: STATUS_PAGE_ID,
            title: "Acme Status",
            enableSearchEngineIndexing: true,
          }),
        );

        await expect(
          getStatusPageData(previewRequest()),
        ).resolves.toMatchObject({
          isSearchEngineIndexingEnabled: false,
        });
      });

      it("is not indexable when the owner turned the toggle off", async () => {
        mockSeoApi(
          seoResponse({
            _id: STATUS_PAGE_ID,
            title: "Acme Status",
            enableSearchEngineIndexing: false,
          }),
        );

        await expect(
          getStatusPageData(previewRequest()),
        ).resolves.toMatchObject({
          isSearchEngineIndexingEnabled: false,
        });
      });

      it("is not indexable on the pages under it either", async () => {
        mockSeoApi(
          seoResponse({
            _id: STATUS_PAGE_ID,
            title: "Acme Status",
            enableSearchEngineIndexing: true,
          }),
        );

        const req: ExpressRequest = {
          path: `/status-page/${STATUS_PAGE_ID}/incidents/${STATUS_PAGE_ID}`,
          hostname: "oneuptime.com",
          headers: { host: "oneuptime.com" },
        } as unknown as ExpressRequest;

        await expect(getStatusPageData(req)).resolves.toMatchObject({
          id: STATUS_PAGE_ID,
          isSearchEngineIndexingEnabled: false,
        });
      });

      it("still renders when the lookup fails, and is not indexable", async () => {
        /*
         * The id came from the URL, so the page can be served without the
         * lookup. Returning null here instead would take preview pages down
         * whenever the SEO lookup hiccuped - a much worse outcome than a
         * page rendering with its default title for one request.
         */
        mockSeoApi(new HTTPErrorResponse(500, {}, {}));

        await expect(
          getStatusPageData(previewRequest()),
        ).resolves.toMatchObject({
          id: STATUS_PAGE_ID,
          title: "Status Page",
          isSearchEngineIndexingEnabled: false,
        });
      });

      it("returns nothing when the API throws outright", async () => {
        spyOnApiGet().mockRejectedValue(new Error("ECONNREFUSED"));
        jest
          .spyOn(StatusPageAPI, "getSeoByIdOrDomain")
          .mockRejectedValue(new Error("ECONNREFUSED"));

        /*
         * getStatusPageData swallows throws and returns null, so the caller
         * renders its own placeholder, and decides indexing from the path:
         * a preview URL gets noindex there too (SearchEngineIndexingWiring).
         */
        await expect(getStatusPageData(previewRequest())).resolves.toBeNull();
      });
    });

    it("returns nothing when there is no host and no id to work with", async () => {
      const get: SpiedApiGet = mockSeoApi(seoResponse({ _id: STATUS_PAGE_ID }));

      const req: ExpressRequest = {
        path: "/",
        headers: {},
      } as unknown as ExpressRequest;

      await expect(getStatusPageData(req)).resolves.toBeNull();
      expect(get.mock.calls).toHaveLength(0);
    });
  },
);
