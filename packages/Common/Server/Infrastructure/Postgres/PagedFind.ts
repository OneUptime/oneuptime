import {
  Any,
  EntityManager,
  FindManyOptions,
  FindOperator,
  ObjectLiteral,
  QueryRunner,
  Repository,
  SelectQueryBuilder,
} from "typeorm";
import { Driver } from "typeorm/driver/Driver";
import { EntityMetadata } from "typeorm/metadata/EntityMetadata";
import { RelationMetadata } from "typeorm/metadata/RelationMetadata";
import { JoinAttribute } from "typeorm/query-builder/JoinAttribute";
import { FindOptionsUtils } from "typeorm/find-options/FindOptionsUtils";
import { DriverUtils } from "typeorm/driver/DriverUtils";
import TypeOrmPatchVersion from "./TypeOrmPatchVersion";

/*
 * A PAGE OF A JOINED READ IN ONE QUERY WHEREVER ONE QUERY GIVES THE SAME PAGE.
 *
 * TypeORM reads a page (skip / take) of a select that joins a relation in
 * two queries: the ids of the page first - SELECT DISTINCT over the whole
 * read wrapped in a subquery, ordered and limited - then the rows of those
 * ids. That is what a page of records needs when a join can return several
 * rows for one record (a monitor's labels): a LIMIT on the joined rows would
 * cut a record's rows short. It costs a second round trip, a second query to
 * build, and a subquery as long as the read for Postgres to plan, on every
 * read DatabaseService makes with a relation in it - a monitor's check makes
 * three of them.
 *
 * Two kinds of read get their page from one query instead, and the same
 * rows in the same order:
 *
 *  - A read whose every join returns at most one row for a record: a
 *    many-to-one relation, or the owning side of a one-to-one, joined on the
 *    related table's primary key (an incident's state, a monitor probe's
 *    probe). Each record is one row, so LIMIT and OFFSET on the rows are the
 *    page of records. DatabaseService always orders by the primary key last,
 *    so the order has no ties for the two plans to break differently.
 *  - A read of the first page that names its record by primary key - a
 *    findOneById with relations selected, also when the permission checks
 *    add conditions on the id beside it (And). At most one record matches,
 *    so the query that returns all its joined rows is the page.
 *
 * A read that joins a to-many relation only to SELECT it - a list's Labels
 * or Monitors column - keeps two queries, but not TypeORM's first one.
 * TypeORM finds the page's ids by wrapping the whole read, every join in
 * it, in SELECT DISTINCT ... ORDER BY ... LIMIT: Postgres builds every
 * matching record times its labels times its monitors (the Alerts list
 * selects a dozen such relations) before it can keep ten. A join made only
 * to select a relation decides neither which records match nor their
 * order: a LEFT JOIN keeps every record, and the order is the record's own
 * columns. So the page's ids come from the table itself instead, with only
 * the joins its filter and order need (to-one joins, one row per record),
 * paged by LIMIT and OFFSET in index order; then the rows of those ids
 * come from TypeORM's own second query, exactly as TypeORM writes it
 * (readIdPage, restrictToIds). A read that filters or orders through a
 * to-many relation keeps TypeORM's two queries: there the join does decide.
 *
 * Every other read keeps TypeORM's two queries. PagedFindSql.test.ts holds
 * the plans to the SQL they make, PagedFindPostgres.test.ts holds the pages
 * to TypeORM's own on a real Postgres.
 *
 * A read that selects two or more to-many relations reads them apart from
 * its records (#12185). Joined in one statement, each list multiplies the
 * rows of a record by its length: an incident on 50 monitors, 5 labels, 5
 * services, 3 hosts and 2 SLOs is 7,500 rows, each carrying every selected
 * column, for TypeORM to fold back into one record - and the Incidents list
 * selects 19 such lists, a join of some 40 tables for Postgres to plan on
 * every read, even when most of them are empty. Read apart, the rows add up
 * instead of multiplying:
 *
 *  - the records: the read without those relations - its filter, order,
 *    page and every other relation as it asked - by the plans above (its
 *    to-one joins alone take the page in one query);
 *  - which of the lists any record on the page has an entry in: one
 *    statement for all of them, a probe of each list's join table by the
 *    page's ids (readLinkedRelations), so an empty list costs no read;
 *  - each list that has entries: the records' primary keys with that one
 *    relation, as the read selected it, for the page's ids (readRelation) -
 *    the same LEFT JOIN TypeORM writes for it in the one statement, with
 *    the same columns and the same related rows (deleted ones left out but
 *    for a read with deleted rows), only not beside the others;
 *
 * and each record is given each list as TypeORM gives it: the related
 * records the join finds for it, or none. The order inside a list is the
 * order Postgres returns the joined rows in, as before: no read asks for
 * one. Every statement goes where the read's own goes: to its transaction,
 * or the read replica's runner it reads through (queryAsRead). Like the
 * rows of TypeORM's two-query page, read after its ids, a list is read a
 * statement after its record. Only owning many-to-many relations on
 * single-column keys are read apart (every to-many relation OneUptime
 * has), and only by a read whose filter and order go through no to-many
 * relation - a filter through a relation it also selects keeps that
 * relation's list to the rows the filter matched, which only the join
 * gives - that sets nothing but the options the id page knows and selects
 * the records' primary key, so a list can be matched to its record. Every
 * other read is read as above. So is a read of one record by its primary
 * key that selects at most three lists (MOST_LISTS_JOINED_FOR_ONE_RECORD):
 * the hottest read there is, a monitor's for each of its results, is one,
 * and its one statement would otherwise be two or more.
 *
 * A read may also hand an adjuster (FindBuilderAdjuster): it is given every
 * builder the read makes from its options - the read's own, its id page's
 * and each list's it reads apart - once TypeORM has built it, before it
 * runs. DatabaseService hands PendingInviteeProfiles' order of a person's
 * profile, as its reader sees them (#9895).
 */

