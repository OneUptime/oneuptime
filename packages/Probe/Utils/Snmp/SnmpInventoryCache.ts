import SnmpEntityInfo from "Common/Types/Monitor/SnmpMonitor/SnmpEntityInfo";
import SnmpSystemInfo from "Common/Types/Monitor/SnmpMonitor/SnmpSystemInfo";
import OldestKeyMap from "Common/Utils/OldestKeyMap";
import crypto from "crypto";

/*
 * WHAT A DEVICE IS, KEPT BETWEEN ITS POLLS (OneUptime issue #12307).
 *
 * Every poll of a device used to read, beside its counters, what the
 * device is and what it is cabled to: ENTITY-MIB's whole entPhysicalTable
 * (seven columns of every fan, power supply, module, port and optic of a
 * chassis), the vendor's identity objects, and the LLDP and CDP neighbour
 * tables. They change when someone swaps hardware or moves a cable, and a
 * device polled every five minutes answered them twelve times an hour, from
 * an SNMP agent that runs at low priority on the device. So each part is
 * read once, kept here under the device, and read again only when:
 *
 *   - SNMP_INVENTORY_REFRESH_MS has passed since it was read;
 *   - the device restarted: sysUpTime, read by every poll, went backwards
 *     (a restart of its SNMP agent reads the same, and the inventory is
 *     read again then too);
 *   - another device answers at the address, or this one was renamed or
 *     upgraded in place: its sysObjectID, sysName or sysDescr, read by
 *     every poll, changed;
 *   - its last read failed: a part that could not be read is tried again at
 *     the next poll, as before.
 *
 * Between those reads a poll sends the chassis identity it kept - the
 * server files the device under its ENTITY-MIB maker only when the poll
 * says it - and no neighbours: a poll without them keeps the device's
 * stored neighbours on every server, old or new (NetworkInventoryUtil), so
 * nothing changes for the server.
 *
 * Kept only when sysUpTime can be read: without it a restart cannot be
 * told, and every part is read, as before. Per probe process, keyed by the
 * device, its address, port and SNMPv3 context, at most
 * SNMP_INVENTORY_CACHE_MAX_DEVICES devices, the least recently polled let
 * go of first. A device let go of, or a probe that restarted, reads
 * everything at its next poll.
 */

// How long what a device is stays trusted.
export const SNMP_INVENTORY_REFRESH_MS: number = 60 * 60 * 1000;

/*
 * Devices one probe keeps. An entry is a few hundred bytes, and the bound
 * is above any one probe's fleet: past it, the least recently polled device
 * reads everything at its next poll, as it did before.
 */
export const SNMP_INVENTORY_CACHE_MAX_DEVICES: number = 50000;

export enum SnmpInventoryPart {
  // ENTITY-MIB's chassis identity, and what the vendor's own MIB fills in.
  Entity = "entity",
  Lldp = "lldp",
  Cdp = "cdp",
}

// What a poll reads this time, and the chassis identity it reuses.
export interface SnmpInventoryPlan {
  read: ReadonlySet<SnmpInventoryPart>;
  // The chassis identity kept, when the entity part is not read.
  entityInfo?: SnmpEntityInfo | undefined;
}

interface InventoryEntry {
  // Who answered: its sysObjectID, sysName and sysDescr, fingerprinted.
  identity: string;
  // The device's sysUpTime at its last poll.
  sysUpTimeSeconds: number;
  // When each part was last read whole, by the probe's clock.
  readAtMs: Partial<Record<SnmpInventoryPart, number>>;
  entityInfo: SnmpEntityInfo | undefined;
}

const EVERY_PART: ReadonlySet<SnmpInventoryPart> = new Set<SnmpInventoryPart>(
  Object.values(SnmpInventoryPart),
);

function identityOf(systemInfo: SnmpSystemInfo | undefined): string {
  return crypto
    .createHash("sha1")
    .update(
      [
        systemInfo?.sysObjectId || "",
        systemInfo?.sysName || "",
        systemInfo?.sysDescr || "",
      ].join("\n"),
    )
    .digest("hex");
}

export default class SnmpInventoryCache {
  private readonly entries: OldestKeyMap<string, InventoryEntry> =
    new OldestKeyMap();
  private readonly maxEntries: number;
  private readonly refreshMs: number;

