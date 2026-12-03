import PagedFind from "./PagedFind";
import { EntityManager, ObjectLiteral } from "typeorm";
import { Driver } from "typeorm/driver/Driver";
import { ColumnMetadata } from "typeorm/metadata/ColumnMetadata";
import { EntityMetadata } from "typeorm/metadata/EntityMetadata";
import { RelationMetadata } from "typeorm/metadata/RelationMetadata";

/*
 * THE ROWS RECORDS RELATE TO, BY THEIR IDS, READ WITHOUT A JOIN.
 *
 * A read that selects a relation by its id alone - `{ _id: true }`, what a
 * relation selected as `true` reads (SelectUtil) - joins the related table
 * for it: a LEFT JOIN for each to-one relation, a read of each list
 * (PagedFind reads lists apart, #12185). An audited delete reads every
 * relation of its rows so, for their snapshot in the audit log (#12187): a
 * Monitor's 8 to-one relations joined into the read and its 18 lists read
 * after it, 10-20 ms that Postgres spends mostly planning the joins, for
 * ids the rows hold already or their join tables do.
 *
 * RelatedIdsRead reads them without joining them, and gives each record
 * what the joins give it:
 *
 * - a to-one relation (many-to-one, or the owning side of one-to-one) by
 *   the record's own foreign key column, which the read selects instead
 *   (plan): the related record with that id, or null where there is none
 *   or it is deleted, as a LEFT JOIN that finds nothing gives it;
 * - a list (the owning side of a many-to-many relation,
 *   PagedFind.canReadApart) by its join table: the related records with
 *   those ids, those not there or deleted left out as the join leaves them
 *   out, [] for none.
 *
 * Each related record is an instance of its model holding its id alone, as
 * TypeORM builds one for a relation selected by its id. Two statements,
 * however many relations and records, neither of them a join: the records'
 * entries in the lists' join tables, then which of the related records
 * named are there (and not deleted, unless the read reads deleted rows), by
 * their primary keys. Both are sent where the read's own statements go
 * (PagedFind.queryAsRead). A list's related records come in no particular
 * order, as from the join.
 */

// A to-one relation read by the record's own column holding the related id.
export interface ToOneReadById {
  relation: RelationMetadata;
  foreignKey: ColumnMetadata;
}

// What RelatedIdsRead.read reads for a read's records.
export interface RelatedIdsPlan {
  toOne: Array<ToOneReadById>;
  lists: Array<RelationMetadata>;
}

export interface RelatedIdsPlanned {
  plan: RelatedIdsPlan;
  // The relations RelatedIdsRead reads: the read leaves them out.
  readById: Array<string>;
  // Those it cannot: the read selects them, as before.
  notReadById: Array<string>;
  // The columns the read selects for it: the to-one relations' foreign keys.
  foreignKeys: Array<string>;
}

// The related records one statement asks after: one table's.
interface RelatedTarget {
  metadata: EntityMetadata;
  ids: Map<string, string>;
}

export default class RelatedIdsRead {
  /*
   * Of `relations` - relations a read would select by their ids - those
   * RelatedIdsRead can read without a join, and the columns the read
   * selects in their place. `isSelectable` says whether the read can
   * select a column of the record's own (a column of its model).
   */
  public static plan(data: {
    metadata: EntityMetadata;
    relations: Array<string>;
    isSelectable: (propertyName: string) => boolean;
  }): RelatedIdsPlanned {
    const planned: RelatedIdsPlanned = {
      plan: { toOne: [], lists: [] },
      readById: [],
      notReadById: [],
      foreignKeys: [],
    };

    for (const propertyName of data.relations) {
      const relation: RelationMetadata | undefined =
        data.metadata.findRelationWithPropertyPath(propertyName);

      if (relation && PagedFind.canReadApart(relation)) {
        planned.plan.lists.push(relation);
        planned.readById.push(propertyName);
        continue;
      }

      const foreignKey: ColumnMetadata | null = relation
        ? RelatedIdsRead.getForeignKey(relation, data.isSelectable)
        : null;

      if (relation && foreignKey) {
        planned.plan.toOne.push({ relation, foreignKey });
        planned.readById.push(propertyName);
        planned.foreignKeys.push(foreignKey.propertyName);
        continue;
      }

      planned.notReadById.push(propertyName);
    }

    return planned;
  }