/*
 * What a read does to the builder TypeORM makes from its find options,
 * before it runs (see above).
 */
export type FindBuilderAdjuster = <TEntity extends ObjectLiteral>(
  queryBuilder: SelectQueryBuilder<TEntity>,
) => void;

// A to-many relation a read selects, read apart from its records (see above).
export interface RelationReadApart {
  relation: RelationMetadata;
  // Its value in the read's relations: true, or the relations under it.
  relations: unknown;
  // What the read selects of it - its key of the select - if it says.
  selection: unknown;
}

// How a read that selects several to-many relations reads them apart.
export interface ToManyReadApart<TEntity extends ObjectLiteral> {
  // The read without the relations read apart: its records.
  recordOptions: FindManyOptions<TEntity>;
  relations: Array<RelationReadApart>;
  // The read's own, for each list's read: what its join would have read.
  withDeleted: boolean | undefined;
  loadEagerRelations: boolean | undefined;
}

export default class PagedFind {
  /*
   * The find options the id page knows how to read. A read that sets any
   * other (a lock, a cache, a hand-written join, a relation load strategy)
   * keeps TypeORM's two queries.
   */
  private static readonly ID_PAGE_OPTIONS: ReadonlySet<string> =
    new Set<string>([
      "where",
      "order",
      "withDeleted",
      "skip",
      "take",
      "select",
      "relations",
      "loadEagerRelations",
    ]);

  /*
   * The most lists a read of one record by its primary key keeps joined
   * (planToManyReadApart). Three lists are six joined tables, which
   * Postgres still orders in full (join_collapse_limit is 8). The rows
   * they make are one record's lists multiplied, not a page's. So one
   * statement costs less than reading them apart: the record, then which
   * lists have entries, then each list that has. A monitor's result reads
   * its monitor so, with its three lists, which are empty for nearly
   * every monitor (MonitorResultStatementsPostgres).
   */
  public static readonly MOST_LISTS_JOINED_FOR_ONE_RECORD: number = 3;

  /*
   * What repository.find(options) returns, through the query builder
   * repository.find builds (EntityManager.find), with the page taken in one
   * query when that gives the same page, from the table itself when only a
   * selected relation joins to many, and two or more selected to-many
   * relations read apart from the records.
   */
  public static async find<TEntity extends ObjectLiteral>(
    repository: Repository<TEntity>,
    options: FindManyOptions<TEntity>,
    adjust?: FindBuilderAdjuster | null | undefined,
  ): Promise<Array<TEntity>> {
    // A repository that is not TypeORM's (a test's stand-in) reads itself.
    if (!(repository instanceof Repository)) {
      return await (repository as Repository<TEntity>).find(options);
    }

    /*
     * So does every repository on a TypeORM other than the one this was
     * written for (TypeOrmPatchVersion): as repository.find builds it
     * (EntityManager.find), and with the read's adjuster, which no TypeORM
     * may skip - it is what the reader may see.
     */
    if (!TypeOrmPatchVersion.isPatchedVersion()) {
      if (!adjust) {
        return await repository.find(options);
      }

      const typeOrmBuilder: SelectQueryBuilder<TEntity> = repository.manager
        .createQueryBuilder<TEntity>(
          repository.metadata.target as never,
          FindOptionsUtils.extractFindManyOptionsAlias(options) ||
            repository.metadata.name,
        )
        .setFindOptions(options || {});

      adjust(typeOrmBuilder);

      return await typeOrmBuilder.getMany();
    }

    const readApart: ToManyReadApart<TEntity> | null =
      PagedFind.planToManyReadApart(repository, options, adjust);

    if (!readApart) {
      return await PagedFind.findPage(repository, options, adjust);
    }

    const records: Array<TEntity> = await PagedFind.findPage(
      repository,
      readApart.recordOptions,
      adjust,
    );

    await PagedFind.readToManyApart(repository, records, readApart, adjust);

    return records;
  }

