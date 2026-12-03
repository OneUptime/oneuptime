import EventEmitter from "events";

/*
 * Valkey as RunnerJobService's pending-job hints and wake-ups use it
 * (#12448), in memory: the idle hint and sequence keys (mget, a pipeline of
 * incr/expire/del, the compare-and-set eval of markIdleHintIfUnchanged),
 * and Pub/Sub, where a duplicate() connection subscribes and publish()
 * reaches every subscriber that is still connected.
 */
export default class FakePendingJobValkey extends EventEmitter {
  public status: string = "ready";
  public store: Map<string, string> = new Map<string, string>();
  public channels: Set<string> = new Set<string>();
  public subscribers: Array<FakePendingJobValkey> = [];
  public published: Array<{ channel: string; message: string }> = [];

  public async get(key: string): Promise<string | null> {
    return this.store.get(key) ?? null;
  }

  public async mget(...keys: Array<string>): Promise<Array<string | null>> {
    return keys.map((key: string): string | null => {
      return this.store.get(key) ?? null;
    });
  }

  public async set(key: string, value: string): Promise<"OK"> {
    this.store.set(key, value);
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

  public pipeline(): {
    incr: (key: string) => void;
    expire: (key: string, ttl: number) => void;
    del: (key: string) => void;
    exec: () => Promise<Array<[null, unknown]>>;
  } {
    const ops: Array<() => unknown> = [];

    return {
      incr: (key: string): void => {
        ops.push((): number => {
          const next: number = parseInt(this.store.get(key) || "0", 10) + 1;
          this.store.set(key, String(next));
          return next;
        });
      },
      expire: (): void => {
        ops.push((): number => {
          return 1;
        });
      },
      del: (key: string): void => {
        ops.push((): boolean => {
          return this.store.delete(key);
        });
      },
      exec: async (): Promise<Array<[null, unknown]>> => {
        return ops.map((op: () => unknown): [null, unknown] => {
          return [null, op()];
        });
      },
    };
  }

  // markIdleHintIfUnchanged: stamp the idle key while the sequence is unchanged.
  public async eval(
    _script: string,
    _numKeys: number,
    idleKey: string,
    seqKey: string,
    expectedSeq: string,
  ): Promise<number> {
    if ((this.store.get(seqKey) || "0") !== expectedSeq) {
      return 0;
    }

    this.store.set(idleKey, "1");
    return 1;
  }

  public duplicate(): FakePendingJobValkey {
    const subscriber: FakePendingJobValkey = new FakePendingJobValkey();
    this.subscribers.push(subscriber);
    return subscriber;
  }

  // One command for every channel named, as ioredis's subscribe takes them.
  public async subscribe(...channels: Array<string>): Promise<number> {
    for (const channel of channels) {
      this.channels.add(channel);
    }

    return this.channels.size;
  }

  public async publish(channel: string, message: string): Promise<number> {
    this.published.push({ channel, message });
    let delivered: number = 0;

    for (const subscriber of this.subscribers) {
      if (subscriber.status === "ready" && subscriber.channels.has(channel)) {
        subscriber.emit("message", channel, message);
        delivered++;
      }
    }

    return delivered;
  }

  public disconnect(): void {
    this.status = "end";
    this.emit("end");
  }
}
