import { readPage } from "./DocsContentSupport";
import { NETWORK_DEVICE_PAGE } from "./NetworkDocsLabels";
import { getThreadpoolSize } from "Common/Server/Utils/Monitor/DnsResolutionCache";
import {
  SOURCE_MATCH_DNS_BUDGET_MS,
  SOURCE_MATCH_DNS_FAILURE_TTL_MS,
  SOURCE_MATCH_DNS_TTL_MS,
} from "Common/Server/Utils/Monitor/NetworkDeviceHydrationUtil";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * WHAT THE NETWORK DEVICES PAGE SAYS OF DNS-NAMED DEVICES, AGAINST THE CODE
 * (OneUptime issues #11557, #11558, #11559).
 *
 * The English page says how a device added by its DNS name is matched to
 * its traps (two lookups at a time, an answer kept five minutes, a name
 * with no answer asked again after thirty seconds, a trap waiting at most
 * five seconds), that its SNMPv3 user is handed the address its name
 * resolves to (the probe trying at most 64 users of one name per trap), and
 * that the probe's SNMP Traps card names each refusal's devices for those
 * who may read them. Each number is read from the code that keeps it, so a
 * change to one fails here until the page says it too.
 */

const PAGE: string = readPage("en", NETWORK_DEVICE_PAGE);

const WORDS_FOR: Record<number, string> = {
  2: "two",
  5: "five",
  30: "thirty",
};

// The probe's bound on users tried per trap, read from its source.
function probeCandidatesPerTrap(): number {
  const source: string = fs.readFileSync(
    path.resolve(
      __dirname,
      "../../../../Probe/Utils/Snmp/V3/SnmpV3UserTable.ts",
    ),
    "utf8",
  );
  const match: RegExpMatchArray | null = source.match(
    /export const MAX_CANDIDATES_PER_MESSAGE: number = (\d+);/,
  );

  expect(match).not.toBeNull();
  return Number(match![1]);
}

describe("the Network Devices page, on devices added by their DNS names", () => {
  test("their names are looked up two at a time: half of the default threadpool", () => {
    const atOnce: number = Math.max(
      1,
      Math.floor(getThreadpoolSize(undefined) / 2),
    );

    expect(PAGE).toContain(
      `It looks up a probe's names ${WORDS_FOR[atOnce]} at a time, so the rest of the server never waits for them.`,
    );
  });

  test("an answer is kept five minutes, a name that gets no answer is asked again after thirty seconds, and a trap waits at most five seconds", () => {
    expect(PAGE).toContain(
      `Each answer is kept for ${WORDS_FOR[SOURCE_MATCH_DNS_TTL_MS / 60000]} minutes and then looked up again in the background while it still counts, and a name that gets no answer is asked again after ${WORDS_FOR[SOURCE_MATCH_DNS_FAILURE_TTL_MS / 1000]} seconds.`,
    );
    expect(PAGE).toContain(
      `A trap waits at most ${WORDS_FOR[SOURCE_MATCH_DNS_BUDGET_MS / 1000]} seconds for the names not answered yet`,
    );
  });

  test("a DNS-named device's user is handed the address its name resolves to, looked up again every five minutes, and the probe tries at most 64 users of a name", () => {
    expect(PAGE).toContain(
      `then the others, at most ${probeCandidatesPerTrap()} users of one name per trap.`,
    );
    expect(PAGE).toContain(
      `A device added by its DNS name brings the address its name resolves to, looked up again every ${WORDS_FOR[SOURCE_MATCH_DNS_TTL_MS / 60000]} minutes`,
    );
  });

  test("the probe's SNMP Traps card names each refusal's devices, for those who may read them", () => {
    expect(PAGE).toContain(
      "each with the devices it came from, linked to their pages, and what to change. It names only the devices you may read",
    );
  });

  test("trap matching's steps name the DNS name too", () => {
    expect(PAGE).toContain(
      "is the trap's source IP address, or whose DNS name resolves to it.",
    );
  });
});
