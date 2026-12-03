import DatabaseRequestType from "../../BaseDatabase/DatabaseRequestType";
import Query from "../Query";
import QueryHelper from "../QueryHelper";
import QueryUtil from "../QueryUtil";
import RelationSelect from "../RelationSelect";
import Select from "../Select";
import SelectUtil from "../SelectUtil";
import AccessControlPermission from "./AccessControlPermission";
import BasePermission, {
  CheckPermissionBaseInterface,
  RecordScopeOptions,
} from "./BasePermission";
import TablePermission from "./TablePermission";
import ArrayUtil from "../../../../Utils/Array";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import DatabaseCommonInteractionPropsUtil, {
  PermissionType,
} from "../../../../Types/BaseDatabase/DatabaseCommonInteractionPropsUtil";
import ObjectID from "../../../../Types/ObjectID";
import BadDataException from "../../../../Types/Exception/BadDataException";
import UserAttribution from "../../../../Types/Database/UserAttribution";
import AllModelTypes from "../../../../Models/DatabaseModels/Index";
import { UserPermission } from "../../../../Types/Permission";
import HeldPermissionsUtil from "../../../../Types/HeldPermissions";
import LabelAccess from "../../../../Types/LabelAccess/LabelAccess";
import CaptureSpan from "../../../Utils/Telemetry/CaptureSpan";
import { combineWithPrivacyClause } from "../../../Utils/PrivacyFilterUtil";
import { FindWhereProperty } from "../../../../Types/BaseDatabase/Query";
import { FindOperator } from "typeorm";
import {
  TableColumnMetadata,
  getTableColumns,
} from "../../../../Types/Database/TableColumn";
import { OwnedThroughMetadata } from "../../../../Types/Database/AccessControl/OwnedThrough";
import Dictionary from "../../../../Types/Dictionary";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import PendingInviteeProfiles from "../../../Utils/TeamMember/PendingInviteeProfiles";

// The labelled records a label-less model's rows name, by key column.
export interface LabelledReferences {
  keys: Array<{ column: string; modelTypes: Array<{ new (): BaseModel }> }>;
  /*
   * Key columns whose record's kind cannot be told from the column (a
   * resource id several kinds of resource share). Each is weighed against
   * the labels of every model that carries labels, in one condition: a
   * record id names one record in the whole database, so it can only match
   * the labels of the record it names.
   */
  anyKindColumns: Array<string>;
}

/*
 * Plain id columns, by "<table>.<column>", that name a record carrying no
 * labels although their names do not say which: a project's single sign-on
 * provider, an ingestion key, the instance, a digest batch, the discovery
 * import a retry tries again, the monitor template change a retry tries
 * again (changes carry no labels), the AI run that opened a code task, the
 * playbook (playbooks carry no labels) a security case's AI triage
 * suggested, the audit log entry an audit log export's cursor stands at
 * (entries are kept in ClickHouse and carry no labels), the incident or
 * alert severity an on-call test page runs the On-Call Rules of
 * (severities carry no labels), the monitor's fire drill an on-call
 * test page was part of (a drill has no record of its own: it is kept as
 * its tests alone), the security case priority OneUptime AI responds
 * first below (case priorities carry no labels), and the usage report to
 * the billing provider a telemetry usage row was claimed for (a report has
 * no row of its own).
 */
export const PLAIN_COLUMNS_NAMING_UNLABELLED_RECORDS: ReadonlySet<string> =
  new Set<string>([
    "Project.requireSsoWithSsoProviderId",
    "McpOAuthGrant.ssoProviderId",
    "KubernetesAiAgent.registeredWithIngestionKeyId",
    "ResourceAiAgent.registeredWithIngestionKeyId",
    "GlobalConfig.instanceId",
    "UserNotificationEmailRollupItem.rollupBatchId",
    "NetworkDeviceDiscoveryImport.retryOfImportId",
    // The template change a retry tries again (#11266): a MonitorTemplateChange, which carries no labels.
    "MonitorTemplateChange.retryOfChangeId",
    "AIRun.codeTaskId",
    // The code task a postmortem's action item became: an AIRun, which carries no labels.
    "IncidentPostmortemActionItem.codeTaskId",
    // The code task that opens a Data Security issue group's pull request (#10370): an AIRun too.
    "DataSecurityIssueGroup.codeTaskId",
    // The code task whose pull request fixes a Data Security issue in code (#10367): an AIRun too.
    "DataSecurityIssue.codeFixTaskId",
    "SecurityCase.aiSuggestedPlaybookId",
    "AuditLogExport.cursorEntryId",
    "OnCallDutyPolicyExecutionLog.testPageSeverityId",
    /*
     * The fire drill a test page was part of (#9386): one id, generated as
     * the drill starts, on every test it started. A drill has no row of its
     * own, so the id names no labelled record to weigh the test by.
     */
    "OnCallDutyPolicyExecutionLog.testPageFireDrillId",
    // The case priority OneUptime AI responds first below (#10353): a SecurityCasePriority.
    "Project.securityCaseAiHoldBelowPriorityId",
    /*
     * The usage report to the billing provider a telemetry usage row was
     * claimed for (#12373): one id, generated as the report claims its rows,
     * and the idempotency key of the usage record written to the provider.
     * A report has no row of its own, so the id names no labelled record to
     * weigh the usage by.
     */
    "TelemetryUsageBilling.billingReportId",
  ]);

/*
 * Plain id columns, by "<table>.<column>", that name a labelled record the
 * row is not about, so the label rule does not weigh the row by it: a
 * measurement's backfill cursor, the last incident, alert or maintenance
 * event its backfill worked out (#8171). A measurement belongs to the
 * project, whichever record its backfill stands at. Weighed by that record,
 * a reader limited to labels would lose the measurement whenever its
 * backfill stopped on a record without them and get it back when the
 * backfill moved on, and the dashboard would offer a label scope for the
 * measurement permissions (PermissionScopeNarrowing) that narrows nothing
 * anybody chose (#8463).
 */
export const PLAIN_COLUMNS_NAMING_RECORDS_THE_ROW_IS_NOT_ABOUT: ReadonlySet<string> =
  new Set<string>([
    "IncidentMeasurement.backfillCursorId",
    "AlertMeasurement.backfillCursorId",
    "ScheduledMaintenanceMeasurement.backfillCursorId",
  ]);