  /*
   * A page of the read, every relation it asks for joined: in one query
   * where that gives the same page, its ids from the table itself where only
   * a selected relation joins to many, else in TypeORM's two queries.
   */
  public static async findPage<TEntity extends ObjectLiteral>(
    repository: Repository<TEntity>,
    options: FindManyOptions<TEntity>,
    adjust?: FindBuilderAdjuster | null | undefined,
  ): Promise<Array<TEntity>> {
    const queryBuilder: SelectQueryBuilder<TEntity> =
      PagedFind.createQueryBuilder(repository, options, adjust);

    const idPageBuilder: SelectQueryBuilder<TEntity> | null =
      PagedFind.createIdPageQueryBuilder(
        repository,
        options,
        queryBuilder,
        adjust,
      );

    if (!idPageBuilder) {
      return await queryBuilder.getMany();
    }

    const ids: Array<unknown> = await PagedFind.readIdPage(idPageBuilder);

    // No record on the page: no second query, as TypeORM does.
    if (ids.length === 0) {
      return [];
    }

    PagedFind.restrictToIds(queryBuilder, ids);

    return await queryBuilder.getMany();
  }

  /*
   * Whether a builder still takes its page in TypeORM's two queries (the
   * condition executeEntitiesAndRawResults pages by): skip or take set on
   * a read that joins.
   */
  public static isTypeOrmTwoQueryPage<TEntity extends ObjectLiteral>(
    queryBuilder: SelectQueryBuilder<TEntity>,
  ): boolean {
    const expressionMap: SelectQueryBuilder<TEntity>["expressionMap"] =
      queryBuilder?.expressionMap;

    if (!expressionMap) {
      return false;
    }

    return (
      Boolean(expressionMap.skip || expressionMap.take) &&
      expressionMap.joinAttributes.length > 0
    );
  }

  /*
   * The query that reads the ids of a page from the table itself, for a
   * read TypeORM would page in two queries because a relation it SELECTS
   * joins to many: the same filter, order, page and deleted rows, the
   * primary key alone selected, and no relation joined but those the filter
   * and order name. Null when that query would not give the same page:
   *
   *  - the read is not TypeORM's two-query page (PagedFind takes it in one,
   *    or it is not paged);
   *  - the filter or the order goes through a to-many relation, so the ids
   *    query would join to many itself;
   *  - the read sets an option this does not read (ID_PAGE_OPTIONS), or
   *    its table has a primary key of several columns.
   *
   * The page is ordered by the primary key last, as TypeORM's own ids query
   * is, so the order has no ties for the two plans to break differently.
   */
  public static createIdPageQueryBuilder<TEntity extends ObjectLiteral>(
    repository: Repository<TEntity>,
    options: FindManyOptions<TEntity>,
    queryBuilder?: SelectQueryBuilder<TEntity> | undefined,
    adjust?: FindBuilderAdjuster | null | undefined,
  ): SelectQueryBuilder<TEntity> | null {
    const fullBuilder: SelectQueryBuilder<TEntity> =
      queryBuilder || PagedFind.createQueryBuilder(repository, options, adjust);

    if (!PagedFind.isTypeOrmTwoQueryPage(fullBuilder)) {
      return null;
    }

    // Set by hand on the builder; this only rewrites what find options set.
    if (
      fullBuilder.expressionMap.limit !== undefined ||
      fullBuilder.expressionMap.offset !== undefined
    ) {
      return null;
    }

    if (!PagedFind.setsOnlyIdPageOptions(options)) {
      return null;
    }

    const primaryColumn: EntityMetadata["primaryColumns"][number] | null =
      PagedFind.getSinglePrimaryColumn(repository.metadata);

    if (!primaryColumn) {
      return null;
    }

    const idOptions: FindManyOptions<TEntity> = {
      select: {
        [primaryColumn.propertyName]: true,
      } as NonNullable<FindManyOptions<TEntity>["select"]>,
      // Joined to select only: they decide neither the records nor their order.
      loadEagerRelations: false,
    };

    // The read's own filter, order, page and deleted rows, as it set them.
    if (options.where !== undefined) {
      idOptions.where = options.where;
    }

    if (options.order !== undefined) {
      idOptions.order = options.order;
    }

    if (options.withDeleted !== undefined) {
      idOptions.withDeleted = options.withDeleted;
    }

    if (options.skip !== undefined) {
      idOptions.skip = options.skip;
    }

    if (options.take !== undefined) {
      idOptions.take = options.take;
    }

    // Ordered as the read is: its adjuster too.
    const idBuilder: SelectQueryBuilder<TEntity> = PagedFind.createQueryBuilder(
      repository,
      idOptions,
      adjust,
    );

    /*
     * Its joins, if any, are the ones its filter and order name. Each must
     * keep one row per record - then its page, by LIMIT and OFFSET in its
     * own SQL (takePageInOneQueryWherePossible), is a page of records.
     */
    if (
      !idBuilder.expressionMap.joinAttributes.every(
        (join: JoinAttribute): boolean => {
          return PagedFind.isOneRowPerRecordJoin(join);
        },
      )
    ) {
      return null;
    }

    // The primary key last, as TypeORM's own ids query orders.
    const primaryKeyOrder: string = `${idBuilder.expressionMap.mainAlias!.name}.${primaryColumn.propertyPath}`;

    if (!(primaryKeyOrder in idBuilder.expressionMap.orderBys)) {
      idBuilder.addOrderBy(primaryKeyOrder, "ASC");
    }

    return idBuilder;
  }

