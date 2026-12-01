import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import Host from "../../../../Models/DatabaseModels/Host";
import Project from "../../../../Models/DatabaseModels/Project";
import Service from "../../../../Models/DatabaseModels/Service";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import GlobalConfigService, {
  Service as GlobalConfigServiceClass,
} from "../../../../Server/Services/GlobalConfigService";
import HostService from "../../../../Server/Services/HostService";
import OTelIngestService from "../../../../Server/Services/OpenTelemetryIngestService";
import ProjectService from "../../../../Server/Services/ProjectService";
import ServiceService from "../../../../Server/Services/ServiceService";
import UpdateBy from "../../../../Server/Types/Database/UpdateBy";
import BillingService from "../../../../Server/Services/BillingService";
import NotificationService from "../../../../Server/Services/NotificationService";
import ResolvedRecordRetention from "../../../../Server/Utils/Retention/ResolvedRecordRetention";
import StoreTelemetryRetention from "../../../../Server/Utils/DataSecurity/StoreTelemetryRetention";
import TelemetryRetentionLimits from "../../../../Server/Utils/Telemetry/TelemetryRetentionLimits";
import { DataStoreKind } from "../../../../Types/DataSecurity/DataStoreKind";
import BadDataException from "../../../../Types/Exception/BadDataException";
import LogSeverity from "../../../../Types/Log/LogSeverity";
import ObjectID from "../../../../Types/ObjectID";
import { NO_RESOLVED_RECORD_RETENTION_SERVER_LIMITS } from "../../../../Types/Retention/ResolvedRecordRetention";
import ServiceType from "../../../../Types/Telemetry/ServiceType";
import {
  ProjectTelemetryRetentionLimitsAnswer,
  TelemetryRetentionLimitSource,
  TelemetryRetentionServerLimits,
} from "../../../../Types/Telemetry/TelemetryRetentionLimits";
import {
  installFakeEnterpriseModule,
  uninstallEnterpriseModule,
} from "../../Enterprise/FakeEnterpriseModule";
import { getJestSpyOn } from "../../../Spy";

const PROJECT_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-3333333333a1",
);

beforeEach(() => {
  TelemetryRetentionLimits.clearServerCache();
  getJestSpyOn(
    BillingService,
    "updateCustomerBusinessDetails",
  ).mockResolvedValue(undefined as never);
  getJestSpyOn(NotificationService, "rechargeIfBalanceIsLow").mockResolvedValue(
    undefined as never,
  );
});

afterEach(() => {
  uninstallEnterpriseModule();
  jest.restoreAllMocks();
});