  /*
   * The record's own column a to-one relation joins by - a many-to-one
   * relation, or the owning side of a one-to-one, on one column holding the
   * related record's single primary key - where the record has it as a
   * column of its own the read can select (`projectId` beside `project`).
   * Else null.
   */
  public static getForeignKey(
    relation: RelationMetadata,
    isSelectable: (propertyName: string) => boolean,
  ): ColumnMetadata | null {
    if (
      !(relation.isManyToOne || relation.isOneToOneOwner) ||
      relation.isLazy ||
      relation.embeddedMetadata ||
      relation.joinColumns.length !== 1 ||
      relation.inverseEntityMetadata.primaryColumns.length !== 1
    ) {
      return null;
    }

    const joinColumn: ColumnMetadata = relation.joinColumns[0]!;

    if (!joinColumn.referencedColumn?.isPrimary) {
      return null;
    }

    const foreignKey: ColumnMetadata | undefined =
      relation.entityMetadata.columns.find((column: ColumnMetadata) => {
        return (
          column.databaseName === joinColumn.databaseName &&
          column.propertyName !== relation.propertyName &&
          !column.isVirtual &&
          !column.embeddedMetadata
        );
      });

    if (!foreignKey || !isSelectable(foreignKey.propertyName)) {
      return null;
    }

    return foreignKey;
  }

  /*
   * Gives each of `records` - read with the plan's foreign keys - the
   * relations of the plan, as the read's joins would have (see the top of
   * this file).
   */
  public static async read<TEntity extends ObjectLiteral>(data: {
    manager: EntityManager;
    metadata: EntityMetadata;
    records: Array<TEntity>;
    plan: RelatedIdsPlan;
    withDeleted: boolean;
  }): Promise<void> {
    const { plan, records } = data;

    if (
      records.length === 0 ||
      (plan.toOne.length === 0 && plan.lists.length === 0)
    ) {
      return;
    }

    const driver: Driver = data.manager.connection.driver;
    const primaryColumn: ColumnMetadata = data.metadata.primaryColumns[0]!;

    // The records' ids, as their lists' join tables hold them.
    const ownerIds: Map<string, string> = new Map<string, string>();

    for (const record of records) {
      const ownerId: string | null = RelatedIdsRead.toId(
        primaryColumn.getEntityValue(record),
      );

      if (ownerId) {
        ownerIds.set(ownerId.toLowerCase(), ownerId);
      }
    }

    // The lists' entries: by list, by record, the related ids in turn.
    const entries: Array<Map<string, Array<string>>> = plan.lists.map(() => {
      return new Map<string, Array<string>>();
    });

    if (plan.lists.length > 0 && ownerIds.size > 0) {
      const rows: Array<Record<string, unknown>> = await PagedFind.queryAsRead(
        data.manager,
        RelatedIdsRead.buildListEntriesQuery(driver, plan.lists),
        [Array.from(ownerIds.values())],
      );

      for (const row of rows) {
        const list: Map<string, Array<string>> | undefined =
          entries[Number(row["list"])];
        const ownerId: string | null = RelatedIdsRead.toId(row["ownerId"]);
        const relatedId: string | null = RelatedIdsRead.toId(row["relatedId"]);

        if (!list || !ownerId || !relatedId) {
          continue;
        }

        const ids: Array<string> = list.get(ownerId.toLowerCase()) || [];
        ids.push(relatedId);
        list.set(ownerId.toLowerCase(), ids);
      }
    }

    // The related records asked after, by table.
    const targets: Array<RelatedTarget> = [];
    const targetOf: Map<EntityMetadata, RelatedTarget> = new Map();
    const ask: (metadata: EntityMetadata, id: string) => void = (
      metadata: EntityMetadata,
      id: string,
    ): void => {
      let target: RelatedTarget | undefined = targetOf.get(metadata);

      if (!target) {
        target = { metadata, ids: new Map<string, string>() };
        targetOf.set(metadata, target);
        targets.push(target);
      }

      target.ids.set(id.toLowerCase(), id);
    };

    for (const record of records) {
      for (const toOne of plan.toOne) {
        const id: string | null = RelatedIdsRead.getForeignKeyValue(
          record,
          toOne,
        );

        if (id) {
          ask(toOne.relation.inverseEntityMetadata, id);
        }
      }
    }

    plan.lists.forEach((relation: RelationMetadata, index: number) => {
      for (const ids of entries[index]!.values()) {
        for (const id of ids) {
          ask(relation.inverseEntityMetadata, id);
        }
      }
    });

    // Of them, those that are there: by table, each id as the table holds it.
    const present: Map<EntityMetadata, Map<string, string>> = new Map();

    if (targets.length > 0) {
      const rows: Array<Record<string, unknown>> = await PagedFind.queryAsRead(
        data.manager,
        RelatedIdsRead.buildPresentTargetsQuery(
          driver,
          targets.map((target: RelatedTarget): EntityMetadata => {
            return target.metadata;
          }),
          data.withDeleted,
        ),
        targets.map((target: RelatedTarget): Array<string> => {
          return Array.from(target.ids.values());
        }),
      );

      for (const row of rows) {
        const target: RelatedTarget | undefined =
          targets[Number(row["target"])];
        const id: unknown = row["id"];

        if (!target || typeof id !== "string") {
          continue;
        }

        let ids: Map<string, string> | undefined = present.get(target.metadata);

        if (!ids) {
          ids = new Map<string, string>();
          present.set(target.metadata, ids);
        }

        ids.set(id.toLowerCase(), id);
      }
    }

    const presentId: (metadata: EntityMetadata, id: string) => string | null = (
      metadata: EntityMetadata,
      id: string,
    ): string | null => {
      return present.get(metadata)?.get(id.toLowerCase()) ?? null;
    };

    for (const record of records) {
      for (const toOne of plan.toOne) {
        const id: string | null = RelatedIdsRead.getForeignKeyValue(
          record,
          toOne,
        );
        const relatedId: string | null = id
          ? presentId(toOne.relation.inverseEntityMetadata, id)
          : null;

        // A LEFT JOIN that finds nothing gives a to-one relation null.
        toOne.relation.setEntityValue(
          record,
          relatedId
            ? RelatedIdsRead.createRelated(toOne.relation, relatedId)
            : null,
        );
      }

      const ownerId: string | null = RelatedIdsRead.toId(
        primaryColumn.getEntityValue(record),
      );

      plan.lists.forEach((relation: RelationMetadata, index: number) => {
        const list: Array<ObjectLiteral> = [];

        for (const id of (ownerId &&
          entries[index]!.get(ownerId.toLowerCase())) ||
          []) {
          const relatedId: string | null = presentId(
            relation.inverseEntityMetadata,
            id,
          );

          if (relatedId) {
            list.push(RelatedIdsRead.createRelated(relation, relatedId));
          }
        }

        // A join that finds no row gives a to-many relation an empty list.
        relation.setEntityValue(record, list);
      });
    }
  }

