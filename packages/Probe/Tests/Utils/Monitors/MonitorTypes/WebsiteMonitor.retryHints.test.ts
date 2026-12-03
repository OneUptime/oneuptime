// Set required env vars before importing anything that pulls Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.com";
process.env["PROBE_KEY"] = "test-probe-key";
delete process.env["PROBE_ALLOW_PRIVATE_NETWORK_MONITORS"];

import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import WebsiteMonitor, {
  ProbeWebsiteResponse,
} from "../../../../Utils/Monitors/MonitorTypes/WebsiteMonitor";
import HeadRequestRefusals, {
  HEAD_REFUSAL_REMEMBERED_FOR_MS,
} from "../../../../Utils/Monitors/HeadRequestRefusals";
import OnlineCheck from "../../../../Utils/OnlineCheck";
import URL from "Common/Types/API/URL";
import TimeoutException from "Common/Types/Exception/TimeoutException";
import HTML from "Common/Types/Html";
import { StatusCodeRange } from "Common/Types/Monitor/StatusCodeRanges";
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";
import ProbeAttempt from "Common/Types/Probe/ProbeAttempt";
import Sleep from "Common/Types/Sleep";
import WebsiteRequest, { WebsiteResponse } from "Common/Types/WebsiteRequest";
import logger from "Common/Server/Utils/Logger";
import { AxiosError, AxiosHeaders, AxiosResponse } from "axios";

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
 * WHAT A WEBSITE CHECK TRIES AGAIN, BY ITS STEP'S CRITERIA (#12305).
 *
 * A Website check tried every error answer again - three more times, HEAD
 * and GET each time, a second apart - and every answer slower than ten
 * seconds. Now the step tells it, from its criteria, the error statuses
 * they take as healthy and whether a slow answer is worth asking for again
 * (MonitorStepRetryHints), and it asks again only where the answer could
 * still change what the criteria decide. A target that refuses HEAD with
 * 405 or 501 is asked with GET alone for an hour (HeadRequestRefusals).
 */

const TARGET_URL: string = "http://1.1.1.1/account";
const CHECK_TIMEOUT: PositiveNumber = new PositiveNumber(60000);

function errorAnswer(statusCode: number): AxiosError {
  const response: AxiosResponse = {
    status: statusCode,
    statusText: "Error",
    headers: {},
    config: { headers: new AxiosHeaders() },
    data: "error",
  };

  return new AxiosError(
    `Request failed with status code ${statusCode}`,
    statusCode < 500 ? AxiosError.ERR_BAD_REQUEST : AxiosError.ERR_BAD_RESPONSE,
    undefined,
    undefined,
    response,
  );
}

function answer(statusCode: number): WebsiteResponse {
  return {
    url: URL.fromString(TARGET_URL),
    requestHeaders: {},
    responseHeaders: {},
    responseStatusCode: statusCode,
    responseBody: new HTML("ok"),
    isOnline: true,
  };
}

function connectionRefusedError(): Error {
  const error: NodeJS.ErrnoException = new Error(
    "connect ECONNREFUSED 1.1.1.1:80",
  );
  error.code = "ECONNREFUSED";
  return error;
}

function responseCodes(
  response: ProbeWebsiteResponse | null,
): Array<number | undefined> {
  return (response?.probeAttempts || []).map((attempt: ProbeAttempt) => {
    return attempt.responseCode;
  });
}

// The methods the requests went out with, in order.
function methodsOf(fetchSpy: jest.SpyInstance): Array<string> {
  return fetchSpy.mock.calls.map((call: Array<unknown>): string => {
    return (call[1] as { isHeadRequest?: boolean }).isHeadRequest
      ? "HEAD"
      : "GET";
  });
}

