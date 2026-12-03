import Redis, { ClientType } from "../../Infrastructure/Redis";
import ObjectID from "../../../Types/ObjectID";
import {
  MIN_MINUTES_COUNTED,
  MINUTES_COUNTED,
} from "../../../Types/Probe/ProbeDevicePollCapacity";
import logger from "../Logger";

/*
 * HOW MANY NETWORK DEVICES A PROBE POLLS A MINUTE (OneUptime issue #11880).
 *
 * What a behind probe's page says to set (ProbeDevicePollCapacity) turns
 * on how many devices the probe gets through a minute. Every copy of a
 * probe claims its devices on POST /probe/network-device/list, and a behind
 * probe claims only as many as it has room to poll, as the polls it is
 * running end: the devices it claims a minute are the devices it polls a
 * minute.
 *
 * So each claim adds its devices to the probe's count for the minute it was
 * made, in Valkey - one key a minute a probe, kept for
 * PROBE_DEVICE_POLL_RATE_TTL_SECONDS - and the copies of a probe add to the
 * same count. The rate is read over the whole minutes since the probe fell
 * behind, the last MINUTES_COUNTED at most: the minute it fell behind in,
 * and the one still running, are part minutes. Minutes before the first one
 * with a claim are not counted (the probe had not started, or OneUptime had
 * not started counting); a minute without one after it is a minute the
 * probe polled nothing in.
 *
 * Counting never holds the probe's claim up and never fails it: without
 * Valkey nothing is counted, and the page says what it always did.
 */

const KEY_PREFIX: string = "probe-device-polls-claimed:";

// The minutes read, twice over.
export const PROBE_DEVICE_POLL_RATE_TTL_SECONDS: number =
  MINUTES_COUNTED * 2 * 60;

const MINUTE_IN_MS: number = 60 * 1000;

export default class ProbeDevicePollRate {
  public static getMinute(at: Date): number {
    return Math.floor(at.getTime() / MINUTE_IN_MS);
  }

  public static getKey(probeId: ObjectID | string, minute: number): string {
    return `${KEY_PREFIX}${probeId.toString()}:${minute}`;
  }

  // Adds `count` claimed devices to the probe's minute. Never throws.
  public static async recordClaimed(data: {
    probeId: ObjectID;
    count: number;
    at: Date;
  }): Promise<void> {
    const count: number = Math.floor(data.count);

    if (!Number.isFinite(count) || count <= 0) {
      return;
    }

    try {
      const client: ClientType | null = Redis.getClient();

      if (!client || !Redis.isConnected()) {
        return;
      }

      const key: string = ProbeDevicePollRate.getKey(
        data.probeId,
        ProbeDevicePollRate.getMinute(data.at),
      );

      await client
        .multi()
        .incrby(key, count)
        .expire(key, PROBE_DEVICE_POLL_RATE_TTL_SECONDS)
        .exec();
    } catch (err) {
      logger.debug(
        `Could not count the network devices probe ${data.probeId.toString()} claimed: ${err}`,
      );
    }
  }

  /*
   * The devices the probe polled a minute, over the whole minutes since
   * `since` - the last MINUTES_COUNTED at most. Null when fewer than
   * MIN_MINUTES_COUNTED were counted, or Valkey could not say. Never throws.
   */
  public static async getPollsPerMinute(data: {
    probeId: ObjectID;
    since: Date;
    now: Date;
  }): Promise<number | null> {
    const currentMinute: number = ProbeDevicePollRate.getMinute(data.now);
    const lastMinute: number = currentMinute - 1;
    const firstMinute: number = Math.max(
      ProbeDevicePollRate.getMinute(data.since) + 1,
      currentMinute - MINUTES_COUNTED,
    );

    if (lastMinute - firstMinute + 1 < MIN_MINUTES_COUNTED) {
      return null;
    }

    try {
      const client: ClientType | null = Redis.getClient();

      if (!client || !Redis.isConnected()) {
        return null;
      }

      const keys: Array<string> = [];

      for (let minute: number = firstMinute; minute <= lastMinute; minute++) {
        keys.push(ProbeDevicePollRate.getKey(data.probeId, minute));
      }

      const values: Array<string | null> = await client.mget(keys);

      const counts: Array<number> = keys.map(
        (_key: string, index: number): number => {
          const count: number = Number(values[index]);
          return Number.isFinite(count) && count > 0 ? count : 0;
        },
      );

      const firstCounted: number = counts.findIndex((count: number) => {
        return count > 0;
      });

      if (firstCounted === -1) {
        return null;
      }

      const counted: Array<number> = counts.slice(firstCounted);

      if (counted.length < MIN_MINUTES_COUNTED) {
        return null;
      }

      const total: number = counted.reduce((sum: number, count: number) => {
        return sum + count;
      }, 0);

      return total / counted.length;
    } catch (err) {
      logger.debug(
        `Could not read how many network devices probe ${data.probeId.toString()} polls a minute: ${err}`,
      );
      return null;
    }
  }
}
