import { EVERY_THREE_HOURS } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import JobRotation from "Common/Server/Utils/JobRotation";
import logger from "Common/Server/Utils/Logger";
import InventoryItemService from "Common/Server/Services/InventoryItemService";
import InventoryItemRelationshipService from "Common/Server/Services/InventoryItemRelationshipService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import EntitySource from "Common/Types/Telemetry/EntitySource";
import EntityType from "Common/Types/Telemetry/EntityType";

/*
 * InventoryItem:PruneStaleEntities
 *
 * The entity registry is populated forward-only at ingest and `lastSeenAt`
 * is bumped (throttled to the reconcile fence window, ~5 min) for as long
 * as an entity keeps emitting telemetry. So a row whose lastSeenAt exceeds
 * its type's TTL is genuinely gone (pod rescheduled, host decommissioned,
 * service deleted) — hard-delete it. Per-type TTLs reflect churn: pods /
 * deployments / instances cycle daily, nodes / namespaces weekly, and
 * service / host / cluster identities are long-lived.
 *
 * That reasoning holds for `EntitySource.Discovered` and nothing else, so
 * both sweeps below are scoped to it. Inventory-mirrored rows are kept in
 * step by their owning table's hooks and manual CIs are owned by the user;
 * neither has anything bumping `lastSeenAt`, which makes an aged
 * `lastSeenAt` on those rows meaningless rather than a death certificate.
 * The inventory-mirrored and manual entity types are additionally absent
 * from ENTITY_TTL_HOURS below, so they are unreachable by this sweep by
 * two independent mechanisms — belt and braces, because the failure mode
 * is silent deletion of user data.
 *
 * Relationship edges are pruned by lastSeenAt ONLY (no endpoint-existence
 * sweep — an endpoint disappearing is the entity prune's own concern). A
 * single 30-day TTL (the longest entity TTL) is used for all edges: a
 * still-active edge is re-bumped every fence window, and an edge whose
 * short-lived endpoint was already pruned dangles harmlessly (topology
 * reads join through the registry) until this TTL reaps it.
 *
 * Deletes are batched (limit + loop) so a huge stale backlog never holds
 * one giant transaction, and no batch is started once the run's deadline
 * has passed: the next run carries on, from the sweep after the one this
 * run started last (#12154).
 */

const ENTITY_TTL_HOURS: ReadonlyMap<EntityType, number> = new Map<
  EntityType,
  number
>([
  [EntityType.KubernetesPod, 24],
  [EntityType.KubernetesDeployment, 24],
  [EntityType.ServiceInstance, 24],
  [EntityType.Container, 24],
  [EntityType.Process, 24],
  [EntityType.ProxmoxGuest, 24],
  [EntityType.OpenStackInstance, 24],
  /*
   * A VM is the vSphere analog of a Proxmox guest: cloned, deleted and
   * re-created daily, so it ages out on the same 24h clock. ESXi hosts,
   * clusters and datastores are weekly like k8s nodes/namespaces; the
   * vCenter itself is a long-lived identity like the other cluster roots.
   */
  [EntityType.VMwareVirtualMachine, 24],
  [EntityType.KubernetesNode, 7 * 24],
  [EntityType.KubernetesNamespace, 7 * 24],
  [EntityType.ProxmoxNode, 7 * 24],
  [EntityType.OpenStackHypervisor, 7 * 24],
  [EntityType.VMwareHost, 7 * 24],
  [EntityType.VMwareCluster, 7 * 24],
  [EntityType.VMwareDatastore, 7 * 24],
  /*
   * Dependency endpoints inferred from client spans. Re-bumped every
   * ComputeServiceDependencies run while any service still calls them, so a
   * week of silence means the dependency is gone (a migrated database, a
   * retired third-party API) — weekly like the other mid-churn types.
   */
  [EntityType.Database, 7 * 24],
  [EntityType.RemoteService, 7 * 24],
  [EntityType.TelemetrySdk, 30 * 24],
  [EntityType.Service, 30 * 24],
  [EntityType.Host, 30 * 24],
  [EntityType.KubernetesCluster, 30 * 24],
  [EntityType.ProxmoxCluster, 30 * 24],
  [EntityType.OpenStackCloud, 30 * 24],
  [EntityType.CephCluster, 30 * 24],
  /*
   * A storage array is a long-lived root identity like a Ceph cluster; its
   * volumes, hosts and other objects are inventory rows, not entities.
   */
  [EntityType.StorageArray, 30 * 24],
  [EntityType.VMwareVCenter, 30 * 24],
  /*
   * An XCP-ng pool is a long-lived root identity like a vCenter, keyed on
   * its XAPI UUID; its hosts, VMs and storage repositories are inventory
   * rows, not entities.
   */
  [EntityType.XcpNgPool, 30 * 24],
  /*
   * Discovered from `docker.swarm.cluster.name` on agent telemetry, so it is
   * bumped like any other discovered row and has to age out like one. It was
   * simply missed when the Docker Swarm types were added after this map, and
   * a type that is promoted but absent here is unreachable by the sweep —
   * meaning a decommissioned swarm, or a row left behind by an identity
   * change, stays in Inventory forever. The other three swarm types are
   * declared but never resolved from a resource (their inventory arrives as
   * JSON-line logs), so they mint no discovered rows and need no TTL.
   */
  [EntityType.DockerSwarmCluster, 30 * 24],
]);

