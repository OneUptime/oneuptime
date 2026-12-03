import { ResponseJSON } from "@clickhouse/client";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import OneUptimeProbeKind from "../../../../Types/Probe/OneUptimeProbeKind";
import NormalizedSecurityEvent from "../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import NetworkAddressBlockUtil, {
  NetworkAddressBlock,
} from "../../../../Utils/NetworkTraffic/NetworkAddressBlock";
import {
  FlowWindow,
  NetworkSweepRow,
  PortScanRow,
  buildNetworkSweepEvent,
  buildPortScanEvent,
} from "../../../../Utils/SecurityEvent/TelemetryScan/FlowSignals";
import { ProbeJob } from "../../../../Utils/SecurityEvent/TelemetryScan/ProbeJob";
import {
  ProbeFlowIdentity,
  ProbeScanDestination,
  ProbeSweepDestination,
  ProbeTrafficSplit,
  buildProbeNetworkSweepEvent,
  buildProbePortScanEvent,
  splitProbePortScan,
  splitProbeSweep,
} from "../../../../Utils/SecurityEvent/TelemetryScan/ProbeFlowSignals";
import { Results } from "../../../Services/AnalyticsDatabaseService";
import NetworkFlowService from "../../../Services/NetworkFlowService";
import { Statement } from "../../AnalyticsDatabase/Statement";
import logger from "../../Logger";
import OneUptimeProbeAddresses, {
  OneUptimeProbe,
  OneUptimeProbeRead,
} from "../../Probe/OneUptimeProbeAddresses";
import ProbeJobReader from "./ProbeJobReader";
import {
  FlowProbeSources,
  ProbeDestinationKind,
  TelemetryScanWindow,
  buildProbeDestinationsStatement,
  getProbeScanKey,
  getProbeSweepKey,
} from "./TelemetryScanStatements";
import { readRowNumber, readRowText } from "./TelemetryScanRows";

/*
 * ONEUPTIME'S OWN PROBES IN A WINDOW OF THE PROJECT'S NETWORK FLOWS
 * (#10429): which sources are OneUptime's own probes, and what a port scan
 * or network sweep from one of them is.
 *
 * A source is one of OneUptime's own probes when its address is one the
 * one list of their addresses holds (Probe/OneUptimeProbeAddresses) - the
 * project's probes' and OneUptime's own, each only while it was checking
 * in, and OneUptime Cloud's addresses - the same list the blocklist never
 * blocks. Its scans and sweeps are kept apart from everyone's in the
 * window's reads (FlowProbeSources), so a probe's polls never take another
 * source's place in a read's rows. Their destinations are then read again,
 * every such row's in one read (#12245), and held to what the probe is set
 * to do (ProbeJobReader, ProbeFlowSignals): set aside as its own work, or
 * reported for what is beyond it.
 *
 * Why an address alone is never enough. An address is a claim: a probe
 * lists its own interfaces, and another machine may share a probe's
 * address behind a NAT, or send from it. So nothing from a probe's address
 * is set aside unless each of its destinations is one the probe is set to
 * reach, on the port and protocol it reaches it by - work a project member
 * gave the probe, recorded in OneUptime. Someone sending from the address
 * sets aside, at most, traffic that looks exactly like that work; anything
 * more - another port, another host, a sweep wider than the scan's range -
 * is counted as anyone's.
 *
 * Fail toward a person: probes that cannot be read set nothing aside, and a
 * probe whose work cannot be read, or whose flows cannot be read again, has
 * its scans and sweeps reported as anyone's, naming it.
 */

// How long before a window a probe may have last checked in and still have sent its flows.
export const PROBE_ALIVE_GRACE_IN_MINUTES: number = 15;

// The most of the project's probes, and of OneUptime's, one window reads.
export const MAX_PROBES_READ: number = 1000;

// The most of OneUptime's own probe addresses a window's reads are held apart by.
export const MAX_PROBE_SOURCE_ADDRESSES: number = 2000;