  public constructor(
    maxEntries: number = SNMP_INVENTORY_CACHE_MAX_DEVICES,
    refreshMs: number = SNMP_INVENTORY_REFRESH_MS,
  ) {
    this.maxEntries = maxEntries;
    this.refreshMs = refreshMs;
  }

  // Which parts this poll reads: every part when nothing is kept, or nothing kept can be trusted.
  public plan(data: {
    key: string | undefined;
    systemInfo: SnmpSystemInfo | undefined;
    nowMs: number;
  }): SnmpInventoryPlan {
    const entry: InventoryEntry | undefined = data.key
      ? this.entries.get(data.key)
      : undefined;

    if (!entry || !this.isSameRun(entry, data.systemInfo)) {
      return { read: EVERY_PART };
    }

    const read: Set<SnmpInventoryPart> = new Set<SnmpInventoryPart>();

    for (const part of EVERY_PART) {
      const readAtMs: number | undefined = entry.readAtMs[part];

      if (
        readAtMs === undefined ||
        data.nowMs < readAtMs ||
        data.nowMs - readAtMs >= this.refreshMs
      ) {
        read.add(part);
      }
    }

    return {
      read: read,
      ...(read.has(SnmpInventoryPart.Entity)
        ? {}
        : { entityInfo: entry.entityInfo }),
    };
  }

  /*
   * What the poll found: the parts it read whole, the chassis identity when
   * it read that part, and the device's system group. A part it tried and
   * could not read is left due, so the next poll tries again.
   */
  public record(data: {
    key: string | undefined;
    systemInfo: SnmpSystemInfo | undefined;
    nowMs: number;
    read: ReadonlySet<SnmpInventoryPart>;
    entityInfo?: SnmpEntityInfo | undefined;
  }): void {
    if (!data.key) {
      return;
    }

    const sysUpTimeSeconds: number | undefined =
      data.systemInfo?.sysUpTimeSeconds;

    if (sysUpTimeSeconds === undefined) {
      // A restart cannot be told without it: nothing is kept.
      this.entries.delete(data.key);
      return;
    }

    const kept: InventoryEntry | undefined = this.entries.get(data.key);
    const previous: InventoryEntry | undefined =
      kept && this.isSameRun(kept, data.systemInfo) ? kept : undefined;

    const entry: InventoryEntry = {
      identity: identityOf(data.systemInfo),
      sysUpTimeSeconds: sysUpTimeSeconds,
      readAtMs: { ...(previous?.readAtMs || {}) },
      entityInfo: previous?.entityInfo,
    };

    for (const part of data.read) {
      entry.readAtMs[part] = data.nowMs;
    }

    if (data.read.has(SnmpInventoryPart.Entity)) {
      entry.entityInfo = data.entityInfo;
    }

    // Most recently polled goes to the back.
    this.entries.delete(data.key);
    this.entries.set(data.key, entry);

    while (this.entries.size > this.maxEntries) {
      const oldest: string | undefined = this.entries.oldestKey();
      if (oldest === undefined) {
        break;
      }
      this.entries.delete(oldest);
    }
  }

  /*
   * Lets go of what is kept for the device - when what its poll read never
   * reached OneUptime - so its next poll reads every part again.
   */
  public forget(key: string | undefined): void {
    if (key) {
      this.entries.delete(key);
    }
  }

  public clear(): void {
    this.entries.clear();
  }

  public get size(): number {
    return this.entries.size;
  }

  /*
   * Whether the device answering is the one, in the same run, that the
   * entry was kept from: the same sysObjectID, sysName and sysDescr, and a
   * sysUpTime that has not gone back. Unreadable, it cannot be told, so it
   * is not.
   */
  private isSameRun(
    entry: InventoryEntry,
    systemInfo: SnmpSystemInfo | undefined,
  ): boolean {
    const sysUpTimeSeconds: number | undefined = systemInfo?.sysUpTimeSeconds;

    return (
      sysUpTimeSeconds !== undefined &&
      sysUpTimeSeconds >= entry.sysUpTimeSeconds &&
      identityOf(systemInfo) === entry.identity
    );
  }
}
