// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import { describe, expect, it } from "@jest/globals";
import { spawnSync, SpawnSyncReturns } from "node:child_process";
import IPv4 from "Common/Types/IP/IPv4";
import PingMonitor, {
  DeviceReachabilityCheck,
} from "../../../Utils/Monitors/MonitorTypes/PingMonitor";
import NetworkDeviceBatchPing, {
  EchoRoundTripTimes,
} from "../../../Utils/NetworkDevice/NetworkDeviceBatchPing";

/*
 * The devices of one turn, pinged from the real fping (OneUptime issue
 * #12650), held to what the real ping says of the same addresses.
 *
 * NetworkDeviceBatchPing.test.ts pins what the probe asks fping and how it
 * reads the answer, with a script in fping's place. This suite asks the
 * real fping: loopback addresses, which answer, and one address from each
 * TEST-NET range (RFC 5737), which nothing routes, so nothing answers. The
 * reachability check must call the same devices reachable through fping as
 * through ping.
 *
 * It runs where both can send echoes: Linux with fping and ping installed,
 * as in the probe image. Elsewhere - a machine or a CI runner without
 * fping - it is skipped, and its title says why.
 */

const ANSWERING: Array<string> = ["127.0.0.1", "127.0.0.2", "127.1.2.3"];
const SILENT: Array<string> = ["192.0.2.1", "198.51.100.1", "203.0.113.1"];
// A second's wait: what a silent address costs this suite.
const REPLY_WAIT_IN_MS: number = 1000;

function getUnavailableReason(): string | null {
  if (process.platform !== "linux") {
    return `it runs on Linux, and this is ${process.platform}`;
  }

  const fping: SpawnSyncReturns<string> = spawnSync(
    "fping",
    ["-4", "-C", "1", "-t", "500", "-q", "127.0.0.1"],
    { encoding: "utf8", timeout: 10_000 },
  );

  if (fping.error) {
    return `fping could not run: ${fping.error.message}`;
  }

  if (fping.status !== 0) {
    return `fping cannot ping here (exit ${fping.status}): ${fping.stderr.trim()}`;
  }

  const ping: SpawnSyncReturns<string> = spawnSync(
    "ping",
    ["-n", "-c", "1", "-W", "1", "127.0.0.1"],
    { encoding: "utf8", timeout: 10_000 },
  );

  if (ping.error) {
    return `ping could not run: ${ping.error.message}`;
  }

  if (ping.status !== 0) {
    return `ping cannot ping here (exit ${ping.status}): ${ping.stderr.trim()}`;
  }

  return null;
}

const UNAVAILABLE_REASON: string | null = getUnavailableReason();

const describeWithFping: typeof describe.skip =
  UNAVAILABLE_REASON === null ? describe : describe.skip;

describeWithFping(
  UNAVAILABLE_REASON === null
    ? "the devices of one turn, pinged from the real fping"
    : `the devices of one turn, pinged from the real fping (skipped: ${UNAVAILABLE_REASON})`,
  () => {
    it("answers every echo of an answering address with its round-trip time, and none of a silent one", async () => {
      const addresses: Array<string> = [...ANSWERING, ...SILENT];

      const answers: Array<EchoRoundTripTimes | null> = await Promise.all(
        addresses.map((address: string) => {
          return NetworkDeviceBatchPing.ping({
            address,
            echoes: 2,
            replyWaitInMs: REPLY_WAIT_IN_MS,
          });
        }),
      );

      answers
        .slice(0, ANSWERING.length)
        .forEach((answer: EchoRoundTripTimes | null) => {
          expect(answer).toHaveLength(2);
          for (const time of answer!) {
            expect(typeof time).toBe("number");
            expect(time!).toBeGreaterThanOrEqual(0);
            expect(time!).toBeLessThan(REPLY_WAIT_IN_MS);
          }
        });
      expect(answers.slice(ANSWERING.length)).toEqual(
        SILENT.map(() => {
          return [null, null];
        }),
      );
    }, 20_000);

    it("the reachability check calls the same devices reachable through fping as through ping alone", async () => {
      const addresses: Array<string> = [
        ANSWERING[0]!,
        SILENT[0]!,
        ANSWERING[1]!,
        SILENT[1]!,
      ];
      const checkAll: () => Promise<Array<DeviceReachabilityCheck>> = () => {
        return Promise.all(
          addresses.map((address: string) => {
            return PingMonitor.checkReachability({
              host: new IPv4(address),
              timeoutMs: REPLY_WAIT_IN_MS,
            });
          }),
        );
      };

      // Together: fping, then ping for the two that answered neither echo.
      const together: Array<DeviceReachabilityCheck> = await checkAll();

      // One at a time: ping alone, as for a device alone in its turn.
      const alone: Array<DeviceReachabilityCheck> = [];
      for (const address of addresses) {
        alone.push(
          await PingMonitor.checkReachability({
            host: new IPv4(address),
            timeoutMs: REPLY_WAIT_IN_MS,
          }),
        );
      }

      expect(
        together.map((check: DeviceReachabilityCheck) => {
          return check.isOnline;
        }),
      ).toEqual([true, false, true, false]);
      expect(
        alone.map((check: DeviceReachabilityCheck) => {
          return check.isOnline;
        }),
      ).toEqual([true, false, true, false]);

      for (const index of [0, 2]) {
        expect(together[index]!.packetLossPercent).toBe(0);
        expect(together[index]!.failureCause).toBe("");
        expect(together[index]!.avgRttMs).not.toBeNull();
      }

      // The silent ones' causes come from ping, either way.
      expect(together[1]!.failureCause).toBe(alone[1]!.failureCause);
      expect(together[3]!.failureCause).toBe(alone[3]!.failureCause);
    }, 60_000);
  },
);
