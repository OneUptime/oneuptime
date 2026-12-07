// Set required env vars before importing anything that pulls Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.com";
process.env["PROBE_KEY"] = "test-probe-key";
delete process.env["PROBE_ALLOW_PRIVATE_NETWORK_MONITORS"];

import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import ApiMonitor, {
  APIResponse,
} from "../../../../Utils/Monitors/MonitorTypes/ApiMonitor";
import HeadRequestRefusals from "../../../../Utils/Monitors/HeadRequestRefusals";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import { StatusCodeRange } from "Common/Types/Monitor/StatusCodeRanges";
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";
import ProbeAttempt from "Common/Types/Probe/ProbeAttempt";
import Sleep from "Common/Types/Sleep";
import API from "Common/Utils/API";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      error: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
    },
  };
});

/*
 * WHAT AN API CHECK TRIES AGAIN, BY ITS STEP'S CRITERIA (#12305).
 *
 * An API check tried every error answer again - its request, body and all -
 * and every answer slower than ten seconds. Now an error status the step's
 * criteria take as healthy is reported as it came, and a slow answer is
 * asked for again only when a criteria reads the response time. An API
 * check set to HEAD whose target refuses HEAD with 405 or 501 is sent as
 * GET alone for an hour.
 */

const TARGET_URL: string = "http://1.1.1.1/api/orders";
const CHECK_TIMEOUT: PositiveNumber = new PositiveNumber(60000);

function errorResponse(statusCode: number): HTTPErrorResponse {
  return new HTTPErrorResponse(statusCode, { message: "error" }, {});
}

function okResponse(): HTTPResponse<JSONObject> {
  return new HTTPResponse<JSONObject>(200, { ok: true }, {});
}

function responseCodes(
  response: APIResponse | null,
): Array<number | undefined> {
  return (response?.probeAttempts || []).map((attempt: ProbeAttempt) => {
    return attempt.responseCode;
  });
}

// The methods the requests went out with, in order.
function methodsOf(fetchSpy: jest.SpyInstance): Array<string> {
  return fetchSpy.mock.calls.map((call: Array<unknown>): string => {
    return String((call[0] as { method: HTTPMethod }).method);
  });
}

async function check(options: {
  retry?: number | undefined;
  healthyErrorStatusCodes?: Array<StatusCodeRange> | undefined;
  retrySlowResponses?: boolean | undefined;
  requestType?: HTTPMethod | undefined;
  requestBody?: string | undefined;
  monitorId?: ObjectID | undefined;
}): Promise<APIResponse | null> {
  return await ApiMonitor.ping(URL.fromString(TARGET_URL), {
    retry: options.retry ?? 3,
    timeout: CHECK_TIMEOUT,
    isOnlineCheckRequest: true,
    healthyErrorStatusCodes: options.healthyErrorStatusCodes,
    retrySlowResponses: options.retrySlowResponses,
    requestType: options.requestType,
    requestBody: options.requestBody,
    monitorId: options.monitorId,
  });
}