// The most destinations one flagged row is read again for.
export const MAX_PROBE_DESTINATIONS_READ: number = 20000;

/*
 * About the most rows one read of the flagged rows' destinations returns
 * (#12245): a window's rows are read again together, in one read unless
 * their destinations come to more than this between them.
 */
export const MAX_PROBE_DESTINATIONS_PER_READ: number = 100000;

const ROOT: { isRoot: true } = { isRoot: true };

// Which of OneUptime's own probes are which addresses, in one window.
export class ProbeFlowSources {
  private byAddress: Map<string, Array<OneUptimeProbe>> = new Map();
  private ranges: Array<{ block: NetworkAddressBlock; probe: OneUptimeProbe }> =
    [];
  // The single addresses a window's reads are held apart by.
  private held: Set<string> = new Set();
  private globalProbeIds: Array<ObjectID>;

  public constructor(data: {
    probes: Array<OneUptimeProbe>;
    // Every one of OneUptime's own probes, alive or not: OneUptime Cloud's addresses are theirs.
    globalProbeIds: Array<ObjectID>;
  }) {
    this.globalProbeIds = data.globalProbeIds;

    for (const probe of data.probes) {
      for (const address of probe.addresses) {
        const block: NetworkAddressBlock | null = NetworkAddressBlockUtil.parse(
          address.value,
        );

        if (!block) {
          continue;
        }

        if (NetworkAddressBlockUtil.isSingleAddress(block)) {
          const kept: Array<OneUptimeProbe> =
            this.byAddress.get(block.text) || [];

          if (!kept.includes(probe)) {
            kept.push(probe);
          }

          this.byAddress.set(block.text, kept);
        } else {
          this.ranges.push({ block, probe });
        }
      }
    }

    this.held = new Set(
      Array.from(this.byAddress.keys()).slice(0, MAX_PROBE_SOURCE_ADDRESSES),
    );
  }

  public isEmpty(): boolean {
    return this.byAddress.size === 0 && this.ranges.length === 0;
  }

  /*
   * The single addresses, each once, at most MAX_PROBE_SOURCE_ADDRESSES: a
   * window's reads are held apart by these. A range - one of OneUptime
   * Cloud's - is matched on the rows instead (findProbes).
   */
  public getAddresses(): Array<string> {
    return Array.from(this.held);
  }

  // The addresses a window's reads mark the probes' rows by: none, with none.
  public getReadSources(): FlowProbeSources | undefined {
    const addresses: Array<string> = this.getAddresses();

    return addresses.length > 0 ? { addresses } : undefined;
  }

  /*
   * The probes a source address is: those holding the address itself,
   * else those whose range holds it. Empty when it is none of them.
   */
  public findProbes(address: string): Array<OneUptimeProbe> {
    const canonical: string | null =
      NetworkAddressBlockUtil.canonicalAddress(address);

    if (!canonical) {
      return [];
    }

    if (this.held.has(canonical)) {
      return this.byAddress.get(canonical) || [];
    }

    const inRange: Array<OneUptimeProbe> = [];

    for (const { block, probe } of this.ranges) {
      if (
        NetworkAddressBlockUtil.contains(block, canonical) &&
        !inRange.includes(probe)
      ) {
        inRange.push(probe);
      }
    }

    return inRange;
  }

  /*
   * The probes whose work is read for these: each probe itself, and for
   * OneUptime Cloud's addresses every one of OneUptime's probes, since the
   * setting does not say which one an address is.
   */
  public getJobProbeIds(probes: Array<OneUptimeProbe>): Array<ObjectID> {
    const ids: Set<string> = new Set();

    for (const probe of probes) {
      if (probe.kind === OneUptimeProbeKind.OneUptimeCloud) {
        for (const id of this.globalProbeIds) {
          ids.add(id.toString());
        }
      } else if (probe.probeId) {
        ids.add(probe.probeId);
      }
    }

    return Array.from(ids)
      .sort()
      .map((id: string): ObjectID => {
        return new ObjectID(id);
      });
  }
}

