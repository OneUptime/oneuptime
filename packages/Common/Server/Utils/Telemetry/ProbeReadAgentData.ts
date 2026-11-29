import Redis, { ClientType } from "../../Infrastructure/Redis";
import VMwareVCenterFeedService from "../../Services/VMwareVCenterFeedService";
import VMwareVCenterService from "../../Services/VMwareVCenterService";
import XcpNgPoolFeedService from "../../Services/XcpNgPoolFeedService";
import XcpNgPoolService from "../../Services/XcpNgPoolService";
import QueryHelper from "../../Types/Database/QueryHelper";
import InProcessMemo from "../InProcessMemo";
import logger from "../Logger";
import VMwareVCenter from "../../../Models/DatabaseModels/VMwareVCenter";
import { VMwareVCenterFeedEventType } from "../../../Models/DatabaseModels/VMwareVCenterFeed";
import XcpNgConnection from "../../../Models/DatabaseModels/XcpNgConnection";
import XcpNgPool from "../../../Models/DatabaseModels/XcpNgPool";
import { XcpNgPoolFeedEventType } from "../../../Models/DatabaseModels/XcpNgPoolFeed";
import { Yellow500 } from "../../../Types/BrandColors";
import { JSONArray, JSONObject, JSONValue } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import VMwareCollectionMethod from "../../../Types/VMware/VMwareCollectionMethod";
import XcpNgCollectionMethod from "../../../Types/XcpNg/XcpNgCollectionMethod";
import {
  XCP_NG_POOL_ID_ATTRIBUTE,
  XEN_ORCHESTRA_NAME_ATTRIBUTE,
  XcpNgTelemetryUtil,
} from "../../../Types/XcpNg/XcpNgTelemetry";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../Utils/Markdown/FeedMarkdown";

/*
 * THE AGENT'S DATA FOR WHAT A PROBE READS IS LEFT OUT (#11317).
 *
 * An XCP-ng pool, or a vCenter, is read by one source at a time, so its
 * series arrive once and its history stays one line (XcpNgPoolAssignment).
 * A probe that reads it says so on it: a pool a connection took over reads
 * collectionMethod Probe and names the connection; a vCenter switched to a
 * probe reads collectionMethod Probe. But the agent that read it before is
 * often still running - forgotten on a machine nobody looks at - and every
 * series it sends was stored beside the probe's, so every chart and monitor
 * read each series twice.
 *
 * Now the metrics ingest leaves the agent's data for such a pool or vCenter
 * out, whole: not a row of it is stored, and it heartbeats, labels and
 * folds nothing. The agent's data is told by the version the shipped agent
 * stamps on every resource (oneuptime.agent.version); a probe's never
 * carries it - the server drops it from a probe's resources
 * (XcpNgProbeMetrics, VMwareProbeMetrics) - so a probe's read is never left
 * out, even while it is queued from a release before this one.
 *
 *   - An XCP-ng pool is the probe's once a connection's read took it over
 *     (it names the connection). A pool whose connection was deleted is read
 *     by nothing but the agent, so its data is kept.
 *   - A vCenter is the probe's once a probe collection succeeded since its
 *     account was last saved - the switch saves it - so the agent's data
 *     goes on being stored until the probe's has begun to arrive.
 *
 * What was left out is counted, per pool or vCenter, in Valkey, and the
 * feed says so at most once a day while it goes on: which agent, how much
 * was left out since the feed last said so, and how to stop it. The lookups
 * are kept for a minute in each worker (InProcessMemo), so an agent's
 * batches cost no query each, and a pool taken over is the probe's within a
 * minute. Should a lookup fail, the agent's data is kept: a read that is
 * stored twice for a while is better than one lost.
 */

export const AGENT_VERSION_ATTRIBUTE: string = "oneuptime.agent.version";
export const VMWARE_VCENTER_NAME_ATTRIBUTE: string = "vmware.vcenter.name";

// How long a lookup is kept in a worker: how soon a takeover is honoured.
export const PROBE_READ_LOOKUP_TTL_IN_MS: number = 60 * 1000;

// The feed says it at most once a day.
export const LEFT_OUT_NOTICE_EVERY_IN_SECONDS: number = 24 * 60 * 60;

