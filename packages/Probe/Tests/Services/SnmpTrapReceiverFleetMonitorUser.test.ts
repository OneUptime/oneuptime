// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.com";
process.env["PROBE_KEY"] = "test-probe-key";

import {
  SnmpTrapListenerHarness,
  startSnmpTrapListenerHarness,
} from "../TestingUtils/SnmpTrapListenerHarness";
import SnmpV3UserTable, {
  MAX_CANDIDATES_PER_MESSAGE,
  UsmUser,
} from "../../Utils/Snmp/V3/SnmpV3UserTable";
import {
  FLEET_ACME_EDGE_SWITCH,
  FLEET_DEVICES,
  FLEET_GLOBEX_FIREWALL,
  FLEET_SHARED_ADDRESS,
  RECORDED_FLEET_TRAPS,
  RecordedFleetTrap,
  fleetMonitorUsers,
} from "Common/Tests/Helpers/Snmp/FleetMonitorSnmpV3Traps";
import SnmpTrap from "Common/Types/Monitor/SnmpMonitor/SnmpTrap";
import {
  SnmpTrapReceiverUser,
  SnmpTrapRefusal,
} from "Common/Types/Probe/SnmpTrapReceiver";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import dgram from "dgram";

/*
 * A DNS-NAMED DEVICE'S SNMPv3 USER, TRIED FIRST (OneUptime issue #11559).
 *
 * Seventy-one users named `monitor` on one global probe: Acme's fleet-wide
 * user with a passphrase per site (seventy sites), and Globex's own. The
 * probe tries the users at a trap's source address first, then the rest in
 * the order OneUptime handed them, at most 64 (MAX_CANDIDATES_PER_MESSAGE).
 * Site 70's edge switch was added by its DNS name, which resolves to the
 * address it sends from, 127.0.11.70 - the address Globex typed in for its
 * firewall.
 *
 * Two traps Net-SNMP 5.9.4's snmptrap sent from that address
 * (Common/Tests/Helpers/Snmp/FleetMonitorSnmpV3Traps), replayed from it into
 * the receiver a probe runs: handed the users as OneUptime now hands them -
 * the edge switch's with the address its name resolves to - each is taken
 * as its own sender's, and only its sender's. Handed them as before, with no
 * address for the edge switch's user, its linkDown is refused as a wrong
 * digest: its user is the seventieth of the rest, never tried.
 */

jest.setTimeout(60000);

const harnesses: Array<SnmpTrapListenerHarness> = [];

afterEach(async () => {
  for (const harness of harnesses.splice(0)) {
    await harness.stop();
  }
});

// A datagram sent from the address the device sent it from.
function sendFrom(data: {
  source: string;
  port: number;
  datagram: Buffer;
}): Promise<void> {
  return new Promise((resolve: () => void, reject: (err: Error) => void) => {
    const socket: dgram.Socket = dgram.createSocket("udp4");

    socket.once("error", (err: Error) => {
      socket.close();
      reject(err);
    });

    socket.bind(0, data.source, () => {
      socket.send(
        data.datagram,
        data.port,
        "127.0.0.1",
        (err: Error | null) => {
          socket.close();

          if (err) {
            reject(err);
            return;
          }

          resolve();
        },
      );
    });
  });
}

async function replayed(
  users: Array<SnmpTrapReceiverUser>,
  recorded: Array<RecordedFleetTrap>,
): Promise<SnmpTrapListenerHarness> {
  const harness: SnmpTrapListenerHarness = await startSnmpTrapListenerHarness({
    users: users,
  });
  harnesses.push(harness);

  for (const trap of recorded) {
    await sendFrom({
      source: trap.source,
      port: harness.port,
      datagram: Buffer.from(trap.datagram, "hex"),
    });
  }

  // Until each is forwarded or refused.
  for (let attempt: number = 0; attempt < 100; attempt++) {
    const refused: number = harness.listener
      .getReport()
      .refusals.reduce((total: number, refusal: SnmpTrapRefusal) => {
        return total + refusal.count;
      }, 0);

    if (harness.forwarded.length + refused >= recorded.length) {
      break;
    }

    await harness.settle(20);
  }

  return harness;
}

function signersOf(harness: SnmpTrapListenerHarness): Array<unknown> {
  return harness.forwarded.map((trap: SnmpTrap) => {
    return {
      from: trap.sourceIpAddress,
      trapOid: trap.trapOid,
      user: trap.securityName,
      projectIds: trap.signedBy?.projectIds,
      deviceIds: trap.signedBy?.deviceIds,
    };
  });
}

const EDGE_LINK_DOWN: RecordedFleetTrap = RECORDED_FLEET_TRAPS[0]!;
const GLOBEX_LINK_UP: RecordedFleetTrap = RECORDED_FLEET_TRAPS[1]!;

