import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import ResourceAiAgent from "../../../Models/DatabaseModels/ResourceAiAgent";
import ResourceAiAgentService, {
  RESOURCE_AI_AGENT_AUTH_CACHE_TTL_SECONDS,
  Service as ResourceAiAgentServiceClass,
} from "../../../Server/Services/ResourceAiAgentService";
import { OnDelete, OnUpdate } from "../../../Server/Types/Database/Hooks";
import AiResourceType from "../../../Types/ResourceAiAgent/AiResourceType";
import { ResourceAiAgentRegistrationRefusalReason } from "../../../Types/ResourceAiAgent/ResourceAiAccess";
import ObjectID from "../../../Types/ObjectID";
import { JSONObject } from "../../../Types/JSON";
import type { SpyInstance } from "jest-mock";

/*
 * THE RESOURCE AI AGENT'S AUTHENTICATION, KEPT 30 SECONDS IN VALKEY (#12448).
 *
 * Every request of a resource AI agent (its claims, its heartbeat every 30
 * seconds, its job heartbeats and results) is authenticated by id and key,
 * which read its row from Postgres each time. The row is now kept in
 * Valkey for RESOURCE_AI_AGENT_AUTH_CACHE_TTL_SECONDS, as the Kubernetes AI
 * agent's is (RunnerJobFastPathAndAuthCache.test), and every write that
 * changes what authenticate answers drops it.
 */

class FakeValkey {
  public store: Map<string, string> = new Map<string, string>();
  public ttls: Map<string, number> = new Map<string, number>();
  public reads: number = 0;

  public async get(key: string): Promise<string | null> {
    this.reads++;
    return this.store.get(key) ?? null;
  }

  public async set(
    key: string,
    value: string,
    mode?: string,
    ttl?: number,
  ): Promise<"OK"> {
    this.store.set(key, value);

    if (mode === "EX" && typeof ttl === "number") {
      this.ttls.set(key, ttl);
    }

    return "OK";
  }

  public async del(...keys: Array<string>): Promise<number> {
    let deleted: number = 0;

    for (const key of keys) {
      if (this.store.delete(key)) {
        deleted++;
      }
    }

    return deleted;
  }
}

const AGENT_ID: ObjectID = ObjectID.generate();
const PROJECT_ID: ObjectID = ObjectID.generate();
const RESOURCE_ID: ObjectID = ObjectID.generate();
const INGESTION_KEY_ID: ObjectID = ObjectID.generate();
const AGENT_KEY: string = ResourceAiAgentServiceClass.generateKey();
const KEY_HASH: string = ResourceAiAgentServiceClass.hashKey(AGENT_KEY);

const POSTURE: JSONObject = {
  resourceType: AiResourceType.DockerHost,
  resourceIdentifier: "web-host-1",
  allowWrites: false,
  writeTargets: [],
  protectedTargets: [],
  reachable: true,
};

const CACHE_KEY: string = ResourceAiAgentServiceClass.getAuthCacheKey(
  AGENT_ID.toString(),
);

// The row as Postgres holds it, key hash included.
function row(overrides: Partial<ResourceAiAgent> = {}): ResourceAiAgent {
  const agent: ResourceAiAgent = new ResourceAiAgent();
  agent._id = AGENT_ID.toString();
  agent.createdAt = new Date("2026-11-01T08:00:00.000Z");
  agent.updatedAt = new Date("2026-12-01T08:00:00.000Z");
  agent.projectId = PROJECT_ID;
  agent.resourceType = AiResourceType.DockerHost;
  agent.resourceId = RESOURCE_ID;
  agent.resourceIdentifier = "web-host-1";
  agent.agentVersion = "18.3.0";
  agent.posture = POSTURE;
  agent.lastAliveAt = new Date();
  agent.connectionStatus = "connected";
  agent.lastRegisteredAt = new Date("2026-12-01T07:59:00.000Z");
  agent.registeredWithIngestionKeyId = INGESTION_KEY_ID;
  agent.keyHash = KEY_HASH;
  Object.assign(agent, overrides);
  return agent;
}

function authenticate(
  agentKey: string = AGENT_KEY,
): Promise<ResourceAiAgent | null> {
  return ResourceAiAgentService.authenticate({ agentId: AGENT_ID, agentKey });
}

// The service's hooks and hook-free writes, as the tests call them.
interface ServiceInternals {
  onUpdateSuccess: (
    onUpdate: OnUpdate<ResourceAiAgent>,
    updatedItemIds: Array<ObjectID>,
  ) => Promise<OnUpdate<ResourceAiAgent>>;
  onDeleteSuccess: (
    onDelete: OnDelete<ResourceAiAgent>,
    itemIdsBeforeDelete: Array<ObjectID>,
  ) => Promise<OnDelete<ResourceAiAgent>>;
  recordRefusedRegistration: (data: {
    agentId: ObjectID;
    reason: ResourceAiAgentRegistrationRefusalReason;
    refusedAt: Date;
  }) => Promise<void>;
  isResourceCheckDue: (agentId: string, now: Date) => boolean;
  decideAgainOnceConnected: (data: unknown) => void;
}

