import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/TelemetrySourceMapContent";
import ObjectID from "../../Types/ObjectID";
import QueryHelper from "../Types/Database/QueryHelper";
import { SourceMapRetentionInDays } from "../EnvironmentConfig";
import SourceMapStorage from "../Utils/Telemetry/SourceMapStorage";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger from "../Utils/Logger";
import { EntityManager } from "typeorm";

/*
 * THE JSON OF A SERVICE'S SOURCE MAPS, KEPT ONCE (#12293,
 * Models/DatabaseModels/TelemetrySourceMapContent).
 *
 * A source map row (TelemetrySourceMap) names its JSON by hash; the JSON is
 * kept here, compressed, once for every release of the service that
 * uploads it. Server only: TelemetrySourceMapService keeps a map's JSON once
 * its row is saved (keep), reads it to resolve frames or to answer a read of
 * the row (read, readAll), and forgets the JSON no row names once rows are
 * deleted (forgetUnnamed).
 *
 * A ROW NEVER GOES WHILE A MAP NAMES IT
 *
 * Two things delete these rows, and a map being uploaded must survive both.
 *
 * - forgetUnnamed, after rows are deleted: it locks the JSON's row, then -
 *   in a statement of its own, which sees every map saved while it waited -
 *   deletes it if no map names it. A map names its JSON before the JSON is
 *   kept for it: keep runs once the map's row is saved, and its write waits
 *   for the lock. So either the delete sees the new map and keeps the row,
 *   or it deletes the row first and keep writes it again.
 *
 * - The daily purge (HardDelete:HardDeleteOlderItemsInDatabase), as a
 *   backstop for a delete whose forgetUnnamed did not run: a row no map has
 *   named for SOURCE_MAP_RETENTION_DAYS and a day. Every map that names a
 *   row wrote it when it was saved, so the row's updatedAt is never older
 *   than its newest map, and that map goes a day before it. keep gives the
 *   row a new id each time it writes it: the purge deletes the rows its
 *   batch picked by their id (DatabaseService.hardDeleteBy), and a row
 *   picked just before a map named it again is no longer the row it picked.
 */

// A day past the maps' own retention: every map goes before the JSON it names.
export const SOURCE_MAP_CONTENT_RETENTION_DAYS: number =
  SourceMapRetentionInDays + 1;

// The JSON a map names: its service, and its hash.
export interface StoredSourceMapName {
  projectId: ObjectID;
  serviceId: ObjectID;
  contentHash: string;
}

// How a map's JSON is told apart from the others, in a Map.
export function storedSourceMapKey(name: StoredSourceMapName): string {
  return `${name.projectId.toString()}|${name.serviceId.toString()}|${name.contentHash}`;
}

