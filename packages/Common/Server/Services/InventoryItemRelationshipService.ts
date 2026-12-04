import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/InventoryItemRelationship";
import ObjectID from "../../Types/ObjectID";
import OneUptimeDate from "../../Types/Date";
import logger from "../Utils/Logger";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import { EntityRelationshipEdge } from "../../Utils/Telemetry/EntityRelationship";
import EntitySource from "../../Types/Telemetry/EntitySource";
import { reconcileByNaturalKey } from "../Utils/Telemetry/EntityRegistry";
import QueryDeepPartialEntity from "../../Types/Database/PartialEntity";
import {
  CoarseLastSeenAtBackfillPage,
  CoarseLastSeenAtBackfillStatement,
  buildCoarseLastSeenAtBackfillStatement,
  readCoarseLastSeenAtBackfillPage,
} from "../Utils/Telemetry/InventoryLastSeen";

export class InventoryItemRelationshipService extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /**
   * Forward-only topology reconciliation: upsert a row per directed edge and
   * bump `lastSeenAt`. Resilient — a topology-graph failure must never break
   * signal ingest, so every error is swallowed (logged). Callers throttle
   * this (see `reconcileEntityRegistryThrottled` in
   * `Common/Server/Utils/Telemetry/EntityRegistry`), and only pass edges
   * among registry-promoted entities so every edge endpoint has a row.
   */
  @CaptureSpan()
  public async reconcileRelationships(data: {
    projectId: ObjectID;
    edges: Array<EntityRelationshipEdge>;
  }): Promise<void> {
    for (const edge of data.edges) {
      try {
        await this.upsertRelationship({ projectId: data.projectId, edge });
      } catch (err) {
        logger.error(
          `InventoryItemRelationshipService: failed to upsert edge ${edge.fromEntityKey}-[${edge.relationshipType}]->${edge.toEntityKey}:`,
        );
        logger.error(err as Error);
      }
    }
  }

  private async upsertRelationship(data: {
    projectId: ObjectID;
    edge: EntityRelationshipEdge;
  }): Promise<void> {
    const { projectId, edge } = data;
    const now: Date = OneUptimeDate.getCurrentDate();

    await reconcileByNaturalKey({
      service: this,
      query: {
        projectId,
        fromEntityKey: edge.fromEntityKey,
        toEntityKey: edge.toEntityKey,
        relationshipType: edge.relationshipType,
      },
      lastSeenAt: now,
      describe: `edge ${edge.fromEntityKey}-[${edge.relationshipType}]->${edge.toEntityKey}`,
      rowFenceId: `${projectId.toString()}:${edge.fromEntityKey}:${edge.toEntityKey}:${edge.relationshipType}`,
      buildModel: () => {
        const model: Model = new Model();
        model.projectId = projectId;
        model.fromEntityKey = edge.fromEntityKey;
        model.toEntityKey = edge.toEntityKey;
        model.relationshipType = edge.relationshipType;
        // Explicit: this is what makes the edge eligible for stale pruning.
        model.source = EntitySource.Discovered;
        model.firstSeenAt = now;
        model.lastSeenAt = now;
        // The prune's copy of lastSeenAt (InventoryLastSeen): found from the start.
        model.coarseLastSeenAt = now;
        if (edge.metrics) {
          model.callCount = edge.metrics.callCount;
          model.errorCount = edge.metrics.errorCount;
          model.avgDurationMs = edge.metrics.avgDurationMs;
        }
        return model;
      },
      /*
       * Metrics describe the latest window only, so each bump replaces
       * them wholesale. Metric-less edges (co-occurrence) keep whatever
       * is stored — always null for them. Cast like the scaffold's own
       * buildBump: checking the literal against the unresolved mapped
       * type trips TS2589 on this model.
       */
      buildUpdate: (): QueryDeepPartialEntity<Model> => {
        if (!edge.metrics) {
          return {} as QueryDeepPartialEntity<Model>;
        }
        return {
          callCount: edge.metrics.callCount,
          errorCount: edge.metrics.errorCount,
          avgDurationMs: edge.metrics.avgDurationMs,
        } as unknown as QueryDeepPartialEntity<Model>;
      },
    });
  }

  /*
   * One page of the coarseLastSeenAt backfill, for the data migration
   * BackfillInventoryCoarseLastSeenAt: see
   * buildCoarseLastSeenAtBackfillStatement.
   */
  @CaptureSpan()
  public async backfillCoarseLastSeenAtPage(data: {
    afterId?: string | undefined;
    limit: number;
  }): Promise<CoarseLastSeenAtBackfillPage> {
    const statement: CoarseLastSeenAtBackfillStatement =
      buildCoarseLastSeenAtBackfillStatement({
        tableName: "InventoryItemRelationship",
        afterId: data.afterId,
        limit: data.limit,
      });

    return readCoarseLastSeenAtBackfillPage(
      await this.getRepository().manager.query(statement.sql, statement.params),
    );
  }
}

export default new InventoryItemRelationshipService();
