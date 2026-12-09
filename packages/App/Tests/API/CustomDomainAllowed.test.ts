import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";
import fs from "fs";
import { createServer, Server } from "http";
import { AddressInfo } from "net";
import path from "path";
import CustomDomainAllowedRouter, {
  CUSTOM_DOMAIN_ALLOWED_CACHE_MS,
  CustomDomainAllowedRateLimit,
  CustomDomainAllowedReader,
  domainAskedAbout,
} from "../../API/CustomDomainAllowed";
import Redis from "Common/Server/Infrastructure/Redis";
import DashboardDomainService from "Common/Server/Services/DashboardDomainService";
import FormDomainService from "Common/Server/Services/FormDomainService";
import StatusPageDomainService from "Common/Server/Services/StatusPageDomainService";
import {
  createExpressApp,
  ExpressApplication,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import ClientRateLimitCounter from "Common/Server/Utils/RateLimit/ClientRateLimitCounter";

/*
 * WHETHER A NAME IS ONE OF THIS ONEUPTIME'S CUSTOM DOMAINS (#12981).
 *
 * GET /status-page-api/custom-domain-allowed?domain=<name> answers 200 for
 * the domain of a status page, a dashboard or a form whose CNAME record
 * OneUptime verified, and 404 for any other name, with no body: Caddy's
 * on_demand_tls asks it before it orders a certificate, so a name nobody
 * verified never gets one.
 */

type FindOneBy = (data: {
  query: { fullDomain?: string; isCnameVerified?: boolean };
}) => Promise<unknown>;

// The verified domains of each kind, and every question asked of the tables.
const verified: {
  statusPage: Array<string>;
  dashboard: Array<string>;
  form: Array<string>;
} = {
  statusPage: [],
  dashboard: [],
  form: [],
};
const asked: Array<{ kind: string; query: unknown }> = [];

const fakeTable: (kind: keyof typeof verified) => FindOneBy = (
  kind: keyof typeof verified,
): FindOneBy => {
  return async (data: {
    query: { fullDomain?: string; isCnameVerified?: boolean };
  }): Promise<unknown> => {
    asked.push({ kind, query: data.query });

    return data.query.isCnameVerified === true &&
      verified[kind].includes(String(data.query.fullDomain))
      ? { _id: "row" }
      : null;
  };
};

describe("the name a question asks about", () => {
  test("is the domain as the tables keep it: lower case, without a trailing dot", () => {
    expect(domainAskedAbout("Status.Example.COM")).toBe("status.example.com");
    expect(domainAskedAbout(" status.example.com. ")).toBe(
      "status.example.com",
    );
    expect(domainAskedAbout("xn--bcher-kva.example")).toBe(
      "xn--bcher-kva.example",
    );
  });

  test("is nothing a certificate could be ordered for: no name, an address, a wildcard, a port, a path, one label", () => {
    for (const value of [
      undefined,
      "",
      ["status.example.com", "other.example.com"],
      "203.0.113.10",
      "2001:db8::1",
      "*.example.com",
      "status.example.com:443",
      "status.example.com/path",
      "localhost",
      "-status.example.com",
      "status..example.com",
      `${"a".repeat(64)}.example.com`,
      `${"a.".repeat(127)}com`,
    ]) {
      expect({ value, domain: domainAskedAbout(value) }).toEqual({
        value,
        domain: null,
      });
    }
  });
});

describe("the answers a process keeps", () => {
  test("are kept a minute, and read once however many ask about a name at once", async () => {
    let allowed: boolean = false;
    const read: Mock<(domain: string) => Promise<boolean>> = jest.fn(
      async () => {
        return allowed;
      },
    );
    const reader: CustomDomainAllowedReader = new CustomDomainAllowedReader(
      read,
    );
    const now: SpyInstance<() => number> = jest.spyOn(Date, "now");
    let clock: number = 1_000_000;
    now.mockImplementation(() => {
      return clock;
    });

    try {
      expect(
        await Promise.all([
          reader.isAllowed("status.example.com"),
          reader.isAllowed("status.example.com"),
        ]),
      ).toEqual([false, false]);
      expect(read).toHaveBeenCalledTimes(1);

      // Verified meanwhile: said once the minute is over.
      allowed = true;
      clock += CUSTOM_DOMAIN_ALLOWED_CACHE_MS - 1;
      expect(await reader.isAllowed("status.example.com")).toBe(false);
      // The minute is over once it has passed: a millisecond past its end.
      clock += 2;
      expect(await reader.isAllowed("status.example.com")).toBe(true);
      expect(read).toHaveBeenCalledTimes(2);
    } finally {
      now.mockRestore();
    }
  });

  test("say no to a read that fails, and keep nothing, so the next question reads again", async () => {
    const error: SpyInstance<typeof logger.error> = jest
      .spyOn(logger, "error")
      .mockImplementation(() => {
        return undefined as never;
      });
    let fails: boolean = true;
    const read: Mock<(domain: string) => Promise<boolean>> = jest.fn(
      async () => {
        if (fails) {
          throw new Error("PostgreSQL does not answer");
        }

        return true;
      },
    );
    const reader: CustomDomainAllowedReader = new CustomDomainAllowedReader(
      read,
    );

    try {
      expect(await reader.isAllowed("status.example.com")).toBe(false);
      expect(error).toHaveBeenCalled();

      fails = false;
      expect(await reader.isAllowed("status.example.com")).toBe(true);
      expect(read).toHaveBeenCalledTimes(2);
    } finally {
      error.mockRestore();
    }
  });
});

describe("GET /status-page-api/custom-domain-allowed", () => {
  let httpServer: Server;
  let baseUrl: string;
  const spies: Array<{ mockRestore: () => void }> = [];

  beforeAll(async () => {
    const app: ExpressApplication = createExpressApp();
    // Where App/Index.ts mounts it; the ingress hands /status-page-api/ on as /api/status-page/.
    app.use("/api/status-page", CustomDomainAllowedRouter);
    httpServer = createServer(app);
    await new Promise<void>((resolve: () => void) => {
      httpServer.listen(0, "127.0.0.1", resolve);
    });
    baseUrl = `http://127.0.0.1:${(httpServer.address() as AddressInfo).port}/api/status-page/custom-domain-allowed`;
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      httpServer.close(() => {
        resolve();
      });
    });
  });

  beforeEach(() => {
    verified.statusPage = [];
    verified.dashboard = [];
    verified.form = [];
    asked.length = 0;

    spies.push(
      jest
        .spyOn(StatusPageDomainService, "findOneBy")
        .mockImplementation(fakeTable("statusPage") as never),
      jest
        .spyOn(DashboardDomainService, "findOneBy")
        .mockImplementation(fakeTable("dashboard") as never),
      jest
        .spyOn(FormDomainService, "findOneBy")
        .mockImplementation(fakeTable("form") as never),
      // No Valkey in these tests: nothing is counted.
      jest.spyOn(Redis, "getClient").mockReturnValue(null),
      jest.spyOn(logger, "warn").mockImplementation(() => {
        return undefined as never;
      }),
    );
  });

  afterEach(() => {
    while (spies.length > 0) {
      spies.pop()!.mockRestore();
    }
  });

  const ask: (domain: string) => Promise<globalThis.Response> = async (
    domain: string,
  ): Promise<globalThis.Response> => {
    return await fetch(`${baseUrl}?domain=${encodeURIComponent(domain)}`);
  };

  test("answers 200, with no body and no token, for a verified status page's domain", async () => {
    verified.statusPage = ["status.acme-answers.com"];

    const response: globalThis.Response = await ask("Status.Acme-Answers.com");

    expect(response.status).toBe(200);
    expect(await response.text()).toBe("");
    expect(response.headers.get("cache-control")).toBe("no-store");
    // One row, by its name, and only a verified one.
    expect(asked).toEqual([
      {
        kind: "statusPage",
        query: { fullDomain: "status.acme-answers.com", isCnameVerified: true },
      },
    ]);
  });

  test("answers 200 for a verified dashboard's domain, and a verified form's", async () => {
    verified.dashboard = ["dashboard.acme-answers.com"];
    verified.form = ["forms.acme-answers.com"];

    expect((await ask("dashboard.acme-answers.com")).status).toBe(200);
    expect((await ask("forms.acme-answers.com")).status).toBe(200);
  });

  test("answers 404, with no body, for a name nobody verified, so no certificate is ordered for it", async () => {
    // A domain added but whose CNAME record is not verified yet is in no list here.
    const response: globalThis.Response = await ask(
      "unverified.acme-answers.com",
    );

    expect(response.status).toBe(404);
    expect(await response.text()).toBe("");
    expect(
      asked.map((question: { kind: string }) => {
        return question.kind;
      }),
    ).toEqual(["statusPage", "dashboard", "form"]);
  });

  test("answers 404, reading nothing, for a question that names no domain", async () => {
    expect((await fetch(baseUrl)).status).toBe(404);
    expect((await ask("203.0.113.10")).status).toBe(404);
    expect((await ask("*.acme-answers.com")).status).toBe(404);
    expect(asked).toEqual([]);
  });

  test("answers 429 to an address over its limit, before anything is read, and says when to ask again", async () => {
    const consume: SpyInstance<typeof CustomDomainAllowedRateLimit.consume> =
      jest.spyOn(CustomDomainAllowedRateLimit, "consume").mockResolvedValue({
        isRefused: true,
        retryAfterSeconds: 42,
        isFirstRefusalInWindow: true,
      });
    spies.push(consume);
    verified.statusPage = ["limited.acme-answers.com"];

    const response: globalThis.Response = await ask("limited.acme-answers.com");

    expect(response.status).toBe(429);
    expect(response.headers.get("retry-after")).toBe("42");
    expect(await response.text()).toBe("");
    expect(asked).toEqual([]);
    expect(logger.warn).toHaveBeenCalledTimes(1);
  });
});

