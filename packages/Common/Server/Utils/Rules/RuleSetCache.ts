import CacheGenerations from "../../Infrastructure/CacheGenerations";
import InMemoryTTLCache from "../../Infrastructure/InMemoryTTLCache";
import PostgresAppInstance from "../../Infrastructure/PostgresDatabase";
import Redis from "../../Infrastructure/Redis";
import type DatabaseService from "../../Services/DatabaseService";
import Query from "../../Types/Database/Query";
import Select from "../../Types/Database/Select";
import Sort from "../../Types/Database/Sort";
import logger from "../Logger";
import AppMetrics from "../Telemetry/AppMetrics";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import AlertIncidentRule from "../../../Models/DatabaseModels/AlertIncidentRule";
import AlertLabelRule from "../../../Models/DatabaseModels/AlertLabelRule";
import AlertOnCallRule from "../../../Models/DatabaseModels/AlertOnCallRule";
import AlertOwnerRule from "../../../Models/DatabaseModels/AlertOwnerRule";
import AlertPrivacyRule from "../../../Models/DatabaseModels/AlertPrivacyRule";
import AutoRemediationRule from "../../../Models/DatabaseModels/AutoRemediationRule";
import IncidentGroupingRule from "../../../Models/DatabaseModels/IncidentGroupingRule";
import IncidentLabelRule from "../../../Models/DatabaseModels/IncidentLabelRule";
import IncidentOnCallRule from "../../../Models/DatabaseModels/IncidentOnCallRule";
import IncidentOwnerRule from "../../../Models/DatabaseModels/IncidentOwnerRule";
import IncidentPrivacyRule from "../../../Models/DatabaseModels/IncidentPrivacyRule";
import RunbookRule from "../../../Models/DatabaseModels/RunbookRule";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import ObjectID from "../../../Types/ObjectID";
import { MAX_RULES_EVALUATED_PER_PROJECT } from "../../../Utils/Rules/RuleEngineLimits";
import { DataSource } from "typeorm";
import { ColumnMetadata } from "typeorm/metadata/ColumnMetadata";
import { EntityMetadata } from "typeorm/metadata/EntityMetadata";
import { ForeignKeyMetadata } from "typeorm/metadata/ForeignKeyMetadata";
import { RelationMetadata } from "typeorm/metadata/RelationMetadata";

/*
 * A PROJECT'S RULES, READ ONCE AND KEPT UNTIL ANY OF THEM CHANGES.
 *
 * Every incident and every alert created runs its project's rules: privacy,
 * owner, label, on-call, runbook, grouping and remediation rules for an
 * incident, the same and the alert-to-incident rules for an alert. Each of
 * those engines read the project's enabled rules of its kind when it ran,
 * with every list a rule can hold (its monitors, severities, labels, owners,
 * on-call policies, ...) joined in: 9 to 19 tables a read, and a row for
 * each combination of the lists' entries. Fifteen such reads for every
 * record created, of rules that change when someone edits them - a handful
 * of times in a project's life - while an outage creates records by the
 * hundred.
 *
 * So each process keeps what a read returned, by project and read, under
 * the generation its project had when the read began (CacheGenerations, as
 * ProjectStateListCache, OnDutyPoliciesCache and StatusPageOverviewCache
 * keep theirs), and hands out copies of it until anything that read could
 * return changes. What a read returns is decided by the rules' own rows,
 * their lists, and the records those lists name, so a new generation starts
 * (DatabaseService calls the hooks below after each write, also a write
 * that skips the services' own hooks):
 *
 *   - of the project, on every create, update and delete of one of its
 *     rules (RULE_SET_MODELS) - a list of a rule is written with the rule;
 *   - on the delete of a record a rule's list or column can name (a label,
 *     a monitor, a team, a severity, an on-call policy, a runbook, ...): the
 *     database takes the record out of every rule's list, or empties the
 *     rule's column, unseen. Of the projects whose rules name it, read just
 *     before the DELETE (beforeDelete, #12188) - a rule saved before rules
 *     were held to their project can still name another project's record
 *     (RuleRecordScope) - and of the record's own project, the only one
 *     whose rules can come to name it meanwhile. A delete of a record the
 *     rules of no other project name leaves every other project's rules
 *     kept;
 *   - of every project, on the delete of a record whose rules cannot be
 *     read so: a person's (who belongs to no one project), a project's (the
 *     database deletes every record of it with it), a record of no project,
 *     and any record whose delete the database carries on to the tables
 *     above, read from the schema itself (buildTables);
 *   - of every project, on a write of a column a read takes from a named
 *     record (RELATED_COLUMNS_READ: a runbook's name) or of a named
 *     record's deletedAt (a join leaves out a record soft deleted), and on a
 *     write of a rule that skips the hooks (a column written by id).
 *
 * A change counts at once in the process that made it, and in every other
 * process within CacheGenerations.SHARED_READ_TTL_MS. An entry also runs out
 * after ENTRY_TTL_MS, so a write from outside OneUptime - a repair by hand -
 * is seen within minutes all the same. Nothing is kept while Redis is not
 * connected: a change made in another process could not be seen here, so
 * the rules are read every time, as before.
 *
 * What a read hands out is the same as a read of the database would be:
 * the same rules, in the same order, with the same lists. The rules handed
 * out are new instances every time, so no engine can change what the next
 * one reads. A read that fails is not kept.
 */