// What a window's port scans and network sweeps come to (ProbeOwnTraffic.examine).
export interface ProbeFlowExaminations {
  // The rows' events: the port scans', then the sweeps', each in its rows' order.
  events: Array<NormalizedSecurityEvent>;
  // Rows the database returned for the ones read again.
  rows: number;
}

// A row of the window's, the probes its source may be, and what they are set to do.
interface ProbeRowCheck<Row> {
  row: Row;
  // None when the source is no probe of OneUptime's.
  probes: Array<OneUptimeProbe>;
  // Null when there are none, or their work could not be read.
  job: ProbeJob | null;
}

// Whether a row's destinations are read again: from a probe set to do something.
function isReadAgain<Row>(check: ProbeRowCheck<Row>): boolean {
  return check.probes.length > 0 && check.job !== null && !check.job.isEmpty();
}

/*
 * The destinations read again, by the row they are of. A row whose read
 * failed has none: its scan or sweep is reported as anyone's.
 */
interface ProbeDestinations {
  scans: Map<string, Array<ProbeScanDestination>>;
  sweeps: Map<string, Array<ProbeSweepDestination>>;
  rows: number;
}

// The rows one read of destinations is for.
export interface ProbeDestinationsReadPlan {
  scans: Array<PortScanRow>;
  sweeps: Array<NetworkSweepRow>;
}

/*
 * The reads a window's flagged rows' destinations take (#12245): each row
 * in the first read that still holds it, at as many destinations as its
 * row counts (hosts or ports), up to MAX_PROBE_DESTINATIONS_READ - so every
 * row is in one read, unless between them they reach more than
 * MAX_PROBE_DESTINATIONS_PER_READ destinations, and then in as few as hold
 * them. A row reached by more protocols than one returns a row for each,
 * so a read may return some more than it planned.
 */
export function planProbeDestinationReads(
  data: ProbeDestinationsReadPlan,
): Array<ProbeDestinationsReadPlan> {
  const plans: Array<ProbeDestinationsReadPlan> = [];
  let plan: ProbeDestinationsReadPlan = { scans: [], sweeps: [] };
  let planned: number = 0;

  // The read a row of so many destinations goes in: a new one once the last is full.
  const planFor: (destinations: number) => ProbeDestinationsReadPlan = (
    destinations: number,
  ): ProbeDestinationsReadPlan => {
    const expected: number = Math.min(
      Math.max(1, Math.trunc(destinations) || 0),
      MAX_PROBE_DESTINATIONS_READ,
    );

    if (planned > 0 && planned + expected > MAX_PROBE_DESTINATIONS_PER_READ) {
      plans.push(plan);
      plan = { scans: [], sweeps: [] };
      planned = 0;
    }

    planned += expected;

    return plan;
  };

  for (const row of data.scans) {
    planFor(row.ports).scans.push(row);
  }

  for (const row of data.sweeps) {
    planFor(row.hosts).sweeps.push(row);
  }

  if (planned > 0) {
    plans.push(plan);
  }

  return plans;
}

function pushEvent(
  events: Array<NormalizedSecurityEvent>,
  event: NormalizedSecurityEvent | null,
): void {
  if (event) {
    events.push(event);
  }
}

function toIdentity(probe: OneUptimeProbe): ProbeFlowIdentity {
  return { kind: probe.kind, probeId: probe.probeId, name: probe.name };
}

// Whether a probe was checking in while a window's flows were sent.
export function wasCheckingIn(
  probe: OneUptimeProbe,
  window: FlowWindow,
): boolean {
  if (probe.kind === OneUptimeProbeKind.OneUptimeCloud) {
    return true;
  }

  return Boolean(
    probe.lastAlive &&
      probe.lastAlive.getTime() >=
        window.from.getTime() - PROBE_ALIVE_GRACE_IN_MINUTES * 60 * 1000,
  );
}