describe("seventy-one users named monitor, and two traps Net-SNMP sent from one address", () => {
  test("more users of the name than the probe tries for one trap", () => {
    expect(fleetMonitorUsers({ withResolvedAddresses: true })).toHaveLength(
      FLEET_DEVICES.length,
    );
    expect(FLEET_DEVICES.length).toBeGreaterThan(MAX_CANDIDATES_PER_MESSAGE);
    // The edge switch's user is handed last of Acme's.
    expect(
      FLEET_DEVICES.indexOf(FLEET_ACME_EDGE_SWITCH),
    ).toBeGreaterThanOrEqual(MAX_CANDIDATES_PER_MESSAGE);
  });

  test("handed the address the edge switch's name resolves to, its user is tried first: its linkDown is taken as the edge switch's", async () => {
    const harness: SnmpTrapListenerHarness = await replayed(
      fleetMonitorUsers({ withResolvedAddresses: true }),
      [EDGE_LINK_DOWN],
    );

    expect(harness.listener.getReport().refusals).toEqual([]);
    expect(signersOf(harness)).toEqual([
      {
        from: FLEET_SHARED_ADDRESS,
        trapOid: EDGE_LINK_DOWN.trapOid,
        user: "monitor",
        projectIds: [FLEET_ACME_EDGE_SWITCH.projectId],
        deviceIds: [FLEET_ACME_EDGE_SWITCH.id],
      },
    ]);
  });

  test("each trap from the address both use is taken as its own sender's, never the other project's", async () => {
    const harness: SnmpTrapListenerHarness = await replayed(
      fleetMonitorUsers({ withResolvedAddresses: true }),
      [EDGE_LINK_DOWN, GLOBEX_LINK_UP],
    );

    expect(harness.listener.getReport().refusals).toEqual([]);
    expect(signersOf(harness)).toEqual([
      {
        from: FLEET_SHARED_ADDRESS,
        trapOid: EDGE_LINK_DOWN.trapOid,
        user: "monitor",
        projectIds: [FLEET_ACME_EDGE_SWITCH.projectId],
        deviceIds: [FLEET_ACME_EDGE_SWITCH.id],
      },
      {
        from: FLEET_SHARED_ADDRESS,
        trapOid: GLOBEX_LINK_UP.trapOid,
        user: "monitor",
        projectIds: [FLEET_GLOBEX_FIREWALL.projectId],
        deviceIds: [FLEET_GLOBEX_FIREWALL.id],
      },
    ]);
  });

  test("handed the users as before, with no address for the edge switch's, its linkDown is refused as a wrong digest; Globex's, at the address, is still taken", async () => {
    /*
     * Globex's first: a trap taken from an address as a user clears that
     * address's refusals for the user, so sent second it would clear the
     * edge switch's.
     */
    const harness: SnmpTrapListenerHarness = await replayed(
      fleetMonitorUsers({ withResolvedAddresses: false }),
      [GLOBEX_LINK_UP, EDGE_LINK_DOWN],
    );

    expect(
      harness.listener.getReport().refusals.map((refusal: SnmpTrapRefusal) => {
        return {
          sourceAddress: refusal.sourceAddress,
          reason: refusal.reason,
          userName: refusal.userName,
          count: refusal.count,
        };
      }),
    ).toEqual([
      {
        sourceAddress: FLEET_SHARED_ADDRESS,
        reason: "wrongDigest",
        userName: "monitor",
        count: 1,
      },
    ]);
    expect(signersOf(harness)).toEqual([
      {
        from: FLEET_SHARED_ADDRESS,
        trapOid: GLOBEX_LINK_UP.trapOid,
        user: "monitor",
        projectIds: [FLEET_GLOBEX_FIREWALL.projectId],
        deviceIds: [FLEET_GLOBEX_FIREWALL.id],
      },
    ]);
  });
});

describe("the users a trap from the address is tried with", () => {
  function candidatesAt(
    users: Array<SnmpTrapReceiverUser>,
    address: string,
  ): Array<UsmUser> {
    const table: SnmpV3UserTable = new SnmpV3UserTable();
    table.replace(users);
    return table.getCandidates(Buffer.from("monitor", "utf8"), address);
  }

  function holdersOf(candidates: Array<UsmUser>): Array<string> {
    return candidates.map((user: UsmUser): string => {
      return user.heldBy?.deviceIds?.[0] || "";
    });
  }

  test("with the resolved address: the two at it first, the edge switch's and Globex's, in the order handed", () => {
    const candidates: Array<UsmUser> = candidatesAt(
      fleetMonitorUsers({ withResolvedAddresses: true }),
      FLEET_SHARED_ADDRESS,
    );

    expect(candidates).toHaveLength(MAX_CANDIDATES_PER_MESSAGE);
    expect(holdersOf(candidates).slice(0, 2)).toEqual([
      FLEET_ACME_EDGE_SWITCH.id,
      FLEET_GLOBEX_FIREWALL.id,
    ]);
  });

  test("without it, as before: Globex's first, and the edge switch's not among those tried", () => {
    const candidates: Array<UsmUser> = candidatesAt(
      fleetMonitorUsers({ withResolvedAddresses: false }),
      FLEET_SHARED_ADDRESS,
    );

    expect(candidates).toHaveLength(MAX_CANDIDATES_PER_MESSAGE);
    expect(holdersOf(candidates)[0]).toBe(FLEET_GLOBEX_FIREWALL.id);
    expect(holdersOf(candidates)).not.toContain(FLEET_ACME_EDGE_SWITCH.id);
  });

  test("a trap from another of Acme's addresses still tries that switch's user first", () => {
    const candidates: Array<UsmUser> = candidatesAt(
      fleetMonitorUsers({ withResolvedAddresses: true }),
      "127.0.12.12",
    );

    expect(holdersOf(candidates)[0]).toBe(FLEET_DEVICES[11]!.id);
  });
});
