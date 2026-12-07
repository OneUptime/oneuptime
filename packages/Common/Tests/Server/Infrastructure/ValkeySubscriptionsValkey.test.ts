import CacheGenerations from "../../../Server/Infrastructure/CacheGenerations";
import Redis from "../../../Server/Infrastructure/Redis";
import { ValkeySocketIOClusterBus } from "../../../Server/Infrastructure/SocketIOCluster";
import ValkeySubscriptions from "../../../Server/Infrastructure/ValkeySubscriptions";
import {
  PendingJobHintScope,
  PendingJobWatch,
  RUNNER_JOB_PENDING_CHANNEL,
  Service as RunnerJobServiceClass,
} from "../../../Server/Services/RunnerJobService";
import RealtimeAccessChanges from "../../../Server/Utils/Realtime/RealtimeAccessChanges";
import ObjectID from "../../../Types/ObjectID";
import getTestRedisConnectionOptions from "../TestingUtils/Redis/TestRedisOptions";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Redis as RedisClient, RedisOptions } from "ioredis";

/*
 * ONE SUBSCRIBER CONNECTION PER APP SERVER, AGAINST A REAL VALKEY (#12177).
 *
 * The four features that listen to Valkey channels - the socket.io cluster
 * bus, access changes, cache generation bumps and runner job signals - all
 * subscribe, as on an app server, and Valkey's own CLIENT LIST must show
 * one connection of this "server" in pub/sub mode, carrying every channel.
 * When Valkey drops it, it comes back with every channel subscribed again,
 * still the only one; when every feature gives its channels up, it closes.
 *
 * The server's connection has a name of the run's own (connectionName,
 * which duplicate() keeps), so runs sharing a Valkey stay apart. It needs
 * Valkey: CI's test-setup.sh starts one on localhost:6310, which
 * TestRedisOptions points at. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16477:6379 valkey/valkey:9.1-alpine
 *   GLOBAL_CACHE_TEST_REDIS_URL=redis://localhost:16477 \
 *     npx jest Tests/Server/Infrastructure/ValkeySubscriptionsValkey.test.ts
 */

jest.mock("../../../Server/Utils/Logger");

const redisUrl: string | undefined = process.env["GLOBAL_CACHE_TEST_REDIS_URL"];

const RUN: string = ObjectID.generate().toString();
const NAME: string = `valkey-subscriptions-test-${RUN}`;
const CLUSTER_CHANNEL: string = `oneuptime:realtime:cluster:test:${RUN}`;
const RESPONSE_CHANNEL: string = `${CLUSTER_CHANNEL}#response`;
const NAMESPACE: string = `valkey-subscriptions-test-${RUN}`;
const KEY: string = "generation";

/*
 * The bus's two, access changes' one, cache generations' one and the
 * runner job service's two.
 */
const CHANNELS_HEARD: number = 6;

function connection(name?: string): RedisClient {
  const options: RedisOptions = {
    lazyConnect: true,
    // Reconnects, as the app's connection does (Redis.computeRetryDelay).
    retryStrategy: (): number => {
      return 50;
    },
    ...(name ? { connectionName: name } : {}),
  };

  return redisUrl
    ? new RedisClient(redisUrl, options)
    : new RedisClient({ ...getTestRedisConnectionOptions(), ...options });
}

interface Subscriber {
  id: string;
  channels: number;
}

// This server's connections in pub/sub mode, as Valkey lists them.
async function subscribers(admin: RedisClient): Promise<Array<Subscriber>> {
  const list: string = String(await admin.client("LIST"));
  const found: Array<Subscriber> = [];

  for (const line of list.split("\n")) {
    const fields: Map<string, string> = new Map<string, string>();

    for (const field of line.trim().split(" ")) {
      const at: number = field.indexOf("=");

      if (at > 0) {
        fields.set(field.slice(0, at), field.slice(at + 1));
      }
    }

    const channels: number = Number(fields.get("sub") || "0");

    if (fields.get("name") === NAME && channels > 0) {
      found.push({ id: fields.get("id") || "", channels: channels });
    }
  }

  return found;
}

async function eventually(
  check: () => boolean | Promise<boolean>,
  timeoutMs: number = 10_000,
): Promise<boolean> {
  const deadline: number = Date.now() + timeoutMs;

  while (Date.now() < deadline) {
    if (await check()) {
      return true;
    }

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 25);
    });
  }

  return await check();
}