  /*
   * The ids of the page, in its order, as the id page's query returns them
   * (raw: no entity is built for an id).
   */
  public static async readIdPage<TEntity extends ObjectLiteral>(
    idPageBuilder: SelectQueryBuilder<TEntity>,
  ): Promise<Array<unknown>> {
    const metadata: EntityMetadata =
      idPageBuilder.expressionMap.mainAlias!.metadata;

    const idAlias: string = DriverUtils.buildAlias(
      idPageBuilder.connection.driver,
      undefined,
      idPageBuilder.expressionMap.mainAlias!.name,
      metadata.primaryColumns[0]!.databaseName,
    );

    const rows: Array<Record<string, unknown>> =
      await idPageBuilder.getRawMany();

    const ids: Array<unknown> = [];
    const seen: Set<unknown> = new Set<unknown>();

    for (const row of rows) {
      const id: unknown = row[idAlias];

      if (id === undefined || id === null || seen.has(id)) {
        continue;
      }

      seen.add(id);
      ids.push(id);
    }

    return ids;
  }

  /*
   * Turns the read into TypeORM's own second query of its two-query page:
   * the same read, unpaged, kept to the page's ids by the condition and the
   * parameter TypeORM itself appends (executeEntitiesAndRawResults), so its
   * SQL is TypeORM's to the character.
   */
  public static restrictToIds<TEntity extends ObjectLiteral>(
    queryBuilder: SelectQueryBuilder<TEntity>,
    ids: Array<unknown>,
  ): void {
    const mainAliasName: string = queryBuilder.expressionMap.mainAlias!.name;
    const metadata: EntityMetadata =
      queryBuilder.expressionMap.mainAlias!.metadata;
    const primaryColumn: EntityMetadata["primaryColumns"][number] =
      metadata.primaryColumns[0]!;

    queryBuilder.skip(undefined);
    queryBuilder.take(undefined);

    const areAllNumbers: boolean = ids.every((id: unknown): boolean => {
      return typeof id === "number";
    });

    /*
     * What TypeORM's mergeExpressionMap({ extraAppendedAndWhereCondition })
     * sets (a protected method): createWhereExpression appends it to the
     * read's conditions.
     */
    if (areAllNumbers) {
      queryBuilder.expressionMap.extraAppendedAndWhereCondition = `${mainAliasName}.${primaryColumn.propertyPath} IN (${ids.join(", ")})`;
      return;
    }

    queryBuilder.expressionMap.extraAppendedAndWhereCondition = `${mainAliasName}.${primaryColumn.propertyPath} IN (:...orm_distinct_ids)`;
    queryBuilder.setParameters({ orm_distinct_ids: ids });
  }

