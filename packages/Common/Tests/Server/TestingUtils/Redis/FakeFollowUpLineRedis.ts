/*
 * An in-memory stand-in for the ioredis client, for the commands a monitor's
 * status follow-up line uses (MonitorStatusChangeFollowUp): EXISTS, ZADD,
 * ZRANGE, ZREM, EXPIRE, MULTI ... EXEC, and a pipeline of EXISTS - which
 * lines of many records have something waiting (RecordStateChangeFollowUp
 * .findRecordsWithWaiting). And ZADD NX and ZRANGE WITHSCORES, which an
 * episode's "added" line uses (EpisodeMembersAddedPost). With Redis's own
 * semantics where the line depends on them: members ordered by score and
 * then by member, ZADD NX leaving a member's score as it was, a sorted set
 * left empty is deleted, and EXEC answers each command as [error, result],
 * in order.
 *
 * `failing` makes a command fail: inside a MULTI, EXEC then answers that
 * command with an error, as Valkey does for a command that fails as it
 * runs; on its own, the command throws (a broken connection). The
 * real-Valkey suite (MonitorStatusChangeFollowUpValkey.test.ts) checks the
 * line against a real server.
 */

export type FakeLineCommand =
  | "exists"
  | "zadd"
  | "zrange"
  | "zrem"
  | "expire"
  | "exec";

// ZADD's score and member, or NX - add it only if it is not there - then them.
export type ZaddArguments = [number, string] | ["NX", number, string];

export class FakeLineTransaction {
  private readonly commands: Array<() => Promise<unknown>> = [];

  public constructor(private readonly redis: FakeFollowUpLineRedis) {}

  public zadd(key: string, ...args: ZaddArguments): this {
    this.commands.push(() => {
      return this.redis.zadd(key, ...args);
    });
    return this;
  }

  public expire(key: string, seconds: number): this {
    this.commands.push(() => {
      return this.redis.expire(key, seconds);
    });
    return this;
  }

  public async exec(): Promise<Array<[Error | null, unknown]>> {
    this.redis.record("exec");

    const results: Array<[Error | null, unknown]> = [];

    for (const command of this.commands) {
      try {
        results.push([null, await command()]);
      } catch (error) {
        results.push([error as Error, null]);
      }
    }

    return results;
  }
}

/*
 * A pipeline: its commands sent together and each answered as [error,
 * result], in order. No MULTI, so no EXEC: only its commands are recorded.
 */
export class FakeLinePipeline {
  private readonly commands: Array<() => Promise<unknown>> = [];

  public constructor(private readonly redis: FakeFollowUpLineRedis) {}

  public exists(key: string): this {
    this.commands.push(() => {
      return this.redis.exists(key);
    });
    return this;
  }

  public async exec(): Promise<Array<[Error | null, unknown]>> {
    const results: Array<[Error | null, unknown]> = [];

    for (const command of this.commands) {
      try {
        results.push([null, await command()]);
      } catch (error) {
        results.push([error as Error, null]);
      }
    }

    return results;
  }
}

export default class FakeFollowUpLineRedis {
  // key -> member -> score
  public readonly sortedSets: Map<string, Map<string, number>> = new Map();

  // key -> seconds, as EXPIRE last set it
  public readonly expiries: Map<string, number> = new Map();

  // Every command run, in order (those inside a MULTI included).
  public readonly calls: Array<FakeLineCommand> = [];

  public readonly failing: Set<FakeLineCommand> = new Set();

  public record(command: FakeLineCommand): void {
    this.calls.push(command);

    if (this.failing.has(command)) {
      throw new Error(`${command} failed`);
    }
  }

  public async exists(key: string): Promise<number> {
    this.record("exists");
    return this.sortedSets.has(key) ? 1 : 0;
  }

  public async zadd(key: string, ...args: ZaddArguments): Promise<number> {
    this.record("zadd");

    const isOnlyNew: boolean = args[0] === "NX";
    const [score, member]: [number, string] = (
      isOnlyNew ? args.slice(1) : args
    ) as [number, string];

    const set: Map<string, number> =
      this.sortedSets.get(key) || new Map<string, number>();
    const isNew: boolean = !set.has(member);

    if (isNew || !isOnlyNew) {
      set.set(member, Number(score));
    }

    this.sortedSets.set(key, set);

    return isNew ? 1 : 0;
  }

  // WITHSCORES: each member, then its score as text, as Valkey answers.
  public async zrange(
    key: string,
    start: number,
    stop: number,
    withScores?: "WITHSCORES",
  ): Promise<Array<string>> {
    this.record("zrange");

    const ordered: Array<string> = this.members(key);
    const last: number = stop < 0 ? ordered.length + stop : stop;
    const range: Array<string> = ordered.slice(start, last + 1);

    if (withScores !== "WITHSCORES") {
      return range;
    }

    return range.flatMap((member: string): Array<string> => {
      return [member, String(this.sortedSets.get(key)?.get(member))];
    });
  }

  public async zrem(key: string, ...members: Array<string>): Promise<number> {
    this.record("zrem");

    const set: Map<string, number> | undefined = this.sortedSets.get(key);

    if (!set) {
      return 0;
    }

    let removed: number = 0;

    for (const member of members) {
      if (set.delete(member)) {
        removed++;
      }
    }

    if (set.size === 0) {
      this.sortedSets.delete(key);
      this.expiries.delete(key);
    }

    return removed;
  }

  public async expire(key: string, seconds: number): Promise<number> {
    this.record("expire");

    if (!this.sortedSets.has(key)) {
      return 0;
    }

    this.expiries.set(key, seconds);
    return 1;
  }

  public multi(): FakeLineTransaction {
    return new FakeLineTransaction(this);
  }

  public pipeline(): FakeLinePipeline {
    return new FakeLinePipeline(this);
  }

  // The members of a sorted set, ordered by score and then by member.
  public members(key: string): Array<string> {
    const set: Map<string, number> | undefined = this.sortedSets.get(key);

    if (!set) {
      return [];
    }

    return [...set.entries()]
      .sort((a: [string, number], b: [string, number]): number => {
        if (a[1] !== b[1]) {
          return a[1] - b[1];
        }

        if (a[0] === b[0]) {
          return 0;
        }

        return a[0] < b[0] ? -1 : 1;
      })
      .map((entry: [string, number]): string => {
        return entry[0];
      });
  }
}