/*
 * The rules kept: those the create of an incident or an alert runs. A read
 * of any other model is read every time (and logged: a read added here must
 * be added to this list, so its writes start new generations).
 */
export const RULE_SET_MODELS: ReadonlyArray<{ new (): BaseModel }> = [
  IncidentPrivacyRule,
  IncidentOwnerRule,
  IncidentLabelRule,
  IncidentOnCallRule,
  IncidentGroupingRule,
  AlertPrivacyRule,
  AlertOwnerRule,
  AlertLabelRule,
  AlertOnCallRule,
  AlertGroupingRule,
  AlertIncidentRule,
  RunbookRule,
  AutoRemediationRule,
];

/*
 * The columns a read may take from the records a rule's lists name, beyond
 * their ids, by table: a write of one of them starts a new generation of
 * every project. A read that takes another is read every time (and logged).
 */
export const RELATED_COLUMNS_READ: Readonly<Record<string, Array<string>>> = {
  // The remediation rules' runbooks, by name (AutoRemediationRuleEngine).
  Runbook: ["name"],
};

// The column TypeORM leaves a joined record out by, when it is set.
const DELETED_AT_COLUMN: string = "deletedAt";

// The generation every project's reads are also kept under.
const EVERY_PROJECT_KEY: string = "*";

// The column a record's project is held in, on the rules and what they name.
const PROJECT_COLUMN: string = "projectId";

/*
 * A column that names records of a table on the rules: the column of a
 * list's join table, or one of a rule's own (AlertIncidentRule's
 * incidentSeverityId).
 */
export interface NamingColumn {
  // The rule's table.
  ruleTable: string;
  // A list's join table, and its column naming the rule; null for a rule's own column.
  joinTable: string | null;
  ruleColumn: string | null;
  // The column holding the named record's id.
  recordColumn: string;
}

/*
 * Which tables a write of starts a new generation, worked out from the
 * schema of the data source the writes go to.
 */
interface RuleSetTables {
  // The rules' own tables, and the tables of their lists (junctions).
  ruleTables: Set<string>;
  // The tables of the records the rules' lists and columns name.
  namedTables: Set<string>;
  /*
   * The tables a delete of changes what a read returns: the rules' tables,
   * their lists', the records those name, and every table whose delete the
   * database carries on to one of these.
   */
  deleteTables: Set<string>;
  /*
   * The named tables whose delete changes the rules through nothing but
   * the columns that name the deleted records, by table, with those
   * columns: beforeDelete reads whose rules they are. Not a project's (the
   * database deletes the project's records with it), nor a table without
   * a project column (a person's), nor any whose delete the database
   * carries on to another table above.
   */
  namingColumns: Map<string, Array<NamingColumn>>;
}

/*
 * Why a new generation started, as the generations counter tells it
 * (AppMetrics.getRuleSetCacheGenerationCounter): a rule written, a record
 * the rules name deleted or written, or a hook that could not tell.
 */
export type RuleSetGenerationCause =
  | "rule"
  | "named_record_deleted"
  | "named_record_written"
  | "unknown";

/*
 * Whose rules a delete changes, read before its DELETE (beforeDelete) for
 * afterDelete: every project's, or these projects' (lowercase ids).
 */
export interface RulesChangedByDelete {
  everyProject: boolean;
  projectIds: Array<string>;
}

// What a statement of beforeDelete is sent with: DatabaseService's own.
export type RuleSetQuery = (
  sql: string,
  parameters: Array<unknown>,
) => Promise<unknown>;

const everyProjectChanged: () => RulesChangedByDelete =
  (): RulesChangedByDelete => {
    return { everyProject: true, projectIds: [] };
  };

const quote: (name: string) => string = (name: string): string => {
  return `"${name.replace(/"/g, '""')}"`;
};

// An id as text, as the database compares it; "" for none.
const idText: (id: unknown) => string = (id: unknown): string => {
  return id === null || id === undefined ? "" : String(id).toLowerCase();
};

// One read of a project's enabled rules, as an engine makes it.
export interface EnabledRulesRead<TModel extends BaseModel> {
  service: DatabaseService<TModel>;
  projectId: ObjectID;
  select: Select<TModel>;
  // Conditions beside the project and isEnabled: a trigger, plain values.
  query?: Query<TModel> | undefined;
  sort?: Sort<TModel> | undefined;
}

export default class RuleSetCache {
  // How long an entry is kept at most, whatever its generation says.
  public static readonly ENTRY_TTL_MS: number = 5 * 60 * 1000;