// The hashes readAll reads in one service, in one query.
interface HashesOfService {
  projectId: ObjectID;
  serviceId: ObjectID;
  hashes: Set<string>;
}

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
    // On every install, as the maps' own retention is (TelemetrySourceMapService).
    this.hardDeleteItemsOlderThanInDays(
      "updatedAt",
      SOURCE_MAP_CONTENT_RETENTION_DAYS,
    );
  }

  /*
   * Keeps a map's JSON for its service, once its row is saved: the row the
   * JSON already has, written with a new id and the time now, or a new one.
   * Compresses the JSON only when it is not kept yet.
   */
  @CaptureSpan()
  public async keep(
    data: StoredSourceMapName & { content: string },
  ): Promise<void> {
    const name: Array<string> = [
      data.projectId.toString(),
      data.serviceId.toString(),
      data.contentHash,
    ];

    const written: Array<{ _id: string }> = this.rowsOf(
      await this.getRepository().manager.query(
        `UPDATE "TelemetrySourceMapContent" SET "_id" = $4, "updatedAt" = now(), "version" = "version" + 1 WHERE "projectId" = $1 AND "serviceId" = $2 AND "contentHash" = $3 RETURNING "_id"`,
        [...name, ObjectID.generate().toString()],
      ),
    );

    if (written.length > 0) {
      return;
    }

    const compressed: Buffer = await SourceMapStorage.compress(data.content);

    // Another upload of the same JSON may have kept it meanwhile: written again, as above.
    await this.getRepository().manager.query(
      `INSERT INTO "TelemetrySourceMapContent" ("_id", "projectId", "serviceId", "contentHash", "sizeInBytes", "compressedContent", "version") VALUES ($4, $1, $2, $3, $5, $6, 1) ON CONFLICT ("projectId", "serviceId", "contentHash") DO UPDATE SET "_id" = EXCLUDED."_id", "updatedAt" = now(), "version" = "TelemetrySourceMapContent"."version" + 1`,
      [
        ...name,
        ObjectID.generate().toString(),
        Buffer.byteLength(data.content, "utf8"),
        compressed,
      ],
    );
  }

  // A map's JSON, or null when none is kept for it.
  @CaptureSpan()
  public async read(name: StoredSourceMapName): Promise<string | null> {
    const contents: Map<string, string> = await this.readAll([name]);

    return contents.get(storedSourceMapKey(name)) ?? null;
  }

  /*
   * The JSON of each map named, by storedSourceMapKey; one a row cannot be
   * read from is logged and left out, as one that is not kept.
   */
  @CaptureSpan()
  public async readAll(
    names: Array<StoredSourceMapName>,
  ): Promise<Map<string, string>> {
    const contents: Map<string, string> = new Map<string, string>();
    // The hashes named in each service, by project and service.
    const hashesOfService: Map<string, HashesOfService> = new Map<
      string,
      HashesOfService
    >();

    for (const name of names) {
      const service: string = `${name.projectId.toString()}|${name.serviceId.toString()}`;
      const entry: HashesOfService = hashesOfService.get(service) || {
        projectId: name.projectId,
        serviceId: name.serviceId,
        hashes: new Set<string>(),
      };

      entry.hashes.add(name.contentHash);
      hashesOfService.set(service, entry);
    }

    for (const entry of hashesOfService.values()) {
      const rows: Array<Model> = await this.findBy({
        query: {
          projectId: entry.projectId,
          serviceId: entry.serviceId,
          contentHash: QueryHelper.any(Array.from(entry.hashes)),
        },
        select: {
          contentHash: true,
          sizeInBytes: true,
          compressedContent: true,
        },
        limit: entry.hashes.size,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      for (const row of rows) {
        if (!row.contentHash || !row.compressedContent) {
          continue;
        }

        try {
          contents.set(
            storedSourceMapKey({
              projectId: entry.projectId,
              serviceId: entry.serviceId,
              contentHash: row.contentHash,
            }),
            await SourceMapStorage.inflate(
              row.compressedContent,
              row.sizeInBytes || 0,
            ),
          );
        } catch (error) {
          logger.error(
            `Source maps: the stored map ${row.contentHash} of service ${entry.serviceId.toString()} could not be read: ${error}`,
          );
        }
      }
    }

    return contents;
  }

  /*
   * Deletes the JSON of each name that no map names any more, once maps are
   * deleted. Locks the rows first, then deletes in a statement of its own,
   * which sees every map saved while it waited (see the header). How many
   * went.
   */
  @CaptureSpan()
  public async forgetUnnamed(
    names: Array<StoredSourceMapName>,
  ): Promise<number> {
    if (names.length === 0) {
      return 0;
    }

    const columns: [Array<string>, Array<string>, Array<string>] = [
      names.map((name: StoredSourceMapName) => {
        return name.projectId.toString();
      }),
      names.map((name: StoredSourceMapName) => {
        return name.serviceId.toString();
      }),
      names.map((name: StoredSourceMapName) => {
        return name.contentHash;
      }),
    ];
    const named: string = `unnest($1::uuid[], $2::uuid[], $3::varchar[]) AS "named" ("projectId", "serviceId", "contentHash")`;

    return await this.getRepository().manager.transaction(
      async (manager: EntityManager): Promise<number> => {
        await manager.query(
          `SELECT "content"."_id" FROM "TelemetrySourceMapContent" "content" JOIN ${named} ON "content"."projectId" = "named"."projectId" AND "content"."serviceId" = "named"."serviceId" AND "content"."contentHash" = "named"."contentHash" ORDER BY "content"."_id" FOR UPDATE OF "content"`,
          columns,
        );

        const deleted: unknown = await manager.query(
          `DELETE FROM "TelemetrySourceMapContent" "content" USING ${named} WHERE "content"."projectId" = "named"."projectId" AND "content"."serviceId" = "named"."serviceId" AND "content"."contentHash" = "named"."contentHash" AND NOT EXISTS (SELECT 1 FROM "TelemetrySourceMap" "map" WHERE "map"."projectId" = "content"."projectId" AND "map"."serviceId" = "content"."serviceId" AND "map"."contentHash" = "content"."contentHash") RETURNING "content"."_id"`,
          columns,
        );

        return this.rowsOf(deleted).length;
      },
    );
  }

  // The rows a raw UPDATE or DELETE ... RETURNING answered: [rows, count] from TypeORM's Postgres driver.
  private rowsOf(result: unknown): Array<{ _id: string }> {
    if (Array.isArray(result) && Array.isArray(result[0])) {
      return result[0] as Array<{ _id: string }>;
    }

    return Array.isArray(result) ? (result as Array<{ _id: string }>) : [];
  }
}

export default new Service();