describe("TelemetryRetentionLimits server cache and GlobalConfigService rules", () => {
  test("getServerLimits caches reads, clears on clearServerCache, fails open on non-fresh, and throws on fresh", async () => {
    const gcRead: ReturnType<typeof jest.spyOn> = jest
      .spyOn(GlobalConfigService, "findOneById")
      .mockResolvedValueOnce({
        maxTelemetryRetentionInDays: 30,
        defaultTelemetryRetentionInDays: 14,
      } as unknown as GlobalConfig);

    const first: TelemetryRetentionServerLimits =
      await TelemetryRetentionLimits.getServerLimits();
    const second: TelemetryRetentionServerLimits =
      await TelemetryRetentionLimits.getServerLimits();

    expect(first).toEqual({ maxInDays: 30, defaultInDays: 14 });
    expect(second).toEqual({ maxInDays: 30, defaultInDays: 14 });
    expect(gcRead).toHaveBeenCalledTimes(1);

    TelemetryRetentionLimits.clearServerCache();
    gcRead.mockRejectedValueOnce(new Error("Postgres down"));
    const failOpen: TelemetryRetentionServerLimits =
      await TelemetryRetentionLimits.getServerLimits();
    expect(failOpen).toEqual({ maxInDays: null, defaultInDays: null });

    gcRead.mockRejectedValueOnce(new Error("Postgres down"));
    await expect(
      TelemetryRetentionLimits.getServerLimits({
        fresh: true,
        failClosed: true,
      }),
    ).rejects.toThrow("Postgres down");
  });

  test("GlobalConfigService.applyTelemetryRetentionLimitRules refuses default > max and auto-lowers stored default when max drops", () => {
    expect(() => {
      GlobalConfigServiceClass.applyTelemetryRetentionLimitRules(
        {
          maxTelemetryRetentionInDays: 30,
          defaultTelemetryRetentionInDays: 45,
        },
        {},
      );
    }).toThrow(BadDataException);

    expect(() => {
      GlobalConfigServiceClass.applyTelemetryRetentionLimitRules(
        {
          defaultTelemetryRetentionInDays: 60,
        },
        { maxTelemetryRetentionInDays: 30 },
      );
    }).toThrow(BadDataException);

    // Lowering max below stored default brings default down with it.
    const patch: Record<string, unknown> = {
      maxTelemetryRetentionInDays: 14,
    };
    GlobalConfigServiceClass.applyTelemetryRetentionLimitRules(patch, {
      maxTelemetryRetentionInDays: 60,
      defaultTelemetryRetentionInDays: 30,
    });
    expect(patch["maxTelemetryRetentionInDays"]).toBe(14);
    expect(patch["defaultTelemetryRetentionInDays"]).toBe(14);
  });

  test("GlobalConfigService.onUpdateSuccess clears TelemetryRetentionLimits cache", async () => {
    const clearSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      TelemetryRetentionLimits,
      "clearServerCache",
    );
    const globalHooks: {
      onUpdateSuccess(
        onUpdate: { updateBy: UpdateBy<GlobalConfig>; carryForward: null },
        ids: Array<ObjectID>,
      ): Promise<unknown>;
    } = GlobalConfigService as unknown as {
      onUpdateSuccess(
        onUpdate: { updateBy: UpdateBy<GlobalConfig>; carryForward: null },
        ids: Array<ObjectID>,
      ): Promise<unknown>;
    };

    await globalHooks.onUpdateSuccess(
      {
        updateBy: {
          query: { _id: ObjectID.getZeroObjectID().toString() },
          data: { maxTelemetryRetentionInDays: 30 },
          props: { isMasterAdmin: true },
        } as unknown as UpdateBy<GlobalConfig>,
        carryForward: null,
      },
      [ObjectID.getZeroObjectID()],
    );

    expect(clearSpy).toHaveBeenCalledTimes(1);
  });
});