describe("each address's limit", () => {
  test("is counted per address, a minute at a time, and refuses past it", async () => {
    const redis: Record<string, unknown> = {};
    const spies: Array<{ mockRestore: () => void }> = [
      jest.spyOn(Redis, "getClient").mockReturnValue(redis as never),
      jest.spyOn(Redis, "isConnected").mockReturnValue(true),
    ];
    // count is generic in its scope: the spy's is the one of any scope.
    const count: SpyInstance<
      (
        data: Parameters<typeof ClientRateLimitCounter.count>[0],
      ) => ReturnType<typeof ClientRateLimitCounter.count>
    > = jest
      .spyOn(ClientRateLimitCounter, "count")
      .mockResolvedValueOnce(null)
      .mockResolvedValueOnce({
        scope: "custom-domain-allowed",
        ipv6Network64: undefined,
        isFirstRefusalInWindow: true,
      });
    spies.push(count);

    try {
      expect(
        await CustomDomainAllowedRateLimit.consume("198.51.100.7"),
      ).toEqual({ isRefused: false });

      const refused: Awaited<
        ReturnType<typeof CustomDomainAllowedRateLimit.consume>
      > = await CustomDomainAllowedRateLimit.consume("198.51.100.7");

      expect(refused.isRefused).toBe(true);
      expect(refused.isFirstRefusalInWindow).toBe(true);
      expect(refused.retryAfterSeconds).toBeGreaterThanOrEqual(1);
      expect(refused.retryAfterSeconds).toBeLessThanOrEqual(60);

      const counted: Parameters<typeof ClientRateLimitCounter.count>[0] = count
        .mock.calls[0]![0] as Parameters<
        typeof ClientRateLimitCounter.count
      >[0];
      expect(counted.clientIp).toBe("198.51.100.7");
      expect(counted.counters).toHaveLength(1);
      expect(counted.counters[0]!.limit).toBe(300);
      expect(counted.counters[0]!.keyFor("198.51.100.7")).toMatch(
        /^cdallowed:rl:198\.51\.100\.7:\d+$/,
      );
    } finally {
      for (const spy of spies) {
        spy.mockRestore();
      }
    }
  });

  test("refuses nothing when the counter cannot be reached", async () => {
    const spies: Array<{ mockRestore: () => void }> = [
      jest.spyOn(Redis, "getClient").mockReturnValue({} as never),
      jest.spyOn(Redis, "isConnected").mockReturnValue(true),
      jest
        .spyOn(ClientRateLimitCounter, "count")
        .mockRejectedValue(new Error("Valkey is down")),
      jest.spyOn(logger, "warn").mockImplementation(() => {
        return undefined as never;
      }),
    ];

    try {
      expect(
        await CustomDomainAllowedRateLimit.consume("198.51.100.8"),
      ).toEqual({ isRefused: false });
    } finally {
      for (const spy of spies) {
        spy.mockRestore();
      }
    }
  });
});

describe("the address the docs give a proxy", () => {
  const read: (...segments: Array<string>) => string = (
    ...segments: Array<string>
  ): string => {
    return fs.readFileSync(path.join(__dirname, ...segments), "utf8");
  };

  test("is the one the ingress hands on to this route, on every name it serves", () => {
    const template: string = read("../../../Nginx/default.conf.template");

    // The default server (custom domains) and HOST's both hand it on.
    expect(
      template.split(
        "rewrite ^/status-page-api/(.*)$ /api/status-page/$1 break;",
      ).length - 1,
    ).toBeGreaterThanOrEqual(2);
  });

  test("is the one the Docker Compose guide's Caddyfile asks, and the Helm guide names, with the CNAME target", () => {
    expect(
      read("../../FeatureSet/Docs/Content/en/installation/docker-compose.md"),
    ).toContain(
      "ask http://localhost:8080/status-page-api/custom-domain-allowed",
    );

    const helm: string = read(
      "../../../../HelmChart/Public/oneuptime/docs/custom-domains.md",
    );

    expect(helm).toContain(
      "/status-page-api/custom-domain-allowed?domain=<name>",
    );
    expect(helm).toContain("statusPage.cnameRecord");
  });
});