  // How long a generation is kept, many times an entry's life.
  public static readonly GENERATION_TTL_SECONDS: number = 24 * 60 * 60;

  // At most how many reads (a project's rules of one kind) a process keeps.
  public static readonly MAX_ENTRIES: number = 10_000;

  private static generations: CacheGenerations = new CacheGenerations({
    namespace: "rule-set-generation",
    ttlSeconds: RuleSetCache.GENERATION_TTL_SECONDS,
    maxKeys: RuleSetCache.MAX_ENTRIES,
    description: "projects' rules",
  });

  // What each read returned, by read, project and generation.
  private static entries: InMemoryTTLCache<Promise<Array<BaseModel>>> =
    new InMemoryTTLCache<Promise<Array<BaseModel>>>(RuleSetCache.MAX_ENTRIES);

  // The tables writes start new generations for, per data source.
  private static tablesBySource: WeakMap<DataSource, RuleSetTables> =
    new WeakMap<DataSource, RuleSetTables>();

  // The rules' own tables, from RULE_SET_MODELS (no data source needed).
  private static ruleModelTables: Set<string> | null = null;

  // Reads already logged as not kept, so each is logged once.
  private static readsLoggedAsNotKept: Set<string> = new Set<string>();

  /*
   * What getSelectKey made of each select, by table: engines hand the same
   * select object to every read, so each is looked through once.
   */
  private static selectKeys: WeakMap<
    Record<string, unknown>,
    Map<string, string | null>
  > = new WeakMap<Record<string, unknown>, Map<string, string | null>>();

  /*
   * The project's enabled rules of the service's kind, as
   *
   *   service.findBy({
   *     query: { projectId, isEnabled: true, ...query },
   *     select, sort, limit: MAX_RULES_EVALUATED_PER_PROJECT, skip: 0,
   *     props: { isRoot: true },
   *   })
   *
   * returns them: from what this process kept while nothing they depend on
   * changed, read otherwise (once for every caller that asks together).
   * Never throws more than that read would.
   */
  public static async findEnabledRules<TModel extends BaseModel>(
    read: EnabledRulesRead<TModel>,
  ): Promise<Array<TModel>> {
    const readFromDatabase: () => Promise<Array<TModel>> = async (): Promise<
      Array<TModel>
    > => {
      return await read.service.findBy({
        query: {
          projectId: read.projectId,
          isEnabled: true,
          ...(read.query || {}),
        } as Query<TModel>,
        select: read.select,
        ...(read.sort ? { sort: read.sort } : {}),
        limit: MAX_RULES_EVALUATED_PER_PROJECT,
        skip: 0,
        props: { isRoot: true },
      });
    };

    if (!Redis.isConnected()) {
      return await readFromDatabase();
    }

    let key: string | null = null;

    try {
      key = await this.getEntryKey(read);
    } catch (err) {
      // What cannot be keyed is read, as before.
      logger.error(err);
    }

    if (!key) {
      return await readFromDatabase();
    }

    const entryKey: string = key;

    let rules: Promise<Array<BaseModel>> | undefined =
      this.entries.get(entryKey);

    if (!rules) {
      const reading: Promise<Array<BaseModel>> = readFromDatabase();
      rules = reading;
      this.entries.set(entryKey, reading, this.ENTRY_TTL_MS);

      // A read that failed is not kept: the next caller reads again.
      reading.catch((): void => {
        if (this.entries.get(entryKey) === reading) {
          this.entries.delete(entryKey);
        }
      });
    }

    return (await rules).map((rule: BaseModel): TModel => {
      return RuleSetCache.copy(rule) as TModel;
    });
  }

  /*
   * Where a read's rules are kept: the read, its project, and the
   * generations of the project and of every project - read before the
   * rules are, so a change made meanwhile starts a new one and what is read
   * is never asked for again. Null when the read is not kept (getReadKey).
   */
  private static async getEntryKey<TModel extends BaseModel>(
    read: EnabledRulesRead<TModel>,
  ): Promise<string | null> {
    const readKey: string | null = this.getReadKey(read);

    if (!readKey) {
      return null;
    }

    const projectKey: string = read.projectId.toString().toLowerCase();

    const [projectGeneration, everyProjectGeneration]: [string, string] =
      await Promise.all([
        this.generations.get(projectKey),
        this.generations.get(EVERY_PROJECT_KEY),
      ]);

    return [
      readKey,
      projectKey,
      projectGeneration,
      everyProjectGeneration,
    ].join("|");
  }

  /*
   * After a record is created: a rule starts a new generation of its
   * project. Never throws.
   */
  public static async afterCreate(data: {
    tableName: string | null | undefined;
    row: unknown;
  }): Promise<void> {
    await this.safely(async (): Promise<void> => {
      if (!data.tableName || !this.getRuleModelTables().has(data.tableName)) {
        return;
      }

      await this.forgetProjectsOfRows([data.row], "rule");
    });
  }

