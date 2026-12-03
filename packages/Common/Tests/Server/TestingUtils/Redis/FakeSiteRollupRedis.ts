/*
 * An in-memory stand-in for the ioredis client, for the commands the network
 * site rollup queue uses (NetworkSiteRollupQueue): SADD, SUNIONSTORE, DEL,
 * SMEMBERS, EXPIRE, and MULTI ... EXEC. With Redis's own semantics where the
 * queue depends on them: a set left empty is gone (SUNIONSTORE of nothing
 * deletes its destination), EXPIRE of a key that is not there does nothing,
 * and EXEC runs its commands in order, with nothing in between, answering
 * each as [error, result].
 *
 * `failing` makes a command fail: inside a MULTI, EXEC then answers that
 * command with an error, as Valkey does for a command that fails as it runs;
 * on its own, the command throws (a broken connection). The real-Valkey
 * suite (NetworkSiteRollupQueueValkey.test.ts) checks the queue against a
 * real server.
 */

export type FakeSiteRollupCommand =
  | "sadd"
  | "sunionstore"
  | "del"
  | "smembers"
  | "expire"
  | "exec";

export class FakeSiteRollupTransaction {
  private readonly commands: Array<() => unknown> = [];

  public constructor(private readonly redis: FakeSiteRollupRedis) {}

  public sadd(key: string, ...members: Array<string>): this {
    this.commands.push(() => {
      return this.redis.runSadd(key, members);
    });
    return this;
  }

  public sunionstore(destination: string, ...keys: Array<string>): this {
    this.commands.push(() => {
      return this.redis.runSunionstore(destination, keys);
    });
    return this;
  }

  public del(...keys: Array<string>): this {
    this.commands.push(() => {
      return this.redis.runDel(keys);
    });
    return this;
  }

  public smembers(key: string): this {
    this.commands.push(() => {
      return this.redis.runSmembers(key);
    });
    return this;
  }

  public expire(key: string, seconds: number): this {
    this.commands.push(() => {
      return this.redis.runExpire(key, seconds);
    });
    return this;
  }

  // Runs every command at once, with nothing in between, as EXEC does.
  public async exec(): Promise<Array<[Error | null, unknown]>> {
    this.redis.record("exec");

    const results: Array<[Error | null, unknown]> = [];

    for (const command of this.commands) {
      try {
        results.push([null, command()]);
      } catch (error) {
        results.push([error as Error, null]);
      }
    }

    return results;
  }
}

export default class FakeSiteRollupRedis {
  // key -> members
  public readonly sets: Map<string, Set<string>> = new Map();

  // key -> seconds, as EXPIRE last set it
  public readonly expiries: Map<string, number> = new Map();

  // Every command run, in order (those inside a MULTI included).
  public readonly calls: Array<FakeSiteRollupCommand> = [];

  public readonly failing: Set<FakeSiteRollupCommand> = new Set();

  public record(command: FakeSiteRollupCommand): void {
    this.calls.push(command);

    if (this.failing.has(command)) {
      throw new Error(`${command} failed`);
    }
  }

  public multi(): FakeSiteRollupTransaction {
    return new FakeSiteRollupTransaction(this);
  }

  public async sadd(key: string, ...members: Array<string>): Promise<number> {
    return this.runSadd(key, members);
  }

  public async smembers(key: string): Promise<Array<string>> {
    return this.runSmembers(key);
  }

  public async del(...keys: Array<string>): Promise<number> {
    return this.runDel(keys);
  }

  // A set's members, sorted, or none.
  public members(key: string): Array<string> {
    return [...(this.sets.get(key) || new Set<string>())].sort();
  }

  public runSadd(key: string, members: Array<string>): number {
    this.record("sadd");

    const set: Set<string> = this.sets.get(key) || new Set<string>();
    const sizeBefore: number = set.size;

    for (const member of members) {
      set.add(member);
    }

    this.sets.set(key, set);

    return set.size - sizeBefore;
  }

  public runSunionstore(destination: string, keys: Array<string>): number {
    this.record("sunionstore");

    const union: Set<string> = new Set<string>();

    for (const key of keys) {
      for (const member of this.sets.get(key) || []) {
        union.add(member);
      }
    }

    // A stored set replaces the destination, its expiry with it.
    this.sets.delete(destination);
    this.expiries.delete(destination);

    if (union.size > 0) {
      this.sets.set(destination, union);
    }

    return union.size;
  }

  public runDel(keys: Array<string>): number {
    this.record("del");

    let deleted: number = 0;

    for (const key of keys) {
      if (this.sets.delete(key)) {
        deleted++;
      }

      this.expiries.delete(key);
    }

    return deleted;
  }

  public runSmembers(key: string): Array<string> {
    this.record("smembers");

    return [...(this.sets.get(key) || new Set<string>())];
  }

  public runExpire(key: string, seconds: number): number {
    this.record("expire");

    if (!this.sets.has(key)) {
      return 0;
    }

    this.expiries.set(key, seconds);
    return 1;
  }
}
