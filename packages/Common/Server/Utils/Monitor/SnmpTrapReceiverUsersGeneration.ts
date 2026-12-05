import CacheGenerations from "../../Infrastructure/CacheGenerations";
import Redis from "../../Infrastructure/Redis";
import ObjectID from "../../../Types/ObjectID";
import logger from "../Logger";

/*
 * WHEN WHAT A PROBE'S SNMPv3 TRAP USERS ARE READ FROM CHANGES
 * (OneUptime issue #12308; SnmpTrapReceiverUsers, SnmpTrapReceiverUsersCache).
 *
 * Every probe asks for its trap receiver's SNMPv3 users every thirty
 * seconds, and they change only when someone changes what they are read
 * from: a device's credentials, address, site, credential profile or probe,
 * a credential profile, or a site's default probe or profile. So a read of
 * a probe's users is kept, in the App process that made it, for as long as
 * none of that changed - under the generation this gives - instead of being
 * read again every ask. Two keys make a probe's generation:
 *
 *   - the probe's own, started anew by a write to a device whose probe it
 *     is or was (NetworkDeviceService), and by a change to whether the
 *     probe is global or whose it is (ProbeService);
 *   - one for every probe, started anew by a write to a credential profile
 *     or a site's default probe or profile (NetworkSnmpCredentialProfileService,
 *     NetworkSiteService): which probes such a write reaches takes reads to
 *     tell, and those writes are rare.
 *
 * A change made in one App process is seen in every other within
 * CacheGenerations' shared read (a second, or at once through its Pub/Sub),
 * so it reaches the probe at its next ask, as before. Nothing is kept under
 * a generation that cannot be trusted - Valkey unreachable, or a change it
 * did not take - and then a probe's users are shared between its replicas'
 * asks for twenty seconds, as before #12308.
 *
 * What no write here tells - a project blocked, deleted or no longer paid
 * for, an answer a device's DNS name resolves to - is read again when the
 * kept read runs out (SnmpTrapReceiverUsers.readUsersForProbe).
 */

export const SNMP_TRAP_RECEIVER_USERS_GENERATION_NAMESPACE: string =
  "snmp-trap-receiver-users-generation";

// Many times longer than any read is kept under one (an hour).
const GENERATION_TTL_SECONDS: number = 24 * 60 * 60;

// The probes whose generations one App process remembers.
const MAX_PROBE_KEYS: number = 50_000;

// The key every probe's generation shares.
const EVERY_PROBE_KEY: string = "every-probe";

/*
 * The NetworkDevice columns a probe's users are read from
 * (NetworkDeviceHydrationUtil.snmpConfigSelect, otherAddresses, probeId,
 * deletedAt): a write of any of them starts a new generation for the
 * device's probe, before and after the write.
 */
export const TRAP_USER_DEVICE_COLUMNS: ReadonlyArray<string> = [
  "probeId",
  "probe",
  "projectId",
  "siteId",
  "site",
  "snmpCredentialProfileId",
  "snmpCredentialProfile",
  "hostname",
  "otherAddresses",
  "snmpVersion",
  "snmpPort",
  "snmpCommunityString",
  "snmpV3Auth",
  "snmpV3SecurityLevel",
  "snmpV3Username",
  "snmpV3AuthProtocol",
  "snmpV3AuthKey",
  "snmpV3PrivProtocol",
  "snmpV3PrivKey",
  "snmpV3ContextName",
  "deletedAt",
];

// The NetworkSite columns: its Default Probe and default credential profile.
export const TRAP_USER_SITE_COLUMNS: ReadonlyArray<string> = [
  "probeId",
  "probe",
  "snmpCredentialProfileId",
  "snmpCredentialProfile",
  "projectId",
  "deletedAt",
];

// The Probe columns: whose devices and sites the probe may be handed.
export const TRAP_USER_PROBE_COLUMNS: ReadonlyArray<string> = [
  "isGlobalProbe",
  "projectId",
  "project",
];

function writes(
  dataKeys: Array<string>,
  columns: ReadonlyArray<string>,
): boolean {
  return dataKeys.some((key: string): boolean => {
    return columns.includes(key);
  });
}

export default class SnmpTrapReceiverUsersGeneration {
  private static readonly generations: CacheGenerations = new CacheGenerations({
    namespace: SNMP_TRAP_RECEIVER_USERS_GENERATION_NAMESPACE,
    ttlSeconds: GENERATION_TTL_SECONDS,
    maxKeys: MAX_PROBE_KEYS,
    description: "SNMP trap receiver users",
  });

  public static isDeviceWrite(dataKeys: Array<string>): boolean {
    return writes(dataKeys, TRAP_USER_DEVICE_COLUMNS);
  }

  public static isSiteWrite(dataKeys: Array<string>): boolean {
    return writes(dataKeys, TRAP_USER_SITE_COLUMNS);
  }

  public static isProbeWrite(dataKeys: Array<string>): boolean {
    return writes(dataKeys, TRAP_USER_PROBE_COLUMNS);
  }

  /*
   * The generation a read of the probe's users is kept under, or null when
   * none can be trusted: Valkey unreachable, or a change it did not take.
   * Never throws.
   */
  public static async get(probeId: ObjectID): Promise<string | null> {
    if (!Redis.isConnected()) {
      return null;
    }

    try {
      const [everyProbe, probe]: [string, string] = await Promise.all([
        SnmpTrapReceiverUsersGeneration.generations.get(EVERY_PROBE_KEY),
        SnmpTrapReceiverUsersGeneration.generations.get(
          SnmpTrapReceiverUsersGeneration.probeKey(probeId),
        ),
      ]);

      if (
        !CacheGenerations.isSharedGeneration(everyProbe) ||
        !CacheGenerations.isSharedGeneration(probe)
      ) {
        return null;
      }

      return `${everyProbe}/${probe}`;
    } catch (error) {
      logger.debug(
        `SnmpTrapReceiverUsersGeneration could not read a probe's generation: ${error}`,
      );
      return null;
    }
  }

  // A new generation for each of these probes. Never throws.
  public static async bumpProbes(
    probeIds: Array<ObjectID | string | null | undefined>,
  ): Promise<void> {
    const keys: Array<string> = [];

    for (const probeId of probeIds) {
      const id: string = probeId ? probeId.toString().toLowerCase() : "";

      if (id) {
        keys.push(SnmpTrapReceiverUsersGeneration.probeKey(id));
      }
    }

    if (keys.length === 0) {
      return;
    }

    await SnmpTrapReceiverUsersGeneration.bump(keys);
  }

  // A new generation for every probe. Never throws.
  public static async bumpEveryProbe(): Promise<void> {
    await SnmpTrapReceiverUsersGeneration.bump([EVERY_PROBE_KEY]);
  }

  // Forgets every generation this process remembers: for tests.
  public static clear(): void {
    SnmpTrapReceiverUsersGeneration.generations.clear();
  }

  private static async bump(keys: Array<string>): Promise<void> {
    try {
      await SnmpTrapReceiverUsersGeneration.generations.bump(keys);
    } catch (error) {
      logger.error(
        `SnmpTrapReceiverUsersGeneration could not start a new generation: ${error}`,
      );
    }
  }

  private static probeKey(probeId: ObjectID | string): string {
    return `probe:${probeId.toString().toLowerCase()}`;
  }
}