// Worked out once per model class: the columns do not change.
const labelledReferencesCache: WeakMap<
  { new (): BaseModel },
  LabelledReferences
> = new WeakMap<{ new (): BaseModel }, LabelledReferences>();

interface ModelByTableName {
  lowerTableName: string;
  modelType: { new (): BaseModel };
}

let modelsByTableName: Array<ModelByTableName> | null = null;
let labelledModelTypes: Array<{ new (): BaseModel }> | null = null;

// Every model whose records carry labels (the read rule's and a create's).
export function getLabelledModelTypes(): Array<{ new (): BaseModel }> {
  if (!labelledModelTypes) {
    labelledModelTypes = AllModelTypes.filter(
      (modelType: { new (): BaseModel }): boolean => {
        return Boolean(new modelType().getAccessControlColumn());
      },
    );
  }

  return labelledModelTypes;
}

// Every model by table name, longest first, for getModelNamedByColumn.
function getModelsByTableName(): Array<ModelByTableName> {
  if (!modelsByTableName) {
    modelsByTableName = AllModelTypes.map(
      (modelType: { new (): BaseModel }): ModelByTableName => {
        return {
          lowerTableName: (new modelType().tableName || "").toLowerCase(),
          modelType: modelType,
        };
      },
    )
      .filter((entry: ModelByTableName): boolean => {
        return entry.lowerTableName.length > 0;
      })
      .sort((a: ModelByTableName, b: ModelByTableName): number => {
        return b.lowerTableName.length - a.lowerTableName.length;
      });
  }

  return modelsByTableName;
}

// A many-to-many join table: its name and the columns on each side.
type ManyToManyMetadata = NonNullable<
  ReturnType<typeof QueryUtil.getManyToManyRelationMetadata>
>;

/*
 * How a record reaches the labels of the parents it belongs to through a
 * join table: the record -> parent join table, then the parent's labels.
 */
interface ParentLabelLinks {
  parentJoinTableName: string;
  parentOwnerColumnName: string;
  parentRelationColumnName: string;
  joinTableName: string;
  ownerColumnName: string;
  relationColumnName: string;
}

export interface CheckReadPermissionType<TBaseModel extends BaseModel>
  extends CheckPermissionBaseInterface<TBaseModel> {
  select: Select<TBaseModel> | null;
  relationSelect: RelationSelect<TBaseModel> | null;
}

// The operations a query narrows: a create names no record yet.
export type RecordOperation =
  | DatabaseRequestType.Read
  | DatabaseRequestType.Update
  | DatabaseRequestType.Delete;

