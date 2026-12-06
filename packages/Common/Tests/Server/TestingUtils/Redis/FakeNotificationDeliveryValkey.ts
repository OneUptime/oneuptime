/*
 * An in-memory stand-in for the ioredis client, for the commands
 * NotificationDeliveryLedger counts and reads every project's notifications
 * with (#12948): HINCRBY, EXPIRE, ZADD and ZREMRANGEBYSCORE in a MULTI ...
 * EXEC, and HGETALL and ZCOUNT in a pipeline. Each does what Valkey does
 * with it - HINCRBY answers the new count, HGETALL every field as text
 * ({} for no key), ZCOUNT and ZREMRANGEBYSCORE take "-inf" and "+inf" - and
 * EXEC answers each command as [error, result], in order.
 *
 * Every key, field and member written is kept, so a suite can check that
 * none holds a phone number, an address or a name; and the TTL each key was
 * given. `failNextExec` rejects the next EXEC, as a dropped connection does.
 */

function readBound(raw: number | string): number {
  if (typeof raw === "number") {
    return raw;
  }

  if (raw === "-inf") {
    return -Infinity;
  }

  if (raw === "+inf" || raw === "inf") {
    return Infinity;
  }

  const value: number = Number(raw);

  if (Number.isNaN(value)) {
    throw new Error(`ERR min or max is not a float: ${raw}`);
  }

  return value;
}

export class FakeNotificationDeliveryCommands {
  private readonly commands: Array<() => unknown> = [];

  public constructor(private readonly valkey: FakeNotificationDeliveryValkey) {}

  public hincrby(key: string, field: string, by: number): this {
    this.commands.push((): unknown => {
      return this.valkey.runHincrby(key, field, by);
    });

    return this;
  }

  public expire(key: string, seconds: number): this {
    this.commands.push((): unknown => {
      return this.valkey.runExpire(key, seconds);
    });

    return this;
  }

  public zadd(key: string, score: number, member: string): this {
    this.commands.push((): unknown => {
      return this.valkey.runZadd(key, score, member);
    });

    return this;
  }

  public zremrangebyscore(
    key: string,
    min: number | string,
    max: number | string,
  ): this {
    this.commands.push((): unknown => {
      return this.valkey.runZremrangebyscore(key, min, max);
    });

    return this;
  }

  public hgetall(key: string): this {
    this.commands.push((): unknown => {
      return this.valkey.runHgetall(key);
    });

    return this;
  }

  public zcount(key: string, min: number | string, max: number | string): this {
    this.commands.push((): unknown => {
      return this.valkey.runZcount(key, min, max);
    });

    return this;
  }

  public async exec(): Promise<Array<[Error | null, unknown]> | null> {
    this.valkey.execs += 1;

    if (this.valkey.failNextExec) {
      this.valkey.failNextExec = false;
      throw new Error("Connection is closed.");
    }

    return this.commands.map((run: () => unknown): [Error | null, unknown] => {
      return [null, run()];
    });
  }
}

export default class FakeNotificationDeliveryValkey {
  public readonly hashes: Map<string, Map<string, number>> = new Map();
  public readonly sortedSets: Map<string, Map<string, number>> = new Map();
  // Each key's TTL, in seconds, as EXPIRE last set it.
  public readonly ttls: Map<string, number> = new Map();
  public failNextExec: boolean = false;
  // How many MULTIs and pipelines were sent: round trips.
  public execs: number = 0;

  public multi(): FakeNotificationDeliveryCommands {
    return new FakeNotificationDeliveryCommands(this);
  }

  public pipeline(): FakeNotificationDeliveryCommands {
    return new FakeNotificationDeliveryCommands(this);
  }

  // Every key there is, and every field and member each holds.
  public getEveryKeyAndField(): Array<string> {
    const written: Array<string> = [];

    for (const [key, hash] of this.hashes) {
      written.push(key, ...hash.keys());
    }

    for (const [key, members] of this.sortedSets) {
      written.push(key, ...members.keys());
    }

    return written;
  }

  // Writes a hash's field as HINCRBY would, for a suite to start from.
  public setField(key: string, field: string, count: number): void {
    const hash: Map<string, number> =
      this.hashes.get(key) || new Map<string, number>();

    hash.set(field, count);
    this.hashes.set(key, hash);
  }

  public runHincrby(key: string, field: string, by: number): number {
    const hash: Map<string, number> =
      this.hashes.get(key) || new Map<string, number>();
    const count: number = (hash.get(field) || 0) + by;

    hash.set(field, count);
    this.hashes.set(key, hash);

    return count;
  }

  public runExpire(key: string, seconds: number): number {
    if (!this.hashes.has(key) && !this.sortedSets.has(key)) {
      return 0;
    }

    this.ttls.set(key, seconds);

    return 1;
  }

  public runZadd(key: string, score: number, member: string): number {
    const members: Map<string, number> =
      this.sortedSets.get(key) || new Map<string, number>();
    const isNew: boolean = !members.has(member);

    members.set(member, score);
    this.sortedSets.set(key, members);

    return isNew ? 1 : 0;
  }

  public runZremrangebyscore(
    key: string,
    min: number | string,
    max: number | string,
  ): number {
    const members: Map<string, number> | undefined = this.sortedSets.get(key);

    if (!members) {
      return 0;
    }

    const from: number = readBound(min);
    const to: number = readBound(max);
    let removed: number = 0;

    for (const [member, score] of Array.from(members.entries())) {
      if (score >= from && score <= to) {
        members.delete(member);
        removed += 1;
      }
    }

    if (members.size === 0) {
      this.sortedSets.delete(key);
    }

    return removed;
  }

  public runHgetall(key: string): Record<string, string> {
    const answer: Record<string, string> = {};

    for (const [field, count] of this.hashes.get(key) ||
      new Map<string, number>()) {
      answer[field] = String(count);
    }

    return answer;
  }

  public runZcount(
    key: string,
    min: number | string,
    max: number | string,
  ): number {
    const from: number = readBound(min);
    const to: number = readBound(max);
    let count: number = 0;

    for (const score of (
      this.sortedSets.get(key) || new Map<string, number>()
    ).values()) {
      if (score >= from && score <= to) {
        count += 1;
      }
    }

    return count;
  }
}