  /*
   * After records are updated: a rule starts a new generation of its
   * project; a record a rule names, when the write can change what a read
   * takes from it, of every project. Never throws.
   */
  public static async afterUpdate(data: {
    tableName: string | null | undefined;
    rows: Array<unknown>;
    written: unknown;
  }): Promise<void> {
    await this.safely(async (): Promise<void> => {
      if (!data.tableName || data.rows.length === 0) {
        return;
      }

      if (this.getRuleModelTables().has(data.tableName)) {
        await this.forgetProjectsOfRows(data.rows, "rule");
        return;
      }

      if (this.isReadColumnOfNamedRecordWritten(data.tableName, data.written)) {
        await this.forgetEveryProject("named_record_written");
      }
    });
  }

  /*
   * Before the DELETE of `rows` (with their ids and projects) of a table:
   * whose rules it changes, for afterDelete. For a record the rules name
   * (namingColumns), the projects of the rules that name it - read here, in
   * one statement, while their lists and columns still hold it - and its
   * own project: a rule saved meanwhile can come to name it only there
   * (ProjectReferencesService holds a rule's lists to its project). Every
   * project's for any other delete that changes the rules (see the top of
   * this file), for a record of no project, and when the read fails. Null
   * for a delete that changes no rule, and for a rule's (afterDelete reads
   * its rows' projects). Never throws: the delete goes on whatever this
   * reads.
   */
  public static async beforeDelete(data: {
    tableName: string | null | undefined;
    rows: Array<unknown>;
    query: RuleSetQuery;
  }): Promise<RulesChangedByDelete | null> {
    try {
      if (
        !data.tableName ||
        data.rows.length === 0 ||
        this.getRuleModelTables().has(data.tableName)
      ) {
        return null;
      }

      const tables: RuleSetTables | null = this.getTables();

      if (!tables?.deleteTables.has(data.tableName)) {
        return null;
      }

      const namingColumns: Array<NamingColumn> | undefined =
        tables.namingColumns.get(data.tableName);

      if (!namingColumns || namingColumns.length === 0) {
        return everyProjectChanged();
      }

      const projectIds: Set<string> = new Set<string>();
      const recordIds: Set<string> = new Set<string>();

      for (const row of data.rows) {
        const record: Record<string, unknown> = (row || {}) as Record<
          string,
          unknown
        >;
        const recordId: string = idText(record["_id"]);
        const projectId: string = idText(record[PROJECT_COLUMN]);

        // A record of no project, or one not known here: every project.
        if (!recordId || !projectId) {
          return everyProjectChanged();
        }

        recordIds.add(recordId);
        projectIds.add(projectId);
      }

      const rows: unknown = await data.query(
        this.buildNamingProjectsQuery(namingColumns),
        [Array.from(recordIds)],
      );

      if (!Array.isArray(rows)) {
        return everyProjectChanged();
      }

      for (const row of rows as Array<Record<string, unknown>>) {
        const projectId: string = idText(row?.[PROJECT_COLUMN]);

        // A rule of no project: every project.
        if (!projectId) {
          return everyProjectChanged();
        }

        projectIds.add(projectId);
      }

      return { everyProject: false, projectIds: Array.from(projectIds) };
    } catch (err) {
      logger.error(err);
      return everyProjectChanged();
    }
  }

  /*
   * The statement of the projects whose rules name the records whose ids
   * are its one parameter ($1): each list's join table joined to its rule,
   * and each column of a rule's own, in one statement. Each is read by an
   * index of the column (the join tables' and the rules' foreign keys).
   */
  public static buildNamingProjectsQuery(
    namingColumns: Array<NamingColumn>,
  ): string {
    return namingColumns
      .map((column: NamingColumn): string => {
        if (column.joinTable && column.ruleColumn) {
          return `SELECT r.${quote(PROJECT_COLUMN)}::text AS ${quote(PROJECT_COLUMN)} FROM ${quote(column.joinTable)} j JOIN ${quote(column.ruleTable)} r ON r."_id" = j.${quote(column.ruleColumn)} WHERE j.${quote(column.recordColumn)} = ANY($1::uuid[])`;
        }

        return `SELECT ${quote(PROJECT_COLUMN)}::text AS ${quote(PROJECT_COLUMN)} FROM ${quote(column.ruleTable)} WHERE ${quote(column.recordColumn)} = ANY($1::uuid[])`;
      })
      .join(" UNION ");
  }

