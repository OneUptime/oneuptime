import DiscoveryPing from "../../../Utils/Discovery/DiscoveryPing";
import { describe, expect, it } from "@jest/globals";
import { spawnSync, SpawnSyncReturns } from "node:child_process";

/*
 * DiscoveryPing.probeMany with the real fping, held to the answers of the
 * per-address ping it stands in for (OneUptime issue #12314).
 *
 * DiscoveryPing.test.ts pins what probeMany asks fping and how it reads the
 * reply, with a script in fping's place. This suite asks the real fping and
 * the real ping about the same addresses: loopback addresses, which answer,
 * and one address from each TEST-NET range (RFC 5737), which nothing routes,
 * so nothing answers. Both must find the same ones.
 *
 * It runs where both can send echoes: Linux with fping and ping installed,
 * as in the probe image. Elsewhere it is skipped, and its title says why.
 */

const ANSWERING: Array<string> = [
  "127.0.0.1",
  "127.0.0.2",
  "127.0.0.53",
  "127.1.2.3",
];

const SILENT: Array<string> = ["192.0.2.1", "198.51.100.1", "203.0.113.1"];

function getUnavailableReason(): string | null {
  if (process.platform !== "linux") {
    return `it runs on Linux, and this is ${process.platform}`;
  }

  const fping: SpawnSyncReturns<string> = spawnSync(
    "fping",
    ["-a", "-q", "-r", "0", "-t", "500", "127.0.0.1"],
    { encoding: "utf8", timeout: 10_000 },
  );

  if (fping.error) {
    return `fping could not run: ${fping.error.message}`;
  }

  if (fping.status !== 0 || fping.stdout.trim() !== "127.0.0.1") {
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
    ? "DiscoveryPing.probeMany with the real fping"
    : `DiscoveryPing.probeMany with the real fping (skipped: ${UNAVAILABLE_REASON})`,
  () => {
    it("finds the same addresses as pinging each one", async () => {
      // Answering and silent addresses taking turns, as on a real range.
      const hosts: Array<string> = [
        ANSWERING[0]!,
        SILENT[0]!,
        ANSWERING[1]!,
        SILENT[1]!,
        ANSWERING[2]!,
        SILENT[2]!,
        ANSWERING[3]!,
      ];

      const [answeredInBatch, answeredEach]: [
        Set<string> | null,
        Array<boolean>,
      ] = await Promise.all([
        DiscoveryPing.probeMany({ hosts: hosts, intervalInMs: 10 }),
        Promise.all(
          hosts.map(async (host: string): Promise<boolean> => {
            return await DiscoveryPing.probe(host);
          }),
        ),
      ]);

      const answeredToPing: Set<string> = new Set<string>(
        hosts.filter((_host: string, index: number): boolean => {
          return answeredEach[index]!;
        }),
      );

      expect(answeredInBatch).toEqual(answeredToPing);
      expect(answeredToPing).toEqual(new Set<string>(ANSWERING));
    }, 30_000);

    it("gives a silent address the two seconds ping gave it", async () => {
      /*
       * Two echoes a second apart: one echo alone would be done in about a
       * second. fping is stopped at its deadline after about four.
       */
      const startedAt: number = Date.now();

      await expect(
        DiscoveryPing.probeMany({ hosts: SILENT, intervalInMs: 10 }),
      ).resolves.toEqual(new Set<string>());

      const tookInMs: number = Date.now() - startedAt;

      expect(tookInMs).toBeGreaterThanOrEqual(1900);
      expect(tookInMs).toBeLessThan(5000);
    }, 30_000);
  },
);