  /*
   * The statement of the lists' entries, its one parameter ($1) the
   * records' ids: a row for each entry of each list's join table, the list
   * by its place in the plan.
   */
  public static buildListEntriesQuery(
    driver: Driver,
    lists: Array<RelationMetadata>,
  ): string {
    return lists
      .map((relation: RelationMetadata, index: number): string => {
        const joinTable: string = PagedFind.escapeTablePath(
          driver,
          relation.junctionEntityMetadata!.tablePath,
        );
        const ownerColumn: string = driver.escape(
          relation.joinColumns[0]!.databaseName,
        );
        const relatedColumn: string = driver.escape(
          relation.inverseJoinColumns[0]!.databaseName,
        );

        return `SELECT ${index} AS ${driver.escape("list")}, ${ownerColumn}::text AS ${driver.escape("ownerId")}, ${relatedColumn}::text AS ${driver.escape("relatedId")} FROM ${joinTable} WHERE ${ownerColumn} = ANY($1)`;
      })
      .join(" UNION ALL ");
  }

  /*
   * The statement of which related records are there: for each table in
   * turn, its parameter ($1, $2, ...) the ids asked after, those of its
   * records that are there and - unless the read reads deleted rows - not
   * deleted, as the join a relation is read by finds them.
   */
  public static buildPresentTargetsQuery(
    driver: Driver,
    tables: Array<EntityMetadata>,
    withDeleted: boolean,
  ): string {
    return tables
      .map((metadata: EntityMetadata, index: number): string => {
        const table: string = PagedFind.escapeTablePath(
          driver,
          metadata.tablePath,
        );
        const primaryColumn: string = driver.escape(
          metadata.primaryColumns[0]!.databaseName,
        );
        const notDeleted: string =
          metadata.deleteDateColumn && !withDeleted
            ? ` AND ${driver.escape(metadata.deleteDateColumn.databaseName)} IS NULL`
            : "";

        return `SELECT ${index} AS ${driver.escape("target")}, ${primaryColumn}::text AS ${driver.escape("id")} FROM ${table} WHERE ${primaryColumn} = ANY($${index + 1})${notDeleted}`;
      })
      .join(" UNION ALL ");
  }

  // The related id a record's foreign key holds, or null.
  private static getForeignKeyValue(
    record: ObjectLiteral,
    toOne: ToOneReadById,
  ): string | null {
    return RelatedIdsRead.toId(record[toOne.foreignKey.propertyName]);
  }

  // A related record holding its id alone, as TypeORM builds one.
  private static createRelated(
    relation: RelationMetadata,
    id: string,
  ): ObjectLiteral {
    const related: ObjectLiteral = relation.inverseEntityMetadata.create();

    relation.inverseEntityMetadata.primaryColumns[0]!.setEntityValue(
      related,
      id,
    );

    return related;
  }

  // An id as text: a string, or an ObjectID (whose toString is the id).
  private static toId(value: unknown): string | null {
    if (value === null || value === undefined) {
      return null;
    }

    const id: string = typeof value === "string" ? value : String(value);

    return id.length > 0 && id !== "[object Object]" ? id : null;
  }
}