export default class ReadPermission {
  /*
   * `sort`: the order the read asked for, held to the caller's read (#8839).
   * `options`: how the record rule treats the select (RecordScopeOptions).
   */
  @CaptureSpan()
  public static async checkReadPermission<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    select: Select<TBaseModel> | null,
    props: DatabaseCommonInteractionProps,
    sort?: unknown,
    options?: RecordScopeOptions,
  ): Promise<CheckReadPermissionType<TBaseModel>> {
    // The base permission check adds predicates to the query.
    query = { ...query };

    /*
     * A team's blocks are weighed where every read, update and delete is
     * narrowed (BasePermission.addRecordScopeToQuery): a block with no labels
     * refuses the read, a block with labels narrows its rows - in a read
     * across projects, each project by its own blocks, so that one
     * project's block never refuses the others' records.
     */
    const baseFunctionReturn: CheckPermissionBaseInterface<TBaseModel> =
      await BasePermission.checkPermissions(
        modelType,
        query,
        select,
        props,
        DatabaseRequestType.Read,
        undefined,
        sort,
        options,
      );

    // upate query
    query = baseFunctionReturn.query;

    /*
     * A filter through a relation on a person's name, picture or two-factor
     * flag matches nobody only invited to the reader's projects, whose
     * profile the rows withhold (#9823, PendingInviteeProfiles): a search
     * must not spell it out instead.
     */
    query = PendingInviteeProfiles.narrowRelationFilters({
      modelType: modelType,
      query: query,
      props: props,
    });

    let relationSelect: RelationSelect<TBaseModel> = {};

    if (select) {
      const result: {
        select: Select<TBaseModel>;
        relationSelect: RelationSelect<TBaseModel>;
      } = SelectUtil.sanitizeSelect(modelType, select);
      select = result.select;
      relationSelect = result.relationSelect;
    }

    return { query, select, relationSelect };
  }

  /*
   * A team's block, on a read the CRUD path does not make itself (a pin's
   * own lookup): a block with no labels on one of the table's read
   * permissions refuses the read; a block with labels leaves out the records
   * carrying them, and the records of a label-less model that name such a
   * record (addLabelBlockToQuery). Every read, update and delete of the CRUD
   * path applies the same rule where it narrows its rows
   * (BasePermission.addRecordScopeToQuery).
   */
  @CaptureSpan()
  public static async checkReadBlockPermission<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    props: DatabaseCommonInteractionProps,
  ): Promise<CheckPermissionBaseInterface<TBaseModel>> {
    // If system is making this query then let the query run!
    if (props.isRoot || props.isMasterAdmin) {
      return { query };
    }

    TablePermission.checkTableLevelBlockPermissions(
      modelType,
      props,
      DatabaseRequestType.Read,
    );

    return {
      query: this.addLabelBlockToQuery(
        modelType,
        query,
        props,
        DatabaseRequestType.Read,
      ),
    };
  }

  /*
   * THE LABEL RULE, on a read, an update or a delete: both of its halves,
   * for the rows `props` reach in one project.
   *
   *   - A block with labels on one of the operation's permissions takes away
   *     the records carrying those labels (addLabelBlockToQuery).
   *   - A grant limited to labels gives a label-less model's rows only where
   *     the labelled records they belong to or name carry one of those
   *     labels (addLabelGrantToQuery). A labelled model's own labels are
   *     weighed by AccessControlPermission.addAccessControlIdsToQuery.
   *
   * Both halves follow the same records (getLabelledReferences). A block
   * with no labels refuses the table before this (TablePermission).
   *
   * This is the rule for one operation's own grants and blocks. The record
   * rule narrows a write by its read's as well, and so asks the halves
   * itself (BasePermission.addRecordScopeToQuery: addGrantedLabelsToQuery
   * and addBlockedLabelsToQuery over getNarrowingOperations).
   */
  public static addLabelRulesToQuery<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    props: DatabaseCommonInteractionProps,
    type: RecordOperation,
  ): Query<TBaseModel> {
    query = this.addLabelGrantToQuery(modelType, query, props, type);

    return this.addLabelBlockToQuery(modelType, query, props, type);
  }

  /*
   * The operations whose grants and blocks narrow `type`'s records: a
   * read's own; an update's or a delete's own and the read's - a record the
   * caller may not read is not one they may change or delete. The record
   * rule (BasePermission.addRecordScopeToQuery) and the check of one record
   * by id (AccessControlPermission.checkRecordByModel) both ask this.
   */
  public static getNarrowingOperations(
    type: RecordOperation,
  ): Array<RecordOperation> {
    return type === DatabaseRequestType.Read
      ? [DatabaseRequestType.Read]
      : [type, DatabaseRequestType.Read];
  }

  /*
   * The caller's block rows with labels on one of the permissions the
   * operation accepts on this model - or on its *AllOperationalResources
   * wildcard while the wildcard is what grants it
   * (HeldPermissionsUtil.getLabelBlockingPermissions): a block on the
   * wildcard takes away what the wildcard grants.
   */
  public static getLabelledBlockRows(
    modelType: { new (): BaseModel },
    props: DatabaseCommonInteractionProps,
    type: RecordOperation,
  ): Array<UserPermission> {
    if (props.isRoot || props.isMasterAdmin) {
      return [];
    }

    /*
     * By the rule the Dashboard locks a record's changes by too
     * (LabelAccess.getLabelledBlockRows, #11259).
     */
    return LabelAccess.getLabelledBlockRows(
      LabelAccess.readRows(
        DatabaseCommonInteractionPropsUtil.getUserPermissions(
          props,
          PermissionType.Block,
        ),
      ),
      HeldPermissionsUtil.getLabelBlockingPermissions(
        TablePermission.getHeldPermissions(props),
        {
          modelPermissions: TablePermission.getTablePermission(modelType, type),
          wildcard: TablePermission.getModelWildcard(modelType, type),
        },
      ),
    );
  }

  // The labels the caller's blocks take away for the operation on this model.
  public static getBlockedLabelIds(
    modelType: { new (): BaseModel },
    props: DatabaseCommonInteractionProps,
    type: RecordOperation,
  ): Array<ObjectID> {
    const labelIds: Array<ObjectID> = [];

    for (const row of this.getLabelledBlockRows(modelType, props, type)) {
      labelIds.push(...(row.labelIds || []));
    }

    return ArrayUtil.removeDuplicatesFromObjectIDArray(labelIds);
  }

  /*
   * The labels the caller's grants for the operation on this model are
   * limited to: none when one of those grants reaches the whole project, or
   * when none of them is limited to labels
   * (AccessControlPermission.getAccessControlIdsForModel).
   */
  public static getGrantedLabelIds(
    modelType: { new (): BaseModel },
    props: DatabaseCommonInteractionProps,
    type: RecordOperation,
  ): Array<ObjectID> {
    if (props.isRoot || props.isMasterAdmin) {
      return [];
    }

    return AccessControlPermission.getAccessControlIdsForModel(
      modelType,
      props,
      type,
    );
  }

  /*
   * A block with labels, on a read, an update or a delete: the records
   * carrying one of its labels are left out - a labelled model's by its own
   * labels, a label-less model's through the labelled records it belongs to
   * or names: a note is left out with its incident, an announcement with its
   * status pages, an exception group with the service it was seen on, an AI
   * run with its monitor (addParentLabelBlockToQuery). A record that names
   * no labelled record carries no label at all, so a block with labels takes
   * nothing of it away; a block with no labels is what takes a whole table
   * away (TablePermission).
   */
  public static addLabelBlockToQuery<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    props: DatabaseCommonInteractionProps,
    type: RecordOperation,
  ): Query<TBaseModel> {
    return this.addBlockedLabelsToQuery(
      modelType,
      query,
      this.getBlockedLabelIds(modelType, props, type),
    );
  }

  /*
   * Leaves out the records carrying one of `labelIds`, the labels blocks
   * take away (addLabelBlockToQuery): a labelled model's by its own labels,
   * a label-less model's through the labelled records it belongs to or
   * names. Nothing for no labels. The labels of several operations' blocks
   * (a write's own and its read's) are left out in one condition.
   */
  public static addBlockedLabelsToQuery<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    labelIds: Array<ObjectID>,
  ): Query<TBaseModel> {
    if (labelIds.length === 0) {
      return query;
    }

    const model: TBaseModel = new modelType();
    const accessControlColumn: string | null = model.getAccessControlColumn();

    if (!accessControlColumn) {
      return this.addParentLabelBlockToQuery(modelType, query, labelIds);
    }

    const manyToManyMeta: ReturnType<
      typeof QueryUtil.getManyToManyRelationMetadata
    > = QueryUtil.getManyToManyRelationMetadata(modelType, accessControlColumn);

    /*
     * A model that declares an access-control column but whose label
     * relation cannot be resolved is misconfigured: refuse rather than let
     * the blocked records through.
     */
    if (!manyToManyMeta) {
      throw new BadDataException(
        "Cannot apply read label restrictions without access-control relation metadata.",
      );
    }

    const idQuery: Query<TBaseModel> = QueryUtil.serializeQuery(modelType, {
      _id: query._id,
    } as Query<TBaseModel>);
    const existingIdFilter: unknown = this.getSupportedFilter(idQuery._id);

    /*
     * Keep the caller's label selection intact. Blocking labels is a separate
     * condition on the owner: it must have none of the blocked label links.
     * Applying that condition to _id also lets grouped dashboard label filters
     * and existing record selectors reach QueryUtil without being replaced.
     * Serialize the ID condition first because QueryUtil does not descend into
     * the database AND operator to convert application query operators later.
     */
    (query as any)._id = combineWithPrivacyClause(
      existingIdFilter,
      QueryHelper.noneEntitiesInManyToMany({
        values: labelIds,
        ...manyToManyMeta,
      }),
    );

    return query;
  }

  /*
   * A grant limited to labels, on a label-less model: when every grant the
   * caller holds for the operation is limited to labels, a row is kept when
   * one of the labelled records it belongs to or names carries one of those
   * labels, as a labelled record is kept when it carries one of them itself
   * (addParentLabelGrantToQuery). A row that names no labelled record is
   * about none of them and stays. A grant over the whole project narrows
   * nothing; a labelled model's own labels are weighed by
   * AccessControlPermission.addAccessControlIdsToQuery.
   */
  public static addLabelGrantToQuery<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    props: DatabaseCommonInteractionProps,
    type: RecordOperation,
  ): Query<TBaseModel> {
    if (new modelType().getAccessControlColumn()) {
      return query;
    }

    return this.addGrantedLabelsToQuery(
      modelType,
      query,
      this.getGrantedLabelIds(modelType, props, type),
    );
  }

  /*
   * Keeps, of a label-less model's rows, those a grant limited to
   * `labelIds` reaches (addLabelGrantToQuery). Nothing for a labelled model,
   * whose own labels AccessControlPermission weighs, or for no labels: a
   * grant over the whole project.
   */
  public static addGrantedLabelsToQuery<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    labelIds: Array<ObjectID>,
  ): Query<TBaseModel> {
    if (new modelType().getAccessControlColumn() || labelIds.length === 0) {
      return query;
    }

    return this.addParentLabelGrantToQuery(modelType, query, labelIds);
  }

  /*
   * Leaves out the records of a model read through another record
   * (canAccessIfCanReadOn) whose parent carries one of `labelIds` - the
   * labels a block on reading the parent takes away: an incident's notes
   * with the incident, an announcement with any status page it is on. A
   * parent that carries no labels of its own carries those of the records
   * it names (a security case, its incident's): the records kept are those
   * whose parent its own block rule keeps (getBlockedLabelsCondition) -
   * read as its own labels, it carried none, and a block on reading the
   * cases of the Security incidents left their notes, feed, detections and
   * playbook runs in reach. A record with no parent stays.
   */
  public static addParentBlockedLabelsToQuery<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    labelIds: Array<ObjectID>,
  ): Query<TBaseModel> {
    const leftIn: {
      columnName?: string | undefined;
      condition: FindWhereProperty<any>;
    } | null = this.getParentBlockedLabelsCondition(modelType, labelIds);

    if (!leftIn) {
      return query;
    }

    const column: string = leftIn.columnName || "_id";

    const keyQuery: Query<TBaseModel> = QueryUtil.serializeQuery(modelType, {
      [column]: (query as any)[column],
    } as Query<TBaseModel>);

    (query as any)[column] = combineWithPrivacyClause(
      this.getSupportedFilter((keyQuery as any)[column]),
      leftIn.condition,
    );

    return query;
  }

  /*
   * THE RECORDS A BLOCK WITH `labelIds` ON READING THEIR PARENT LEAVES IN
   * (addParentBlockedLabelsToQuery), as one condition: on the key naming the
   * parent (`columnName`) - the keys naming a parent carrying none of them,
   * or by its own block rule for a parent with no labels of its own
   * (getBlockedLabelsCondition), and the keys naming none - or, for parents
   * through a join table, on the record's id: the records on no parent
   * carrying one. Null when the block takes nothing away: no labels, no
   * parent, or parents whose labels the rule cannot follow. For the read a
   * related record's column is weighed by (RelatedRecordReach), and the
   * block on a read of the record itself.
   */
  public static getParentBlockedLabelsCondition(
    modelType: { new (): BaseModel },
    labelIds: Array<ObjectID>,
  ): {
    columnName?: string | undefined;
    condition: FindWhereProperty<any>;
  } | null {
    // Nothing to leave out: the declaration is not even looked at.
    if (labelIds.length === 0) {
      return null;
    }

    const parent: { relation: string; column: TableColumnMetadata } | null =
      this.getDeclaredParent(modelType);

    if (!parent) {
      return null;
    }

    const parentModelType: { new (): BaseModel } = parent.column
      .modelType as unknown as { new (): BaseModel };

    if (parent.column.type === TableColumnType.Entity) {
      const foreignKey: string = parent.column
        .manyToOneRelationColumn as string;

      if (!new parentModelType().getAccessControlColumn()) {
        const parentKept: FindWhereProperty<any> | null =
          this.getBlockedLabelsCondition(parentModelType, labelIds);

        // The parents name no labelled record: the block takes none away.
        if (!parentKept) {
          return null;
        }

        return {
          columnName: foreignKey,
          condition: QueryHelper.anyOfConditions([
            { condition: QueryHelper.isNull() },
            {
              condition: QueryHelper.inRecordsWhere({
                tableName: new parentModelType().tableName as string,
                condition: parentKept,
              }),
            },
          ]),
        };
      }

      const parentLabelsMeta: ManyToManyMetadata | null =
        this.getLabelsMetadata(parentModelType);

      if (!parentLabelsMeta) {
        return null;
      }

      return {
        columnName: foreignKey,
        condition: QueryHelper.parentLinkedToNoneInManyToMany({
          values: labelIds,
          ...parentLabelsMeta,
        }),
      };
    }

    const links: ParentLabelLinks | null = this.getParentLabelLinks(
      modelType,
      parent.relation,
      parent.column,
    );

    if (!links) {
      return null;
    }

    return {
      condition: QueryHelper.noParentLinkedToAnyInManyToMany({
        values: labelIds,
        ...links,
      }),
    };
  }

  /*
   * Whether the label rule has anything of a model's rows to weigh: labels
   * of its own, or - for a model with none - a labelled record its rows
   * name by key (getLabelledReferences) or belong to through a join table.
   * A model whose rows name none is about no label: a grant limited to
   * labels reaches each of its rows, and a block with labels takes none of
   * them away (getGrantedLabelsCondition and getBlockedLabelsCondition are
   * null).
   */
  public static namesLabelledRecords(modelType: {
    new (): BaseModel;
  }): boolean {
    if (new modelType().getAccessControlColumn()) {
      return true;
    }

    const references: LabelledReferences =
      ReadPermission.getLabelledReferences(modelType);

    if (references.keys.length > 0 || references.anyKindColumns.length > 0) {
      return true;
    }

    const parent: { relation: string; column: TableColumnMetadata } | null =
      this.getDeclaredParent(modelType);

    return Boolean(
      parent &&
        parent.column.type === TableColumnType.EntityArray &&
        parent.column.modelType &&
        new (parent.column.modelType as unknown as {
          new (): BaseModel;
        })().getAccessControlColumn(),
    );
  }

  /*
   * THE RECORDS A BLOCK WITH `labelIds` LEAVES IN, as one condition on the
   * record's id: a labelled model's records carrying none of them; a
   * label-less model's records of which no record they belong to or name
   * carries one - the records addBlockedLabelsToQuery keeps
   * (addParentLabelBlockToQuery), every condition of it at once. Null for a
   * label-less model whose rows name no labelled record: the block takes
   * none of them away.
   */
  public static getBlockedLabelsCondition(
    modelType: { new (): BaseModel },
    labelIds: Array<ObjectID>,
  ): FindWhereProperty<any> | null {
    const labelsMeta: ManyToManyMetadata | null =
      this.getLabelsMetadata(modelType);

    if (labelsMeta) {
      return QueryHelper.noneEntitiesInManyToMany({
        values: labelIds,
        ...labelsMeta,
      });
    }

    const parent: { relation: string; column: TableColumnMetadata } | null =
      this.getDeclaredParent(modelType);

    const references: LabelledReferences =
      ReadPermission.getLabelledReferences(modelType);

    const conditions: Array<{
      columnName?: string | undefined;
      condition: FindWhereProperty<any>;
    }> = [];

    // A parent through a join table (an announcement's status pages).
    if (parent && parent.column.type === TableColumnType.EntityArray) {
      const links: ParentLabelLinks | null = this.getParentLabelLinks(
        modelType,
        parent.relation,
        parent.column,
      );

      if (links) {
        conditions.push({
          condition: QueryHelper.noParentLinkedToAnyInManyToMany({
            values: labelIds,
            ...links,
          }),
        });
      }
    }

    // Every record named by key, the declared parent's key among them.
    for (const reference of references.keys) {
      const joinTables: Array<ManyToManyMetadata> = this.getLabelsJoinTables(
        reference.modelTypes,
      );

      if (joinTables.length > 0) {
        conditions.push({
          columnName: reference.column,
          condition: QueryHelper.linkedToNoneInAnyManyToMany({
            values: labelIds,
            joinTables: joinTables,
          }),
        });
      }
    }

    // A record id of any kind, against the labels of every labelled model.
    for (const column of references.anyKindColumns) {
      conditions.push({
        columnName: column,
        condition: QueryHelper.linkedToNoneInAnyManyToMany({
          values: labelIds,
          joinTables: this.getLabelsJoinTables(getLabelledModelTypes()),
        }),
      });
    }

    return conditions.length > 0
      ? QueryHelper.allOfConditions(conditions)
      : null;
  }

  /*
   * Keeps the records of a model read through another record
   * (canAccessIfCanReadOn) whose parent carries one of `labelIds`: one
   * condition on the record's id (getParentLabelsCondition). A record with
   * no parent is not kept. Each call adds a condition of its own, so two
   * lists keep the records whose parents carry one label of each - through
   * the same parent or not. The caller's own filters stay as they are.
   */
  public static addParentLabelsToQuery<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    labelIds: Array<ObjectID>,
  ): Query<TBaseModel> {
    const condition: FindWhereProperty<any> | null =
      this.getParentLabelsCondition(modelType, labelIds);

    if (!condition) {
      return query;
    }

    const idQuery: Query<TBaseModel> = QueryUtil.serializeQuery(modelType, {
      _id: query._id,
    } as Query<TBaseModel>);

    (query as any)._id = combineWithPrivacyClause(
      this.getSupportedFilter(idQuery._id),
      condition,
    );

    return query;
  }

  /*
   * THE RECORDS WHOSE PARENT A GRANT LIMITED TO `labelIds` READS, as a
   * condition on the record's id: the parent through its key (an incident
   * note's incident) or its join table (an announcement's status pages, any
   * one of them), carrying one of the labels. A parent that carries no
   * labels of its own carries those of the records it names (a security
   * case, its incident's): the parents its own label rule keeps
   * (getGrantedLabelsCondition) - read as its own labels, it carried none,
   * and the security case a label-limited reader opened had no notes,
   * detections, feed or playbook runs at all. A record with no parent, or
   * whose parent cannot be followed (several parents carrying no labels of
   * their own), is not kept. Null for a model read through no parent: there
   * is nothing to narrow.
   */
  public static getParentLabelsCondition(
    modelType: { new (): BaseModel },
    labelIds: Array<ObjectID>,
  ): FindWhereProperty<any> | null {
    const parent: { relation: string; column: TableColumnMetadata } | null =
      this.getDeclaredParent(modelType);

    if (!parent) {
      return null;
    }

    const parentModelType: { new (): BaseModel } = parent.column
      .modelType as unknown as { new (): BaseModel };

    if (
      parent.column.type === TableColumnType.Entity &&
      !new parentModelType().getAccessControlColumn()
    ) {
      return QueryHelper.anyOfConditions([
        {
          columnName: parent.column.manyToOneRelationColumn as string,
          condition: QueryHelper.inRecordsWhere({
            tableName: new parentModelType().tableName as string,
            condition:
              this.getGrantedLabelsCondition(parentModelType, labelIds) ||
              undefined,
          }),
        },
      ]);
    }

    const keys: Array<{
      columnName: string;
      joinTables: Array<ManyToManyMetadata>;
    }> = [];
    const parents: Array<ParentLabelLinks> = [];

    if (parent.column.type === TableColumnType.EntityArray) {
      const links: ParentLabelLinks | null = this.getParentLabelLinks(
        modelType,
        parent.relation,
        parent.column,
      );

      if (links) {
        parents.push(links);
      }
    } else {
      keys.push({
        columnName: parent.column.manyToOneRelationColumn as string,
        joinTables: this.getLabelsJoinTables([parentModelType]),
      });
    }

    return QueryHelper.oneLinkedToAny({
      values: labelIds,
      keys: keys,
      parents: parents,
    });
  }

  /*
   * The parent a label-less model's rows belong to (canAccessIfCanReadOn):
   * one record named by a key column (an incident note's incident), or
   * several through a join table (an announcement's status pages). Null for
   * a model that names none. A model that names a parent it does not have
   * is misconfigured and refused.
   */
  public static getDeclaredParent(modelType: { new (): BaseModel }): {
    relation: string;
    column: TableColumnMetadata;
  } | null {
    const model: BaseModel = new modelType();
    const declaredParent: string | null = model.canAccessIfCanReadOn;

    if (!declaredParent) {
      return null;
    }

    const declaredColumn: TableColumnMetadata | undefined =
      model.getTableColumnMetadata(declaredParent);

    /*
     * A parent is one record named by a key column, or several through a
     * join table. Anything else names nothing the rule could follow.
     */
    if (
      !declaredColumn ||
      !declaredColumn.modelType ||
      (declaredColumn.type !== TableColumnType.Entity &&
        declaredColumn.type !== TableColumnType.EntityArray) ||
      (declaredColumn.type === TableColumnType.Entity &&
        !declaredColumn.manyToOneRelationColumn)
    ) {
      throw new BadDataException(
        "Cannot apply read label restrictions without access-control relation metadata.",
      );
    }

    return { relation: declaredParent, column: declaredColumn };
  }

  /*
   * Leaves out the records of a label-less model that belong to, or name, a
   * record carrying one of `labelIds`:
   *
   *   - the parent its model names (canAccessIfCanReadOn) - an incident
   *     note's incident, an announcement's status pages;
   *   - every record it names by key (getLabelledReferences) - the resource
   *     its owner key names, a many-to-one relation's record, a plain id
   *     column's record (an AI run's monitor, an on-call time log's
   *     schedule), and the record a resource id of any kind names (an
   *     inventory item's resource).
   *
   * A row whose key is empty names nothing there and stays.
   */
  private static addParentLabelBlockToQuery<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    labelIds: Array<ObjectID>,
  ): Query<TBaseModel> {
    const parent: { relation: string; column: TableColumnMetadata } | null =
      this.getDeclaredParent(modelType);

    const references: LabelledReferences =
      ReadPermission.getLabelledReferences(modelType);

    // A parent through a join table (an announcement's status pages).
    if (parent && parent.column.type === TableColumnType.EntityArray) {
      query = this.addRelationLabelBlockToQuery(
        modelType,
        query,
        labelIds,
        parent.relation,
        parent.column,
      );
    }

    // Every record named by key, the declared parent's key among them.
    for (const reference of references.keys) {
      for (const parentModelType of reference.modelTypes) {
        query = this.addForeignKeyLabelBlockToQuery(
          modelType,
          query,
          labelIds,
          reference.column,
          parentModelType,
        );
      }
    }

    // A record id of any kind, against the labels of every labelled model.
    for (const column of references.anyKindColumns) {
      query = this.addAnyKindLabelBlockToQuery(
        modelType,
        query,
        labelIds,
        column,
      );
    }

    return query;
  }

  /*
   * Keeps the records of a label-less model that name no labelled record at
   * all, and those of which one record they belong to or name carries one
   * of `labelIds` - the records addParentLabelBlockToQuery follows. A record
   * carries the labels of every record it names, so a grant limited to
   * labels reaches it through any one of them, as it reaches a labelled
   * record through any one of its own labels (a block with labels takes it
   * away through any one of them too).
   *
   * A key that can name records of several kinds counts as naming a
   * labelled record whenever it is set: which record it names cannot be
   * told, so the row is kept through it only when that record carries one
   * of `labelIds`. One condition on the record's id: the records it names
   * are in several of its columns.
   */
  private static addParentLabelGrantToQuery<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    labelIds: Array<ObjectID>,
  ): Query<TBaseModel> {
    const condition: FindWhereProperty<any> | null =
      this.getGrantedLabelsCondition(modelType, labelIds);

    if (!condition) {
      return query;
    }

    const idQuery: Query<TBaseModel> = QueryUtil.serializeQuery(modelType, {
      _id: query._id,
    } as Query<TBaseModel>);

    (query as any)._id = combineWithPrivacyClause(
      this.getSupportedFilter(idQuery._id),
      condition,
    );

    return query;
  }

  /*
   * The condition on a label-less model's record id that
   * addParentLabelGrantToQuery keeps its rows by: the rows naming no
   * labelled record at all, and those of which one record they belong to or
   * name carries one of `labelIds`. Null for a model whose rows name no
   * labelled record: they are about none of them, and a grant limited to
   * labels reaches every one.
   */
  public static getGrantedLabelsCondition(
    modelType: { new (): BaseModel },
    labelIds: Array<ObjectID>,
  ): FindWhereProperty<any> | null {
    const parent: { relation: string; column: TableColumnMetadata } | null =
      this.getDeclaredParent(modelType);

    const references: LabelledReferences =
      ReadPermission.getLabelledReferences(modelType);

    const keys: Array<{
      columnName: string;
      joinTables: Array<ManyToManyMetadata>;
    }> = [
      ...references.keys.map(
        (reference: {
          column: string;
          modelTypes: Array<{ new (): BaseModel }>;
        }): { columnName: string; joinTables: Array<ManyToManyMetadata> } => {
          return {
            columnName: reference.column,
            joinTables: this.getLabelsJoinTables(reference.modelTypes),
          };
        },
      ),
      ...references.anyKindColumns.map(
        (
          column: string,
        ): { columnName: string; joinTables: Array<ManyToManyMetadata> } => {
          return {
            columnName: column,
            joinTables: this.getLabelsJoinTables(getLabelledModelTypes()),
          };
        },
      ),
    ];

    const parents: Array<ParentLabelLinks> = [];

    // A parent through a join table (an announcement's status pages).
    if (parent && parent.column.type === TableColumnType.EntityArray) {
      const links: ParentLabelLinks | null = this.getParentLabelLinks(
        modelType,
        parent.relation,
        parent.column,
      );

      if (links) {
        parents.push(links);
      }
    }

    if (keys.length === 0 && parents.length === 0) {
      return null;
    }

    return QueryHelper.namesNothingOrOneLinkedToAny({
      values: labelIds,
      keys: keys,
      parents: parents,
    });
  }

  /*
   * Leaves out the records whose `foreignKey` - a record id that can name a
   * record of any kind - names a record carrying one of `labelIds`, in one
   * condition over the label join tables of every model that carries
   * labels. A record whose key is empty, or names a record without those
   * labels, stays.
   */
  private static addAnyKindLabelBlockToQuery<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    labelIds: Array<ObjectID>,
    foreignKey: string,
  ): Query<TBaseModel> {
    const keyQuery: Query<TBaseModel> = QueryUtil.serializeQuery(modelType, {
      [foreignKey]: (query as any)[foreignKey],
    } as Query<TBaseModel>);

    (query as any)[foreignKey] = combineWithPrivacyClause(
      this.getSupportedFilter((keyQuery as any)[foreignKey]),
      QueryHelper.linkedToNoneInAnyManyToMany({
        values: labelIds,
        joinTables: this.getLabelsJoinTables(getLabelledModelTypes()),
      }),
    );

    return query;
  }

  // The join tables holding the labels of each of `modelTypes` that has any.
  private static getLabelsJoinTables(
    modelTypes: Array<{ new (): BaseModel }>,
  ): Array<ManyToManyMetadata> {
    const joinTables: Array<ManyToManyMetadata> = [];

    for (const modelType of modelTypes) {
      const labelsMeta: ManyToManyMetadata | null =
        this.getLabelsMetadata(modelType);

      if (labelsMeta) {
        joinTables.push(labelsMeta);
      }
    }

    return joinTables;
  }

  /*
   * The columns of a label-less model's rows that name the labelled records
   * the label rule weighs a row by (getLabelledReferences): a write to one
   * of them may take a row into, or out of, what a caller's grants and
   * blocks reach. None for a model that carries labels of its own.
   */
  public static getLabelledKeyColumns(modelType: {
    new (): BaseModel;
  }): Array<string> {
    if (new modelType().getAccessControlColumn()) {
      return [];
    }

    const references: LabelledReferences =
      ReadPermission.getLabelledReferences(modelType);

    return [
      ...references.keys.map((reference: { column: string }): string => {
        return reference.column;
      }),
      ...references.anyKindColumns,
    ];
  }

  /*
   * THE LABELLED RECORDS A ROW OF A LABEL-LESS MODEL NAMES BY KEY, by column:
   *
   *   - a many-to-one relation's key, to the relation's model;
   *   - the owner key (@OwnedThrough), to each kind of resource it can name;
   *   - a plain id column, to the model its name ends with (`monitorId`,
   *     `triggeredByIncidentId`, `currentActiveAlertId`), matched on a word
   *     boundary, longest name first.
   *
   * Only models that carry labels are kept. Who did something to the row
   * (`createdByUserId`) names a user, and users carry no labels; nor is the
   * API key, workflow or MCP client that created or last modified it
   * (`createdByActorId`, `lastModifiedByActorId`, #10290) a record the row
   * is about - it is who acted, which every row has. A plain id
   * column whose name says nothing (`resourceId`, which several kinds of
   * resource share) names a record of any kind: it is weighed against every
   * model that carries labels (anyKindColumns), unless it is known to name
   * a record that carries no labels (PLAIN_COLUMNS_NAMING_UNLABELLED_RECORDS)
   * or a record the row is not about, such as a backfill's cursor
   * (PLAIN_COLUMNS_NAMING_RECORDS_THE_ROW_IS_NOT_ABOUT).
   */
  public static getLabelledReferences(modelType: {
    new (): BaseModel;
  }): LabelledReferences {
    const cached: LabelledReferences | undefined =
      labelledReferencesCache.get(modelType);

    if (cached) {
      return cached;
    }

    const model: BaseModel = new modelType();
    const columns: Dictionary<TableColumnMetadata> = getTableColumns(model);
    const keys: Map<string, Set<{ new (): BaseModel }>> = new Map();
    const keyColumns: Set<string> = new Set<string>();

    const addKey: (
      column: string,
      referencedModelType: { new (): BaseModel },
    ) => void = (
      column: string,
      referencedModelType: { new (): BaseModel },
    ): void => {
      if (!new referencedModelType().getAccessControlColumn()) {
        return;
      }

      const modelTypes: Set<{ new (): BaseModel }> =
        keys.get(column) || new Set<{ new (): BaseModel }>();
      modelTypes.add(referencedModelType);
      keys.set(column, modelTypes);
    };

    for (const columnName of Object.keys(columns)) {
      const column: TableColumnMetadata | undefined = columns[columnName];

      if (
        column &&
        column.type === TableColumnType.Entity &&
        column.manyToOneRelationColumn
      ) {
        keyColumns.add(column.manyToOneRelationColumn);

        if (column.modelType) {
          addKey(
            column.manyToOneRelationColumn,
            column.modelType as unknown as { new (): BaseModel },
          );
        }
      }
    }

    const ownedThrough: OwnedThroughMetadata | undefined = (
      model as unknown as { ownedThrough?: OwnedThroughMetadata }
    ).ownedThrough;

    if (ownedThrough) {
      keyColumns.add(ownedThrough.fkColumn);

      for (const parentModel of ownedThrough.parentModels) {
        addKey(
          ownedThrough.fkColumn,
          parentModel as unknown as { new (): BaseModel },
        );
      }
    }

    const anyKindColumns: Array<string> = [];

    for (const columnName of Object.keys(columns)) {
      const column: TableColumnMetadata | undefined = columns[columnName];

      if (
        !column ||
        column.type !== TableColumnType.ObjectID ||
        !columnName.endsWith("Id") ||
        keyColumns.has(columnName) ||
        UserAttribution.isDecidedByServer(columnName) ||
        PLAIN_COLUMNS_NAMING_UNLABELLED_RECORDS.has(
          `${model.tableName}.${columnName}`,
        ) ||
        PLAIN_COLUMNS_NAMING_RECORDS_THE_ROW_IS_NOT_ABOUT.has(
          `${model.tableName}.${columnName}`,
        )
      ) {
        continue;
      }

      const namedModelType: { new (): BaseModel } | null =
        ReadPermission.getModelNamedByColumn(columnName);

      if (!namedModelType) {
        anyKindColumns.push(columnName);
        continue;
      }

      addKey(columnName, namedModelType);
    }

    const references: LabelledReferences = {
      keys: Array.from(keys.entries()).map(
        ([column, modelTypes]: [string, Set<{ new (): BaseModel }>]) => {
          return { column: column, modelTypes: Array.from(modelTypes) };
        },
      ),
      anyKindColumns: anyKindColumns,
    };

    labelledReferencesCache.set(modelType, references);

    return references;
  }

  /*
   * The model a plain id column's name ends with - `currentActiveAlertId`
   * names an Alert, `aiAgentId` an AIAgent - matched on a word boundary
   * (the start of the name, or a capital letter), longest table name first.
   * Null when no model's name ends it.
   */
  private static getModelNamedByColumn(columnName: string): {
    new (): BaseModel;
  } | null {
    const base: string = columnName.slice(0, -"Id".length);
    const lowerBase: string = base.toLowerCase();

    for (const entry of getModelsByTableName()) {
      if (!lowerBase.endsWith(entry.lowerTableName)) {
        continue;
      }

      const start: number = base.length - entry.lowerTableName.length;
      const firstLetter: string = base.charAt(start);

      if (start === 0 || firstLetter !== firstLetter.toLowerCase()) {
        return entry.modelType;
      }
    }

    return null;
  }

  /*
   * Leaves out the records whose `relation` (one record, or several through
   * a join table) carries one of `labelIds`. A related model with no labels
   * takes nothing away.
   */
  private static addRelationLabelBlockToQuery<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    labelIds: Array<ObjectID>,
    relation: string,
    relationColumn: TableColumnMetadata,
  ): Query<TBaseModel> {
    if (
      relationColumn.type === TableColumnType.Entity &&
      relationColumn.manyToOneRelationColumn
    ) {
      return this.addForeignKeyLabelBlockToQuery(
        modelType,
        query,
        labelIds,
        relationColumn.manyToOneRelationColumn,
        relationColumn.modelType as unknown as { new (): BaseModel },
      );
    }

    if (relationColumn.type !== TableColumnType.EntityArray) {
      return query;
    }

    const links: ParentLabelLinks | null = this.getParentLabelLinks(
      modelType,
      relation,
      relationColumn,
    );

    if (!links) {
      return query;
    }

    const idQuery: Query<TBaseModel> = QueryUtil.serializeQuery(modelType, {
      _id: query._id,
    } as Query<TBaseModel>);

    (query as any)._id = combineWithPrivacyClause(
      this.getSupportedFilter(idQuery._id),
      QueryHelper.noParentLinkedToAnyInManyToMany({
        values: labelIds,
        ...links,
      }),
    );

    return query;
  }

  /*
   * The join tables that lead from a record to the labels of the parents it
   * belongs to through `relation` (an announcement's status pages): the
   * record -> parent join table and the parent's labels. Null when the
   * parent's model carries no labels. A relation without its join table is
   * misconfigured and refused.
   */
  private static getParentLabelLinks(
    modelType: { new (): BaseModel },
    relation: string,
    relationColumn: TableColumnMetadata,
  ): ParentLabelLinks | null {
    const parentLabelsMeta: ManyToManyMetadata | null = this.getLabelsMetadata(
      relationColumn.modelType as unknown as { new (): BaseModel },
    );

    if (!parentLabelsMeta) {
      return null;
    }

    const parentLinkMeta: ManyToManyMetadata | null =
      QueryUtil.getManyToManyRelationMetadata(modelType, relation);

    if (!parentLinkMeta) {
      throw new BadDataException(
        "Cannot apply read label restrictions without access-control relation metadata.",
      );
    }

    return {
      parentJoinTableName: parentLinkMeta.joinTableName,
      parentOwnerColumnName: parentLinkMeta.ownerColumnName,
      parentRelationColumnName: parentLinkMeta.relationColumnName,
      joinTableName: parentLabelsMeta.joinTableName,
      ownerColumnName: parentLabelsMeta.ownerColumnName,
      relationColumnName: parentLabelsMeta.relationColumnName,
    };
  }

  /*
   * Leaves out the records whose `foreignKey` names a `parentModelType`
   * record carrying one of `labelIds`; a record whose key is empty, or names
   * a record without those labels, stays. Several conditions on one key (a
   * key that can name several kinds of resource) all hold.
   */
  private static addForeignKeyLabelBlockToQuery<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    query: Query<TBaseModel>,
    labelIds: Array<ObjectID>,
    foreignKey: string,
    parentModelType: { new (): BaseModel },
  ): Query<TBaseModel> {
    const parentLabelsMeta: ManyToManyMetadata | null =
      this.getLabelsMetadata(parentModelType);

    if (!parentLabelsMeta) {
      return query;
    }

    const keyQuery: Query<TBaseModel> = QueryUtil.serializeQuery(modelType, {
      [foreignKey]: (query as any)[foreignKey],
    } as Query<TBaseModel>);

    (query as any)[foreignKey] = combineWithPrivacyClause(
      this.getSupportedFilter((keyQuery as any)[foreignKey]),
      QueryHelper.parentLinkedToNoneInManyToMany({
        values: labelIds,
        ...parentLabelsMeta,
      }),
    );

    return query;
  }

  /*
   * The join table holding a model's labels, or null for a model that
   * carries none. A model that declares labels it cannot resolve is
   * refused, as for a model's own labels.
   */
  private static getLabelsMetadata(modelType: {
    new (): BaseModel;
  }): ManyToManyMetadata | null {
    const labelsColumn: string | null =
      new modelType().getAccessControlColumn();

    if (!labelsColumn) {
      return null;
    }

    const labelsMeta: ManyToManyMetadata | null =
      QueryUtil.getManyToManyRelationMetadata(modelType, labelsColumn);

    if (!labelsMeta) {
      throw new BadDataException(
        "Cannot apply read label restrictions without access-control relation metadata.",
      );
    }

    return labelsMeta;
  }

  /*
   * A caller's filter on a column a block's condition is added to, once
   * serialized: nothing, one value or a database operator. Any other shape
   * cannot be kept next to the condition, so the read is refused rather
   * than the caller's filter dropped.
   */
  public static getSupportedFilter(
    serialized: unknown,
    refusal: string = "Cannot combine read label restrictions with an unsupported ID filter.",
  ): unknown {
    if (
      serialized !== undefined &&
      typeof serialized !== "string" &&
      !(serialized instanceof FindOperator)
    ) {
      throw new BadDataException(refusal);
    }

    return serialized;
  }
}
