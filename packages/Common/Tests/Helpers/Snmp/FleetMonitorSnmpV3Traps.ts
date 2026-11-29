import SnmpAuthProtocol from "../../../Types/Monitor/SnmpMonitor/SnmpAuthProtocol";
import SnmpPrivProtocol from "../../../Types/Monitor/SnmpMonitor/SnmpPrivProtocol";
import SnmpSecurityLevel from "../../../Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import { SnmpTrapReceiverUser } from "../../../Types/Probe/SnmpTrapReceiver";

/*
 * RECORDED SNMPv3 TRAPS FROM A FLEET THAT SHARES ONE USER NAME (OneUptime
 * issue #11559).
 *
 * Acme runs a fleet-wide SNMPv3 user, `monitor`, with a passphrase of its
 * own at each of seventy sites: seventy users of one name on one probe,
 * more than the 64 a probe tries for one trap (the probe's
 * MAX_CANDIDATES_PER_MESSAGE). The probe tries the users of the devices at
 * a trap's source address first, by the addresses OneUptime hands it with
 * each user, then the rest in the order handed. Sixty-nine of Acme's
 * switches were added by their addresses; site 70's edge switch by its DNS
 * name, edge-sw-70.acme.example, which resolves to the address it sends
 * from, 127.0.11.70. Globex, on the same global probe, has a firewall it
 * added by that same address - both use the same private range - with its
 * own `monitor` user.
 *
 * Sent by Net-SNMP 5.9.4's own snmptrap (Alpine 3.22, net-snmp-tools), each
 * from 127.0.11.70 (--clientaddr), and captured as the datagrams arrived:
 *
 *   snmptrap -v 3 -u monitor -l authPriv -a SHA -A site-70-monitor-auth \
 *     -x AES -X site-70-monitor-priv -e 800000090300AABBCC115970 \
 *     --clientaddr=127.0.11.70 127.0.0.1:<port> '' \
 *     1.3.6.1.6.3.1.1.5.3 1.3.6.1.2.1.2.2.1.1.70 i 70 \
 *     1.3.6.1.2.1.2.2.1.7.70 i 1 1.3.6.1.2.1.2.2.1.8.70 i 2
 *   snmptrap -v 3 -u monitor -l authPriv -a SHA -A globex-monitor-auth \
 *     -x AES -X globex-monitor-priv -e 800000090300AABBCC1159B0 \
 *     --clientaddr=127.0.11.70 127.0.0.1:<port> '' \
 *     1.3.6.1.6.3.1.1.5.4 1.3.6.1.2.1.2.2.1.1.3 i 3 \
 *     1.3.6.1.2.1.2.2.1.7.3 i 1 1.3.6.1.2.1.2.2.1.8.3 i 1
 *
 * Handed the users without the edge switch's resolved address, as before
 * #11559, the probe tries Globex's user (at the address) and 63 of Acme's
 * others, never the edge switch's: its linkDown is refused as a wrong
 * digest. Handed it, as OneUptime now does, both users at the address come
 * first, and each trap is taken as its own sender's.
 */

export const FLEET_ACME_PROJECT_ID: string =
  "11559000-0000-4000-8000-00000000ac0e";
export const FLEET_GLOBEX_PROJECT_ID: string =
  "11559000-0000-4000-8000-000000060be8";

// The global probe both projects' devices are assigned to.
export const FLEET_PROBE_ID: string = "11559000-0000-4000-8000-0000000000b1";

export const FLEET_SITE_COUNT: number = 70;

// The address site 70's edge switch sends from, and Globex's firewall has.
export const FLEET_SHARED_ADDRESS: string = "127.0.11.70";

export interface FleetDevice {
  id: string;
  projectId: string;
  name: string;
  // As it was added: an address typed in, or a DNS name.
  hostname: string;
  // What its DNS name resolves to; none for an address typed in.
  resolvesTo: Array<string>;
  // Its `monitor` user's passphrases (SHA, AES).
  authKey: string;
  privKey: string;
}

function acmeSwitch(site: number): FleetDevice {
  const number: string = String(site).padStart(2, "0");

  return {
    id: `11559000-0000-4000-8000-0000000a00${number}`,
    projectId: FLEET_ACME_PROJECT_ID,
    name: `acme site ${number} switch`,
    hostname: `127.0.12.${site}`,
    resolvesTo: [],
    authKey: `site-${number}-monitor-auth`,
    privKey: `site-${number}-monitor-priv`,
  };
}

// Site 70's edge switch, added by its DNS name.
export const FLEET_ACME_EDGE_SWITCH: FleetDevice = {
  id: "11559000-0000-4000-8000-0000000a0070",
  projectId: FLEET_ACME_PROJECT_ID,
  name: "acme site 70 edge switch",
  hostname: "edge-sw-70.acme.example",
  resolvesTo: [FLEET_SHARED_ADDRESS],
  authKey: "site-70-monitor-auth",
  privKey: "site-70-monitor-priv",
};

