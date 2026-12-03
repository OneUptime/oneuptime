import Redis from "../../../Server/Infrastructure/Redis";
import ValkeySubscriptions, {
  ChannelHandler,
} from "../../../Server/Infrastructure/ValkeySubscriptions";
import GracefulShutdown, {
  ShutdownCallback,
  ShutdownPriority,
} from "../../../Server/Utils/GracefulShutdown";
import logger from "../../../Server/Utils/Logger";
import { EventEmitter } from "events";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ONE CONNECTION HEARS EVERY CHANNEL OF THE PROCESS (#12177).
 *
 * The socket.io cluster bus, access changes, cache generation bumps and
 * runner job signals each held a subscriber connection of their own: up to
 * four on an app server, each reconnecting and subscribing again on its own
 * after a failover. They subscribe through ValkeySubscriptions now, which
 * holds one.
 *
 * Valkey is a stand-in here: a client whose duplicate() is a subscriber
 * that records each command, delivers what is published on the channels it
 * has, and drops and comes back as a test says.
 * ValkeySubscriptionsValkey.test.ts checks the same against a real Valkey,
 * by CLIENT LIST.
 */

jest.mock("../../../Server/Utils/Logger");

interface Command {
  command: "subscribe" | "unsubscribe";
  channels: Array<string>;
}

class FakeSubscriber extends EventEmitter {
  public channels: Set<string> = new Set<string>();
  public commands: Array<Command> = [];
  public refuse: boolean = false;
  public disconnected: boolean = false;

  public async subscribe(...channels: Array<string>): Promise<number> {
    this.commands.push({ command: "subscribe", channels: channels });

    if (this.refuse) {
      throw new Error("Valkey refused the subscription");
    }

    for (const channel of channels) {
      this.channels.add(channel);
    }

    return this.channels.size;
  }

  public async unsubscribe(...channels: Array<string>): Promise<number> {
    this.commands.push({ command: "unsubscribe", channels: channels });

    for (const channel of channels) {
      this.channels.delete(channel);
    }

    return this.channels.size;
  }

  public disconnect(): void {
    this.disconnected = true;
  }

  // Valkey hands it a message published on a channel it has.
  public deliver(channel: string, message: string): void {
    if (!this.channels.has(channel) || this.disconnected) {
      return;
    }

    this.emit("message", channel, message);
  }

  // The connection is lost: Valkey forgets what it had subscribed.
  public drop(): void {
    this.channels.clear();
    this.emit("close");
  }

  // Connected again.
  public ready(): void {
    this.emit("ready");
  }

  public subscribeCommands(): Array<Array<string>> {
    return this.commands
      .filter((command: Command): boolean => {
        return command.command === "subscribe";
      })
      .map((command: Command): Array<string> => {
        return command.channels;
      });
  }
}

class FakeClient {
  public duplicates: Array<FakeSubscriber> = [];

  public duplicate(): FakeSubscriber {
    const subscriber: FakeSubscriber = new FakeSubscriber();
    this.duplicates.push(subscriber);
    return subscriber;
  }

  public only(): FakeSubscriber {
    expect(this.duplicates).toHaveLength(1);
    return this.duplicates[0]!;
  }
}

type Heard = Array<[string, string]>;

function recorder(heard: Heard): ChannelHandler {
  return (channel: string, message: string): void => {
    heard.push([channel, message]);
  };
}

async function settle(): Promise<void> {
  for (let i: number = 0; i < 10; i++) {
    await Promise.resolve();
  }
}

function useClient(client: FakeClient | null): void {
  jest
    .spyOn(Redis, "getClient")
    .mockReturnValue(client as unknown as ReturnType<typeof Redis.getClient>);
}

describe("ValkeySubscriptions", () => {
  let client: FakeClient;
  let downs: number;
  let ups: number;

  beforeEach(() => {
    ValkeySubscriptions.reset();
    client = new FakeClient();
    useClient(client);
    jest.spyOn(GracefulShutdown, "registerHandler").mockImplementation(() => {
      // Not under test here: see "at shutdown".
    });
    downs = 0;
    ups = 0;
    ValkeySubscriptions.onDown((): void => {
      downs++;
    });
    ValkeySubscriptions.onListeningAgain((): void => {
      ups++;
    });
  });

  afterEach(() => {
    ValkeySubscriptions.reset();
    jest.restoreAllMocks();
  });

  test("every feature's channels are heard on one connection, and each message reaches only its channel's handlers", async () => {
    const first: Heard = [];
    const second: Heard = [];
    const third: Heard = [];

    await ValkeySubscriptions.subscribe(["a"], recorder(first));
    await ValkeySubscriptions.subscribe(["b", "c"], recorder(second));
    // A channel already subscribed costs no command.
    await ValkeySubscriptions.subscribe(["a"], recorder(third));

    const subscriber: FakeSubscriber = client.only();

    expect(subscriber.subscribeCommands()).toEqual([["a"], ["b", "c"]]);
    expect(ValkeySubscriptions.isListening(["a", "b", "c"])).toBe(true);
    expect(ValkeySubscriptions.isListening(["d"])).toBe(false);

    subscriber.deliver("a", "1");
    subscriber.deliver("c", "2");

    expect(first).toEqual([["a", "1"]]);
    expect(third).toEqual([["a", "1"]]);
    expect(second).toEqual([["c", "2"]]);
  });

  test("a channel stays while a handler hears it, is unsubscribed after the last, and the last channel closes the connection", async () => {
    const heard: Heard = [];
    const one: ChannelHandler = recorder([]);
    const two: ChannelHandler = recorder(heard);
    const other: ChannelHandler = recorder([]);

    await ValkeySubscriptions.subscribe(["a"], one);
    await ValkeySubscriptions.subscribe(["a"], two);
    await ValkeySubscriptions.subscribe(["b"], other);
    const subscriber: FakeSubscriber = client.only();

    await ValkeySubscriptions.unsubscribe(["a"], one);

    expect(subscriber.commands).not.toContainEqual({
      command: "unsubscribe",
      channels: ["a"],
    });
    subscriber.deliver("a", "still heard");
    expect(heard).toEqual([["a", "still heard"]]);

    await ValkeySubscriptions.unsubscribe(["a"], two);

    expect(subscriber.commands).toContainEqual({
      command: "unsubscribe",
      channels: ["a"],
    });
    expect(ValkeySubscriptions.isListening(["a"])).toBe(false);
    expect(ValkeySubscriptions.isListening(["b"])).toBe(true);
    expect(subscriber.disconnected).toBe(false);

    await ValkeySubscriptions.unsubscribe(["b"], other);

    expect(subscriber.disconnected).toBe(true);
    expect(ValkeySubscriptions.isListening()).toBe(false);

    // The next channel asked for opens a connection again.
    await ValkeySubscriptions.subscribe(["c"], other);
    expect(client.duplicates).toHaveLength(2);
    expect(client.duplicates[1]!.subscribeCommands()).toEqual([["c"]]);
  });

  test("a subscription Valkey refuses rejects and hears nothing; the channels the connection had are still heard", async () => {
    const kept: Heard = [];
    const refused: Heard = [];

    await ValkeySubscriptions.subscribe(["a"], recorder(kept));
    const subscriber: FakeSubscriber = client.only();
    subscriber.refuse = true;

    await expect(
      ValkeySubscriptions.subscribe(["b"], recorder(refused)),
    ).rejects.toThrow("Valkey refused the subscription");

    subscriber.refuse = false;
    subscriber.deliver("a", "1");

    expect(kept).toEqual([["a", "1"]]);
    expect(refused).toEqual([]);
    expect(ValkeySubscriptions.isListening(["a"])).toBe(true);
    expect(ValkeySubscriptions.isListening(["b"])).toBe(false);
    expect(subscriber.disconnected).toBe(false);
  });

  test("a refused subscription with nothing else heard closes the connection", async () => {
    const subscriberFor: () => FakeSubscriber = (): FakeSubscriber => {
      return client.only();
    };
    const duplicate: () => FakeSubscriber = client.duplicate.bind(client);

    jest.spyOn(client, "duplicate").mockImplementation((): FakeSubscriber => {
      const subscriber: FakeSubscriber = duplicate();
      subscriber.refuse = true;
      return subscriber;
    });

    await expect(
      ValkeySubscriptions.subscribe(["a"], recorder([])),
    ).rejects.toThrow("Valkey refused the subscription");

    expect(subscriberFor().disconnected).toBe(true);
    expect(ValkeySubscriptions.isListening()).toBe(false);
  });

  test("without Valkey it rejects and keeps nothing; once Valkey is there, it subscribes", async () => {
    useClient(null);

    await expect(
      ValkeySubscriptions.subscribe(["a"], recorder([])),
    ).rejects.toThrow("Valkey is not connected.");

    useClient(client);
    const heard: Heard = [];
    await ValkeySubscriptions.subscribe(["b"], recorder(heard));

    // Only the channel asked for now: the one that failed is not kept.
    expect(client.only().subscribeCommands()).toEqual([["b"]]);
  });

  test("a drop tells onDown once and nothing counts as heard; back, every channel is subscribed again in one command and onListeningAgain is told once", async () => {
    const heard: Heard = [];

    await ValkeySubscriptions.subscribe(["a"], recorder(heard));
    await ValkeySubscriptions.subscribe(["b"], recorder(heard));
    const subscriber: FakeSubscriber = client.only();

    subscriber.drop();
    subscriber.drop();

    expect(downs).toBe(1);
    expect(ValkeySubscriptions.isListening()).toBe(false);
    expect(ValkeySubscriptions.isListening(["a"])).toBe(false);

    subscriber.ready();
    await settle();

    expect(subscriber.subscribeCommands()).toEqual([["a"], ["b"], ["a", "b"]]);
    expect(ups).toBe(1);
    expect(ValkeySubscriptions.isListening(["a", "b"])).toBe(true);

    subscriber.deliver("b", "after the drop");
    expect(heard).toEqual([["b", "after the drop"]]);

    // Still one connection.
    expect(client.duplicates).toHaveLength(1);
  });

  test("the ready of the first connect subscribes nothing again and tells no one", async () => {
    await ValkeySubscriptions.subscribe(["a"], recorder([]));
    const subscriber: FakeSubscriber = client.only();

    subscriber.ready();
    await settle();

    expect(subscriber.subscribeCommands()).toEqual([["a"]]);
    expect(ups).toBe(0);
    expect(downs).toBe(0);
  });

  test("a channel asked for during a drop: onListeningAgain is told once, whichever is acknowledged first", async () => {
    await ValkeySubscriptions.subscribe(["a"], recorder([]));
    const subscriber: FakeSubscriber = client.only();

    subscriber.drop();
    // The client sent it once it was back, before the ready was handled.
    await ValkeySubscriptions.subscribe(["b"], recorder([]));
    subscriber.ready();
    await settle();

    expect(ups).toBe(1);
    expect(ValkeySubscriptions.isListening(["a", "b"])).toBe(true);
  });

  test("a listener stopped is told no more", async () => {
    let told: number = 0;
    const stop: () => void = ValkeySubscriptions.onDown((): void => {
      told++;
    });

    await ValkeySubscriptions.subscribe(["a"], recorder([]));
    const subscriber: FakeSubscriber = client.only();

    stop();
    subscriber.drop();

    expect(told).toBe(0);
    expect(downs).toBe(1);
  });

  test("a resubscription Valkey refuses: no one is told it hears, and the next subscribe sends every channel again", async () => {
    await ValkeySubscriptions.subscribe(["a"], recorder([]));
    await ValkeySubscriptions.subscribe(["b"], recorder([]));
    const subscriber: FakeSubscriber = client.only();

    subscriber.drop();
    subscriber.refuse = true;
    subscriber.ready();
    await settle();

    expect(ValkeySubscriptions.isListening()).toBe(false);
    expect(ups).toBe(0);

    subscriber.refuse = false;
    await ValkeySubscriptions.subscribe(["c"], recorder([]));

    expect(subscriber.subscribeCommands().slice(-1)).toEqual([["a", "b", "c"]]);
    expect(ValkeySubscriptions.isListening(["a", "b", "c"])).toBe(true);
    expect(ups).toBe(1);
  });

  test("a handler that throws does not keep the message from the others", async () => {
    const heard: Heard = [];

    await ValkeySubscriptions.subscribe(["a"], (): void => {
      throw new Error("a handler's own bug");
    });
    await ValkeySubscriptions.subscribe(["a"], recorder(heard));

    client.only().deliver("a", "1");

    expect(heard).toEqual([["a", "1"]]);
    expect(logger.error).toHaveBeenCalled();
  });

  test("the app's connection replaced: the old subscriber goes, a duplicate of the new one hears every channel, and listeners are told", async () => {
    const heard: Heard = [];

    await ValkeySubscriptions.subscribe(["a"], recorder(heard));
    const old: FakeSubscriber = client.only();

    const replacement: FakeClient = new FakeClient();
    useClient(replacement);

    await ValkeySubscriptions.subscribe(["b"], recorder(heard));

    expect(old.disconnected).toBe(true);
    expect(replacement.only().subscribeCommands()).toEqual([["a", "b"]]);
    expect(downs).toBe(1);
    expect(ups).toBe(1);

    // What the old one still hears is not handed on.
    old.disconnected = false;
    old.deliver("a", "from the old connection");
    replacement.only().deliver("a", "from the new one");

    expect(heard).toEqual([["a", "from the new one"]]);
  });

  test("a connection that ended by itself is forgotten: the next subscribe opens one with every channel", async () => {
    await ValkeySubscriptions.subscribe(["a"], recorder([]));
    const ended: FakeSubscriber = client.only();

    ended.drop();
    ended.emit("end");

    expect(downs).toBe(1);
    expect(ValkeySubscriptions.isListening()).toBe(false);

    await ValkeySubscriptions.subscribe(["b"], recorder([]));

    expect(client.duplicates).toHaveLength(2);
    expect(client.duplicates[1]!.subscribeCommands()).toEqual([["a", "b"]]);
    expect(ups).toBe(1);
  });

  test("close() closes the connection without telling anyone, and keeps the handlers for the next subscribe", async () => {
    const heard: Heard = [];

    await ValkeySubscriptions.subscribe(["a"], recorder(heard));
    const closed: FakeSubscriber = client.only();

    ValkeySubscriptions.close();

    expect(closed.disconnected).toBe(true);
    expect(ValkeySubscriptions.isListening()).toBe(false);
    expect(downs).toBe(0);

    await ValkeySubscriptions.subscribe(["b"], recorder([]));

    expect(client.duplicates[1]!.subscribeCommands()).toEqual([["a", "b"]]);
    expect(ups).toBe(0);
    client.duplicates[1]!.deliver("a", "1");
    expect(heard).toEqual([["a", "1"]]);
  });
});

describe("ValkeySubscriptions at shutdown", () => {
  interface RegisteredHandler {
    name: string;
    priority: ShutdownPriority;
    callback: ShutdownCallback;
  }

  test("its handler is registered once, with the data stores, and closes the connection", async () => {
    // A fresh copy of the modules: the handler is registered once per process.
    const isolated: {
      subscriptions?: typeof ValkeySubscriptions;
      redis?: typeof Redis;
      shutdown?: typeof GracefulShutdown;
    } = {};

    jest.isolateModules((): void => {
      /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
      isolated.subscriptions =
        require("../../../Server/Infrastructure/ValkeySubscriptions").default;
      isolated.redis = require("../../../Server/Infrastructure/Redis").default;
      isolated.shutdown =
        require("../../../Server/Utils/GracefulShutdown").default;
      /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    });

    const subscriptions: typeof ValkeySubscriptions = isolated.subscriptions!;
    const registered: Array<RegisteredHandler> = [];

    jest
      .spyOn(isolated.shutdown!, "registerHandler")
      .mockImplementation(
        (
          name: string,
          priority: ShutdownPriority,
          callback: ShutdownCallback,
        ): void => {
          registered.push({ name, priority, callback });
        },
      );
    const client: FakeClient = new FakeClient();
    jest
      .spyOn(isolated.redis!, "getClient")
      .mockReturnValue(client as unknown as ReturnType<typeof Redis.getClient>);

    await subscriptions.subscribe(["a"], recorder([]));
    await subscriptions.subscribe(["b"], recorder([]));
    subscriptions.close();
    await subscriptions.subscribe(["c"], recorder([]));

    expect(registered).toHaveLength(1);
    expect(registered[0]!.name).toBe("ValkeySubscriptions");
    expect(registered[0]!.priority).toBe(ShutdownPriority.DataStores);

    await registered[0]!.callback();

    expect(client.duplicates[1]!.disconnected).toBe(true);
    expect(subscriptions.isListening()).toBe(false);

    subscriptions.reset();
    jest.restoreAllMocks();
  });
});
