import KubernetesContainerService, {
  KubernetesPodRef,
} from "Common/Server/Services/KubernetesContainerService";
import KubernetesResourceService, {
  KubernetesInventoryObjectRef,
  getKubernetesInventoryKey,
} from "Common/Server/Services/KubernetesResourceService";
import logger from "Common/Server/Utils/Logger";
import { JSONObject } from "Common/Types/JSON";
import {
  ExtractedInventoryRecord,
  ParsedKubernetesContainerRow,
  ParsedKubernetesResource,
} from "Common/Types/Kubernetes/KubernetesInventoryExtractor";
import ObjectID from "Common/Types/ObjectID";

/*
 * Writes to a cluster the telemetry discovered, and says which cluster they
 * landed on: OtelIngestBaseService.writeForDiscoveredResource, which writes
 * again to the cluster that took the place of one deleted meanwhile.
 */
export type KubernetesClusterWrite = (
  clusterIdStr: string,
  write: (kubernetesClusterId: ObjectID) => Promise<void>,
) => Promise<string | void>;

// A held Log row, and which version of which object it says.
interface HeldLogRow {
  row: JSONObject;
  uid: string | null;
  resourceVersion: string | null | undefined;
}

/*
 * ------------------------------------------------------------------
 * KubernetesInventoryBatch
 *
 * What one batch of k8sobjects records says of each cluster's objects,
 * written to the inventory (KubernetesResource, KubernetesContainer) once
 * the batch's log rows are stored.
 *
 * An object's latest record in the batch is what it says: a watch sends
 * an object once for each change, and several changes can share a batch.
 * Two records of one row in one INSERT ... ON CONFLICT would fail the
 * whole statement, every other object of the cluster with it. A watch's
 * DELETED record deletes the object's row (#12488): it is never stored as
 * a live object.
 *
 * Nearly every object the agent pulls every five minutes is the one it
 * pulled last time (#12488). So the Log row of a live object's record that
 * says which version of the object it is waits (holdLogRow) until the
 * batch has asked Postgres which objects are unchanged since their rows
 * were last written in full (releaseLogRows): those are only seen again,
 * and keep no Log row; every other one's rows are stored, and its row is
 * written in full.
 * ------------------------------------------------------------------
 */
export default class KubernetesInventoryBatch {
  // Each cluster's objects, by their row's key: the latest record of each.
  private readonly clusters: Map<
    string,
    Map<string, ExtractedInventoryRecord>
  > = new Map();

  // Each cluster's held Log rows, by their object's row key.
  private readonly heldLogRows: Map<string, Map<string, Array<HeldLogRow>>> =
    new Map();

  // Each cluster's objects only seen again: written by releaseLogRows.
  private readonly unchanged: Map<string, Set<string>> = new Map();

  /*
   * Whether the Log row of this record may wait for the batch to know if
   * its object changed: a live object's, with its version. A deletion, or
   * a record without a version, is stored as it comes.
   */
  public static canHoldLogRow(record: ExtractedInventoryRecord): boolean {
    return !record.deleted && Boolean(record.resource.resourceVersion);
  }

  public add(data: {
    kubernetesClusterId: ObjectID;
    record: ExtractedInventoryRecord;
  }): void {
    const clusterIdStr: string = data.kubernetesClusterId.toString();
    let objects: Map<string, ExtractedInventoryRecord> | undefined =
      this.clusters.get(clusterIdStr);
    if (!objects) {
      objects = new Map();
      this.clusters.set(clusterIdStr, objects);
    }
    objects.set(getKubernetesInventoryKey(data.record.resource), data.record);
  }

  // Keep the Log row of a record added to the batch until releaseLogRows.
  public holdLogRow(data: {
    kubernetesClusterId: ObjectID;
    record: ExtractedInventoryRecord;
    row: JSONObject;
  }): void {
    const clusterIdStr: string = data.kubernetesClusterId.toString();
    let rows: Map<string, Array<HeldLogRow>> | undefined =
      this.heldLogRows.get(clusterIdStr);
    if (!rows) {
      rows = new Map();
      this.heldLogRows.set(clusterIdStr, rows);
    }
    const key: string = getKubernetesInventoryKey(data.record.resource);
    const held: HeldLogRow = {
      row: data.row,
      uid: data.record.resource.uid,
      resourceVersion: data.record.resource.resourceVersion,
    };
    const ofObject: Array<HeldLogRow> | undefined = rows.get(key);
    if (ofObject) {
      ofObject.push(held);
    } else {
      rows.set(key, [held]);
    }
  }

  public isEmpty(): boolean {
    return this.clusters.size === 0;
  }