// How long the count of what was left out waits for its next line.
const LEFT_OUT_COUNT_TTL_IN_SECONDS: number = 7 * 24 * 60 * 60;

const KEY_PREFIX: string = "probe-read-agent-data";

export enum ProbeReadKind {
  XcpNgPool = "xcp-ng-pool",
  VMwareVCenter = "vmware-vcenter",
}

// A pool or a vCenter a probe reads, which an agent's resource named.
export interface ProbeReadResource {
  kind: ProbeReadKind;
  projectId: ObjectID;
  resourceId: ObjectID;
  // The connection a pool is read through; empty for a vCenter.
  connectionName: string;
}

// What one batch left out of one pool or vCenter.
export interface AgentDataLeftOut {
  resource: ProbeReadResource;
  datapoints: number;
  // The agent's version, as it stamped it.
  agentVersion: string;
  // The Xen Orchestra an XCP-ng Agent reads (xen_orchestra.name), if it says.
  xenOrchestraName: string | null;
}

function isObject(value: JSONValue | undefined): value is JSONObject {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

// A resource's string attribute, trimmed; null when it has none.
export function readStringAttribute(
  attributes: JSONArray,
  key: string,
): string | null {
  for (const attribute of attributes) {
    if (!isObject(attribute) || attribute["key"] !== key) {
      continue;
    }

    const value: JSONValue | undefined = attribute["value"];
    const text: unknown = isObject(value) ? value["stringValue"] : undefined;

    if (typeof text === "string" && text.trim()) {
      return text.trim();
    }
  }

  return null;
}

// Every datapoint of a resource's metrics, of whichever kind.
export function countResourceDatapoints(resourceMetric: JSONObject): number {
  let count: number = 0;
  const scopeMetrics: JSONValue | undefined = resourceMetric["scopeMetrics"];

  for (const scope of Array.isArray(scopeMetrics) ? scopeMetrics : []) {
    const metrics: JSONValue | undefined = isObject(scope)
      ? scope["metrics"]
      : undefined;

    for (const metric of Array.isArray(metrics) ? metrics : []) {
      if (!isObject(metric)) {
        continue;
      }

      for (const kind of [
        "gauge",
        "sum",
        "histogram",
        "exponentialHistogram",
        "summary",
      ]) {
        const body: JSONValue | undefined = metric[kind];

        if (isObject(body) && Array.isArray(body["dataPoints"])) {
          count += (body["dataPoints"] as JSONArray).length;
        }
      }
    }
  }

  return count;
}

/*
 * Whether a vCenter is the probe's: switched to it, with a probe collection
 * that succeeded since its account was last saved.
 */
export function isVCenterCollectedByProbe(vcenter: {
  collectionMethod?: VMwareCollectionMethod | string | null | undefined;
  lastSuccessfulCollectionAt?: Date | string | null | undefined;
  vcenterCredentialsUpdatedAt?: Date | string | null | undefined;
}): boolean {
  if (vcenter.collectionMethod !== VMwareCollectionMethod.Probe) {
    return false;
  }

  if (!vcenter.lastSuccessfulCollectionAt) {
    return false;
  }

  const succeededAt: number = new Date(
    vcenter.lastSuccessfulCollectionAt,
  ).getTime();

  if (!Number.isFinite(succeededAt)) {
    return false;
  }

  if (!vcenter.vcenterCredentialsUpdatedAt) {
    return true;
  }

  const savedAt: number = new Date(
    vcenter.vcenterCredentialsUpdatedAt,
  ).getTime();

  return !Number.isFinite(savedAt) || succeededAt >= savedAt;
}

// Whether a pool is the probe's: read through a connection that took it over.
export function isXcpNgPoolReadByProbe(pool: {
  collectionMethod?: XcpNgCollectionMethod | string | null | undefined;
  xcpNgConnectionId?: { toString: () => string } | string | null | undefined;
}): boolean {
  return (
    pool.collectionMethod === XcpNgCollectionMethod.Probe &&
    Boolean(pool.xcpNgConnectionId && pool.xcpNgConnectionId.toString().trim())
  );
}

// "1,234,567": a count in the feed's English.
export function formatCount(count: number): string {
  return Math.max(0, Math.round(count)).toLocaleString("en-US");
}

/*
 * What the feed says: the agent still sends it and is left out, how much
 * since the feed last said so - or, the first time, of its latest data -
 * and how to stop it.
 */
export function getAgentDataLeftOutFeedLine(data: {
  kind: ProbeReadKind;
  connectionName: string;
  agentVersion: string;
  xenOrchestraName: string | null;
  leftOutDatapoints: number;
  // Whether what was counted holds more than the batch that told it.
  isSinceLastLine: boolean;
}): { feedInfo: MarkdownText; moreInformation: MarkdownText } {
  const when: string = data.isSinceLastLine
    ? "since this feed last said so"
    : "of its latest data";
  const datapoints: string = `${formatCount(data.leftOutDatapoints)} ${
    data.leftOutDatapoints === 1 ? "datapoint" : "datapoints"
  }`;

  if (data.kind === ProbeReadKind.XcpNgPool) {
    const reads: MarkdownText = data.xenOrchestraName
      ? mdText`, reading Xen Orchestra ${FeedMarkdown.code(data.xenOrchestraName)}`
      : mdText``;

    return {
      feedInfo: mdText`🔌 The XCP-ng Agent still sends this pool's data, and OneUptime leaves it out: a probe reads the pool through ${FeedMarkdown.code(
        data.connectionName || "its connection",
      )}, so every series would arrive twice. Left out ${when}: ${datapoints}, from XCP-ng Agent ${FeedMarkdown.code(
        data.agentVersion,
      )}${reads}.`,
      moreInformation: mdText`Stop the XCP-ng Agent that reads this pool - its container, or the oneuptime-xcp-ng-agent service - and this note stops. To read the pool with the agent again, choose Use the XCP-ng Agent under Data Collection on the pool's Settings. OneUptime says this at most once a day while the agent's data keeps coming.`,
    };
  }

  return {
    feedInfo: mdText`🔌 The VMware agent still sends this vCenter's data, and OneUptime leaves it out: a probe collects this vCenter, so every series would arrive twice. Left out ${when}: ${datapoints}, from VMware agent ${FeedMarkdown.code(
      data.agentVersion,
    )}.`,
    moreInformation: mdText`Stop the VMware agent that collects this vCenter - its container, or the oneuptime-vmware-agent service - and this note stops. To collect the vCenter with the agent again, choose Use the VMware Agent under Data Collection on the vCenter's Settings. OneUptime says this at most once a day while the agent's data keeps coming.`,
  };
}

/*
 * The pool or vCenter of the project an agent's resource names, when a
 * probe reads it; null when the agent is its reader, it is not registered
 * yet, or it could not be read - its data is kept then.
 */
const xcpNgPoolLookups: InProcessMemo<ProbeReadResource | null> =
  new InProcessMemo<ProbeReadResource | null>({
    ttlInMs: PROBE_READ_LOOKUP_TTL_IN_MS,
    maxEntries: 20000,
  });

const vmwareVCenterLookups: InProcessMemo<ProbeReadResource | null> =
  new InProcessMemo<ProbeReadResource | null>({
    ttlInMs: PROBE_READ_LOOKUP_TTL_IN_MS,
    maxEntries: 20000,
  });

export default class ProbeReadAgentData {
  // Exported for tests: forgets every lookup this worker kept.
  public static clearLookups(): void {
    xcpNgPoolLookups.clear();
    vmwareVCenterLookups.clear();
  }

  /*
   * The pool or vCenter a probe reads that this resource of an agent's
   * batch names - the data to leave out - or null: the resource is not the
   * shipped agent's, names neither, or names one no probe reads.
   */
  public static async findProbeReadResourceOf(data: {
    projectId: ObjectID;
    attributes: JSONArray;
  }): Promise<ProbeReadResource | null> {
    if (!readStringAttribute(data.attributes, AGENT_VERSION_ATTRIBUTE)) {
      return null;
    }

    const poolIdentifier: string = XcpNgTelemetryUtil.normalizePoolIdentifier(
      readStringAttribute(data.attributes, XCP_NG_POOL_ID_ATTRIBUTE),
    );

    if (poolIdentifier) {
      return await ProbeReadAgentData.findProbeReadXcpNgPool({
        projectId: data.projectId,
        poolIdentifier: poolIdentifier,
      });
    }

    const vcenterName: string | null = readStringAttribute(
      data.attributes,
      VMWARE_VCENTER_NAME_ATTRIBUTE,
    );

    if (vcenterName) {
      return await ProbeReadAgentData.findProbeCollectedVCenter({
        projectId: data.projectId,
        vcenterName: vcenterName,
      });
    }

    return null;
  }

  public static async findProbeReadXcpNgPool(data: {
    projectId: ObjectID;
    poolIdentifier: string;
  }): Promise<ProbeReadResource | null> {
    const key: string = `${data.projectId.toString()}:${data.poolIdentifier}`;
    const known: ProbeReadResource | null | undefined =
      xcpNgPoolLookups.get(key);

    if (known !== undefined) {
      return known;
    }

    try {
      const pool: XcpNgPool | null = await XcpNgPoolService.findOneBy({
        query: {
          projectId: data.projectId,
          poolIdentifier: QueryHelper.findWithSameText(data.poolIdentifier),
        },
        select: {
          _id: true,
          collectionMethod: true,
          xcpNgConnectionId: true,
          xcpNgConnection: {
            name: true,
          },
        },
        props: {
          isRoot: true,
        },
      });

      const found: ProbeReadResource | null =
        pool?.id && isXcpNgPoolReadByProbe(pool)
          ? {
              kind: ProbeReadKind.XcpNgPool,
              projectId: data.projectId,
              resourceId: pool.id,
              connectionName:
                (pool.xcpNgConnection as XcpNgConnection | undefined)?.name ||
                "",
            }
          : null;

      xcpNgPoolLookups.set(key, found);

      return found;
    } catch (error) {
      logger.warn(
        `Could not tell whether a probe reads XCP-ng pool ${data.poolIdentifier}, so the agent's data for it is kept: ${
          error instanceof Error ? error.message : String(error)
        }`,
        { projectId: data.projectId.toString() },
      );
      return null;
    }
  }

  public static async findProbeCollectedVCenter(data: {
    projectId: ObjectID;
    vcenterName: string;
  }): Promise<ProbeReadResource | null> {
    const key: string = `${data.projectId.toString()}:${data.vcenterName.toLowerCase()}`;
    const known: ProbeReadResource | null | undefined =
      vmwareVCenterLookups.get(key);

    if (known !== undefined) {
      return known;
    }

    try {
      const vcenter: VMwareVCenter | null =
        await VMwareVCenterService.findOneBy({
          query: {
            projectId: data.projectId,
            name: QueryHelper.findWithSameText(data.vcenterName),
          },
          select: {
            _id: true,
            collectionMethod: true,
            lastSuccessfulCollectionAt: true,
            vcenterCredentialsUpdatedAt: true,
          },
          props: {
            isRoot: true,
          },
        });

      const found: ProbeReadResource | null =
        vcenter?.id && isVCenterCollectedByProbe(vcenter)
          ? {
              kind: ProbeReadKind.VMwareVCenter,
              projectId: data.projectId,
              resourceId: vcenter.id,
              connectionName: "",
            }
          : null;

      vmwareVCenterLookups.set(key, found);

      return found;
    } catch (error) {
      logger.warn(
        `Could not tell whether a probe collects VMware vCenter ${data.vcenterName}, so the agent's data for it is kept: ${
          error instanceof Error ? error.message : String(error)
        }`,
        { projectId: data.projectId.toString() },
      );
      return null;
    }
  }

  /*
   * Counts what a batch left out of a pool or vCenter, and - the first time
   * in a day - says so on its feed, with all that was left out since the
   * feed last said so. Best effort: with Valkey out of reach nothing is
   * counted or said, and the data is still left out. Never throws.
   */
  public static async noteLeftOut(leftOut: AgentDataLeftOut): Promise<void> {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected() || leftOut.datapoints <= 0) {
      return;
    }

    const resource: ProbeReadResource = leftOut.resource;
    const base: string = `${KEY_PREFIX}:${resource.kind}:${resource.resourceId.toString()}`;
    const countKey: string = `${base}:left-out`;
    const notedKey: string = `${base}:noted`;

    try {
      const counted: number = Number(
        await client.incrby(countKey, leftOut.datapoints),
      );
      await client.expire(countKey, LEFT_OUT_COUNT_TTL_IN_SECONDS);

      const isFirstToday: boolean =
        (await client.set(
          notedKey,
          String(Date.now()),
          "EX",
          LEFT_OUT_NOTICE_EVERY_IN_SECONDS,
          "NX",
        )) === "OK";

      if (!isFirstToday) {
        return;
      }

      // Told now: what came after this batch is the next line's to count.
      await client.decrby(countKey, counted);

      const line: { feedInfo: MarkdownText; moreInformation: MarkdownText } =
        getAgentDataLeftOutFeedLine({
          kind: resource.kind,
          connectionName: resource.connectionName,
          agentVersion: leftOut.agentVersion,
          xenOrchestraName: leftOut.xenOrchestraName,
          leftOutDatapoints: counted,
          isSinceLastLine: counted > leftOut.datapoints,
        });

      if (resource.kind === ProbeReadKind.XcpNgPool) {
        await XcpNgPoolFeedService.createXcpNgPoolFeedItem({
          xcpNgPoolId: resource.resourceId,
          projectId: resource.projectId,
          xcpNgPoolFeedEventType: XcpNgPoolFeedEventType.XcpNgPoolUpdated,
          displayColor: Yellow500,
          feedInfoInMarkdown: line.feedInfo.toString(),
          moreInformationInMarkdown: line.moreInformation.toString(),
        });
      } else {
        await VMwareVCenterFeedService.createVMwareVCenterFeedItem({
          vmwareVCenterId: resource.resourceId,
          projectId: resource.projectId,
          vmwareVCenterFeedEventType:
            VMwareVCenterFeedEventType.VMwareVCenterUpdated,
          displayColor: Yellow500,
          feedInfoInMarkdown: line.feedInfo.toString(),
          moreInformationInMarkdown: line.moreInformation.toString(),
        });
      }
    } catch (error) {
      logger.warn(
        `Could not count the agent's data left out of ${resource.kind} ${resource.resourceId.toString()}: ${
          error instanceof Error ? error.message : String(error)
        }`,
        { projectId: resource.projectId.toString() },
      );
    }
  }
}