  /*
   * After records are deleted: a rule starts a new generation of its
   * project; a record whose delete can change what a read returns, of the
   * projects beforeDelete read (`changed`) - of every project when it did
   * not read them. Never throws.
   */
  public static async afterDelete(data: {
    tableName: string | null | undefined;
    rows: Array<unknown>;
    changed?: RulesChangedByDelete | null | undefined;
  }): Promise<void> {
    await this.safely(async (): Promise<void> => {
      if (!data.tableName || data.rows.length === 0) {
        return;
      }

      if (this.getRuleModelTables().has(data.tableName)) {
        await this.forgetProjectsOfRows(data.rows, "rule");
        return;
      }

      const tables: RuleSetTables | null = this.getTables();

      if (!tables?.deleteTables.has(data.tableName)) {
        return;
      }

      if (
        data.changed &&
        !data.changed.everyProject &&
        data.changed.projectIds.length > 0
      ) {
        await this.forgetProjects(
          data.changed.projectIds,
          "named_record_deleted",
        );
        return;
      }

      await this.forgetEveryProject("named_record_deleted");
    });
  }

  /*
   * After a write that skips the hooks (a column written by id, a counter):
   * one of a rule, or one that can change what a read takes from a record a
   * rule names, starts a new generation of every project - the write does
   * not say whose. Never throws.
   */
  public static async afterWriteWithoutHooks(data: {
    tableName: string | null | undefined;
    written: unknown;
  }): Promise<void> {
    await this.safely(async (): Promise<void> => {
      if (!data.tableName) {
        return;
      }

      if (this.getRuleModelTables().has(data.tableName)) {
        await this.forgetEveryProject("rule");
        return;
      }

      if (this.isReadColumnOfNamedRecordWritten(data.tableName, data.written)) {
        await this.forgetEveryProject("named_record_written");
      }
    });
  }

  /*
   * Runs a hook so it never fails the write it follows: one that cannot
   * work out what changed starts a new generation of every project, rather
   * than leave one serving what it no longer has.
   */
  private static async safely(hook: () => Promise<void>): Promise<void> {
    try {
      await hook();
    } catch (err) {
      logger.error(err);
      await this.forgetEveryProject("unknown");
    }
  }

  /*
   * Starts a new generation of these projects' rules: nothing read before
   * is handed out again. Never throws.
   */
  public static async forgetProjects(
    projectIds: Array<ObjectID | string | null | undefined>,
    cause: RuleSetGenerationCause = "rule",
  ): Promise<void> {
    const keys: Array<string> = Array.from(
      new Set<string>(
        projectIds
          .filter((projectId: ObjectID | string | null | undefined) => {
            return Boolean(projectId?.toString());
          })
          .map((projectId: ObjectID | string | null | undefined): string => {
            return projectId!.toString().toLowerCase();
          }),
      ),
    );

    if (keys.length === 0) {
      return;
    }

    await this.bump(keys, cause);
  }

  // Starts a new generation of every project's rules. Never throws.
  public static async forgetEveryProject(
    cause: RuleSetGenerationCause = "rule",
  ): Promise<void> {
    await this.bump([EVERY_PROJECT_KEY], cause);
  }

  /*
   * The tables a write of starts a new generation, from the data source's
   * schema: null before there is one (no write reaches a database then).
   */
  public static getTables(): RuleSetTables | null {
    const dataSource: DataSource | null = PostgresAppInstance.getDataSource();

    if (!dataSource || !dataSource.entityMetadatas) {
      return null;
    }

    let tables: RuleSetTables | undefined = this.tablesBySource.get(dataSource);

    if (!tables) {
      tables = this.buildTables(dataSource.entityMetadatas);
      this.tablesBySource.set(dataSource, tables);
    }

    return tables;
  }

  /*
   * Worked out from the entities' metadata, which the schema is generated
   * from (the Postgres Schema Drift check holds the two together):
   *
   *   - the rules' tables, and the junction tables of their lists;
   *   - the tables of the records their relations name;
   *   - every table whose delete the database carries on (ON DELETE
   *     CASCADE) to one of those, or which a rule's own column refers to
   *     (ON DELETE SET NULL empties the column) - and so on, until nothing
   *     more is found;
   *   - the columns that name each named table's records (getNamingColumns).
   */
  public static buildTables(
    entityMetadatas: ReadonlyArray<EntityMetadata>,
  ): RuleSetTables {
    const ruleModelTables: Set<string> = this.getRuleModelTables();

    const ruleTables: Set<string> = new Set<string>(ruleModelTables);
    const namedTables: Set<string> = new Set<string>();

    for (const metadata of entityMetadatas) {
      if (!ruleModelTables.has(metadata.tableName)) {
        continue;
      }

      for (const relation of metadata.relations as Array<RelationMetadata>) {
        namedTables.add(relation.inverseEntityMetadata.tableName);

        if (relation.junctionEntityMetadata) {
          ruleTables.add(relation.junctionEntityMetadata.tableName);
        }
      }
    }

    const deleteTables: Set<string> = new Set<string>([
      ...ruleTables,
      ...namedTables,
    ]);

    let isGrowing: boolean = true;

    while (isGrowing) {
      isGrowing = false;

      for (const metadata of entityMetadatas) {
        if (!deleteTables.has(metadata.tableName)) {
          continue;
        }

        for (const foreignKey of metadata.foreignKeys as Array<ForeignKeyMetadata>) {
          const parentTable: string =
            foreignKey.referencedEntityMetadata.tableName;

          if (deleteTables.has(parentTable)) {
            continue;
          }

          /*
           * A delete of the parent removes this table's rows - or, for a
           * rule's own row, empties the column that names it.
           */
          const isCarriedOn: boolean =
            foreignKey.onDelete === "CASCADE" ||
            (ruleTables.has(metadata.tableName) &&
              (foreignKey.onDelete === "SET NULL" ||
                foreignKey.onDelete === "DEFAULT"));

          if (isCarriedOn) {
            deleteTables.add(parentTable);
            isGrowing = true;
          }
        }
      }
    }

    const namingColumns: Map<string, Array<NamingColumn>> = new Map<
      string,
      Array<NamingColumn>
    >();

    for (const metadata of entityMetadatas) {
      if (!namedTables.has(metadata.tableName)) {
        continue;
      }

      const columns: Array<NamingColumn> | null = this.getNamingColumns({
        metadata,
        entityMetadatas,
        ruleModelTables,
        ruleTables,
        deleteTables,
      });

      if (columns && columns.length > 0) {
        namingColumns.set(metadata.tableName, columns);
      }
    }

    return { ruleTables, namedTables, deleteTables, namingColumns };
  }