describe("ApiMonitor retries by its step's criteria (#12305)", () => {
  let sleepSpy: jest.SpyInstance;

  beforeEach(() => {
    jest.clearAllMocks();
    HeadRequestRefusals.clearForTests();
    sleepSpy = jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);
  });

  afterEach(() => {
    jest.restoreAllMocks();
    HeadRequestRefusals.clearForTests();
  });

  describe("an answer with an error status the criteria take as healthy", () => {
    it.each([401, 403, 404, 409, 422, 500, 503])(
      "HTTP %i: sent once - no retry, no pause - and reported as it came",
      async (statusCode: number) => {
        const fetchSpy: jest.SpyInstance = jest
          .spyOn(API, "fetch")
          .mockResolvedValue(errorResponse(statusCode) as never);

        const response: APIResponse | null = await check({
          healthyErrorStatusCodes: [[statusCode, statusCode]],
        });

        expect(response).not.toBeNull();
        expect(response!.isOnline).toBe(true);
        expect(response!.statusCode).toBe(statusCode);
        expect(response!.totalAttempts).toBe(1);
        expect(responseCodes(response)).toEqual([statusCode]);
        expect(fetchSpy).toHaveBeenCalledTimes(1);
        expect(sleepSpy).not.toHaveBeenCalled();
      },
    );

    it("a POST is not sent again, body and all", async () => {
      const fetchSpy: jest.SpyInstance = jest
        .spyOn(API, "fetch")
        .mockResolvedValue(errorResponse(409) as never);

      const response: APIResponse | null = await check({
        requestType: HTTPMethod.POST,
        requestBody: '{"order":"duplicate"}',
        healthyErrorStatusCodes: [[409, 409]],
      });

      expect(response!.statusCode).toBe(409);
      expect(methodsOf(fetchSpy)).toEqual([HTTPMethod.POST]);
    });

    it("ends the retries of an answer that was not, once it comes", async () => {
      const fetchSpy: jest.SpyInstance = jest
        .spyOn(API, "fetch")
        .mockResolvedValueOnce(errorResponse(502) as never)
        .mockResolvedValueOnce(errorResponse(404) as never);

      const response: APIResponse | null = await check({
        healthyErrorStatusCodes: [[404, 404]],
      });

      expect(response!.statusCode).toBe(404);
      expect(responseCodes(response)).toEqual([502, 404]);
      expect(fetchSpy).toHaveBeenCalledTimes(2);
      expect(sleepSpy).toHaveBeenCalledTimes(1);
    });
  });

  describe("monitors without such criteria keep today's confirmation retries", () => {
    it.each([
      { name: "a step without hints, from an older server", hints: undefined },
      { name: "criteria that take no error status as healthy", hints: [] },
      {
        name: "criteria that take another error status as healthy",
        hints: [[404, 404]] as Array<StatusCodeRange>,
      },
    ])(
      "$name: a 409 is sent four times with retry 3, body and all",
      async (one: { hints: Array<StatusCodeRange> | undefined }) => {
        const fetchSpy: jest.SpyInstance = jest
          .spyOn(API, "fetch")
          .mockResolvedValue(errorResponse(409) as never);

        const response: APIResponse | null = await check({
          requestType: HTTPMethod.POST,
          requestBody: '{"order":"duplicate"}',
          healthyErrorStatusCodes: one.hints,
        });

        expect(response!.statusCode).toBe(409);
        expect(response!.totalAttempts).toBe(4);
        expect(responseCodes(response)).toEqual([409, 409, 409, 409]);
        expect(methodsOf(fetchSpy)).toEqual([
          HTTPMethod.POST,
          HTTPMethod.POST,
          HTTPMethod.POST,
          HTTPMethod.POST,
        ]);
        expect(sleepSpy).toHaveBeenCalledTimes(3);
      },
    );
  });

  describe("an answer slower than ten seconds", () => {
    beforeEach(() => {
      // Only the elapsed-time call (process.hrtime(start)) is faked.
      const realHrtime: typeof process.hrtime = process.hrtime;
      jest.spyOn(process, "hrtime").mockImplementation(((
        time?: [number, number],
      ): [number, number] => {
        return time ? [11, 0] : realHrtime();
      }) as typeof process.hrtime);
    });

    it("is reported as it came when no criteria reads the response time", async () => {
      const fetchSpy: jest.SpyInstance = jest
        .spyOn(API, "fetch")
        .mockResolvedValue(okResponse() as never);

      const response: APIResponse | null = await check({
        healthyErrorStatusCodes: [],
        retrySlowResponses: false,
      });

      expect(response!.isOnline).toBe(true);
      expect(response!.responseTimeInMS?.toNumber()).toBe(11000);
      expect(response!.totalAttempts).toBe(1);
      expect(fetchSpy).toHaveBeenCalledTimes(1);
      expect(sleepSpy).not.toHaveBeenCalled();
    });

    it.each([
      { name: "a criteria reads the response time", retrySlowResponses: true },
      {
        name: "the step does not say, from an older server",
        retrySlowResponses: undefined,
      },
    ])(
      "is sent again when $name",
      async (one: { retrySlowResponses: boolean | undefined }) => {
        const fetchSpy: jest.SpyInstance = jest
          .spyOn(API, "fetch")
          .mockResolvedValue(okResponse() as never);

        const response: APIResponse | null = await check({
          retrySlowResponses: one.retrySlowResponses,
        });

        expect(response!.totalAttempts).toBe(4);
        expect(fetchSpy).toHaveBeenCalledTimes(4);
        expect(sleepSpy).toHaveBeenCalledTimes(3);
      },
    );

    it("with a healthy error status, is not sent again when no criteria reads the response time", async () => {
      const fetchSpy: jest.SpyInstance = jest
        .spyOn(API, "fetch")
        .mockResolvedValue(errorResponse(401) as never);

      const response: APIResponse | null = await check({
        healthyErrorStatusCodes: [[401, 401]],
        retrySlowResponses: false,
      });

      expect(response!.statusCode).toBe(401);
      expect(response!.totalAttempts).toBe(1);
      expect(fetchSpy).toHaveBeenCalledTimes(1);
    });
  });

  describe("an API check set to HEAD whose target refuses it", () => {
    // HEAD answered with this status; GET with 200.
    function refusingHeadWith(statusCode: number): jest.SpyInstance {
      return jest.spyOn(API, "fetch").mockImplementation((async (fetchOptions: {
        method: HTTPMethod;
      }): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
        return fetchOptions.method === HTTPMethod.HEAD
          ? errorResponse(statusCode)
          : okResponse();
      }) as never);
    }

    it.each([405, 501])(
      "answered HEAD with %i: this check sends GET after it, and the next GET alone",
      async (statusCode: number) => {
        const fetchSpy: jest.SpyInstance = refusingHeadWith(statusCode);
        const monitorId: ObjectID = ObjectID.generate();

        const first: APIResponse | null = await check({
          requestType: HTTPMethod.HEAD,
          monitorId,
        });

        expect(first!.statusCode).toBe(200);
        expect(first!.totalAttempts).toBe(1);
        expect(methodsOf(fetchSpy)).toEqual([HTTPMethod.HEAD, HTTPMethod.GET]);

        fetchSpy.mockClear();

        const second: APIResponse | null = await check({
          requestType: HTTPMethod.HEAD,
          monitorId,
        });

        expect(second!.statusCode).toBe(200);
        expect(second!.totalAttempts).toBe(1);
        expect(methodsOf(fetchSpy)).toEqual([HTTPMethod.GET]);
      },
    );

    it("HEAD answered with another error is sent again as GET, as before, and remembered by nothing", async () => {
      const fetchSpy: jest.SpyInstance = refusingHeadWith(404);
      const monitorId: ObjectID = ObjectID.generate();

      await check({ requestType: HTTPMethod.HEAD, monitorId });
      await check({ requestType: HTTPMethod.HEAD, monitorId });

      expect(methodsOf(fetchSpy)).toEqual([
        HTTPMethod.HEAD,
        HTTPMethod.GET,
        HTTPMethod.HEAD,
        HTTPMethod.GET,
      ]);
      expect(HeadRequestRefusals.countRemembered()).toBe(0);
    });

    it("a check with no monitor, and another monitor, still send HEAD first", async () => {
      const fetchSpy: jest.SpyInstance = refusingHeadWith(405);

      await check({ requestType: HTTPMethod.HEAD, monitorId: undefined });
      await check({ requestType: HTTPMethod.HEAD, monitorId: undefined });
      await check({
        requestType: HTTPMethod.HEAD,
        monitorId: ObjectID.generate(),
      });
      await check({
        requestType: HTTPMethod.HEAD,
        monitorId: ObjectID.generate(),
      });

      expect(methodsOf(fetchSpy)).toEqual([
        HTTPMethod.HEAD,
        HTTPMethod.GET,
        HTTPMethod.HEAD,
        HTTPMethod.GET,
        HTTPMethod.HEAD,
        HTTPMethod.GET,
        HTTPMethod.HEAD,
        HTTPMethod.GET,
      ]);
    });

    it("a check set to another method is never changed by one", async () => {
      const monitorId: ObjectID = ObjectID.generate();
      HeadRequestRefusals.note({
        monitorId,
        url: URL.fromString(TARGET_URL).toString(),
      });
      const fetchSpy: jest.SpyInstance = jest
        .spyOn(API, "fetch")
        .mockResolvedValue(okResponse() as never);

      await check({ requestType: HTTPMethod.POST, monitorId });
      await check({ requestType: HTTPMethod.DELETE, monitorId });

      expect(methodsOf(fetchSpy)).toEqual([HTTPMethod.POST, HTTPMethod.DELETE]);
    });
  });
});