// Edges carry no entity type, so they get the longest entity TTL.
const RELATIONSHIP_TTL_HOURS: number = 30 * 24;

export const PRUNE_STALE_ENTITIES_JOB_NAME: string =
  "TelemetryEntity:PruneStaleEntities";

/*
 * A quarter of an hour of the three between runs. No batch is started once
 * it has passed: a large backlog is deleted over a few runs, not in one that
 * holds the database for as long as it takes. It was the 5-minute default,
 * which only marked a longer run failed while its deletes went on (#12154).
 */
export const PRUNE_STALE_ENTITIES_TIME_LIMIT_MS: number = 15 * 60 * 1000;

// The edges' sweep, among the entity types' (whose keys are their types).
export const PRUNE_STALE_RELATIONSHIPS_KEY: string =
  "InventoryItemRelationship";

interface StaleSweep {
  key: string;
  run: () => Promise<void>;
  failure: string;
}

async function deleteStaleEntities(data: {
  entityType: EntityType;
  cutoff: Date;
  deadline: JobDeadline;
}): Promise<number> {
  let total: number = 0;
  let deleted: number = 0;
  do {
    // No batch once the run's deadline has passed: the next run carries on.
    if (data.deadline.hasPassed()) {
      break;
    }

    deleted = await InventoryItemService.hardDeleteBy({
      query: {
        entityType: data.entityType,
        lastSeenAt: QueryHelper.lessThan(data.cutoff),
        /*
         * Discovered rows ONLY. `lastSeenAt` is a staleness signal solely
         * because ingest re-bumps it every reconcile window; for the other
         * two sources nothing does, so their lastSeenAt is frozen at create
         * time and every one of them crosses any TTL simply by existing long
         * enough. Without this predicate the sweep deletes every manually
         * created CI and every inventory-mirrored row on its first run past
         * the shortest TTL. See EntitySource.
         */
        source: EntitySource.Discovered,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: { isRoot: true },
    });
    total += deleted;
  } while (deleted > 0);
  return total;
}

async function deleteStaleRelationships(data: {
  cutoff: Date;
  deadline: JobDeadline;
}): Promise<number> {
  let total: number = 0;
  let deleted: number = 0;
  do {
    if (data.deadline.hasPassed()) {
      break;
    }

    deleted = await InventoryItemRelationshipService.hardDeleteBy({
      query: {
        lastSeenAt: QueryHelper.lessThan(data.cutoff),
        // Discovered edges only — see the source note in the header.
        source: EntitySource.Discovered,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: { isRoot: true },
    });
    total += deleted;
  } while (deleted > 0);
  return total;
}

RunCron(
  PRUNE_STALE_ENTITIES_JOB_NAME,
  {
    schedule: EVERY_THREE_HOURS,
    runOnStartup: false,
    timeoutInMS: PRUNE_STALE_ENTITIES_TIME_LIMIT_MS,
  },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    try {
      let totalEntities: number = 0;
      let totalEdges: number = 0;

      const sweeps: Array<StaleSweep> = Array.from(
        ENTITY_TTL_HOURS.entries(),
      ).map(([entityType, ttlHours]: [EntityType, number]): StaleSweep => {
        return {
          key: entityType,
          run: async (): Promise<void> => {
            totalEntities += await deleteStaleEntities({
              entityType,
              cutoff: OneUptimeDate.getSomeHoursAgo(ttlHours),
              deadline,
            });
          },
          failure: `entity prune failed for type ${entityType}`,
        };
      });

      sweeps.push({
        key: PRUNE_STALE_RELATIONSHIPS_KEY,
        run: async (): Promise<void> => {
          totalEdges += await deleteStaleRelationships({
            cutoff: OneUptimeDate.getSomeHoursAgo(RELATIONSHIP_TTL_HOURS),
            deadline,
          });
        },
        failure: "relationship prune failed",
      });

      /*
       * A sweep at a time, from the one after the sweep the last run started
       * last: a run its deadline stopped in one type's backlog is followed by
       * one that starts with the next type, so no type waits behind another's
       * backlog for more than a run.
       */
      await JobRotation.forEach({
        jobName: PRUNE_STALE_ENTITIES_JOB_NAME,
        items: sweeps,
        getKey: (sweep: StaleSweep): string => {
          return sweep.key;
        },
        deadline: deadline,
        work: (sweep: StaleSweep): Promise<void> => {
          return sweep.run();
        },
        onError: (sweep: StaleSweep, err: unknown): void => {
          logger.error(
            `PruneStaleEntities: ${sweep.failure}: ${err instanceof Error ? err.message : String(err)}`,
          );
        },
      });

      if (totalEntities > 0 || totalEdges > 0) {
        logger.debug(
          `PruneStaleEntities: pruned ${totalEntities} stale InventoryItem row(s) and ${totalEdges} InventoryItemRelationship row(s).`,
        );
      }
    } catch (err) {
      logger.error(
        `PruneStaleEntities cron failed: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  },
);
