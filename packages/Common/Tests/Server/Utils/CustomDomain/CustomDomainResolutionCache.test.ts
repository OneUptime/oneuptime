import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import DashboardDomain from "../../../../Models/DatabaseModels/DashboardDomain";
import FormDomain from "../../../../Models/DatabaseModels/FormDomain";
import StatusPageDomain from "../../../../Models/DatabaseModels/StatusPageDomain";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import DashboardDomainService from "../../../../Server/Services/DashboardDomainService";
import FormDomainService from "../../../../Server/Services/FormDomainService";
import StatusPageDomainService from "../../../../Server/Services/StatusPageDomainService";
import CustomDomainResolutionCache, {
  CustomDomainResolution,
} from "../../../../Server/Utils/CustomDomain/CustomDomainResolutionCache";
import ObjectID from "../../../../Types/ObjectID";

const CUSTOM_DOMAIN_CACHE_NAMESPACE: string =
  CustomDomainResolutionCache.REDIS_NAMESPACE;

describe("CustomDomainResolutionCache", () => {
  let redisStore: Map<string, string>;

  beforeEach(() => {
    CustomDomainResolutionCache.clear();
    redisStore = new Map<string, string>();

    jest
      .spyOn(GlobalCache, "getString")
      .mockImplementation(async (namespace: string, key: string) => {
        return redisStore.get(`${namespace}:${key}`) ?? null;
      });

    jest
      .spyOn(GlobalCache, "setString")
      .mockImplementation(
        async (namespace: string, key: string, value: string) => {
          redisStore.set(`${namespace}:${key}`, value);
        },
      );

    jest
      .spyOn(GlobalCache, "deleteKey")
      .mockImplementation(async (namespace: string, key: string) => {
        redisStore.delete(`${namespace}:${key}`);
      });
  });

  afterEach(() => {
    CustomDomainResolutionCache.clear();
    jest.restoreAllMocks();
  });

  it("normalizes hostnames by trimming, lowercasing, stripping port and trailing dots", () => {
    expect(
      CustomDomainResolutionCache.normalizeHostname(
        "  Status.ACME.Example.:443  ",
      ),
    ).toBe("status.acme.example");
    expect(
      CustomDomainResolutionCache.normalizeHostname("[2001:db8::1]:8443"),
    ).toBe("[2001:db8::1]");
    expect(CustomDomainResolutionCache.normalizeHostname("")).toBe("");
  });

  it("caches verified dashboard domain lookups in L1 and Redis so repeated hits execute zero DB queries", async () => {
    const dashboardId: ObjectID = ObjectID.generate();
    const dashboardDomain: DashboardDomain = new DashboardDomain();
    dashboardDomain.dashboardId = dashboardId;

    const dashSpy: jest.SpiedFunction<typeof DashboardDomainService.findOneBy> =
      jest
        .spyOn(DashboardDomainService, "findOneBy")
        .mockResolvedValue(dashboardDomain);
    const formSpy: jest.SpiedFunction<typeof FormDomainService.isFormDomain> =
      jest.spyOn(FormDomainService, "isFormDomain").mockResolvedValue(false);
    const spSpy: jest.SpiedFunction<typeof StatusPageDomainService.findOneBy> =
      jest.spyOn(StatusPageDomainService, "findOneBy").mockResolvedValue(null);

    const first: CustomDomainResolution =
      await CustomDomainResolutionCache.resolve("Dash.Acme.Example:443");
    const second: CustomDomainResolution =
      await CustomDomainResolutionCache.resolve("dash.acme.example");

    expect(first).toEqual({
      kind: "dashboard",
      id: dashboardId.toString(),
    });
    expect(second).toEqual(first);
    expect(
      await CustomDomainResolutionCache.isDashboardDomain("dash.acme.example"),
    ).toBe(true);
    expect(
      await CustomDomainResolutionCache.isFormDomain("dash.acme.example"),
    ).toBe(false);

    expect(dashSpy).toHaveBeenCalledTimes(1);
    expect(formSpy).not.toHaveBeenCalled();
    expect(spSpy).not.toHaveBeenCalled();
    expect(
      redisStore.get(`${CUSTOM_DOMAIN_CACHE_NAMESPACE}:dash.acme.example`),
    ).toBe(JSON.stringify(first));
  });

  it("resolves form and statusPage domains and negatively caches unknown hosts", async () => {
    const formDomain: FormDomain = new FormDomain();
    formDomain.formId = ObjectID.generate();
    const spId: ObjectID = ObjectID.generate();
    const spDomain: StatusPageDomain = new StatusPageDomain();
    spDomain.statusPageId = spId;

    jest.spyOn(DashboardDomainService, "findOneBy").mockResolvedValue(null);

    const formSpy: jest.SpiedFunction<typeof FormDomainService.isFormDomain> =
      jest
        .spyOn(FormDomainService, "isFormDomain")
        .mockImplementation(async (host: string) => {
          return host === "forms.acme.example";
        });

    const spSpy: jest.SpiedFunction<typeof StatusPageDomainService.findOneBy> =
      jest
        .spyOn(StatusPageDomainService, "findOneBy")
        .mockImplementation(
          async (
            options: Parameters<typeof StatusPageDomainService.findOneBy>[0],
          ) => {
            if (
              (options.query as { fullDomain?: string }).fullDomain ===
              "status.acme.example"
            ) {
              return spDomain;
            }
            return null;
          },
        );

    expect(
      await CustomDomainResolutionCache.isFormDomain("forms.acme.example"),
    ).toBe(true);
    expect(
      await CustomDomainResolutionCache.resolve("status.acme.example"),
    ).toEqual({
      kind: "statusPage",
      id: spId.toString(),
    });

    // Unknown domain is negatively cached ("none") so repeated hits do not query DB again.
    expect(
      await CustomDomainResolutionCache.resolve("unknown.acme.example"),
    ).toEqual({ kind: "none", id: null });
    expect(
      await CustomDomainResolutionCache.resolve("unknown.acme.example"),
    ).toEqual({ kind: "none", id: null });

    // Called once for forms.acme.example, once for status.acme.example, once for unknown.acme.example.
    expect(formSpy).toHaveBeenCalledTimes(3);
    // Called once for status.acme.example, once for unknown.acme.example.
    expect(spSpy).toHaveBeenCalledTimes(2);
  });

  it("populates L1 from Redis (L2) without touching Postgres on a cold pod", async () => {
    const statusPageId: string = ObjectID.generate().toString();
    redisStore.set(
      `${CUSTOM_DOMAIN_CACHE_NAMESPACE}:status.cold-pod.example`,
      JSON.stringify({ kind: "statusPage", id: statusPageId }),
    );

    const dashSpy: jest.SpiedFunction<typeof DashboardDomainService.findOneBy> =
      jest.spyOn(DashboardDomainService, "findOneBy").mockResolvedValue(null);
    const formSpy: jest.SpiedFunction<typeof FormDomainService.isFormDomain> =
      jest.spyOn(FormDomainService, "isFormDomain").mockResolvedValue(false);
    const spSpy: jest.SpiedFunction<typeof StatusPageDomainService.findOneBy> =
      jest.spyOn(StatusPageDomainService, "findOneBy").mockResolvedValue(null);

    const resolved: CustomDomainResolution =
      await CustomDomainResolutionCache.resolve("status.cold-pod.example");

    expect(resolved).toEqual({ kind: "statusPage", id: statusPageId });
    expect(dashSpy).not.toHaveBeenCalled();
    expect(formSpy).not.toHaveBeenCalled();
    expect(spSpy).not.toHaveBeenCalled();
  });

  it("coalesces concurrent misses for the same hostname into a single DB query", async () => {
    let releaseQuery: (() => void) | null = null;
    const dashSpy: jest.SpiedFunction<typeof DashboardDomainService.findOneBy> =
      jest.spyOn(DashboardDomainService, "findOneBy").mockImplementation(() => {
        return new Promise<DashboardDomain | null>(
          (resolve: (value: DashboardDomain | null) => void) => {
            releaseQuery = () => {
              resolve(null);
            };
          },
        );
      });
    const formSpy: jest.SpiedFunction<typeof FormDomainService.isFormDomain> =
      jest.spyOn(FormDomainService, "isFormDomain").mockResolvedValue(false);
    const spSpy: jest.SpiedFunction<typeof StatusPageDomainService.findOneBy> =
      jest.spyOn(StatusPageDomainService, "findOneBy").mockResolvedValue(null);

    const promises: Array<Promise<CustomDomainResolution>> = [];
    for (let i: number = 0; i < 15; i++) {
      promises.push(CustomDomainResolutionCache.resolve("burst.acme.example"));
    }

    // Wait a tick for the in-flight query to start.
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 10);
    });
    expect(releaseQuery).not.toBeNull();
    releaseQuery!();

    const results: Array<CustomDomainResolution> = await Promise.all(promises);
    expect(results).toHaveLength(15);
    for (const r of results) {
      expect(r).toEqual({ kind: "none", id: null });
    }
    expect(dashSpy).toHaveBeenCalledTimes(1);
    expect(formSpy).toHaveBeenCalledTimes(1);
    expect(spSpy).toHaveBeenCalledTimes(1);
  });

  it("invalidates both L1 and Redis entries when a domain changes", async () => {
    const dashSpy: jest.SpiedFunction<typeof DashboardDomainService.findOneBy> =
      jest.spyOn(DashboardDomainService, "findOneBy").mockResolvedValue(null);
    jest.spyOn(FormDomainService, "isFormDomain").mockResolvedValue(false);
    jest.spyOn(StatusPageDomainService, "findOneBy").mockResolvedValue(null);

    expect(
      await CustomDomainResolutionCache.resolve("change.acme.example"),
    ).toEqual({ kind: "none", id: null });
    expect(dashSpy).toHaveBeenCalledTimes(1);

    await CustomDomainResolutionCache.invalidate("change.acme.example");
    expect(
      redisStore.has(`${CUSTOM_DOMAIN_CACHE_NAMESPACE}:change.acme.example`),
    ).toBe(false);

    const newDash: DashboardDomain = new DashboardDomain();
    newDash.dashboardId = ObjectID.generate();
    dashSpy.mockResolvedValue(newDash);

    expect(
      await CustomDomainResolutionCache.resolve("change.acme.example"),
    ).toEqual({
      kind: "dashboard",
      id: newDash.dashboardId.toString(),
    });
    expect(dashSpy).toHaveBeenCalledTimes(2);
  });

  it("fails open without caching when Postgres throws an error", async () => {
    const dashSpy: jest.SpiedFunction<typeof DashboardDomainService.findOneBy> =
      jest
        .spyOn(DashboardDomainService, "findOneBy")
        .mockRejectedValueOnce(new Error("Connection terminated"));
    jest.spyOn(FormDomainService, "isFormDomain").mockResolvedValue(false);
    jest.spyOn(StatusPageDomainService, "findOneBy").mockResolvedValue(null);

    // First call returns none without throwing and without polluting the cache.
    expect(
      await CustomDomainResolutionCache.resolve("flaky.acme.example"),
    ).toEqual({ kind: "none", id: null });
    expect(
      redisStore.has(`${CUSTOM_DOMAIN_CACHE_NAMESPACE}:flaky.acme.example`),
    ).toBe(false);

    // Next call queries DB again once it recovers.
    const recovered: DashboardDomain = new DashboardDomain();
    recovered.dashboardId = ObjectID.generate();
    dashSpy.mockResolvedValueOnce(recovered);

    expect(
      await CustomDomainResolutionCache.resolve("flaky.acme.example"),
    ).toEqual({
      kind: "dashboard",
      id: recovered.dashboardId.toString(),
    });
    expect(dashSpy).toHaveBeenCalledTimes(2);
  });
});