  /*
   * How a read reads its to-many relations apart from its records (see the
   * top of this file), or null where it reads them joined, as before:
   *
   *  - it selects fewer than two to-many relations: one such join already
   *    adds its rows up, there is nothing to multiply;
   *  - it reads one record by its primary key, from the first row, with
   *    at most MOST_LISTS_JOINED_FOR_ONE_RECORD to-many relations: one
   *    statement costs less than the two or more it would be apart;
   *  - none of them can be read apart (canReadApart);
   *  - its filter or its order goes through a to-many relation: that join
   *    decides which records are on the page, and the rows a relation it
   *    also selects lists for each;
   *  - it sets an option the id page does not read (ID_PAGE_OPTIONS), names
   *    its relations or its select by a list of paths, or does not select
   *    its table's single primary key, by which a list finds its record;
   *  - it is not read from Postgres.
   *
   * The records are read with the read's own options less the relations
   * read apart, from its relations and its select. The read's options are
   * copied, never changed.
   */
  public static planToManyReadApart<TEntity extends ObjectLiteral>(
    repository: Repository<TEntity>,
    options: FindManyOptions<TEntity>,
    adjust?: FindBuilderAdjuster | null | undefined,
  ): ToManyReadApart<TEntity> | null {
    const relations: unknown = options?.relations;

    if (!PagedFind.isPlainObject(relations)) {
      return null;
    }

    if (repository.manager.connection.driver.options.type !== "postgres") {
      return null;
    }

    if (!PagedFind.setsOnlyIdPageOptions(options)) {
      return null;
    }

    const metadata: EntityMetadata = repository.metadata;
    const primaryColumn: EntityMetadata["primaryColumns"][number] | null =
      PagedFind.getSinglePrimaryColumn(metadata);

    /*
     * The records' ids are sent as they are read, and a list is matched to
     * its record by its id: a key a transformer turns into something else
     * on the way would match nothing.
     */
    if (!primaryColumn || primaryColumn.transformer) {
      return null;
    }

    const select: unknown = options.select;

    if (
      select !== undefined &&
      !(
        PagedFind.isPlainObject(select) &&
        select[primaryColumn.propertyName] === true
      )
    ) {
      return null;
    }

    let toManyRelations: number = 0;
    const readApart: Array<RelationReadApart> = [];

    for (const propertyName of Object.keys(relations)) {
      const value: unknown = relations[propertyName];

      // What TypeORM joins (buildRelations): true, or the relations under it.
      if (!(value === true || typeof value === "object")) {
        continue;
      }

      const relation: RelationMetadata | undefined =
        metadata.findRelationWithPropertyPath(propertyName);

      // An embedded entity's relations, or a name TypeORM refuses itself.
      if (!relation) {
        return null;
      }

      if (!(relation.isManyToMany || relation.isOneToMany)) {
        continue;
      }

      toManyRelations++;

      if (
        relation.propertyName === propertyName &&
        PagedFind.canReadApart(relation)
      ) {
        readApart.push({
          relation: relation,
          relations: value,
          selection:
            select === undefined
              ? undefined
              : (select as Record<string, unknown>)[propertyName],
        });
      }
    }

    if (toManyRelations < 2 || readApart.length === 0) {
      return null;
    }

    // One record by its primary key, with a few lists: one statement.
    if (
      toManyRelations <= PagedFind.MOST_LISTS_JOINED_FOR_ONE_RECORD &&
      !options.skip &&
      PagedFind.namesOneRecordByPrimaryKey(metadata, options)
    ) {
      return null;
    }

    if (
      !PagedFind.filtersAndOrdersThroughToOneOnly(repository, options, adjust)
    ) {
      return null;
    }

    const recordRelations: Record<string, unknown> = { ...relations };
    const recordSelect: Record<string, unknown> | undefined =
      select === undefined
        ? undefined
        : { ...(select as Record<string, unknown>) };

    for (const apart of readApart) {
      delete recordRelations[apart.relation.propertyName];

      if (recordSelect) {
        delete recordSelect[apart.relation.propertyName];
      }
    }

    const recordOptions: FindManyOptions<TEntity> = {
      ...options,
      relations: recordRelations as NonNullable<
        FindManyOptions<TEntity>["relations"]
      >,
    };

    if (recordSelect) {
      recordOptions.select = recordSelect as NonNullable<
        FindManyOptions<TEntity>["select"]
      >;
    }

    /*
     * Ordered by the primary key last, as TypeORM's page of a read that
     * joins to many is (and its id page): the records' own read may now be
     * one query, which would otherwise break the order's ties as Postgres
     * pleases, and page them differently.
     */
    const order: Record<string, unknown> = PagedFind.isPlainObject(
      options.order,
    )
      ? options.order
      : {};

    if (order[primaryColumn.propertyName] === undefined) {
      recordOptions.order = {
        ...order,
        [primaryColumn.propertyName]: "ASC",
      } as NonNullable<FindManyOptions<TEntity>["order"]>;
    }

    return {
      recordOptions: recordOptions,
      relations: readApart,
      withDeleted: options.withDeleted,
      loadEagerRelations: options.loadEagerRelations,
    };
  }

  /*
   * Whether a to-many relation can be read apart: the owning side of a
   * many-to-many relation (every relation of many OneUptime has), not lazy
   * and not in an embedded entity, whose join table holds one column for
   * its record's single primary key and one for the related record's.
   */
  public static canReadApart(relation: RelationMetadata): boolean {
    if (
      !relation.isManyToManyOwner ||
      relation.isLazy ||
      relation.embeddedMetadata ||
      !relation.junctionEntityMetadata
    ) {
      return false;
    }

    if (
      relation.joinColumns.length !== 1 ||
      relation.inverseJoinColumns.length !== 1 ||
      relation.entityMetadata.primaryColumns.length !== 1 ||
      relation.inverseEntityMetadata.primaryColumns.length !== 1
    ) {
      return false;
    }

    return Boolean(
      relation.joinColumns[0]!.referencedColumn?.isPrimary &&
        relation.inverseJoinColumns[0]!.referencedColumn?.isPrimary,
    );
  }

