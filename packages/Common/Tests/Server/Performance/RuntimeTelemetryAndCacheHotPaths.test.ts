import InMemoryLruCache, {
  InMemoryLruCacheLimits,
} from "../../../Server/Infrastructure/InMemoryLruCache";
import InMemoryTTLCache, {
  EXPIRED_ENTRY_SWEEP_INTERVAL_MS,
} from "../../../Server/Infrastructure/InMemoryTTLCache";
import UnknownQueueJob from "../../../Server/Infrastructure/UnknownQueueJob";
import ConfigLogLevel from "../../../Server/Types/ConfigLogLevel";
import Express, {
  ExpressRequest,
  ExpressResponse,
  OneUptimeRequest,
  OneUptimeResponse,
} from "../../../Server/Utils/Express";
import ExpressRouterGate from "../../../Server/Utils/ExpressRouterGate";
import logger from "../../../Server/Utils/Logger";
import {
  REDACTED,
  isSensitiveLogKey,
  redactLogString,
} from "../../../Server/Utils/LogRedaction";
import Response from "../../../Server/Utils/Response";
import ListData from "../../../Types/ListData";
import PositiveNumber from "../../../Types/PositiveNumber";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import express from "express";

describe("Express, Logger/Redaction, and in-memory cache performance optimizations", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("ExpressRouterGate per-request URL segment caching", () => {
    test("computes getRequestFirstSegment once per request URL across many gated routers", () => {
      const routers: Array<express.Router> = [];
      for (let i: number = 0; i < 50; i++) {
        const router: express.Router = ExpressRouterGate.gate(
          Express.getRouter(),
        );
        router.get(
          `/resource-${i}/list`,
          (_req: express.Request, _res: express.Response) => {
            return;
          },
        );
        routers.push(router);
      }

      const spy: jest.SpiedFunction<
        typeof ExpressRouterGate.getRequestFirstSegment
      > = jest.spyOn(ExpressRouterGate, "getRequestFirstSegment");

      const req: express.Request = {
        url: "/resource-49/list?skip=0",
      } as unknown as express.Request;

      for (let i: number = 0; i < 49; i++) {
        expect(ExpressRouterGate.passesBy(routers[i] as never, req)).toBe(true);
      }
      expect(ExpressRouterGate.passesBy(routers[49] as never, req)).toBe(false);

      // Should have parsed req.url only ONCE across all 50 router checks.
      expect(spy).toHaveBeenCalledTimes(1);

      // If Express mutates req.url on a sub-mount, cache invalidates automatically.
      req.url = "/resource-0/list";
      expect(ExpressRouterGate.passesBy(routers[0] as never, req)).toBe(false);
      expect(spy).toHaveBeenCalledTimes(2);
    });
  });

  describe("Response.sendJsonArrayResponse avoids double ListData.toJSON()", () => {
    test("calls listData.toJSON() once and stores compact metadata in logBody", () => {
      const sentPayloads: Array<unknown> = [];
      const res: OneUptimeResponse = {
        status: jest.fn().mockImplementation(() => {
          return {
            send: (body: unknown): void => {
              sentPayloads.push(body);
            },
          };
        }),
      } as unknown as OneUptimeResponse;

      const req: OneUptimeRequest = {
        query: {},
      } as unknown as OneUptimeRequest;

      const toJsonSpy: jest.SpiedFunction<typeof ListData.prototype.toJSON> =
        jest.spyOn(ListData.prototype, "toJSON");

      Response.sendJsonArrayResponse(
        req as unknown as ExpressRequest,
        res as unknown as ExpressResponse,
        [{ id: "a" }, { id: "b" }],
        new PositiveNumber(2),
      );

      expect(toJsonSpy).toHaveBeenCalledTimes(1);
      expect(sentPayloads).toHaveLength(1);
      expect(res.logBody).toEqual({
        count: 2,
        limit: 10,
        skip: 0,
      });
    });
  });

  describe("Logger.isLevelEnabled and LogRedaction fast-path optimizations", () => {
    test("Logger.isLevelEnabled mirrors configured severity hierarchy", () => {
      jest.spyOn(logger, "getLogLevel").mockReturnValue(ConfigLogLevel.ERROR);
      expect(logger.isLevelEnabled(ConfigLogLevel.DEBUG)).toBe(false);
      expect(logger.isLevelEnabled(ConfigLogLevel.INFO)).toBe(false);
      expect(logger.isLevelEnabled(ConfigLogLevel.WARN)).toBe(false);
      expect(logger.isLevelEnabled(ConfigLogLevel.ERROR)).toBe(true);

      jest.spyOn(logger, "getLogLevel").mockReturnValue(ConfigLogLevel.WARN);
      expect(logger.isLevelEnabled(ConfigLogLevel.INFO)).toBe(false);
      expect(logger.isLevelEnabled(ConfigLogLevel.WARN)).toBe(true);
      expect(logger.isLevelEnabled(ConfigLogLevel.ERROR)).toBe(true);

      jest.spyOn(logger, "getLogLevel").mockReturnValue(ConfigLogLevel.DEBUG);
      expect(logger.isLevelEnabled(ConfigLogLevel.DEBUG)).toBe(true);
      expect(logger.isLevelEnabled(ConfigLogLevel.INFO)).toBe(true);
    });

    test("isSensitiveLogKey memoizes static key classifications while preserving value-dependent checks", () => {
      expect(isSensitiveLogKey("projectId")).toBe(false);
      expect(isSensitiveLogKey("projectId")).toBe(false);
      expect(isSensitiveLogKey("client_secret")).toBe(true);
      expect(isSensitiveLogKey("client_secret")).toBe(true);
      expect(isSensitiveLogKey("authorization")).toBe(true);

      // Value-dependent key ("code") must still inspect the value every time.
      expect(isSensitiveLogKey("code", "ECONNREFUSED")).toBe(false);
      expect(
        isSensitiveLogKey(
          "code",
          "a-long-oauth-authorization-code-value-12345",
        ),
      ).toBe(true);
    });

    test("redactLogString fast-paths plain URLs while redacting URLs containing basic-auth credentials", () => {
      const plainUrl: string =
        "Fetched https://api.example.com/v1/monitors/12345 successfully";
      expect(redactLogString(plainUrl)).toBe(plainUrl);

      const urlWithCreds: string =
        "Connecting to postgres://admin:supersecret@db.internal:5432/oneuptime";
      expect(redactLogString(urlWithCreds)).toBe(
        `Connecting to postgres://admin:${REDACTED}@db.internal:5432/oneuptime`,
      );
    });
  });

  describe("InMemoryTTLCache and InMemoryLruCache O(1) sweep fast-skip", () => {
    test("InMemoryTTLCache skips O(N) sweep while no entry can be expired, then sweeps once expired", () => {
      let now: number = 1_000_000;
      jest.spyOn(Date, "now").mockImplementation(() => {
        return now;
      });

      const cache: InMemoryTTLCache<number> = new InMemoryTTLCache<number>(100);
      cache.set("k1", 1, 60_000);
      cache.set("k2", 2, 120_000);

      // Advance past sweep interval (1s), still well before k1 expiry (60s).
      now += EXPIRED_ENTRY_SWEEP_INTERVAL_MS + 500;
      expect(cache.get("k1")).toBe(1);
      expect(cache.size()).toBe(2);

      // Advance past k1 expiry (60s) but before k2 expiry (120s).
      now = 1_000_000 + 61_000;
      expect(cache.get("k2")).toBe(2);
      expect(cache.size()).toBe(1);

      // Advance past k2 expiry (120s).
      now = 1_000_000 + 125_000;
      expect(cache.get("missing")).toBeUndefined();
      expect(cache.size()).toBe(0);
    });

    test("InMemoryLruCache sweeps expired entries cleanly without Array.from copies", () => {
      let now: number = 2_000_000;
      jest.spyOn(Date, "now").mockImplementation(() => {
        return now;
      });

      const limits: InMemoryLruCacheLimits<string> = {
        maxEntries: 50,
        maxBytes: 10_000,
        maxEntryBytes: 5_000,
        sizeOf: (v: string): number => {
          return v.length;
        },
      };

      const cache: InMemoryLruCache<string> = new InMemoryLruCache<string>(
        () => {
          return limits;
        },
      );

      cache.set("short", "abc", 5_000);
      cache.set("long", "defgh", 60_000);
      expect(cache.size()).toEqual({ entries: 2, bytes: 8 });

      // Past 1s sweep interval but before short's 5s expiry.
      now += EXPIRED_ENTRY_SWEEP_INTERVAL_MS + 100;
      cache.set("mid", "xy", 30_000);
      expect(cache.size()).toEqual({ entries: 3, bytes: 10 });

      // Past short's 5s expiry.
      now = 2_000_000 + 6_000;
      cache.set("new", "z", 30_000);
      expect(cache.get("short")).toBeUndefined();
      expect(cache.get("long")).toBe("defgh");
      expect(cache.size()).toEqual({ entries: 3, bytes: 8 });
    });

    test("UnknownQueueJob caps warning keys at 5000 entries", () => {
      jest.spyOn(logger, "warn").mockImplementation(() => {
        return;
      });

      const now: number = Date.now();
      for (let i: number = 0; i < 5_100; i++) {
        UnknownQueueJob.warn(`unknown-job-${i}`, "msg", now);
      }

      const map: Map<string, number> = (
        UnknownQueueJob as unknown as { lastWarnedAt: Map<string, number> }
      ).lastWarnedAt;

      expect(map.size).toBeLessThanOrEqual(5_000);
    });
  });
});