async function check(options: {
  retry?: number | undefined;
  healthyErrorStatusCodes?: Array<StatusCodeRange> | undefined;
  retrySlowResponses?: boolean | undefined;
  isHeadRequest?: boolean | undefined;
  monitorId?: ObjectID | undefined;
  isOnlineCheckRequest?: boolean | undefined;
}): Promise<ProbeWebsiteResponse | null> {
  return await WebsiteMonitor.ping(URL.fromString(TARGET_URL), {
    retry: options.retry ?? 3,
    timeout: CHECK_TIMEOUT,
    isOnlineCheckRequest: options.isOnlineCheckRequest ?? true,
    healthyErrorStatusCodes: options.healthyErrorStatusCodes,
    retrySlowResponses: options.retrySlowResponses,
    isHeadRequest: options.isHeadRequest,
    monitorId: options.monitorId,
  });
}

describe("WebsiteMonitor retries by its step's criteria (#12305)", () => {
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
    it.each([401, 403, 404, 410, 451, 500, 503])(
      "HTTP %i: asked once - no retry, no pause - reported online, and not logged as a failure",
      async (statusCode: number) => {
        const fetchSpy: jest.SpyInstance = jest
          .spyOn(WebsiteRequest, "fetch")
          .mockRejectedValue(errorAnswer(statusCode) as never);

        const response: ProbeWebsiteResponse | null = await check({
          healthyErrorStatusCodes: [[statusCode, statusCode]],
        });

        expect(response).not.toBeNull();
        expect(response!.isOnline).toBe(true);
        expect(response!.isTimeout).toBe(false);
        expect(response!.statusCode).toBe(statusCode);
        expect(response!.totalAttempts).toBe(1);
        expect(responseCodes(response)).toEqual([statusCode]);
        expect(fetchSpy).toHaveBeenCalledTimes(1);
        expect(sleepSpy).not.toHaveBeenCalled();
        expect(logger.error).not.toHaveBeenCalled();
      },
    );

    it("as an answer that is returned rather than thrown, also asked once", async () => {
      const fetchSpy: jest.SpyInstance = jest
        .spyOn(WebsiteRequest, "fetch")
        .mockResolvedValue(answer(401) as never);

      const response: ProbeWebsiteResponse | null = await check({
        healthyErrorStatusCodes: [[401, 401]],
      });

      expect(response!.statusCode).toBe(401);
      expect(response!.totalAttempts).toBe(1);
      expect(fetchSpy).toHaveBeenCalledTimes(1);
      expect(sleepSpy).not.toHaveBeenCalled();
    });

    it("needs no check that the probe itself is online: the target answered", async () => {
      jest
        .spyOn(WebsiteRequest, "fetch")
        .mockRejectedValue(errorAnswer(401) as never);
      const onlineCheckSpy: jest.SpyInstance = jest
        .spyOn(OnlineCheck, "canProbeMonitorWebsiteMonitors")
        .mockResolvedValue(true);

      const response: ProbeWebsiteResponse | null = await check({
        healthyErrorStatusCodes: [[401, 401]],
        isOnlineCheckRequest: false,
      });

      expect(response!.statusCode).toBe(401);
      expect(onlineCheckSpy).not.toHaveBeenCalled();
    });

    it("ends the retries of an answer that was not, once it comes", async () => {
      const fetchSpy: jest.SpyInstance = jest
        .spyOn(WebsiteRequest, "fetch")
        .mockRejectedValueOnce(errorAnswer(503) as never)
        .mockRejectedValueOnce(errorAnswer(401) as never);

      const response: ProbeWebsiteResponse | null = await check({
        healthyErrorStatusCodes: [[401, 401]],
      });

      expect(response!.statusCode).toBe(401);
      expect(response!.isOnline).toBe(true);
      expect(responseCodes(response)).toEqual([503, 401]);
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
      "$name: a 401 is asked four times with retry 3, and logged once as a failure",
      async (one: { hints: Array<StatusCodeRange> | undefined }) => {
        const fetchSpy: jest.SpyInstance = jest
          .spyOn(WebsiteRequest, "fetch")
          .mockRejectedValue(errorAnswer(401) as never);

        const response: ProbeWebsiteResponse | null = await check({
          healthyErrorStatusCodes: one.hints,
        });

        expect(response!.statusCode).toBe(401);
        expect(response!.totalAttempts).toBe(4);
        expect(responseCodes(response)).toEqual([401, 401, 401, 401]);
        expect(fetchSpy).toHaveBeenCalledTimes(4);
        expect(sleepSpy).toHaveBeenCalledTimes(3);
        expect(logger.error).toHaveBeenCalledTimes(1);
      },
    );

    it("an error status above 599 is still tried again, whatever the hints", async () => {
      const fetchSpy: jest.SpyInstance = jest
        .spyOn(WebsiteRequest, "fetch")
        .mockRejectedValue(errorAnswer(600) as never);

      const response: ProbeWebsiteResponse | null = await check({
        healthyErrorStatusCodes: [[400, 599]],
      });

      expect(response!.totalAttempts).toBe(4);
      expect(fetchSpy).toHaveBeenCalledTimes(4);
    });

    it.each([
      {
        name: "a refused connection",
        error: connectionRefusedError,
      },
      {
        name: "a timeout",
        error: (): Error => {
          return new TimeoutException("Request timeout exceeded.");
        },
      },
    ])(
      "$name is still tried again, even when every error status is healthy",
      async (one: { error: () => Error }) => {
        const fetchSpy: jest.SpyInstance = jest
          .spyOn(WebsiteRequest, "fetch")
          .mockRejectedValue(one.error() as never);

        const response: ProbeWebsiteResponse | null = await check({
          healthyErrorStatusCodes: [[400, 599]],
          retrySlowResponses: false,
        });

        expect(response!.isOnline).toBe(false);
        expect(response!.totalAttempts).toBe(4);
        expect(fetchSpy).toHaveBeenCalledTimes(4);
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
        .spyOn(WebsiteRequest, "fetch")
        .mockResolvedValue(answer(200) as never);

      const response: ProbeWebsiteResponse | null = await check({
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
      "is asked again when $name",
      async (one: { retrySlowResponses: boolean | undefined }) => {
        const fetchSpy: jest.SpyInstance = jest
          .spyOn(WebsiteRequest, "fetch")
          .mockResolvedValue(answer(200) as never);

        const response: ProbeWebsiteResponse | null = await check({
          retrySlowResponses: one.retrySlowResponses,
        });

        expect(response!.totalAttempts).toBe(4);
        expect(fetchSpy).toHaveBeenCalledTimes(4);
        expect(sleepSpy).toHaveBeenCalledTimes(3);
      },
    );

    it("with an error status the criteria do not take as healthy, is still asked again", async () => {
      const fetchSpy: jest.SpyInstance = jest
        .spyOn(WebsiteRequest, "fetch")
        .mockResolvedValue(answer(503) as never);

      const response: ProbeWebsiteResponse | null = await check({
        healthyErrorStatusCodes: [[401, 401]],
        retrySlowResponses: false,
      });

      expect(response!.totalAttempts).toBe(4);
      expect(fetchSpy).toHaveBeenCalledTimes(4);
    });
  });

  describe("a target that refuses HEAD", () => {
    // HEAD answered with this status; GET with 200.
    function refusingHeadWith(statusCode: number): jest.SpyInstance {
      return jest.spyOn(WebsiteRequest, "fetch").mockImplementation((async (
        _url: URL,
        options: { isHeadRequest?: boolean },
      ): Promise<WebsiteResponse> => {
        if (options.isHeadRequest) {
          throw errorAnswer(statusCode);
        }

        return answer(200);
      }) as never);
    }

    it.each([405, 501])(
      "answered HEAD with %i: this check asks again with GET, and the next with GET alone",
      async (statusCode: number) => {
        const fetchSpy: jest.SpyInstance = refusingHeadWith(statusCode);
        const monitorId: ObjectID = ObjectID.generate();

        const first: ProbeWebsiteResponse | null = await check({
          isHeadRequest: true,
          monitorId,
        });

        expect(first!.statusCode).toBe(200);
        expect(first!.totalAttempts).toBe(1);
        expect(methodsOf(fetchSpy)).toEqual(["HEAD", "GET"]);

        fetchSpy.mockClear();

        const second: ProbeWebsiteResponse | null = await check({
          isHeadRequest: true,
          monitorId,
        });
        const third: ProbeWebsiteResponse | null = await check({
          isHeadRequest: true,
          monitorId,
        });

        expect(second!.statusCode).toBe(200);
        expect(second!.totalAttempts).toBe(1);
        expect(third!.statusCode).toBe(200);
        expect(methodsOf(fetchSpy)).toEqual(["GET", "GET"]);
      },
    );

    it("another monitor of the same address, and a check with no monitor, still ask with HEAD first", async () => {
      const fetchSpy: jest.SpyInstance = refusingHeadWith(405);

      await check({ isHeadRequest: true, monitorId: ObjectID.generate() });
      fetchSpy.mockClear();

      await check({ isHeadRequest: true, monitorId: ObjectID.generate() });
      await check({ isHeadRequest: true, monitorId: undefined });

      expect(methodsOf(fetchSpy)).toEqual(["HEAD", "GET", "HEAD", "GET"]);
    });

    it.each([400, 403, 404, 500, 503])(
      "HEAD answered with %i is asked again with GET, as before, and remembered by nothing",
      async (statusCode: number) => {
        const fetchSpy: jest.SpyInstance = refusingHeadWith(statusCode);
        const monitorId: ObjectID = ObjectID.generate();

        await check({ isHeadRequest: true, monitorId });
        await check({ isHeadRequest: true, monitorId });

        expect(methodsOf(fetchSpy)).toEqual(["HEAD", "GET", "HEAD", "GET"]);
        expect(HeadRequestRefusals.countRemembered()).toBe(0);
      },
    );

    it("a HEAD that timed out is asked again with GET, and remembered by nothing", async () => {
      const fetchSpy: jest.SpyInstance = jest
        .spyOn(WebsiteRequest, "fetch")
        .mockImplementation((async (
          _url: URL,
          options: { isHeadRequest?: boolean },
        ): Promise<WebsiteResponse> => {
          if (options.isHeadRequest) {
            throw new TimeoutException("Request timeout exceeded.");
          }

          return answer(200);
        }) as never);
      const monitorId: ObjectID = ObjectID.generate();

      await check({ isHeadRequest: true, monitorId });
      await check({ isHeadRequest: true, monitorId });

      expect(methodsOf(fetchSpy)).toEqual(["HEAD", "GET", "HEAD", "GET"]);
    });

    it("asks with HEAD once more after an hour, and with GET until then", async () => {
      const fetchSpy: jest.SpyInstance = refusingHeadWith(405);
      const monitorId: ObjectID = ObjectID.generate();

      // Refused 59 minutes ago: GET alone.
      HeadRequestRefusals.note({
        monitorId,
        url: URL.fromString(TARGET_URL).toString(),
        now: Date.now() - HEAD_REFUSAL_REMEMBERED_FOR_MS + 60 * 1000,
      });
      await check({ isHeadRequest: true, monitorId });

      expect(methodsOf(fetchSpy)).toEqual(["GET"]);

      // Refused an hour ago and more: HEAD once more, refused, noted anew.
      HeadRequestRefusals.clearForTests();
      HeadRequestRefusals.note({
        monitorId,
        url: URL.fromString(TARGET_URL).toString(),
        now: Date.now() - HEAD_REFUSAL_REMEMBERED_FOR_MS - 1,
      });
      fetchSpy.mockClear();

      await check({ isHeadRequest: true, monitorId });
      await check({ isHeadRequest: true, monitorId });

      expect(methodsOf(fetchSpy)).toEqual(["HEAD", "GET", "GET"]);
    });

    it("a check that asks with GET to begin with never notes anything", async () => {
      const fetchSpy: jest.SpyInstance = refusingHeadWith(405);
      const monitorId: ObjectID = ObjectID.generate();

      await check({ isHeadRequest: false, monitorId });

      expect(methodsOf(fetchSpy)).toEqual(["GET"]);
      expect(HeadRequestRefusals.countRemembered()).toBe(0);
    });
  });
});
