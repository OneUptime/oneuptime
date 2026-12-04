import DataMigrationBase from "./DataMigrationBase";
import InventoryItemService from "Common/Server/Services/InventoryItemService";
import InventoryItemRelationshipService from "Common/Server/Services/InventoryItemRelationshipService";
import { CoarseLastSeenAtBackfillPage } from "Common/Server/Utils/Telemetry/InventoryLastSeen";
import logger from "Common/Server/Utils/Logger";

/*
 * InventoryItem.coarseLastSeenAt and InventoryItemRelationship.coarseLastSeenAt
 * (#12217), added by the schema migration AddInventoryCoarseLastSeenAt:
 * lastSeenAt a day at a time, the column the prune of what telemetry stopped
 * reporting (InventoryItem:PruneStaleEntities) now finds its candidates by,
 * so the entity registry's bump of lastSeenAt changes no indexed column and
 * can be a HOT update (see InventoryLastSeen).
 *
 * Every discovered row telemetry still reports gets it on its next bump,
 * within five minutes. The ones it no longer reports - exactly the ones the
 * prune is for - would never get it, so this copies lastSeenAt into it for
 * every discovered row that was seen and has none, a table at a time and a
 * page at a time by id (backfillCoarseLastSeenAtPage). Until it has run, the
 * prune does not find those rows, so it keeps them: it removes less while
 * this runs, never more.
 *
 * Postgres only. Safe to run twice at once: a row is written only while it
 * still has no coarseLastSeenAt, checked again on the row being written, so
 * two runs - or a run and a bump - never write one row twice. A page that
 * fails is tried again; one that keeps failing stops the run, which is not
 * recorded as done, so the next boot carries on from the rows still to write.
 */

export const PAGE_SIZE: number = 1000;

// Tries one page gets, so a lock timeout against a bump is not the end.
export const PAGE_ATTEMPTS: number = 3;

interface BackfilledTable {
  // What the log calls its rows.
  rows: string;
  readPage: (data: {
    afterId?: string | undefined;
    limit: number;
  }) => Promise<CoarseLastSeenAtBackfillPage>;
}

export default class BackfillInventoryCoarseLastSeenAt extends DataMigrationBase {
  public constructor() {
    super("BackfillInventoryCoarseLastSeenAt");
  }

  public override async migrate(): Promise<void> {
    const tables: Array<BackfilledTable> = [
      {
        rows: "items",
        readPage: (data: {
          afterId?: string | undefined;
          limit: number;
        }): Promise<CoarseLastSeenAtBackfillPage> => {
          return InventoryItemService.backfillCoarseLastSeenAtPage(data);
        },
      },
      {
        rows: "relationships",
        readPage: (data: {
          afterId?: string | undefined;
          limit: number;
        }): Promise<CoarseLastSeenAtBackfillPage> => {
          return InventoryItemRelationshipService.backfillCoarseLastSeenAtPage(
            data,
          );
        },
      },
    ];

    for (const table of tables) {
      await this.backfill(table);
    }
  }

  public override async rollback(): Promise<void> {
    // The columns go with the schema migration's down(); nothing to undo here.
    return;
  }

  private async backfill(table: BackfilledTable): Promise<void> {
    let afterId: string | undefined = undefined;
    let written: number = 0;
    let pages: number = 0;

    while (true) {
      const page: CoarseLastSeenAtBackfillPage = await this.readPage(
        table,
        afterId,
      );
      written += page.written;
      pages++;

      if (page.read < PAGE_SIZE || !page.lastId) {
        break;
      }

      afterId = page.lastId;
    }

    logger.info(
      `BackfillInventoryCoarseLastSeenAt: coarseLastSeenAt written for ${written} discovered ${table.rows}, in ${pages} pages.`,
    );
  }

  private async readPage(
    table: BackfilledTable,
    afterId: string | undefined,
  ): Promise<CoarseLastSeenAtBackfillPage> {
    for (let attempt: number = 1; ; attempt++) {
      try {
        return await table.readPage({
          afterId: afterId,
          limit: PAGE_SIZE,
        });
      } catch (err) {
        if (attempt >= PAGE_ATTEMPTS) {
          throw err;
        }

        logger.warn(
          `BackfillInventoryCoarseLastSeenAt: a page of ${table.rows} after ${afterId ?? "the first id"} failed (attempt ${attempt} of ${PAGE_ATTEMPTS}); trying it again.`,
        );
        logger.warn(err);
      }
    }
  }
}