  /*
   * Whether the read's filter and order join only to-one relations: built
   * as its id page is - its filter, its order and its adjuster, the primary
   * key alone selected - its joins are the ones they name.
   */
  public static filtersAndOrdersThroughToOneOnly<TEntity extends ObjectLiteral>(
    repository: Repository<TEntity>,
    options: FindManyOptions<TEntity>,
    adjust?: FindBuilderAdjuster | null | undefined,
  ): boolean {
    const primaryColumn: EntityMetadata["primaryColumns"][number] | null =
      PagedFind.getSinglePrimaryColumn(repository.metadata);

    if (!primaryColumn) {
      return false;
    }

    const filterOptions: FindManyOptions<TEntity> = {
      select: {
        [primaryColumn.propertyName]: true,
      } as NonNullable<FindManyOptions<TEntity>["select"]>,
      loadEagerRelations: false,
    };

    if (options.where !== undefined) {
      filterOptions.where = options.where;
    }

    if (options.order !== undefined) {
      filterOptions.order = options.order;
    }

    if (options.withDeleted !== undefined) {
      filterOptions.withDeleted = options.withDeleted;
    }

    return PagedFind.createQueryBuilder(
      repository,
      filterOptions,
      adjust,
    ).expressionMap.joinAttributes.every((join: JoinAttribute): boolean => {
      return PagedFind.isOneRowPerRecordJoin(join);
    });
  }

  /*
   * Gives each record the lists read apart (see the top of this file): a
   * list none of the records has an entry in is empty for each, with no
   * read; every other list is read for all the records at once.
   */
  public static async readToManyApart<TEntity extends ObjectLiteral>(
    repository: Repository<TEntity>,
    records: Array<TEntity>,
    readApart: ToManyReadApart<TEntity>,
    adjust?: FindBuilderAdjuster | null | undefined,
  ): Promise<void> {
    if (records.length === 0) {
      return;
    }

    const primaryColumn: EntityMetadata["primaryColumns"][number] =
      PagedFind.getSinglePrimaryColumn(repository.metadata)!;
    const ids: Array<unknown> = [];
    const seen: Set<unknown> = new Set<unknown>();

    for (const record of records) {
      const id: unknown = primaryColumn.getEntityValue(record);

      if (id === undefined || id === null || seen.has(id)) {
        continue;
      }

      seen.add(id);
      ids.push(id);
    }

    const linked: Set<number> =
      ids.length > 0
        ? await PagedFind.readLinkedRelations(
            repository,
            readApart.relations.map(
              (apart: RelationReadApart): RelationMetadata => {
                return apart.relation;
              },
            ),
            ids,
          )
        : new Set<number>();

    for (let index: number = 0; index < readApart.relations.length; index++) {
      const apart: RelationReadApart = readApart.relations[index]!;
      const lists: Map<unknown, unknown> = linked.has(index)
        ? await PagedFind.readRelation(
            repository,
            apart,
            ids,
            readApart,
            adjust,
          )
        : new Map<unknown, unknown>();

      for (const record of records) {
        const list: unknown = lists.get(primaryColumn.getEntityValue(record));

        // A join that finds no row gives a to-many relation an empty list.
        apart.relation.setEntityValue(record, list === undefined ? [] : list);
      }
    }
  }

  /*
   * Which of the relations - by their place in the list - have an entry for
   * any of the records, in one statement: a probe of each relation's join
   * table by the records' ids, which stops at the first entry it finds. An
   * entry whose related record is deleted still counts here; the read of
   * the list leaves that record out, as the join does.
   */
  public static async readLinkedRelations<TEntity extends ObjectLiteral>(
    repository: Repository<TEntity>,
    relations: Array<RelationMetadata>,
    ids: Array<unknown>,
  ): Promise<Set<number>> {
    const rows: Array<Record<string, unknown>> = await PagedFind.queryAsRead(
      repository.manager,
      PagedFind.buildLinkedRelationsQuery(
        repository.manager.connection.driver,
        relations,
      ),
      [ids],
    );
    const linked: Set<number> = new Set<number>();

    for (const row of rows) {
      linked.add(Number(row["relation"]));
    }

    return linked;
  }

  /*
   * A statement of a read's own, sent where TypeORM sends the read's
   * builders (SelectQueryBuilder.obtainQueryRunner): to the query runner its
   * manager is bound to - a transaction's, or the read replica's runner
   * DatabaseService reads a lag-tolerant read through - else to one taken
   * for it in the data source's mode for reads, and released after.
   */
  public static async queryAsRead(
    manager: EntityManager,
    sql: string,
    parameters: Array<unknown>,
  ): Promise<Array<Record<string, unknown>>> {
    const queryRunner: QueryRunner =
      manager.queryRunner ||
      manager.connection.createQueryRunner(
        manager.connection.defaultReplicationModeForReads(),
      );

    try {
      return await queryRunner.query(sql, parameters);
    } finally {
      if (queryRunner !== manager.queryRunner) {
        await queryRunner.release();
      }
    }
  }