// Globex's firewall, added by the address the edge switch sends from.
export const FLEET_GLOBEX_FIREWALL: FleetDevice = {
  id: "11559000-0000-4000-8000-0000000b0001",
  projectId: FLEET_GLOBEX_PROJECT_ID,
  name: "globex firewall",
  hostname: FLEET_SHARED_ADDRESS,
  resolvesTo: [],
  authKey: "globex-monitor-auth",
  privKey: "globex-monitor-priv",
};

/*
 * The devices on the probe, in the order OneUptime reads them: Acme's sixty
 * nine switches, its edge switch last, then Globex's firewall.
 */
export const FLEET_DEVICES: Array<FleetDevice> = [
  ...Array.from(
    { length: FLEET_SITE_COUNT - 1 },
    (_: unknown, index: number): FleetDevice => {
      return acmeSwitch(index + 1);
    },
  ),
  FLEET_ACME_EDGE_SWITCH,
  FLEET_GLOBEX_FIREWALL,
];

/*
 * The users OneUptime hands the probe, one per device, in that order: with
 * the address each device's DNS name resolves to (#11559), or without it,
 * as before.
 */
export function fleetMonitorUsers(options: {
  withResolvedAddresses: boolean;
}): Array<SnmpTrapReceiverUser> {
  return FLEET_DEVICES.map((device: FleetDevice): SnmpTrapReceiverUser => {
    const typed: Array<string> =
      device.resolvesTo.length > 0 ? [] : [device.hostname];

    return {
      userName: "monitor",
      securityLevel: SnmpSecurityLevel.AuthPriv,
      authProtocol: SnmpAuthProtocol.SHA,
      authKey: device.authKey,
      privProtocol: SnmpPrivProtocol.AES,
      privKey: device.privKey,
      addresses: options.withResolvedAddresses
        ? [...typed, ...device.resolvesTo]
        : typed,
      heldBy: {
        projectIds: [device.projectId],
        deviceIds: [device.id],
        siteIds: [],
      },
    };
  });
}

export interface RecordedFleetTrap {
  // The loopback address it was sent from.
  source: string;
  // The device that sent it, whose user signed it.
  sentBy: FleetDevice;
  trapOid: string;
  datagram: string;
}

// The datagrams as they arrived, in the order sent.
export const RECORDED_FLEET_TRAPS: Array<RecordedFleetTrap> = [
  {
    source: FLEET_SHARED_ADDRESS,
    sentBy: FLEET_ACME_EDGE_SWITCH,
    // linkDown, of ifIndex 70.
    trapOid: "1.3.6.1.6.3.1.1.5.3",
    datagram:
      "3081db020103301102044fe9fe5a020300ffe3040103020103043a3038040c800000090300aabbcc11597002010102040749f1e904076d6f6e69746f72040cc6aef221d3d8aa2dec83637404085324947fae2688e10481861851a65bb632eadb700c3bb77db5ea34c42b026d04def5621f17c1d452723f866aae90c36dca82e406ff00e4ddf5e05c1871066d1a644a85b9d8456256d7883b353c48da8f6a1d031586ace1e82c66fa5c0e2996611e71fe8cde275c8dd079c5076592d53ce1ccd1229fad887b4aad5a4382e67bb1a9a13ae4d3d1219f019f6742f3fc1b8b01",
  },
  {
    source: FLEET_SHARED_ADDRESS,
    sentBy: FLEET_GLOBEX_FIREWALL,
    // linkUp, of ifIndex 3.
    trapOid: "1.3.6.1.6.3.1.1.5.4",
    datagram:
      "3081db0201033011020439efbc9a020300ffe3040103020103043a3038040c800000090300aabbcc1159b002010102040749fa9c04076d6f6e69746f72040cd91ae1359ff56874baa1a4e4040885887909d4cb676f0481869a59e4fa891a603abb932b53351cb03620e14275059d5266a76245dbb18f231fb8a93cfa6a85cfe11112f5f7580ce9c634f591571c25ffb66ccb06e3140c5da8c60572b8e524c83c8285f1cd743322aea09cb972d89c3f3db7aedd1b2f433d51370daf313b231b690386f832cd3c85e310e9a16ccb4dd5ed1244099e563574ea4550745e7edd",
  },
];

// What each device's DNS name resolves to, as a resolver would say it.
export function resolveFleetDevice(hostname: string): Array<string> {
  const device: FleetDevice | undefined = FLEET_DEVICES.find(
    (candidate: FleetDevice): boolean => {
      return (
        candidate.resolvesTo.length > 0 &&
        candidate.hostname.toLowerCase() === hostname.trim().toLowerCase()
      );
    },
  );

  if (!device) {
    const error: Error & { code?: string } = new Error(
      `getaddrinfo ENOTFOUND ${hostname}`,
    );
    error.code = "ENOTFOUND";
    throw error;
  }

  return [...device.resolvesTo];
}