const internals: ServiceInternals =
  ResourceAiAgentService as unknown as ServiceInternals;

describe("ResourceAiAgentService.authenticate, kept in Valkey", () => {
  let valkey: FakeValkey;
  let findOneBy: SpyInstance<typeof ResourceAiAgentService.findOneBy>;
  let writeWithoutHooks: SpyInstance<
    typeof ResourceAiAgentService.updateColumnsByIdWithoutHooks
  >;

  beforeEach(() => {
    valkey = new FakeValkey();
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(Redis, "getClient")
      .mockReturnValue(valkey as unknown as ClientType);

    findOneBy = jest
      .spyOn(ResourceAiAgentService, "findOneBy")
      .mockImplementation(async (): Promise<ResourceAiAgent> => {
        return row();
      });
    writeWithoutHooks = jest
      .spyOn(ResourceAiAgentService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(1 as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the first request reads Postgres and keeps the agent 30 seconds; the next ones read Valkey only", async () => {
    const first: ResourceAiAgent | null = await authenticate();

    expect(first?._id).toBe(AGENT_ID.toString());
    expect(findOneBy).toHaveBeenCalledTimes(1);
    expect(valkey.ttls.get(CACHE_KEY)).toBe(
      RESOURCE_AI_AGENT_AUTH_CACHE_TTL_SECONDS,
    );
    expect(RESOURCE_AI_AGENT_AUTH_CACHE_TTL_SECONDS).toBe(30);

    for (let i: number = 0; i < 5; i++) {
      expect((await authenticate())?._id).toBe(AGENT_ID.toString());
    }

    expect(findOneBy).toHaveBeenCalledTimes(1);
  });

  test("the cached agent is the row authenticate answered, without its key hash", async () => {
    const fromPostgres: ResourceAiAgent | null = await authenticate();
    const fromValkey: ResourceAiAgent | null = await authenticate();

    expect(findOneBy).toHaveBeenCalledTimes(1);
    expect(fromPostgres?.keyHash).toBeUndefined();
    expect(fromValkey?.keyHash).toBeUndefined();
    expect(fromValkey).toBeInstanceOf(ResourceAiAgent);

    const expected: ResourceAiAgent = row();

    expect(fromValkey?.id?.toString()).toBe(AGENT_ID.toString());
    expect(fromValkey?.projectId?.toString()).toBe(PROJECT_ID.toString());
    expect(fromValkey?.projectId).toBeInstanceOf(ObjectID);
    expect(fromValkey?.resourceId?.toString()).toBe(RESOURCE_ID.toString());
    expect(fromValkey?.resourceType).toBe(AiResourceType.DockerHost);
    expect(fromValkey?.resourceIdentifier).toBe("web-host-1");
    expect(fromValkey?.agentVersion).toBe("18.3.0");
    expect(fromValkey?.posture).toEqual(POSTURE);
    expect(fromValkey?.connectionStatus).toBe("connected");
    expect(fromValkey?.registeredWithIngestionKeyId?.toString()).toBe(
      INGESTION_KEY_ID.toString(),
    );
    expect(fromValkey?.createdAt).toEqual(expected.createdAt);
    expect(fromValkey?.updatedAt).toEqual(expected.updatedAt);
    expect(fromValkey?.lastRegisteredAt).toEqual(expected.lastRegisteredAt);
    expect(fromValkey?.lastAliveAt).toBeInstanceOf(Date);
    expect(fromValkey?.lastRefusedRegistrationAt).toBeUndefined();

    // Valkey holds the hash to compare a key with, never the key.
    const stored: string = valkey.store.get(CACHE_KEY)!;
    expect(stored).toContain(KEY_HASH);
    expect(stored).not.toContain(AGENT_KEY);
  });

  test("another key never matches the kept agent: Postgres is asked, and says no", async () => {
    await authenticate();
    findOneBy.mockClear();

    expect(
      await authenticate(ResourceAiAgentServiceClass.generateKey()),
    ).toBeNull();
    expect(findOneBy).toHaveBeenCalledTimes(1);

    // The right key still reads Valkey.
    expect((await authenticate())?._id).toBe(AGENT_ID.toString());
    expect(findOneBy).toHaveBeenCalledTimes(1);
  });

  test("an unknown agent or a reset key is never kept", async () => {
    findOneBy.mockResolvedValue(null);

    expect(await authenticate()).toBeNull();
    expect(valkey.store.has(CACHE_KEY)).toBe(false);

    // A reset agent's row has no key hash: no key matches it.
    findOneBy.mockResolvedValue(row({ keyHash: undefined as never }));

    expect(await authenticate()).toBeNull();
    expect(valkey.store.has(CACHE_KEY)).toBe(false);
  });

  test("an id that is not a UUID or an empty key reads neither Valkey nor Postgres", async () => {
    expect(
      await ResourceAiAgentService.authenticate({
        agentId: "not-a-uuid",
        agentKey: AGENT_KEY,
      }),
    ).toBeNull();
    expect(
      await ResourceAiAgentService.authenticate({
        agentId: AGENT_ID,
        agentKey: "",
      }),
    ).toBeNull();

    expect(valkey.reads).toBe(0);
    expect(findOneBy).not.toHaveBeenCalled();
  });

  test("Valkey down: every request reads Postgres, as before", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    await authenticate();
    await authenticate();

    expect(findOneBy).toHaveBeenCalledTimes(2);
    expect(valkey.store.size).toBe(0);
  });

  test("an entry that cannot be read is passed over for Postgres", async () => {
    valkey.store.set(CACHE_KEY, "{not json");

    expect((await authenticate())?._id).toBe(AGENT_ID.toString());
    expect(findOneBy).toHaveBeenCalledTimes(1);
  });

  describe("every write that changes what authenticate answers drops the kept agent", () => {
    async function kept(): Promise<void> {
      await authenticate();
      expect(valkey.store.has(CACHE_KEY)).toBe(true);
      findOneBy.mockClear();
    }

    async function readsPostgresAgain(): Promise<void> {
      expect(valkey.store.has(CACHE_KEY)).toBe(false);
      await authenticate();
      expect(findOneBy).toHaveBeenCalledTimes(1);
    }

    test("the agent signing off", async () => {
      await kept();

      await ResourceAiAgentService.markDisconnected({
        resourceAiAgentId: AGENT_ID,
      });

      await readsPostgresAgain();
    });

    test("another agent refused the agent's place (the agent must answer it)", async () => {
      await kept();

      await internals.recordRefusedRegistration({
        agentId: AGENT_ID,
        reason: "previous_instance_online",
        refusedAt: new Date(),
      });

      await readsPostgresAgain();
    });

    test("any update through the service: a reset, a new key, a re-registration", async () => {
      await kept();

      await internals.onUpdateSuccess(
        {
          updateBy: {
            query: { _id: AGENT_ID.toString() },
            data: { keyHash: "0".repeat(64) },
            props: { isRoot: true },
          },
          carryForward: undefined,
        } as unknown as OnUpdate<ResourceAiAgent>,
        [AGENT_ID],
      );

      await readsPostgresAgain();
    });

    test("the row deleted (its resource gone, or the agent removed)", async () => {
      await kept();

      await internals.onDeleteSuccess(
        {
          deleteBy: {
            query: { _id: AGENT_ID.toString() },
            props: { isRoot: true },
          },
          carryForward: undefined,
        } as unknown as OnDelete<ResourceAiAgent>,
        [AGENT_ID],
      );

      await readsPostgresAgain();
    });

    test("a heartbeat that brings the agent back, or carries its posture", async () => {
      jest
        .spyOn(internals, "isResourceCheckDue")
        .mockReturnValue(false as never);
      jest
        .spyOn(internals, "decideAgainOnceConnected")
        .mockImplementation((): void => {
          return undefined;
        });

      // An ordinary heartbeat of an agent online, without a posture: kept.
      await kept();
      await ResourceAiAgentService.heartbeat({
        agent: (await authenticate())!,
      });
      expect(valkey.store.has(CACHE_KEY)).toBe(true);

      // With its posture: dropped, as the posture stored may change.
      await ResourceAiAgentService.heartbeat({
        agent: (await authenticate())!,
        posture: POSTURE,
      });
      await readsPostgresAgain();

      // Coming back after being gone: dropped, it is online again.
      findOneBy.mockImplementation(async (): Promise<ResourceAiAgent> => {
        return row({ lastAliveAt: new Date(Date.now() - 60 * 60 * 1000) });
      });
      valkey.store.clear();
      await kept();
      await ResourceAiAgentService.heartbeat({
        agent: (await authenticate())!,
      });
      await readsPostgresAgain();
    });
  });

  describe("a refusal the agent has not answered yet", () => {
    function refusedRow(): ResourceAiAgent {
      return row({
        lastAliveAt: new Date(Date.now() - 20_000),
        lastRefusedRegistrationAt: new Date(Date.now() - 5_000),
        lastRefusedRegistrationReason: "previous_instance_online",
      });
    }

    test("is answered by the request, and the answered row is kept", async () => {
      findOneBy.mockImplementation(async (): Promise<ResourceAiAgent> => {
        return refusedRow();
      });

      const agent: ResourceAiAgent | null = await authenticate();

      expect(agent?._id).toBe(AGENT_ID.toString());
      // The answer: lastAliveAt stamped now, after the refusal.
      expect(writeWithoutHooks).toHaveBeenCalledTimes(1);
      expect(ResourceAiAgentService.getUnansweredRefusalSince(agent!)).toBe(
        null,
      );
      expect(valkey.store.has(CACHE_KEY)).toBe(true);
    });

    test("is never kept while it could not be answered: the next request answers it", async () => {
      findOneBy.mockImplementation(async (): Promise<ResourceAiAgent> => {
        return refusedRow();
      });
      writeWithoutHooks.mockRejectedValue(new Error("Postgres is busy"));

      expect((await authenticate())?._id).toBe(AGENT_ID.toString());
      expect(valkey.store.has(CACHE_KEY)).toBe(false);

      await authenticate();

      expect(findOneBy).toHaveBeenCalledTimes(2);
      expect(writeWithoutHooks).toHaveBeenCalledTimes(2);
    });
  });
});