  /*
   * Write that the objects unchanged since their rows were last written in
   * full were seen, and their verdicts now
   * (KubernetesResourceService.touchUnchanged), and give back every other
   * held Log row, to be stored. A row goes only when it says what its
   * object's row holds: the version of the object the batch's latest
   * record of it found unchanged. A record of another version in the same
   * batch - a watch's earlier change - keeps its row. Before the log rows
   * are stored, so a batch that fails to store them writes no row in full,
   * and its retry finds every changed object still changed. A failure is
   * logged, and every held row is given back: the batch is stored as it
   * would have been before #12488.
   */
  public async releaseLogRows(data: {
    projectId: ObjectID;
  }): Promise<Array<JSONObject>> {
    const released: Array<JSONObject> = [];

    for (const [clusterIdStr, objects] of this.clusters.entries()) {
      const seen: Array<ParsedKubernetesResource> = [];
      for (const record of objects.values()) {
        if (KubernetesInventoryBatch.canHoldLogRow(record)) {
          seen.push(record.resource);
        }
      }

      let unchanged: Set<string> = new Set();
      if (seen.length > 0) {
        try {
          unchanged = await KubernetesResourceService.touchUnchanged({
            projectId: data.projectId,
            kubernetesClusterId: new ObjectID(clusterIdStr),
            resources: seen,
          });
        } catch (err) {
          logger.error(
            `Error writing unchanged KubernetesResource inventory for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      }
      this.unchanged.set(clusterIdStr, unchanged);

      for (const [key, held] of this.heldLogRows.get(clusterIdStr) || []) {
        // What the object's row holds now, when it was found unchanged.
        const holds: ExtractedInventoryRecord | undefined = unchanged.has(key)
          ? objects.get(key)
          : undefined;
        for (const heldRow of held) {
          if (
            !holds ||
            heldRow.uid !== holds.resource.uid ||
            heldRow.resourceVersion !== holds.resource.resourceVersion
          ) {
            released.push(heldRow.row);
          }
        }
      }
      this.heldLogRows.delete(clusterIdStr);
    }

    // A row held for a cluster the batch has no object of: never, but kept.
    for (const rows of this.heldLogRows.values()) {
      for (const held of rows.values()) {
        for (const heldRow of held) {
          released.push(heldRow.row);
        }
      }
    }
    this.heldLogRows.clear();

    return released;
  }

  /*
   * Write what the batch said, cluster by cluster: the objects it sent,
   * then the ones it said were deleted, then the containers of its pods -
   * after their pods, so a container's pod row is there whenever the
   * container's is. An object releaseLogRows found unchanged is not
   * written again; its pod's containers are, as each snapshot writes them.
   * A failure is logged and never fails the batch: its log rows are
   * stored, and the next snapshot writes the object again.
   */
  public async flush(data: {
    projectId: ObjectID;
    write: KubernetesClusterWrite;
  }): Promise<void> {
    for (const [clusterIdStr, objects] of this.clusters.entries()) {
      const unchanged: Set<string> =
        this.unchanged.get(clusterIdStr) || new Set();
      const sent: Array<ExtractedInventoryRecord> = [];
      const changed: Array<ParsedKubernetesResource> = [];
      const deleted: Array<ExtractedInventoryRecord> = [];
      for (const [key, record] of objects.entries()) {
        if (record.deleted) {
          deleted.push(record);
          continue;
        }
        sent.push(record);
        if (!unchanged.has(key)) {
          changed.push(record.resource);
        }
      }

      let liveClusterIdStr: string = clusterIdStr;

      if (changed.length > 0) {
        try {
          liveClusterIdStr =
            (await data.write(
              clusterIdStr,
              async (kubernetesClusterId: ObjectID): Promise<void> => {
                await KubernetesResourceService.bulkUpsert({
                  projectId: data.projectId,
                  kubernetesClusterId,
                  resources: changed,
                });
              },
            )) || clusterIdStr;
        } catch (err) {
          logger.error(
            `Error upserting KubernetesResource inventory for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      }

      if (deleted.length > 0) {
        try {
          await this.deleteObjects({
            projectId: data.projectId,
            kubernetesClusterId: new ObjectID(liveClusterIdStr),
            deleted,
          });
        } catch (err) {
          logger.error(
            `Error deleting KubernetesResource inventory for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      }

      const containers: Array<ParsedKubernetesContainerRow> = sent.flatMap(
        (
          record: ExtractedInventoryRecord,
        ): Array<ParsedKubernetesContainerRow> => {
          return record.containers;
        },
      );
      if (containers.length > 0) {
        try {
          await data.write(
            liveClusterIdStr,
            async (kubernetesClusterId: ObjectID): Promise<void> => {
              await KubernetesContainerService.bulkUpsert({
                projectId: data.projectId,
                kubernetesClusterId,
                containers,
              });
            },
          );
        } catch (err) {
          logger.error(
            `Error upserting KubernetesContainer inventory for cluster ${clusterIdStr}: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      }
    }
  }

  // The objects a watch said were deleted go, and with each pod that went, its containers.
  private async deleteObjects(data: {
    projectId: ObjectID;
    kubernetesClusterId: ObjectID;
    deleted: Array<ExtractedInventoryRecord>;
  }): Promise<void> {
    const gone: Array<KubernetesInventoryObjectRef> =
      await KubernetesResourceService.deleteObjects({
        projectId: data.projectId,
        kubernetesClusterId: data.kubernetesClusterId,
        objects: data.deleted.map(
          (record: ExtractedInventoryRecord): KubernetesInventoryObjectRef => {
            return {
              kind: record.resource.kind,
              namespaceKey: record.resource.namespaceKey,
              name: record.resource.name,
              uid: record.resource.uid,
            };
          },
        ),
      });

    const pods: Array<KubernetesPodRef> = gone
      .filter((object: KubernetesInventoryObjectRef): boolean => {
        return object.kind === "Pod";
      })
      .map((object: KubernetesInventoryObjectRef): KubernetesPodRef => {
        return { podNamespaceKey: object.namespaceKey, podName: object.name };
      });
    if (pods.length > 0) {
      await KubernetesContainerService.deleteForPods({
        projectId: data.projectId,
        kubernetesClusterId: data.kubernetesClusterId,
        pods,
      });
    }
  }
}