describe("every channel an app server listens to, on one Valkey connection", () => {
  let client: RedisClient;
  let admin: RedisClient;
  let bus: ValkeySocketIOClusterBus;
  let generations: CacheGenerations;
  const busHeard: Array<string> = [];
  const changesHeard: Array<string> = [];
  const stopTelling: Array<() => void> = [];
  let downs: number = 0;
  let ups: number = 0;

  // A message on each feature's channel, published as another server would.
  async function everyFeatureHears(): Promise<void> {
    await generations.get(KEY);

    const busMessage: string = `cluster-${ObjectID.generate().toString()}`;
    const change: string = JSON.stringify({
      origin: "another-server",
      run: ObjectID.generate().toString(),
    });
    const token: string = ObjectID.generate().toString();
    const scope: PendingJobHintScope = {
      kind: "resource-agent",
      agentId: ObjectID.generate().toString(),
    };
    const watch: PendingJobWatch =
      await RunnerJobServiceClass.watchPendingJobs(scope);
    const woken: Promise<boolean> = watch.wait(5_000);

    await admin.publish(CLUSTER_CHANNEL, busMessage);
    await admin.publish(RealtimeAccessChanges.CHANNEL, change);
    await admin.publish(
      CacheGenerations.PUBSUB_CHANNEL,
      JSON.stringify([NAMESPACE, KEY, token]),
    );
    await admin.publish(
      RUNNER_JOB_PENDING_CHANNEL,
      RunnerJobServiceClass.getHintScopeName(scope),
    );

    expect(await woken).toBe(true);
    watch.close();
    expect(
      await eventually((): boolean => {
        return busHeard.includes(busMessage);
      }),
    ).toBe(true);
    expect(
      await eventually((): boolean => {
        return changesHeard.includes(change);
      }),
    ).toBe(true);
    expect(
      await eventually(async (): Promise<boolean> => {
        return (await generations.get(KEY)).startsWith(`${token}.`);
      }),
    ).toBe(true);
  }

  beforeAll(async () => {
    client = connection(NAME);
    await client.connect();
    admin = connection();
    await admin.connect();

    jest.spyOn(Redis, "getClient").mockReturnValue(client);
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(RealtimeAccessChanges, "receive")
      .mockImplementation((message: string): void => {
        changesHeard.push(message);
      });

    stopTelling.push(
      ValkeySubscriptions.onDown((): void => {
        downs++;
      }),
      ValkeySubscriptions.onListeningAgain((): void => {
        ups++;
      }),
    );

    // The four, as an app server starts them.
    bus = new ValkeySocketIOClusterBus();
    await bus.subscribe(
      [CLUSTER_CHANNEL, RESPONSE_CHANNEL],
      (_channel: string, message: string): void => {
        busHeard.push(message);
      },
    );
    await RealtimeAccessChanges.listen();
    generations = new CacheGenerations({
      namespace: NAMESPACE,
      ttlSeconds: 60,
      maxKeys: 10,
      description: "test entries",
    });
    await generations.get(KEY);
    expect(
      await eventually((): boolean => {
        return CacheGenerations.isPubSubSubscribed();
      }),
    ).toBe(true);
    expect(await RunnerJobServiceClass.ensureTerminalSubscriber()).toBe(true);
  }, 30_000);

  afterAll(async () => {
    for (const stop of stopTelling) {
      stop();
    }

    bus?.close();
    await RealtimeAccessChanges.stopListening();
    CacheGenerations.disconnectPubSub();
    await RunnerJobServiceClass.disconnectTerminalSubscriber();
    RunnerJobServiceClass.resetPendingJobWatchesForTests();
    ValkeySubscriptions.reset();
    jest.restoreAllMocks();
    client?.disconnect();
    admin?.disconnect();
  });

  test("CLIENT LIST shows one connection in pub/sub mode, with every channel, and each feature hears its own", async () => {
    const listed: Array<Subscriber> = await subscribers(admin);

    expect(listed).toHaveLength(1);
    expect(listed[0]!.channels).toBe(CHANNELS_HEARD);

    await everyFeatureHears();
  }, 30_000);

  test("Valkey drops it: it comes back with every channel subscribed again, still the only one, and each feature hears again", async () => {
    const [dropped] = await subscribers(admin);

    await admin.client("KILL", "ID", dropped!.id);

    expect(
      await eventually((): boolean => {
        return downs === 1;
      }),
    ).toBe(true);
    expect(
      await eventually((): boolean => {
        return ups === 1;
      }),
    ).toBe(true);

    const listed: Array<Subscriber> = await subscribers(admin);

    expect(listed).toHaveLength(1);
    expect(listed[0]!.id).not.toBe(dropped!.id);
    expect(listed[0]!.channels).toBe(CHANNELS_HEARD);

    expect(bus.isListening()).toBe(true);
    expect(CacheGenerations.isPubSubSubscribed()).toBe(true);
    expect(await RunnerJobServiceClass.ensureTerminalSubscriber()).toBe(true);

    await everyFeatureHears();
  }, 30_000);

  test("every feature gives its channels up: the connection closes", async () => {
    bus.close();
    await RealtimeAccessChanges.stopListening();
    CacheGenerations.disconnectPubSub();
    await RunnerJobServiceClass.disconnectTerminalSubscriber();

    expect(
      await eventually(async (): Promise<boolean> => {
        return (await subscribers(admin)).length === 0;
      }),
    ).toBe(true);
  }, 30_000);
});