describe("ProjectService telemetry retention enforcement and defaults", () => {
  test("validates Project.maxTelemetryRetentionInDays (allows 0 exemption, refuses negative) and caps default/config saves", async () => {
    const projectHooks: {
      onBeforeUpdate(updateBy: UpdateBy<Project>): Promise<unknown>;
      onUpdateSuccess(
        onUpdate: { updateBy: UpdateBy<Project>; carryForward: unknown },
        ids: Array<ObjectID>,
      ): Promise<unknown>;
    } = ProjectService as unknown as {
      onBeforeUpdate(updateBy: UpdateBy<Project>): Promise<unknown>;
      onUpdateSuccess(
        onUpdate: { updateBy: UpdateBy<Project>; carryForward: unknown },
        ids: Array<ObjectID>,
      ): Promise<unknown>;
    };

    jest.spyOn(GlobalConfigService, "findOneById").mockResolvedValue({
      maxTelemetryRetentionInDays: 30,
      defaultTelemetryRetentionInDays: 14,
    } as unknown as GlobalConfig);
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      maxTelemetryRetentionInDays: null,
    } as unknown as Project);
    getJestSpyOn(
      ProjectService as unknown as {
        findRowsAndHoldUpdateToThem: () => Promise<Array<Project>>;
      },
      "findRowsAndHoldUpdateToThem",
    ).mockResolvedValue([{ id: PROJECT_ID } as Project] as never);

    // Negative override refused.
    await expect(
      projectHooks.onBeforeUpdate({
        query: { _id: PROJECT_ID.toString() },
        data: { maxTelemetryRetentionInDays: -1 },
        props: { isMasterAdmin: true },
      } as unknown as UpdateBy<Project>),
    ).rejects.toThrow(BadDataException);

    // 0 exemption accepted.
    await expect(
      projectHooks.onBeforeUpdate({
        query: { _id: PROJECT_ID.toString() },
        data: { maxTelemetryRetentionInDays: 0 },
        props: { isMasterAdmin: true },
      } as unknown as UpdateBy<Project>),
    ).resolves.toBeDefined();

    // Default retention above 30-day server max refused.
    await expect(
      projectHooks.onBeforeUpdate({
        query: { _id: PROJECT_ID.toString() },
        data: { defaultTelemetryRetentionInDays: 60 },
        props: { userId: ObjectID.generate() },
      } as unknown as UpdateBy<Project>),
    ).rejects.toThrow("maximum telemetry retention");

    // Per-type override above 30-day server max refused.
    await expect(
      projectHooks.onBeforeUpdate({
        query: { _id: PROJECT_ID.toString() },
        data: {
          telemetryRetentionConfig: {
            logs: { bySeverity: { [LogSeverity.Error]: 90 } },
          },
        },
        props: { userId: ObjectID.generate() },
      } as unknown as UpdateBy<Project>),
    ).rejects.toThrow("Logs (Error) retention");

    // Project exempt via 0 allows 90 days!
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      maxTelemetryRetentionInDays: 0,
    } as unknown as Project);
    await expect(
      projectHooks.onBeforeUpdate({
        query: { _id: PROJECT_ID.toString() },
        data: { defaultTelemetryRetentionInDays: 90 },
        props: { userId: ObjectID.generate() },
      } as unknown as UpdateBy<Project>),
    ).resolves.toBeDefined();

    // Updating retention invalidates OTelIngestService project cache.
    const invalidateSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(OTelIngestService, "invalidateProjectRetentionCache")
      .mockResolvedValue(undefined);
    await projectHooks.onUpdateSuccess(
      {
        updateBy: {
          query: { _id: PROJECT_ID.toString() },
          data: { maxTelemetryRetentionInDays: 30 },
          props: { isMasterAdmin: true },
        } as unknown as UpdateBy<Project>,
        carryForward: [],
      },
      [PROJECT_ID],
    );
    expect(invalidateSpy).toHaveBeenCalledWith(PROJECT_ID);
  });

  test("applyServerRetentionDefaults applies server telemetry default clamped to server max", async () => {
    jest
      .spyOn(ResolvedRecordRetention, "getServerLimits")
      .mockResolvedValue(NO_RESOLVED_RECORD_RETENTION_SERVER_LIMITS);
    jest.spyOn(GlobalConfigService, "findOneById").mockResolvedValue({
      maxTelemetryRetentionInDays: 10,
      defaultTelemetryRetentionInDays: null,
    } as unknown as GlobalConfig);
    const updateSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ProjectService, "updateOneById")
      .mockResolvedValue(undefined as never);

    await ProjectService.applyServerRetentionDefaults(PROJECT_ID);

    expect(updateSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: PROJECT_ID,
        data: { defaultTelemetryRetentionInDays: 10 },
      }),
    );
  });
});

