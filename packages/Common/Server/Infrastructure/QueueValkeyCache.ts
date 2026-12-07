import DatabaseNotConnectedException from "../../Types/Exception/DatabaseNotConnectedException";
import GlobalCache, {
  CacheSetOptions,
  DELETE_KEY_IF_VALUE_SCRIPT,
} from "./GlobalCache";
import JobDataRedis from "./JobDataRedis";
import Redis, { ClientType } from "./Redis";

/*
 * WHAT A JOB SHARES, KEPT WHERE THE JOB RUNS (#13051).
 *
 * An install can give its queues a Valkey of their own (VALKEY_QUEUE_HOST or
 * VALKEY_QUEUE_SENTINELS, Redis.isQueueValkeySeparate). There, while the
 * cache Valkey is down, the queue Valkey goes on running jobs, and a job
 * that keeps what its runs share in the cache can do nothing: OneUptime's
 * own health jobs skipped every run, as their lease (InstanceHealthLock)
 * and the time they last ran (OwnCheckRuns) were there.
 *
 * So these keep them in every Valkey they can use, the queue Valkey first
 * (getStoresQueueFirst): it is up whenever the queue runs a job. The cache
 * Valkey after it is for what runs outside the queues - the standby timer
 * that tells master admins (ServerAlertsStandby) runs because the queue
 * job does not, and a queue Valkey that is down is one reason. With the
 * queues on the cache Valkey there is one Valkey, read through GlobalCache
 * as before.
 *
 * The methods below are GlobalCache's, on the queue Valkey's own client
 * (JobDataRedis), which has the command timeout; the key is named as
 * GlobalCache names it.
 */

// One Valkey a job can keep a string in, and its name, for messages.
export interface ValkeyStringStore {
  name: string;
  isConnected: () => boolean;
  getString: (namespace: string, key: string) => Promise<string | null>;
  setString: (
    namespace: string,
    key: string,
    value: string,
    options: CacheSetOptions,
  ) => Promise<void>;
  setStringIfNotExists: (
    namespace: string,
    key: string,
    value: string,
    options: CacheSetOptions,
  ) => Promise<boolean>;
  deleteKeyIfValue: (
    namespace: string,
    key: string,
    value: string,
  ) => Promise<boolean>;
}

export default class QueueValkeyCache {
  /*
   * Where a job keeps what its runs share: the queue Valkey, then the
   * cache Valkey, while the queues have a Valkey of their own; the one
   * Valkey otherwise.
   */
  public static getStoresQueueFirst(): Array<ValkeyStringStore> {
    if (!JobDataRedis.isQueueValkeySeparate()) {
      return [this.getCacheStore("Valkey")];
    }

    return [this.getQueueStore(), this.getCacheStore("the cache Valkey")];
  }

  public static isConnected(): boolean {
    return JobDataRedis.isConnected();
  }

  public static async getString(
    namespace: string,
    key: string,
  ): Promise<string | null> {
    const value: string | null = await this.getConnectedClient().get(
      this.formatKey(namespace, key),
    );

    return value || null;
  }

  public static async setString(
    namespace: string,
    key: string,
    value: string,
    options: CacheSetOptions,
  ): Promise<void> {
    await this.getConnectedClient().set(
      this.formatKey(namespace, key),
      value,
      "EX",
      options.expiresInSeconds,
    );
  }

  // True only for the caller that created the key: GlobalCache.setStringIfNotExists.
  public static async setStringIfNotExists(
    namespace: string,
    key: string,
    value: string,
    options: CacheSetOptions,
  ): Promise<boolean> {
    const result: string | null = await this.getConnectedClient().set(
      this.formatKey(namespace, key),
      value,
      "EX",
      options.expiresInSeconds,
      "NX",
    );

    return result === "OK";
  }

  // Drops the key only while it holds `value`: GlobalCache.deleteKeyIfValue.
  public static async deleteKeyIfValue(
    namespace: string,
    key: string,
    value: string,
  ): Promise<boolean> {
    const result: unknown = await this.getConnectedClient().eval(
      DELETE_KEY_IF_VALUE_SCRIPT,
      1,
      this.formatKey(namespace, key),
      value,
    );

    return result === 1;
  }

  private static getConnectedClient(): ClientType {
    const client: ClientType | null = JobDataRedis.getConnectedClient();

    if (!client) {
      throw new DatabaseNotConnectedException(
        "OneUptime is not connected to the Valkey that holds its queues. It connects again by itself once that Valkey answers.",
      );
    }

    return client;
  }

  private static formatKey(namespace: string, key: string): string {
    return `${namespace}-${key}`;
  }

  private static getQueueStore(): ValkeyStringStore {
    return {
      name: "the queue Valkey",
      isConnected: (): boolean => {
        return QueueValkeyCache.isConnected();
      },
      getString: (namespace: string, key: string): Promise<string | null> => {
        return QueueValkeyCache.getString(namespace, key);
      },
      setString: (
        namespace: string,
        key: string,
        value: string,
        options: CacheSetOptions,
      ): Promise<void> => {
        return QueueValkeyCache.setString(namespace, key, value, options);
      },
      setStringIfNotExists: (
        namespace: string,
        key: string,
        value: string,
        options: CacheSetOptions,
      ): Promise<boolean> => {
        return QueueValkeyCache.setStringIfNotExists(
          namespace,
          key,
          value,
          options,
        );
      },
      deleteKeyIfValue: (
        namespace: string,
        key: string,
        value: string,
      ): Promise<boolean> => {
        return QueueValkeyCache.deleteKeyIfValue(namespace, key, value);
      },
    };
  }

  private static getCacheStore(name: string): ValkeyStringStore {
    return {
      name: name,
      isConnected: (): boolean => {
        return Redis.isConnected();
      },
      getString: (namespace: string, key: string): Promise<string | null> => {
        return GlobalCache.getString(namespace, key);
      },
      setString: (
        namespace: string,
        key: string,
        value: string,
        options: CacheSetOptions,
      ): Promise<void> => {
        return GlobalCache.setString(namespace, key, value, options);
      },
      setStringIfNotExists: (
        namespace: string,
        key: string,
        value: string,
        options: CacheSetOptions,
      ): Promise<boolean> => {
        return GlobalCache.setStringIfNotExists(namespace, key, value, options);
      },
      deleteKeyIfValue: (
        namespace: string,
        key: string,
        value: string,
      ): Promise<boolean> => {
        return GlobalCache.deleteKeyIfValue(namespace, key, value);
      },
    };
  }
}