async function readRows(statement: Statement): Promise<Array<JSONObject>> {
  const result: Results = await NetworkFlowService.executeQuery(statement);
  const response: ResponseJSON<JSONObject> = await result.json<JSONObject>();

  return (response.data || []) as Array<JSONObject>;
}

function toSweepDestination(row: JSONObject): ProbeSweepDestination {
  return {
    dstIp: readRowText(row["dstIp"]),
    dstName: readRowText(row["dstName"]),
    protocol: readRowNumber(row["protocol"]),
  };
}

function toScanDestination(row: JSONObject): ProbeScanDestination {
  return {
    dstPort: readRowNumber(row["dstPort"]),
    dstName: readRowText(row["dstName"]),
    protocol: readRowNumber(row["protocol"]),
  };
}

/*
 * The work of the probes sharing an address, read once a window: a
 * promise each, so the rows of one probe wait on one read. Null for work
 * that could not be read.
 */
export class ProbeJobCache {
  private jobs: Map<string, Promise<ProbeJob | null>> = new Map();

  private data: {
    projectId: ObjectID;
    sources: ProbeFlowSources;
    window: FlowWindow;
  };

  public constructor(data: {
    projectId: ObjectID;
    sources: ProbeFlowSources;
    window: FlowWindow;
  }) {
    this.data = data;
  }

  public get(probes: Array<OneUptimeProbe>): Promise<ProbeJob | null> {
    const probeIds: Array<ObjectID> = this.data.sources.getJobProbeIds(probes);
    const key: string = probeIds
      .map((probeId: ObjectID): string => {
        return probeId.toString();
      })
      .join(",");

    let job: Promise<ProbeJob | null> | undefined = this.jobs.get(key);

    if (!job) {
      job = ProbeJobReader.read({
        projectId: this.data.projectId,
        probeIds,
        window: this.data.window,
      }).catch((error: unknown): null => {
        logger.warn(
          `ProbeOwnTraffic: could not read what probes ${key} of project ${this.data.projectId.toString()} are set to do; their scans and sweeps are reported as anyone's.`,
        );
        logger.warn(error);
        return null;
      });

      this.jobs.set(key, job);
    }

    return job;
  }
}

export default class ProbeOwnTraffic {
  /*
   * OneUptime's own probes for a project's window: the project's probes and
   * OneUptime's that were checking in, and OneUptime Cloud's addresses.
   * Never throws: probes that cannot be read set nothing aside, and the
   * window's scans and sweeps are all counted as anyone's.
   */
  public static async readSources(data: {
    projectId: ObjectID;
    window: FlowWindow;
  }): Promise<ProbeFlowSources> {
    try {
      const [own, global]: [OneUptimeProbeRead, OneUptimeProbeRead] =
        await Promise.all([
          OneUptimeProbeAddresses.readProjectProbes({
            projectId: data.projectId,
            contains: null,
            limit: MAX_PROBES_READ,
            props: ROOT,
            withLastAlive: true,
          }),
          OneUptimeProbeAddresses.readGlobalProbes({
            contains: null,
            limit: MAX_PROBES_READ,
            withLastAlive: true,
          }),
        ]);

      const cloud: OneUptimeProbe | null =
        OneUptimeProbeAddresses.getOneUptimeCloud();

      return new ProbeFlowSources({
        probes: [
          ...own.probes,
          ...global.probes,
          ...(cloud ? [cloud] : []),
        ].filter((probe: OneUptimeProbe): boolean => {
          return wasCheckingIn(probe, data.window);
        }),
        globalProbeIds: global.probes
          .filter((probe: OneUptimeProbe): boolean => {
            return Boolean(probe.probeId);
          })
          .map((probe: OneUptimeProbe): ObjectID => {
            return new ObjectID(probe.probeId);
          }),
      });
    } catch (error) {
      logger.warn(
        `ProbeOwnTraffic: could not read OneUptime's own probes for project ${data.projectId.toString()}; nothing in this window is set aside as theirs.`,
      );
      logger.warn(error);

      return new ProbeFlowSources({ probes: [], globalProbeIds: [] });
    }
  }