  /*
   * The columns that name the records of a named table on the rules: each
   * relation of a rule to it - a list's join table, with its column naming
   * the rule, or a column of the rule's own - and any other foreign key of a
   * rule's table to it. Null when a delete of the table can change the
   * rules otherwise too, so the rules naming the deleted records would not
   * say whose rules it changes:
   *
   *   - the table is a rule's, or has no project column (a person, who
   *     belongs to no one project; a project);
   *   - the database carries its delete on to another table whose delete
   *     changes the rules (ON DELETE CASCADE - a project's records go with
   *     it - or SET NULL of a column a read takes, RELATED_COLUMNS_READ);
   *   - a rule's relation to it is of another kind (records that point at
   *     the rule), a key is not one column, or a join table holds a list
   *     no relation reads.
   */
  private static getNamingColumns(data: {
    metadata: EntityMetadata;
    entityMetadatas: ReadonlyArray<EntityMetadata>;
    ruleModelTables: Set<string>;
    ruleTables: Set<string>;
    deleteTables: Set<string>;
  }): Array<NamingColumn> | null {
    const tableName: string = data.metadata.tableName;

    if (
      data.ruleTables.has(tableName) ||
      !data.metadata.findColumnWithPropertyName(PROJECT_COLUMN)
    ) {
      return null;
    }

    const columns: Array<NamingColumn> = [];

    // What the rules' reads join: their relations to the table.
    for (const rule of data.entityMetadatas) {
      if (!data.ruleModelTables.has(rule.tableName)) {
        continue;
      }

      for (const relation of rule.relations as Array<RelationMetadata>) {
        if (relation.inverseEntityMetadata.tableName !== tableName) {
          continue;
        }

        if (
          relation.isManyToMany &&
          relation.isOwning &&
          relation.junctionEntityMetadata &&
          relation.joinColumns.length === 1 &&
          relation.inverseJoinColumns.length === 1
        ) {
          columns.push({
            ruleTable: rule.tableName,
            joinTable: relation.junctionEntityMetadata.tableName,
            ruleColumn: relation.joinColumns[0]!.databaseName,
            recordColumn: relation.inverseJoinColumns[0]!.databaseName,
          });
          continue;
        }

        if (
          (relation.isManyToOne || relation.isOneToOneOwner) &&
          relation.joinColumns.length === 1
        ) {
          columns.push({
            ruleTable: rule.tableName,
            joinTable: null,
            ruleColumn: null,
            recordColumn: relation.joinColumns[0]!.databaseName,
          });
          continue;
        }

        return null;
      }
    }

    // What the database deletes or empties with a record of the table.
    for (const child of data.entityMetadatas) {
      if (!data.deleteTables.has(child.tableName)) {
        continue;
      }

      for (const foreignKey of child.foreignKeys as Array<ForeignKeyMetadata>) {
        if (foreignKey.referencedEntityMetadata.tableName !== tableName) {
          continue;
        }

        const recordColumn: string | undefined = foreignKey.columnNames[0];

        if (foreignKey.columnNames.length !== 1 || !recordColumn) {
          return null;
        }

        // A rule's own column, also one no relation reads.
        if (data.ruleModelTables.has(child.tableName)) {
          const isNamed: boolean = columns.some(
            (column: NamingColumn): boolean => {
              return (
                column.ruleTable === child.tableName &&
                column.joinTable === null &&
                column.recordColumn === recordColumn
              );
            },
          );

          if (!isNamed) {
            columns.push({
              ruleTable: child.tableName,
              joinTable: null,
              ruleColumn: null,
              recordColumn,
            });
          }

          continue;
        }

        // A list's join table: read with its relation, above.
        if (data.ruleTables.has(child.tableName)) {
          const isRead: boolean = columns.some(
            (column: NamingColumn): boolean => {
              return (
                column.joinTable === child.tableName &&
                column.recordColumn === recordColumn
              );
            },
          );

          if (!isRead) {
            return null;
          }

          continue;
        }

        /*
         * Another record that matters deleted with it - or one whose column
         * a read takes emptied with it. Emptying any other column of such a
         * record changes no read (a project's minimum severity to
         * investigate, a service's default on-call policy).
         */
        const readColumns: Array<string> =
          RELATED_COLUMNS_READ[child.tableName] || [];
        const isColumnRead: boolean = (
          foreignKey.columns as Array<ColumnMetadata>
        ).some((column: ColumnMetadata): boolean => {
          return (
            readColumns.includes(column.propertyName) ||
            readColumns.includes(column.databaseName)
          );
        });

        if (
          foreignKey.onDelete === "CASCADE" ||
          ((foreignKey.onDelete === "SET NULL" ||
            foreignKey.onDelete === "DEFAULT") &&
            isColumnRead)
        ) {
          return null;
        }
      }
    }

    return columns;
  }

