import { jest } from "@jest/globals";
import GlobalCache, {
  CacheSetOptions,
} from "../../../../../Server/Infrastructure/GlobalCache";

/*
 * GlobalCache, in memory, for the insight scan's schedule
 * (InsightScanSchedule): what Valkey does with the keys the scan writes -
 * SET NX with an expiry, compare-and-delete, get, set, delete - against a
 * clock the test moves. The real Valkey is exercised by
 * InsightScanScheduleValkey.test.ts.
 */
export default class InsightScanCacheFake {
  private readonly entries: Map<string, { value: string; expiresAt: number }> =
    new Map();

  // Every operation fails, as with Valkey unreachable.
  public isDown: boolean = false;

  public constructor(private readonly now: () => number) {}

  public install(): void {
    jest
      .spyOn(GlobalCache, "setStringIfNotExists")
      .mockImplementation(
        async (
          namespace: string,
          key: string,
          value: string,
          options?: CacheSetOptions,
        ): Promise<boolean> => {
          this.failIfDown();
          const name: string = `${namespace}-${key}`;

          if (this.read(name) !== null) {
            return false;
          }

          this.write(name, value, options);
          return true;
        },
      );

    jest
      .spyOn(GlobalCache, "deleteKeyIfValue")
      .mockImplementation(
        async (
          namespace: string,
          key: string,
          value: string,
        ): Promise<boolean> => {
          this.failIfDown();
          const name: string = `${namespace}-${key}`;

          if (this.read(name) !== value) {
            return false;
          }

          this.entries.delete(name);
          return true;
        },
      );

    jest
      .spyOn(GlobalCache, "getString")
      .mockImplementation(
        async (namespace: string, key: string): Promise<string | null> => {
          this.failIfDown();
          return this.read(`${namespace}-${key}`);
        },
      );

    jest
      .spyOn(GlobalCache, "setString")
      .mockImplementation(
        async (
          namespace: string,
          key: string,
          value: string,
          options?: CacheSetOptions,
        ): Promise<void> => {
          this.failIfDown();
          this.write(`${namespace}-${key}`, value, options);
        },
      );

    jest
      .spyOn(GlobalCache, "deleteKey")
      .mockImplementation(
        async (namespace: string, key: string): Promise<void> => {
          this.failIfDown();
          this.entries.delete(`${namespace}-${key}`);
        },
      );
  }

  // The live value of a key, by its full name (`<namespace>-<key>`).
  public read(name: string): string | null {
    const entry: { value: string; expiresAt: number } | undefined =
      this.entries.get(name);

    if (!entry) {
      return null;
    }

    if (entry.expiresAt <= this.now()) {
      this.entries.delete(name);
      return null;
    }

    return entry.value;
  }

  // The live keys whose full names start with `prefix`.
  public keysStartingWith(prefix: string): Array<string> {
    return Array.from(this.entries.keys()).filter((name: string): boolean => {
      return name.startsWith(prefix) && this.read(name) !== null;
    });
  }

  public clear(): void {
    this.entries.clear();
  }

  private write(name: string, value: string, options?: CacheSetOptions): void {
    const seconds: number = options?.expiresInSeconds ?? 30 * 24 * 60 * 60;

    this.entries.set(name, {
      value: value,
      expiresAt: this.now() + seconds * 1000,
    });
  }

  private failIfDown(): void {
    if (this.isDown) {
      throw new Error("Cache is not connected");
    }
  }
}