  /*
   * The window's port scans and network sweeps, an event each. One from an
   * address of OneUptime's own probes is held to what the probe is set to
   * do - its destinations read again, every such row's in one read
   * (#12245) - and set aside, or reported for what is beyond the probe's
   * work. Anyone else's is reported as it is. A row of everyone's may still
   * be from one of OneUptime Cloud's ranges, which the reads cannot hold
   * apart: it is matched here.
   */
  public static async examine(data: {
    window: TelemetryScanWindow;
    flowWindow: FlowWindow;
    sources: ProbeFlowSources;
    scans: Array<PortScanRow>;
    sweeps: Array<NetworkSweepRow>;
  }): Promise<ProbeFlowExaminations> {
    const jobs: ProbeJobCache = new ProbeJobCache({
      projectId: data.window.projectId,
      sources: data.sources,
      window: data.flowWindow,
    });
    const scans: Array<ProbeRowCheck<PortScanRow>> = [];
    const sweeps: Array<ProbeRowCheck<NetworkSweepRow>> = [];

    // Each probe's work read once a window, however many of its rows there are (ProbeJobCache).
    for (const row of data.scans) {
      const probes: Array<OneUptimeProbe> = data.sources.findProbes(row.srcIp);

      scans.push({
        row,
        probes,
        job: probes.length > 0 ? await jobs.get(probes) : null,
      });
    }

    for (const row of data.sweeps) {
      const probes: Array<OneUptimeProbe> = data.sources.findProbes(row.srcIp);

      sweeps.push({
        row,
        probes,
        job: probes.length > 0 ? await jobs.get(probes) : null,
      });
    }

    const read: ProbeDestinations = await this.readDestinations({
      window: data.window,
      scans: scans
        .filter(isReadAgain)
        .map((check: ProbeRowCheck<PortScanRow>): PortScanRow => {
          return check.row;
        }),
      sweeps: sweeps
        .filter(isReadAgain)
        .map((check: ProbeRowCheck<NetworkSweepRow>): NetworkSweepRow => {
          return check.row;
        }),
    });
    const events: Array<NormalizedSecurityEvent> = [];

    for (const check of scans) {
      pushEvent(
        events,
        check.probes.length === 0
          ? buildPortScanEvent(check.row, data.flowWindow)
          : buildProbePortScanEvent({
              row: check.row,
              window: data.flowWindow,
              probe: toIdentity(check.probes[0]!),
              split: this.splitPortScan(check, read),
            }),
      );
    }

    for (const check of sweeps) {
      pushEvent(
        events,
        check.probes.length === 0
          ? buildNetworkSweepEvent(check.row, data.flowWindow)
          : buildProbeNetworkSweepEvent({
              row: check.row,
              window: data.flowWindow,
              probe: toIdentity(check.probes[0]!),
              split: this.splitSweep(check, read),
            }),
      );
    }

    return { events, rows: read.rows };
  }