  /*
   * The statement readLinkedRelations sends, its one parameter ($1) the
   * records' ids: a row for each relation, by its place in the list, whose
   * join table has an entry for one of them.
   */
  public static buildLinkedRelationsQuery(
    driver: Driver,
    relations: Array<RelationMetadata>,
  ): string {
    return relations
      .map((relation: RelationMetadata, index: number): string => {
        const joinTable: string = PagedFind.escapeTablePath(
          driver,
          relation.junctionEntityMetadata!.tablePath,
        );
        const ownerColumn: string = driver.escape(
          relation.joinColumns[0]!.databaseName,
        );

        return `SELECT ${index} AS ${driver.escape("relation")} WHERE EXISTS (SELECT 1 FROM ${joinTable} WHERE ${ownerColumn} = ANY($1))`;
      })
      .join(" UNION ALL ");
  }

  /*
   * One relation's list for each of the records, by the record's id: the
   * records' primary keys with that relation joined as the read joins it -
   * TypeORM's own LEFT JOIN, the columns and the relations under it the
   * read selects, a deleted related record left out unless the read reads
   * deleted rows, the related records' eager relations joined if the read
   * loads them - so a record's list is the one the read's join gives it.
   * The ids are one parameter, however many: no page is too big for it.
   * The read's adjuster is given the builder too, as every builder of the
   * read is.
   */
  public static async readRelation<TEntity extends ObjectLiteral>(
    repository: Repository<TEntity>,
    apart: RelationReadApart,
    ids: Array<unknown>,
    readApart: Pick<
      ToManyReadApart<TEntity>,
      "withDeleted" | "loadEagerRelations"
    >,
    adjust?: FindBuilderAdjuster | null | undefined,
  ): Promise<Map<unknown, unknown>> {
    const primaryColumn: EntityMetadata["primaryColumns"][number] =
      PagedFind.getSinglePrimaryColumn(repository.metadata)!;
    const propertyName: string = apart.relation.propertyName;
    const select: Record<string, unknown> = {
      [primaryColumn.propertyName]: true,
    };

    if (apart.selection !== undefined) {
      select[propertyName] = apart.selection;
    }

    const options: FindManyOptions<TEntity> = {
      where: {
        [primaryColumn.propertyName]: Any(ids),
      } as NonNullable<FindManyOptions<TEntity>["where"]>,
      select: select as NonNullable<FindManyOptions<TEntity>["select"]>,
      relations: {
        [propertyName]: apart.relations,
      } as NonNullable<FindManyOptions<TEntity>["relations"]>,
    };

    if (readApart.withDeleted !== undefined) {
      options.withDeleted = readApart.withDeleted;
    }

    if (readApart.loadEagerRelations !== undefined) {
      options.loadEagerRelations = readApart.loadEagerRelations;
    }

    const owners: Array<TEntity> = await PagedFind.createQueryBuilder(
      repository,
      options,
      adjust,
    ).getMany();
    const lists: Map<unknown, unknown> = new Map<unknown, unknown>();

    for (const owner of owners) {
      lists.set(
        primaryColumn.getEntityValue(owner),
        apart.relation.getEntityValue(owner),
      );
    }

    return lists;
  }

  // A table's path, escaped as TypeORM escapes it (QueryBuilder.getTableName).
  public static escapeTablePath(driver: Driver, tablePath: string): string {
    return tablePath
      .split(".")
      .map((part: string): string => {
        return part === "" ? part : driver.escape(part);
      })
      .join(".");
  }

  public static createQueryBuilder<TEntity extends ObjectLiteral>(
    repository: Repository<TEntity>,
    options: FindManyOptions<TEntity>,
    adjust?: FindBuilderAdjuster | null | undefined,
  ): SelectQueryBuilder<TEntity> {
    const metadata: EntityMetadata = repository.metadata;

    // As EntityManager.find builds it.
    const queryBuilder: SelectQueryBuilder<TEntity> = repository.manager
      .createQueryBuilder<TEntity>(
        metadata.target as never,
        FindOptionsUtils.extractFindManyOptionsAlias(options) || metadata.name,
      )
      .setFindOptions(options || {});

    // What the read does to its builder, once TypeORM has built it.
    if (adjust) {
      adjust(queryBuilder);
    }

    PagedFind.takePageInOneQueryWherePossible(queryBuilder, options);

    return queryBuilder;
  }