/*
 * One metrics batch's resources: each the agent sent for a pool or a
 * vCenter a probe reads is left out (leavesOut) and tallied, and the tally
 * noted once the batch is done (flush) - one count and at most one feed
 * line per pool or vCenter, however many resources the batch held of it.
 */
export class ProbeReadAgentDataBatch {
  private readonly leftOut: Map<string, AgentDataLeftOut> = new Map();

  public constructor(private readonly projectId: ObjectID) {}

  // Whether the resource is left out: the agent's, for what a probe reads.
  public async leavesOut(resourceMetric: JSONObject): Promise<boolean> {
    const resource: JSONValue | undefined = resourceMetric["resource"];
    const attributes: JSONArray =
      isObject(resource) && Array.isArray(resource["attributes"])
        ? (resource["attributes"] as JSONArray)
        : [];

    const probeRead: ProbeReadResource | null =
      await ProbeReadAgentData.findProbeReadResourceOf({
        projectId: this.projectId,
        attributes: attributes,
      });

    if (!probeRead) {
      return false;
    }

    const key: string = `${probeRead.kind}:${probeRead.resourceId.toString()}`;
    const tally: AgentDataLeftOut = this.leftOut.get(key) || {
      resource: probeRead,
      datapoints: 0,
      agentVersion:
        readStringAttribute(attributes, AGENT_VERSION_ATTRIBUTE) || "",
      xenOrchestraName: readStringAttribute(
        attributes,
        XEN_ORCHESTRA_NAME_ATTRIBUTE,
      ),
    };

    tally.datapoints += countResourceDatapoints(resourceMetric);
    this.leftOut.set(key, tally);

    return true;
  }

  // What the batch left out, by pool or vCenter.
  public getLeftOut(): Array<AgentDataLeftOut> {
    return Array.from(this.leftOut.values());
  }

  // Notes what the batch left out. Never throws.
  public async flush(): Promise<void> {
    for (const leftOut of this.leftOut.values()) {
      await ProbeReadAgentData.noteLeftOut(leftOut);
    }

    this.leftOut.clear();
  }
}
