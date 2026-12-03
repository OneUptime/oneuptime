import KubernetesContainerService, {
  KubernetesPodRef,
} from "Common/Server/Services/KubernetesContainerService";
import KubernetesResourceService, {
  KubernetesInventoryObjectRef,
  getKubernetesInventoryKey,
} from "Common/Server/Services/KubernetesResourceService";
import logger from "Common/Server/Utils/Logger";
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
 * ------------------------------------------------------------------
 */
export default class KubernetesInventoryBatch {
  // Each cluster's objects, by their row's key: the latest record of each.
  private readonly clusters: Map<
    string,
    Map<string, ExtractedInventoryRecord>
  > = new Map();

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

  public isEmpty(): boolean {
    return this.clusters.size === 0;
  }

  /*
   * Write what the batch said, cluster by cluster: the objects it sent,
   * then the ones it said were deleted, then the containers of its pods -
   * after their pods, so a container's pod row is there whenever the
   * container's is. A failure is logged and never fails the batch: its log
   * rows are stored, and the next snapshot writes the object again.
   */
  public async flush(data: {
    projectId: ObjectID;
    write: KubernetesClusterWrite;
  }): Promise<void> {
    for (const [clusterIdStr, objects] of this.clusters.entries()) {
      const sent: Array<ExtractedInventoryRecord> = [];
      const deleted: Array<ExtractedInventoryRecord> = [];
      for (const record of objects.values()) {
        (record.deleted ? deleted : sent).push(record);
      }

      let liveClusterIdStr: string = clusterIdStr;

      if (sent.length > 0) {
        try {
          liveClusterIdStr =
            (await data.write(
              clusterIdStr,
              async (kubernetesClusterId: ObjectID): Promise<void> => {
                await KubernetesResourceService.bulkUpsert({
                  projectId: data.projectId,
                  kubernetesClusterId,
                  resources: sent.map(
                    (
                      record: ExtractedInventoryRecord,
                    ): ParsedKubernetesResource => {
                      return record.resource;
                    },
                  ),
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
