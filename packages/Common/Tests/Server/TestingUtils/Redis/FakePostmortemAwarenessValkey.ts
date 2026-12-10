import {
  AwarenessOwnershipRedisClient,
  CLAIM_AWARENESS_CLIENTS_SCRIPT,
  REFRESH_AWARENESS_CLIENTS_SCRIPT,
  RELEASE_AWARENESS_CLIENTS_SCRIPT,
} from "../../../../Server/Utils/Realtime/PostmortemAwarenessOwnership";

/*
 * An in-memory stand-in for Valkey, implementing the three Lua scripts of
 * PostmortemAwarenessOwnership (#12109) with millisecond TTL expiry, hash-tag
 * slot verification for multi-key calls, and hooks for simulating concurrent
 * races, Valkey restarts and transient failures.
 */

const HASH_TAG_PATTERN: RegExp = /\{([^}]+)\}/;

export interface FakeAwarenessValkeyEntry {
  value: string;
  expiresAtMs: number;
}

export interface FakeAwarenessValkeyEvalCall {
  script: string;
  keys: Array<string>;
  argv: Array<string>;
}

export default class FakePostmortemAwarenessValkey
  implements AwarenessOwnershipRedisClient
{
  private readonly entries: Map<string, FakeAwarenessValkeyEntry> = new Map<
    string,
    FakeAwarenessValkeyEntry
  >();

  private readonly now: () => number;

  public readonly evals: Array<FakeAwarenessValkeyEvalCall> = [];

  // Optional async hook run before executing a script (for races / faults).
  public beforeEval:
    | ((call: FakeAwarenessValkeyEvalCall) => Promise<void> | void)
    | null = null;

  // Optional override returned instead of executing the script (for malformed-reply tests).
  public nextReply: { hasValue: boolean; value: unknown } = {
    hasValue: false,
    value: undefined,
  };

  public constructor(
    now: () => number = (): number => {
      return Date.now();
    },
  ) {
    this.now = now;
  }

  public async eval(
    script: string,
    numkeys: number,
    ...args: Array<string>
  ): Promise<unknown> {
    const keys: Array<string> = args.slice(0, numkeys);
    const argv: Array<string> = args.slice(numkeys);
    const call: FakeAwarenessValkeyEvalCall = {
      script: script,
      keys: keys,
      argv: argv,
    };

    this.evals.push(call);
    this.assertSameHashSlot(keys);

    if (this.beforeEval) {
      await this.beforeEval(call);
    }

    if (this.nextReply.hasValue) {
      const value: unknown = this.nextReply.value;
      this.nextReply = { hasValue: false, value: undefined };
      return value;
    }

    if (script === CLAIM_AWARENESS_CLIENTS_SCRIPT) {
      return this.executeClaim(keys, argv);
    }

    if (script === RELEASE_AWARENESS_CLIENTS_SCRIPT) {
      return this.executeRelease(keys, argv);
    }

    if (script === REFRESH_AWARENESS_CLIENTS_SCRIPT) {
      return this.executeRefresh(keys, argv);
    }

    throw new Error("FakePostmortemAwarenessValkey: unexpected Lua script");
  }

  public getLiveEntry(key: string): FakeAwarenessValkeyEntry | null {
    const entry: FakeAwarenessValkeyEntry | undefined = this.entries.get(key);

    if (!entry) {
      return null;
    }

    if (this.now() >= entry.expiresAtMs) {
      this.entries.delete(key);
      return null;
    }

    return entry;
  }

  public getLiveEntries(): Map<string, FakeAwarenessValkeyEntry> {
    const live: Map<string, FakeAwarenessValkeyEntry> = new Map<
      string,
      FakeAwarenessValkeyEntry
    >();

    for (const key of Array.from(this.entries.keys())) {
      const entry: FakeAwarenessValkeyEntry | null = this.getLiveEntry(key);

      if (entry) {
        live.set(key, entry);
      }
    }

    return live;
  }

  // Simulates a Valkey restart / eviction that loses all ephemeral claim keys.
  public flushAll(): void {
    this.entries.clear();
  }

  private assertSameHashSlot(keys: Array<string>): void {
    if (keys.length <= 1) {
      return;
    }

    const firstTag: string | null = this.extractHashTag(keys[0]!);

    if (!firstTag) {
      throw new Error(
        `FakePostmortemAwarenessValkey: multi-key eval missing hash tag on key "${keys[0]}"`,
      );
    }

    for (const key of keys) {
      const tag: string | null = this.extractHashTag(key);

      if (tag !== firstTag) {
        throw new Error(
          `FakePostmortemAwarenessValkey: CROSSSLOT keys "${keys[0]}" and "${key}"`,
        );
      }
    }
  }

  private extractHashTag(key: string): string | null {
    const match: RegExpExecArray | null = HASH_TAG_PATTERN.exec(key);

    return match ? match[1]! : null;
  }

  private executeClaim(
    keys: Array<string>,
    argv: Array<string>,
  ): Array<number> {
    const socketId: string = argv[0]!;
    const ttlMs: number = Number(argv[1]!);
    const results: Array<number> = [];

    for (let index: number = 0; index < keys.length; index++) {
      const key: string = keys[index]!;
      const isLeaving: boolean = argv[2 + index] === "1";
      const existing: FakeAwarenessValkeyEntry | null = this.getLiveEntry(key);

      if (existing && existing.value !== socketId) {
        results.push(0);
      } else if (isLeaving) {
        if (existing && existing.value === socketId) {
          this.entries.delete(key);
        }

        results.push(1);
      } else {
        this.entries.set(key, {
          value: socketId,
          expiresAtMs: this.now() + ttlMs,
        });
        results.push(1);
      }
    }

    return results;
  }

  private executeRelease(keys: Array<string>, argv: Array<string>): number {
    const socketId: string = argv[0]!;
    let released: number = 0;

    for (const key of keys) {
      const existing: FakeAwarenessValkeyEntry | null = this.getLiveEntry(key);

      if (existing && existing.value === socketId) {
        this.entries.delete(key);
        released++;
      }
    }

    return released;
  }

  private executeRefresh(
    keys: Array<string>,
    argv: Array<string>,
  ): Array<number> {
    const ttlMs: number = Number(argv[0]!);
    const lost: Array<number> = [];

    for (let index: number = 0; index < keys.length; index++) {
      const key: string = keys[index]!;
      const expectedSocketId: string = argv[1 + index]!;
      const existing: FakeAwarenessValkeyEntry | null = this.getLiveEntry(key);

      if (existing && existing.value === expectedSocketId) {
        this.entries.set(key, {
          value: expectedSocketId,
          expiresAtMs: this.now() + ttlMs,
        });
      } else if (!existing) {
        this.entries.set(key, {
          value: expectedSocketId,
          expiresAtMs: this.now() + ttlMs,
        });
      } else {
        lost.push(index + 1);
      }
    }

    return lost;
  }
}