  /*
   * The destinations of the rows read again, as few reads as hold them
   * (planProbeDestinationReads). A read that fails leaves its rows with
   * none, and the window's other rows as they were read.
   */
  private static async readDestinations(data: {
    window: TelemetryScanWindow;
    scans: Array<PortScanRow>;
    sweeps: Array<NetworkSweepRow>;
  }): Promise<ProbeDestinations> {
    const read: ProbeDestinations = {
      scans: new Map(),
      sweeps: new Map(),
      rows: 0,
    };

    for (const plan of planProbeDestinationReads(data)) {
      try {
        const statement: Statement | null = buildProbeDestinationsStatement({
          ...data.window,
          scans: plan.scans,
          sweeps: plan.sweeps,
          limit: MAX_PROBE_DESTINATIONS_READ,
        });
        const rows: Array<JSONObject> = statement
          ? await readRows(statement)
          : [];
        const scans: Map<string, Array<ProbeScanDestination>> = new Map();
        const sweeps: Map<string, Array<ProbeSweepDestination>> = new Map();

        // A row the read found nothing for has no destinations, not a failed read.
        for (const row of plan.scans) {
          scans.set(getProbeScanKey(row), []);
        }

        for (const row of plan.sweeps) {
          sweeps.set(getProbeSweepKey(row), []);
        }

        for (const row of rows) {
          const srcIp: string = readRowText(row["srcIp"]);

          if (readRowText(row["examined"]) === ProbeDestinationKind.Sweep) {
            sweeps
              .get(
                getProbeSweepKey({
                  srcIp,
                  dstPort: readRowNumber(row["dstPort"]),
                }),
              )
              ?.push(toSweepDestination(row));
          } else {
            scans
              .get(getProbeScanKey({ srcIp, dstIp: readRowText(row["dstIp"]) }))
              ?.push(toScanDestination(row));
          }
        }

        for (const [key, destinations] of scans) {
          read.scans.set(key, destinations);
        }

        for (const [key, destinations] of sweeps) {
          read.sweeps.set(key, destinations);
        }

        read.rows += rows.length;
      } catch (error) {
        logger.warn(
          `ProbeOwnTraffic: could not read again the destinations of ${plan.scans.length} port scan(s) and ${plan.sweeps.length} sweep(s) from OneUptime's own probes' addresses in project ${data.window.projectId.toString()}; they are reported as anyone's.`,
        );
        logger.warn(error);
      }
    }

    return read;
  }

  // A port scan from a probe's address held to its work: null when that cannot be told.
  private static splitPortScan(
    check: ProbeRowCheck<PortScanRow>,
    read: ProbeDestinations,
  ): ProbeTrafficSplit | null {
    const row: PortScanRow = check.row;

    try {
      if (!check.job) {
        return null;
      }

      if (check.job.isEmpty()) {
        return {
          ownWork: 0,
          works: [],
          other: row.ports,
          sampleOther: [...row.samplePorts]
            .sort((a: number, b: number): number => {
              return a - b;
            })
            .slice(0, 10)
            .map(String),
        };
      }

      const destinations: Array<ProbeScanDestination> | undefined =
        read.scans.get(getProbeScanKey(row));

      if (!destinations) {
        return null;
      }

      return splitProbePortScan({
        row,
        destinations,
        isCut: destinations.length >= MAX_PROBE_DESTINATIONS_READ,
        job: check.job,
      });
    } catch (error) {
      logger.warn(
        `ProbeOwnTraffic: could not hold the port scan from ${row.srcIp} of ${row.dstIp} to its probe's work; it is reported as anyone's.`,
      );
      logger.warn(error);

      return null;
    }
  }

  // A network sweep from a probe's address, the same way.
  private static splitSweep(
    check: ProbeRowCheck<NetworkSweepRow>,
    read: ProbeDestinations,
  ): ProbeTrafficSplit | null {
    const row: NetworkSweepRow = check.row;

    try {
      if (!check.job) {
        return null;
      }

      if (check.job.isEmpty()) {
        return {
          ownWork: 0,
          works: [],
          other: row.hosts,
          sampleOther: [...row.sampleHosts].sort().slice(0, 10),
        };
      }

      const destinations: Array<ProbeSweepDestination> | undefined =
        read.sweeps.get(getProbeSweepKey(row));

      if (!destinations) {
        return null;
      }

      return splitProbeSweep({
        row,
        destinations,
        isCut: destinations.length >= MAX_PROBE_DESTINATIONS_READ,
        job: check.job,
      });
    } catch (error) {
      logger.warn(
        `ProbeOwnTraffic: could not hold the sweep from ${row.srcIp} on port ${row.dstPort} to its probe's work; it is reported as anyone's.`,
      );
      logger.warn(error);

      return null;
    }
  }
}