  /*
   * Turns TypeORM's two-query page into one query for the reads described
   * above, and leaves every other read as it is.
   */
  public static takePageInOneQueryWherePossible<TEntity extends ObjectLiteral>(
    queryBuilder: SelectQueryBuilder<TEntity>,
    options: FindManyOptions<TEntity>,
  ): void {
    const skip: number | undefined = queryBuilder.expressionMap.skip;
    const take: number | undefined = queryBuilder.expressionMap.take;
    const joins: Array<JoinAttribute> =
      queryBuilder.expressionMap.joinAttributes;

    // Not TypeORM's two-query page: nothing to change.
    if (!(skip || take) || joins.length === 0) {
      return;
    }

    // Set by hand on the builder; this only rewrites what find options set.
    if (
      queryBuilder.expressionMap.limit !== undefined ||
      queryBuilder.expressionMap.offset !== undefined
    ) {
      return;
    }

    if (
      joins.every((join: JoinAttribute): boolean => {
        return PagedFind.isOneRowPerRecordJoin(join);
      })
    ) {
      queryBuilder.skip(undefined);
      queryBuilder.take(undefined);
      queryBuilder.offset(skip);
      queryBuilder.limit(take);
      return;
    }

    if (
      !skip &&
      PagedFind.namesOneRecordByPrimaryKey(
        queryBuilder.expressionMap.mainAlias?.metadata,
        options,
      )
    ) {
      queryBuilder.skip(undefined);
      queryBuilder.take(undefined);
    }
  }

  /*
   * Whether a join returns at most one row for each row it is joined to: a
   * relation the joined-from row holds the key of (many-to-one, or the
   * owning side of a one-to-one), whose join columns are the related
   * table's whole primary key.
   */
  public static isOneRowPerRecordJoin(join: JoinAttribute): boolean {
    if (join.isMappingMany !== undefined) {
      return false;
    }

    let relation: RelationMetadata | undefined = undefined;

    try {
      relation = join.relation;
    } catch {
      // TypeORM's own build of the join says what is wrong with it.
      return false;
    }

    if (!relation) {
      return false;
    }

    if (!(relation.isManyToOne || relation.isOneToOneOwner)) {
      return false;
    }

    const primaryColumns: number =
      relation.inverseEntityMetadata.primaryColumns.length;

    return (
      relation.joinColumns.length > 0 &&
      relation.joinColumns.length === primaryColumns &&
      relation.joinColumns.every(
        (joinColumn: RelationMetadata["joinColumns"][number]): boolean => {
          return Boolean(joinColumn.referencedColumn?.isPrimary);
        },
      )
    );
  }

  /*
   * Whether the find names one record by its whole primary key: one where
   * (not a list of alternatives) giving the single primary column a plain
   * value, so at most one record matches whatever else it asks - or that
   * value with more conditions on the column beside it, all of which must
   * hold (And): a read by id that the permission checks narrow by
   * conditions on the record's own id (the labels a grant is limited to, a
   * block with labels, the records the caller owns) is
   * `_id: And(Equal(id), ...)`, and still names one record.
   */
  public static namesOneRecordByPrimaryKey<TEntity extends ObjectLiteral>(
    metadata: EntityMetadata | undefined,
    options: FindManyOptions<TEntity>,
  ): boolean {
    if (!metadata || metadata.primaryColumns.length !== 1) {
      return false;
    }

    const where: unknown = options?.where;

    if (!where || typeof where !== "object" || Array.isArray(where)) {
      return false;
    }

    const primaryKey: string = metadata.primaryColumns[0]!.propertyName;
    const value: unknown = (where as Record<string, unknown>)[primaryKey];

    return PagedFind.isOneValue(value);
  }

  /*
   * Whether a condition on a column holds for one value of it at most: the
   * value itself, `Equal(value)`, or an And() one of whose parts is.
   */
  private static isOneValue(condition: unknown): boolean {
    if (typeof condition === "string") {
      return condition.length > 0;
    }

    if (!(condition instanceof FindOperator)) {
      return false;
    }

    if (condition.type === "equal") {
      return (
        typeof condition.value === "string" &&
        (condition.value as string).length > 0
      );
    }

    if (condition.type === "and" && Array.isArray(condition.value)) {
      return (condition.value as Array<unknown>).some(
        (part: unknown): boolean => {
          return PagedFind.isOneValue(part);
        },
      );
    }

    return false;
  }

  // Whether the read sets no option but those the id page reads.
  private static setsOnlyIdPageOptions<TEntity extends ObjectLiteral>(
    options: FindManyOptions<TEntity>,
  ): boolean {
    return Object.keys(options || {}).every((name: string): boolean => {
      return (
        (options as Record<string, unknown>)[name] === undefined ||
        PagedFind.ID_PAGE_OPTIONS.has(name)
      );
    });
  }

  // The table's primary key, if it is one column, not in an embedded entity.
  private static getSinglePrimaryColumn(
    metadata: EntityMetadata,
  ): EntityMetadata["primaryColumns"][number] | null {
    if (metadata.primaryColumns.length !== 1) {
      return null;
    }

    const primaryColumn: EntityMetadata["primaryColumns"][number] =
      metadata.primaryColumns[0]!;

    return primaryColumn.embeddedMetadata ? null : primaryColumn;
  }

  // An object of names (find options' select and relations), not a list.
  private static isPlainObject(
    value: unknown,
  ): value is Record<string, unknown> {
    return value !== null && typeof value === "object" && !Array.isArray(value);
  }
}