  // Drops everything this process keeps. For tests.
  public static clear(): void {
    this.entries.clear();
    this.generations.clear();
    this.tablesBySource = new WeakMap<DataSource, RuleSetTables>();
    this.readsLoggedAsNotKept.clear();
    this.selectKeys = new WeakMap<
      Record<string, unknown>,
      Map<string, string | null>
    >();
  }

  /*
   * What a read is, as a key: the table, the columns and lists it selects,
   * its conditions and its order - or null when it is not kept: a read of a
   * model outside RULE_SET_MODELS, one that takes a column of a named
   * record outside RELATED_COLUMNS_READ (its writes would start no
   * generation), or one with a condition that is not a plain value.
   */
  public static getReadKey<TModel extends BaseModel>(
    read: EnabledRulesRead<TModel>,
  ): string | null {
    const model: TModel = read.service.getModel();
    const tableName: string = model.tableName || "";

    const selectKey: string | null = this.getSelectKey(
      model,
      tableName,
      read.select as Record<string, unknown>,
    );

    if (selectKey === null) {
      return null;
    }

    for (const [column, value] of Object.entries(
      (read.query || {}) as Record<string, unknown>,
    )) {
      if (
        typeof value !== "string" &&
        typeof value !== "number" &&
        typeof value !== "boolean"
      ) {
        return this.notKept(
          tableName,
          `its condition on ${column} is not a plain value`,
        );
      }
    }

    return [
      selectKey,
      RuleSetCache.stableJson(read.query || {}),
      RuleSetCache.stableJson(read.sort || {}),
    ].join("|");
  }

  /*
   * The table and select of a read, as a key (see getReadKey), worked out
   * once per select object.
   */
  private static getSelectKey(
    model: BaseModel,
    tableName: string,
    select: Record<string, unknown>,
  ): string | null {
    let byTable: Map<string, string | null> | undefined =
      this.selectKeys.get(select);

    if (byTable?.has(tableName)) {
      return byTable.get(tableName)!;
    }

    const selectKey: string | null = this.buildSelectKey(
      model,
      tableName,
      select,
    );

    if (!byTable) {
      byTable = new Map<string, string | null>();
      this.selectKeys.set(select, byTable);
    }

    byTable.set(tableName, selectKey);

    return selectKey;
  }

  private static buildSelectKey(
    model: BaseModel,
    tableName: string,
    select: Record<string, unknown>,
  ): string | null {
    if (!tableName || !this.getRuleModelTables().has(tableName)) {
      return this.notKept(tableName, "the model is not one of RULE_SET_MODELS");
    }

    for (const [column, value] of Object.entries(
      select as Record<string, unknown>,
    )) {
      if (!value || typeof value !== "object") {
        continue;
      }

      const metadata: TableColumnMetadata | undefined =
        model.getTableColumnMetadata(column);

      const relatedTable: string | null | undefined =
        metadata &&
        (metadata.type === TableColumnType.Entity ||
          metadata.type === TableColumnType.EntityArray) &&
        metadata.modelType
          ? new metadata.modelType().tableName
          : undefined;

      if (!relatedTable) {
        return this.notKept(
          tableName,
          `it selects ${column}, which is not a relation`,
        );
      }

      for (const relatedColumn of Object.keys(
        value as Record<string, unknown>,
      )) {
        if (
          relatedColumn !== "_id" &&
          !(RELATED_COLUMNS_READ[relatedTable] || []).includes(relatedColumn)
        ) {
          return this.notKept(
            tableName,
            `it selects ${column}.${relatedColumn}, which is not in RELATED_COLUMNS_READ`,
          );
        }
      }
    }

    return [tableName, RuleSetCache.stableJson(select)].join("|");
  }