describe("Ingest & reader clamping under server/project maximums", () => {
  test("OTelIngestService clamps project & resource retentions non-destructively, and honors 0 project exemption", async () => {
    installFakeEnterpriseModule();
    jest.spyOn(GlobalCache, "getJSONObject").mockResolvedValue(null);
    jest.spyOn(GlobalCache, "setJSON").mockResolvedValue(undefined);
    jest.spyOn(GlobalConfigService, "findOneById").mockResolvedValue({
      maxTelemetryRetentionInDays: 30,
      defaultTelemetryRetentionInDays: null,
    } as unknown as GlobalConfig);

    const cappedProjectId: ObjectID = ObjectID.generate();
    const hostId: ObjectID = ObjectID.generate();

    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      defaultTelemetryRetentionInDays: 90,
      telemetryRetentionConfig: {
        logs: { default: 60, bySeverity: { [LogSeverity.Error]: 180 } },
        sessionReplay: { default: 90 },
      },
      maxTelemetryRetentionInDays: null,
    } as unknown as Project);
    jest.spyOn(HostService, "findOneById").mockResolvedValue({
      retainTelemetryDataForDays: 120,
      telemetryRetentionConfig: { metrics: { default: 75 } },
      projectId: cappedProjectId,
    } as unknown as Host);

    const meta: Awaited<
      ReturnType<typeof OTelIngestService.buildResourceMetadataForNonService>
    > = await OTelIngestService.buildResourceMetadataForNonService({
      serviceName: "host/db-1",
      resourceId: hostId,
      primaryEntityType: ServiceType.Host,
      projectId: cappedProjectId,
    });

    expect(meta.dataRententionInDays).toBe(30);
    expect(meta.projectRetentionInDays).toBe(30);
    expect(meta.serviceRetentionInDays).toBe(30);
    expect(meta.projectRetentionConfig?.logs?.default).toBe(30);
    expect(
      meta.projectRetentionConfig?.logs?.bySeverity?.[LogSeverity.Error],
    ).toBe(30);
    expect(meta.projectRetentionConfig?.sessionReplay?.default).toBe(90);
    expect(meta.serviceRetentionConfig?.metrics?.default).toBe(30);

    // Exempt project (maxTelemetryRetentionInDays = 0) keeps its full 90 days!
    const exemptProjectId: ObjectID = ObjectID.generate();
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      defaultTelemetryRetentionInDays: 90,
      telemetryRetentionConfig: null,
      maxTelemetryRetentionInDays: 0,
    } as unknown as Project);
    const exempt: Awaited<
      ReturnType<typeof OTelIngestService.getProjectRetention>
    > = await OTelIngestService.getProjectRetention(exemptProjectId, {
      isFresh: true,
    });
    expect(exempt.projectRetentionInDays).toBe(90);
  });

  test("ServiceService.getTelemetryDataRetentionInDays and StoreTelemetryRetention honor effective maximum", async () => {
    jest.spyOn(GlobalConfigService, "findOneById").mockResolvedValue({
      maxTelemetryRetentionInDays: 30,
      defaultTelemetryRetentionInDays: null,
    } as unknown as GlobalConfig);
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      defaultTelemetryRetentionInDays: 90,
      telemetryRetentionConfig: {
        logs: { default: 60, bySeverity: { [LogSeverity.Error]: 180 } },
      },
      maxTelemetryRetentionInDays: null,
    } as unknown as Project);

    const serviceId: ObjectID = ObjectID.generate();
    jest.spyOn(ServiceService, "findOneById").mockResolvedValue({
      projectId: PROJECT_ID,
      retainTelemetryDataForDays: 120,
    } as unknown as Service);

    expect(
      await ServiceService.getTelemetryDataRetentionInDays(serviceId),
    ).toBe(30);

    jest.spyOn(ServiceService, "findBy").mockResolvedValue([
      {
        id: serviceId,
        retainTelemetryDataForDays: 120,
        telemetryRetentionConfig: null,
      } as unknown as Service,
    ]);

    const stores: Awaited<
      ReturnType<typeof StoreTelemetryRetention.readForStores>
    > = await StoreTelemetryRetention.readForStores({
      projectId: PROJECT_ID,
      stores: [
        {
          id: "store-1",
          kind: DataStoreKind.TelemetryLogs,
          serviceId: serviceId,
        },
      ],
    });
    expect(stores.get("store-1")).toEqual({
      signal: "logs",
      days: 30,
    });
  });

  test("TelemetryRetentionLimits.assertResourceTelemetryRetentionWithinLimit enforces limit and allows clearing to null", async () => {
    jest.spyOn(GlobalConfigService, "findOneById").mockResolvedValue({
      maxTelemetryRetentionInDays: 30,
      defaultTelemetryRetentionInDays: null,
    } as unknown as GlobalConfig);
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      maxTelemetryRetentionInDays: null,
    } as unknown as Project);

    await expect(
      TelemetryRetentionLimits.assertResourceTelemetryRetentionWithinLimit({
        projectId: PROJECT_ID,
        patch: { retainTelemetryDataForDays: 45 },
      }),
    ).rejects.toThrow("this server's maximum telemetry retention");

    await expect(
      TelemetryRetentionLimits.assertResourceTelemetryRetentionWithinLimit({
        projectId: PROJECT_ID,
        patch: { retainTelemetryDataForDays: 30 },
      }),
    ).resolves.toBeUndefined();

    // Clearing to null is always allowed.
    await expect(
      TelemetryRetentionLimits.assertResourceTelemetryRetentionWithinLimit({
        projectId: PROJECT_ID,
        patch: {
          retainTelemetryDataForDays: null,
          telemetryRetentionConfig: null,
        },
      }),
    ).resolves.toBeUndefined();

    // getEffectiveProjectMax returns accurate metadata for ProjectAPI.
    const answer: ProjectTelemetryRetentionLimitsAnswer =
      await TelemetryRetentionLimits.getEffectiveProjectMax(PROJECT_ID, {
        fresh: true,
      });
    expect(answer).toEqual({
      effectiveMaxInDays: 30,
      source: TelemetryRetentionLimitSource.Instance,
      serverMaxInDays: 30,
      projectMaxOverrideInDays: null,
    });
  });
});