  // Says once why a read is read every time; null, for getReadKey.
  private static notKept(tableName: string, reason: string): null {
    const logKey: string = `${tableName}:${reason}`;

    if (!this.readsLoggedAsNotKept.has(logKey)) {
      this.readsLoggedAsNotKept.add(logKey);
      logger.error(
        `Rules of ${tableName || "an unknown table"} are read every time, not kept (RuleSetCache): ${reason}`,
      );
    }

    return null;
  }

  /*
   * A copy of a rule as read: a new instance of its class, with copies of
   * its lists, of the records in them and of its JSON columns, so nothing
   * done to it reaches what is kept.
   */
  public static copy<T>(value: T): T {
    return RuleSetCache.copyValue(value, 0) as T;
  }

  private static copyValue(value: unknown, depth: number): unknown {
    if (value === null || typeof value !== "object") {
      return value;
    }

    // Rules hold no cycles; this only keeps a bad value from looping.
    if (depth > 32) {
      return value;
    }

    if (Array.isArray(value)) {
      return value.map((item: unknown): unknown => {
        return RuleSetCache.copyValue(item, depth + 1);
      });
    }

    if (value instanceof Date) {
      return new Date(value.getTime());
    }

    if (value instanceof ObjectID) {
      return new ObjectID(value.toString());
    }

    if (value instanceof Map) {
      return new Map(
        Array.from(value.entries()).map(
          ([key, item]: [unknown, unknown]): [unknown, unknown] => {
            return [key, RuleSetCache.copyValue(item, depth + 1)];
          },
        ),
      );
    }

    if (value instanceof Set) {
      return new Set(
        Array.from(value.values()).map((item: unknown): unknown => {
          return RuleSetCache.copyValue(item, depth + 1);
        }),
      );
    }

    // What holds its value outside its own keys is passed on as it is.
    if (value instanceof RegExp || ArrayBuffer.isView(value)) {
      return value;
    }

    const copied: Record<string, unknown> = Object.create(
      Object.getPrototypeOf(value),
    ) as Record<string, unknown>;

    for (const key of Object.keys(value as Record<string, unknown>)) {
      copied[key] = RuleSetCache.copyValue(
        (value as Record<string, unknown>)[key],
        depth + 1,
      );
    }

    return copied;
  }

  private static async bump(
    keys: Array<string>,
    cause: RuleSetGenerationCause,
  ): Promise<void> {
    try {
      await this.generations.bump(keys);
    } catch (err) {
      // CacheGenerations does not throw; this is only ever a safety net.
      logger.error(err);
    }

    try {
      AppMetrics.getRuleSetCacheGenerationCounter().add(1, {
        scope: keys.includes(EVERY_PROJECT_KEY) ? "every_project" : "project",
        cause: cause,
      });
    } catch {
      // A metric never fails a write.
    }
  }

  private static async forgetProjectsOfRows(
    rows: Array<unknown>,
    cause: RuleSetGenerationCause,
  ): Promise<void> {
    const projectIds: Array<string> = [];

    for (const row of rows) {
      const projectId: unknown = ((row || {}) as Record<string, unknown>)[
        PROJECT_COLUMN
      ];

      if (projectId === undefined || projectId === null || projectId === "") {
        /*
         * A rule whose project is not known here: every project, rather
         * than one left serving what it no longer has.
         */
        await this.forgetEveryProject(cause);
        return;
      }

      projectIds.push(String(projectId));
    }

    await this.forgetProjects(projectIds, cause);
  }

  // Whether a write of a table writes a column a read takes from it.
  private static isReadColumnOfNamedRecordWritten(
    tableName: string,
    written: unknown,
  ): boolean {
    const tables: RuleSetTables | null = this.getTables();

    if (!tables?.namedTables.has(tableName)) {
      return false;
    }

    const readColumns: Array<string> = [
      DELETED_AT_COLUMN,
      ...(RELATED_COLUMNS_READ[tableName] || []),
    ];

    return Object.entries((written || {}) as Record<string, unknown>).some(
      ([column, value]: [string, unknown]): boolean => {
        return value !== undefined && readColumns.includes(column);
      },
    );
  }

  private static getRuleModelTables(): Set<string> {
    if (!this.ruleModelTables) {
      this.ruleModelTables = new Set<string>(
        RULE_SET_MODELS.map((modelType: { new (): BaseModel }): string => {
          return new modelType().tableName || "";
        }).filter((tableName: string): boolean => {
          return Boolean(tableName);
        }),
      );
    }

    return this.ruleModelTables;
  }

  // JSON of a value with every object's keys in order: the same read, one key.
  private static stableJson(value: unknown): string {
    return JSON.stringify(value, (_key: string, item: unknown): unknown => {
      if (item && typeof item === "object" && !Array.isArray(item)) {
        const sorted: Record<string, unknown> = {};

        for (const key of Object.keys(item as Record<string, unknown>).sort()) {
          sorted[key] = (item as Record<string, unknown>)[key];
        }

        return sorted;
      }

      return item;
    });
  }
}
