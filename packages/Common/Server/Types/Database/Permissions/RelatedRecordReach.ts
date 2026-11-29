import DatabaseRequestType from "../../BaseDatabase/DatabaseRequestType";
import Query from "../Query";
import QueryHelper from "../QueryHelper";
import QueryUtil from "../QueryUtil";
import Select from "../Select";
import AccessControlPermission from "./AccessControlPermission";
import BasePermission from "./BasePermission";
import ColumnPermissions from "./ColumnPermission";
import ColumnRefusalMessage from "./ColumnRefusalMessage";
import OwnedScopePermission from "./OwnedScopePermission";
import ReadPermission from "./ReadPermission";
import TablePermission from "./TablePermission";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import DatabaseCommonInteractionPropsUtil, {
  PermissionType,
} from "../../../../Types/BaseDatabase/DatabaseCommonInteractionPropsUtil";
import { FindWhereProperty } from "../../../../Types/BaseDatabase/Query";
import QueryOperator from "../../../../Types/BaseDatabase/QueryOperator";
import RelationReadersUtil from "../../../../Types/Database/RelationReadersUtil";
import { TableColumnMetadata } from "../../../../Types/Database/TableColumn";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import Dictionary from "../../../../Types/Dictionary";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import HeldPermissionsUtil, {
  HeldPermissions,
} from "../../../../Types/HeldPermissions";
import LabelAccess, {
  LabelGrant,
  LabelRuleRows,
} from "../../../../Types/LabelAccess/LabelAccess";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";
import CallerPlan from "../../../Utils/Billing/CallerPlan";
import { combineWithPrivacyClause } from "../../../Utils/PrivacyFilterUtil";
import { Repository } from "typeorm";

/*
 * WHERE A RELATED RECORD'S COLUMN IS READ THROUGH A RELATION (#10472): on
 * the related records the caller may read it on themselves.
 *
 * A column a relation reads only for those who may read it on the related
 * record (RelationReaders.ColumnReaders, #10281) - a data store's
 * sensitivity, risk score and cloud account through the data assets,
 * issues, findings, accesses, flows and scans that name the store - and any
 * column a filter or an order through a relation compares that is not a
 * label every reader of the relation reads, is held to the related
 * record's own read (QueryPermission.mayReadRelatedColumnByItsOwnRead). That
 * check asks whether one of the column's read permissions is held at all,
 * and a relation weighs nothing of the records it joins. So a team whose
 * read of data stores reaches only the stores it owns read every store's
 * facts through any data asset it could read, a block on the stores
 * labelled Payments took none of them away, and a filter by a store's risk
 * score said yes or no about stores the team could not open. #11438 left
 * such a column out of the related records outside a grant's labels, for a
 * related model carrying labels of its own and nothing else.
 *
 * Now each related record is weighed as a read of its own table weighs it
 * (BasePermission.addRecordScopeToQuery), for the column's own read:
 *
 *   - its grants limited to labels: the related records carrying one of
 *     them, or - for a model with no labels of its own - those of which a
 *     record they name carries one (ReadPermission.getGrantedLabelsCondition),
 *     and beside grants scoped to Owned the records the caller or those
 *     grants' teams own (AccessControlPermission.getGrantCondition);
 *   - every grant of it scoped to Owned, where the scope narrows the
 *     model's reads: the records the caller or those grants' teams own
 *     (OwnedScopePermission.getOwnedRecordsCondition);
 *   - a block with labels on reading the model, or the column: the records
 *     carrying none of them, through any record they name for a model with
 *     no labels of its own (ReadPermission.getBlockedLabelsCondition);
 *   - a model read through another record (@CanAccessIfCanReadOn - a
 *     playbook run through its security case): that record's read as well,
 *     by its grants limited to labels or scoped to Owned and its blocks
 *     with labels, as BasePermission.addParentAccessToQuery weighs it;
 *   - none of the model's records when a block with no labels takes its
 *     read away, or the caller may read none of the records it is read
 *     through.
 *
 * Every held column of a model is read within its table's read - its read
 * permissions are some of the table's (RelatedRecordReachGuard) - so the
 * column's grant never reaches a record the table's does not.
 *
 * A column whose read reaches every related record narrows nothing and
 * costs nothing: getReach is null, as it is for root and a master admin,
 * and for a reader whose grants of it reach the whole project with no
 * block on some labels. Every other reach is held three ways:
 *
 *   - a select reads the column on the related records the reach keeps and
 *     leaves it out of the others, in one lookup of their ids per reach
 *     (withholdRelatedColumnsKept, by DatabaseService) - and a read that
 *     withholds nothing per record, anything but DatabaseService's own, is
 *     refused the column (getSelectRefusal): never read where it cannot be
 *     left out;
 *   - a filter through the relation by it matches only the related records
 *     the reach keeps (addToRelationFilters), as a filter by a column kept
 *     to labels on the model itself reaches only the records it is read
 *     on: a match says what the column holds;
 *   - an order through the relation by it is refused where a row the read
 *     matches names a related record the reach does not keep
 *     (checkRelationSortOfRows), and through more than one relation always
 *     (SortValidator): where a record falls in the order says what it
 *     holds.
 */

// What one column's read leaves of a related model's records.
export interface RelatedReach {
  relatedModelType: { new (): BaseModel };
  /*
   * The caller reads the column on none of the model's records: a block
   * with no labels takes the model's read away, or the records it is read
   * through are none they may read.
   */
  isNone: boolean;
  // The column's read, by its grants limited to labels (LabelGrant).
  grant: LabelGrant;
  /*
   * Every grant of it scoped to Owned, where the Owned scope narrows the
   * model's reads: the teams of those grants, whose records - and the
   * caller's own - it reaches. Null when it is not limited to owned records.
   */
  ownedOnlyTeamIds: Array<ObjectID> | null;
  // The labels blocks take away from reading the model, or the column.
  blockedLabelIds: Array<ObjectID>;
  // A model read through another record: that record's read, when it narrows.
  parent: ParentReach | null;
}

// The read of the record a related model is read through (@CanAccessIfCanReadOn).
export interface ParentReach {
  // The relation naming it: "securityCase".
  relation: string;
  relationColumn: TableColumnMetadata;
  parentModelType: { new (): BaseModel };
  grant: LabelGrant;
  ownedOnlyTeamIds: Array<ObjectID> | null;
  blockedLabelIds: Array<ObjectID>;
}

// A column of a related record a select reads through a relation, and its reach.
export interface RelatedColumnKept {
  column: string;
  reach: RelatedReach;
}

/*
 * The columns of the records a relation reaches that a read selects
 * through it and the caller reads on some of those records only
 * (getRelatedColumnsKept): left out of the others after the read
 * (withholdRelatedColumnsKept).
 */
export interface RelatedColumnsKept {
  // The relation the read selects them through: "dataStore".
  relation: string;
  relatedModelType: { new (): BaseModel };
  kept: Array<RelatedColumnKept>;
}

// How many related ids one lookup of a reach asks about.
const RELATED_IDS_PER_LOOKUP: number = 1000;

export default class RelatedRecordReach {
  /*
   * WHERE `props` READ `column` OF `relatedModelType`'s RECORDS, by the
   * column's own read (see the file's comment), or null when they read it
   * on every record: nothing to narrow, or nothing for this rule to weigh -
   * root, a master admin, a read across projects (weighed a project at a
   * time, by each project's own props), or a reader whose grants of it
   * reach the whole project with no block on some labels. A column with no
   * read list of its own is read by its table's.
   */
  public static getReach(data: {
    relatedModelType: { new (): BaseModel };
    column: string;
    props: DatabaseCommonInteractionProps;
  }): RelatedReach | null {
    const props: DatabaseCommonInteractionProps = data.props;

    if (props.isRoot || props.isMasterAdmin || props.isMultiTenantRequest) {
      return null;
    }

    const relatedModelType: { new (): BaseModel } = data.relatedModelType;
    const held: HeldPermissions = TablePermission.getHeldPermissions(props);
    const allowRows: LabelRuleRows = LabelAccess.readRows(
      DatabaseCommonInteractionPropsUtil.getUserPermissions(
        props,
        PermissionType.Allow,
      ),
    );
    const blockRows: LabelRuleRows = LabelAccess.readRows(
      DatabaseCommonInteractionPropsUtil.getUserPermissions(
        props,
        PermissionType.Block,
      ),
    );

    const granting: Array<Permission> =
      RelatedRecordReach.getColumnGrantingPermissions({
        modelType: relatedModelType,
        column: data.column,
        held: held,
        props: props,
      });

    const ownedScopeNarrows: () => boolean = (): boolean => {
      return OwnedScopePermission.narrowsRecords(
        relatedModelType,
        DatabaseRequestType.Read,
      );
    };

    const reach: RelatedReach = {
      relatedModelType: relatedModelType,
      isNone: HeldPermissionsUtil.isBlockedFromAny(
        held,
        TablePermission.getTablePermission(
          relatedModelType,
          DatabaseRequestType.Read,
        ),
      ),
      grant: LabelAccess.getGrant({
        rows: allowRows,
        permissions: granting,
        ownedScopeNarrows: ownedScopeNarrows,
      }),
      ownedOnlyTeamIds: LabelAccess.getOwnedOnlyTeamIds({
        rows: allowRows,
        permissions: granting,
        ownedScopeNarrows: ownedScopeNarrows,
      }),
      blockedLabelIds: LabelAccess.toObjectIDs([
        ...ReadPermission.getBlockedLabelIds(
          relatedModelType,
          props,
          DatabaseRequestType.Read,
        ),
        ...LabelAccess.getBlockedLabelIds(blockRows, granting),
      ]),
      parent: null,
    };

    if (!reach.isNone) {
      const parent: ParentReach | "none" | null =
        RelatedRecordReach.getParentReach(relatedModelType, props);

      if (parent === "none") {
        reach.isNone = true;
      } else {
        reach.parent = parent;
      }
    }

    /*
     * A model with no labels of its own whose rows name no labelled record
     * is about none of them: a grant limited to labels reaches each of its
     * rows, and a block with labels takes none away
     * (ReadPermission.getGrantedLabelsCondition).
     */
    if (!ReadPermission.namesLabelledRecords(relatedModelType)) {
      reach.grant = { labelIds: [], ownedTeamIds: null };
      reach.blockedLabelIds = [];
    }

    return RelatedRecordReach.narrowsAnything(reach) ? reach : null;
  }

  /*
   * The permissions whose allow rows grant reading `column` of a model, as
   * the select check counts them (ColumnPermission): the column's own read
   * list with the table's wildcard when it lets in everyone the table does,
   * or the table's - with its wildcard - for a column with no list of its
   * own (RelationReadersUtil.canReadRelatedColumn).
   */
  public static getColumnGrantingPermissions(data: {
    modelType: { new (): BaseModel };
    column: string;
    held: HeldPermissions;
    props: DatabaseCommonInteractionProps;
  }): Array<Permission> {
    const columnPermissions: Array<Permission> | undefined = new data.modelType()
      .getColumnAccessControlForAllColumns()[data.column]?.read;

    if (!columnPermissions) {
      return TablePermission.getGrantingPermissions(
        data.modelType,
        DatabaseRequestType.Read,
        data.props,
        data.held,
      );
    }

    return AccessControlPermission.getColumnGrantingPermissions(
      data.modelType,
      DatabaseRequestType.Read,
      columnPermissions,
      data.held,
    );
  }

  /*
   * The read of the record `modelType`'s rows are read through
   * (@CanAccessIfCanReadOn), as BasePermission.addParentAccessToQuery
   * weighs it on a read: null when it narrows nothing - no such record, or
   * a read of it over the whole project with no block on some labels, or
   * none held where the model's own read is enough (isParentReadOptional) -
   * and "none" when the caller may read none of those records.
   */
  private static getParentReach(
    modelType: { new (): BaseModel },
    props: DatabaseCommonInteractionProps,
  ): ParentReach | "none" | null {
    const declared: { relation: string; column: TableColumnMetadata } | null =
      ReadPermission.getDeclaredParent(modelType);

    if (!declared || !declared.column.modelType) {
      return null;
    }

    const parentModelType: { new (): BaseModel } = declared.column
      .modelType as { new (): BaseModel };

    try {
      if (
        !BasePermission.isHeldToParentRead(
          modelType,
          parentModelType,
          props,
          DatabaseRequestType.Read,
        )
      ) {
        return null;
      }
    } catch (error) {
      if (error instanceof NotAuthorizedException) {
        return "none";
      }

      throw error;
    }

    const parent: ParentReach = {
      relation: declared.relation,
      relationColumn: declared.column,
      parentModelType: parentModelType,
      grant: AccessControlPermission.getLabelGrantForModel(
        parentModelType,
        props,
        DatabaseRequestType.Read,
      ),
      ownedOnlyTeamIds: OwnedScopePermission.isLimitedToOwnedRecords(
        parentModelType,
        props,
        DatabaseRequestType.Read,
      )
        ? OwnedScopePermission.getOwningTeamIds(
            parentModelType,
            props,
            DatabaseRequestType.Read,
          )
        : null,
      blockedLabelIds: ReadPermission.getBlockedLabelIds(
        parentModelType,
        props,
        DatabaseRequestType.Read,
      ),
    };

    return parent.grant.labelIds.length > 0 ||
      parent.ownedOnlyTeamIds !== null ||
      parent.blockedLabelIds.length > 0
      ? parent
      : null;
  }

  // Whether a reach keeps any related record from the caller.
  private static narrowsAnything(reach: RelatedReach): boolean {
    return (
      reach.isNone ||
      reach.grant.labelIds.length > 0 ||
      reach.ownedOnlyTeamIds !== null ||
      reach.blockedLabelIds.length > 0 ||
      reach.parent !== null
    );
  }

  /*
   * One key for a reach, whatever the order or case of its ids: reaches of
   * the same model with the same key keep the same records, and are looked
   * up once.
   */
  public static getKey(reach: RelatedReach): string {
    const ids: (values: ReadonlyArray<ObjectID> | null) => string = (
      values: ReadonlyArray<ObjectID> | null,
    ): string => {
      if (values === null) {
        return "-";
      }

      return values
        .map((value: ObjectID): string => {
          return LabelAccess.readId(value);
        })
        .sort()
        .join(",");
    };

    const grantKey: (grant: LabelGrant) => string = (
      grant: LabelGrant,
    ): string => {
      return `${ids(grant.labelIds)}|${ids(grant.ownedTeamIds)}`;
    };

    const parent: ParentReach | null = reach.parent;

    return [
      new reach.relatedModelType().tableName || "",
      reach.isNone ? "none" : "some",
      grantKey(reach.grant),
      ids(reach.ownedOnlyTeamIds),
      ids(reach.blockedLabelIds),
      parent
        ? `${parent.relation}:${grantKey(parent.grant)}:${ids(
            parent.ownedOnlyTeamIds,
          )}:${ids(parent.blockedLabelIds)}`
        : "-",
    ].join("/");
  }

  /*
   * THE RELATED RECORDS A REACH KEEPS, as one condition on the record's
   * id: every part of the reach a condition of its own, all of which a
   * record meets - each built by the very rule a read of the model's own
   * table narrows by. Matches nothing for a reach of none. Asks the
   * database who owns what, for grants scoped to Owned.
   */
  public static async getCondition(
    reach: RelatedReach,
    props: DatabaseCommonInteractionProps,
  ): Promise<FindWhereProperty<any>> {
    if (reach.isNone) {
      return QueryHelper.anyOfConditions([]);
    }

    const modelType: { new (): BaseModel } = reach.relatedModelType;

    const conditions: Array<{
      columnName?: string | undefined;
      condition: FindWhereProperty<any>;
    }> = [];

    const grant: {
      columnName?: string | undefined;
      condition: FindWhereProperty<any>;
    } | null = await AccessControlPermission.getGrantCondition(
      modelType,
      reach.grant,
      props,
    );

    if (grant) {
      conditions.push(grant);
    }

    if (reach.ownedOnlyTeamIds) {
      const owned: {
        columnName: string | null;
        condition: FindWhereProperty<any>;
      } = await OwnedScopePermission.getOwnedRecordsCondition(
        modelType,
        props,
        reach.ownedOnlyTeamIds,
      );

      conditions.push({
        columnName: owned.columnName || undefined,
        condition: owned.condition,
      });
    }

    if (reach.blockedLabelIds.length > 0) {
      const leftIn: FindWhereProperty<any> | null =
        ReadPermission.getBlockedLabelsCondition(
          modelType,
          reach.blockedLabelIds,
        );

      if (leftIn) {
        conditions.push({ condition: leftIn });
      }
    }

    if (reach.parent) {
      conditions.push(
        ...(await RelatedRecordReach.getParentConditions(
          modelType,
          reach.parent,
          props,
        )),
      );
    }

    return QueryHelper.allOfConditions(conditions);
  }

  /*
   * The parent's read as conditions on the record (ParentReach), as
   * BasePermission.addParentAccessToQuery narrows a write by it: its
   * grants limited to labels - beside grants scoped to Owned, the parents
   * the caller or those grants' teams own as well - every grant scoped to
   * Owned, and its blocks with labels. A parent the rule cannot follow
   * keeps nothing.
   */
  private static async getParentConditions(
    modelType: { new (): BaseModel },
    parent: ParentReach,
    props: DatabaseCommonInteractionProps,
  ): Promise<
    Array<{ columnName?: string | undefined; condition: FindWhereProperty<any> }>
  > {
    const conditions: Array<{
      columnName?: string | undefined;
      condition: FindWhereProperty<any>;
    }> = [];

    const ownedParents: (
      teamIds: ReadonlyArray<ObjectID>,
    ) => Promise<{
      columnName?: string | undefined;
      condition: FindWhereProperty<any>;
    }> = async (
      teamIds: ReadonlyArray<ObjectID>,
    ): Promise<{
      columnName?: string | undefined;
      condition: FindWhereProperty<any>;
    }> => {
      const owned: {
        columnName: string | null;
        condition: FindWhereProperty<any>;
      } | null = await OwnedScopePermission.getOwnedParentsCondition({
        modelType: modelType,
        props: props,
        parentModelType: parent.parentModelType,
        relation: parent.relation,
        relationColumn: parent.relationColumn,
        teamIds: teamIds,
      });

      return owned
        ? {
            columnName: owned.columnName || undefined,
            condition: owned.condition,
          }
        : { condition: QueryHelper.anyOfConditions([]) };
    };

    if (parent.grant.labelIds.length > 0) {
      const labels: FindWhereProperty<any> | null =
        ReadPermission.getParentLabelsCondition(
          modelType,
          parent.grant.labelIds,
        );

      const either: Array<{
        columnName?: string | undefined;
        condition: FindWhereProperty<any>;
      }> = labels ? [{ condition: labels }] : [];

      if (parent.grant.ownedTeamIds) {
        either.push(await ownedParents(parent.grant.ownedTeamIds));
      }

      conditions.push({ condition: QueryHelper.anyOfConditions(either) });
    }

    if (parent.ownedOnlyTeamIds) {
      conditions.push(await ownedParents(parent.ownedOnlyTeamIds));
    }

    if (parent.blockedLabelIds.length > 0) {
      const leftIn: {
        columnName?: string | undefined;
        condition: FindWhereProperty<any>;
      } | null = ReadPermission.getParentBlockedLabelsCondition(
        modelType,
        parent.blockedLabelIds,
      );

      if (leftIn) {
        conditions.push(leftIn);
      }
    }

    return conditions;
  }

  /*
   * THE COLUMNS OF RELATED RECORDS A READ SELECTS THROUGH A RELATION THAT
   * THE CALLER READS ON SOME OF THOSE RECORDS ONLY: each column held to its
   * own read there (RelationReaders.ColumnReaders) whose reach narrows
   * (getReach), by relation. A column every reader of the relation reads -
   * a store's name, the label a joined row is shown by - is the relation's,
   * and is not weighed here. None for root and a master admin, and for a
   * read across projects, whose related records are weighed by each
   * project's grants (getRelatedColumnsKeptByProject).
   */
  public static getRelatedColumnsKept<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    select: Select<TBaseModel> | null | undefined,
    props: DatabaseCommonInteractionProps,
  ): Array<RelatedColumnsKept> {
    if (
      !select ||
      props.isRoot ||
      props.isMasterAdmin ||
      !props.tenantId ||
      props.isMultiTenantRequest
    ) {
      return [];
    }

    const model: BaseModel = new modelType();
    const relations: Array<RelatedColumnsKept> = [];

    for (const [relation, value] of Object.entries(
      select as Dictionary<unknown>,
    )) {
      if (!value || typeof value !== "object" || Array.isArray(value)) {
        continue;
      }

      const relatedModelType: { new (): BaseModel } | null =
        RelatedRecordReach.getRelatedModelType(model, relation);

      if (!relatedModelType) {
        continue;
      }

      const relatedModel: BaseModel = new relatedModelType();
      const kept: Array<RelatedColumnKept> = [];

      for (const [column, isSelected] of Object.entries(
        value as Dictionary<unknown>,
      )) {
        if (
          isSelected !== true ||
          !RelationReadersUtil.isHeldToItsOwnRead(
            relatedModel.getTableColumnMetadata(column),
          )
        ) {
          continue;
        }

        const reach: RelatedReach | null = RelatedRecordReach.getReach({
          relatedModelType: relatedModelType,
          column: column,
          props: props,
        });

        if (reach) {
          kept.push({ column: column, reach: reach });
        }
      }

      if (kept.length > 0) {
        relations.push({
          relation: relation,
          relatedModelType: relatedModelType,
          kept: kept,
        });
      }
    }

    return relations;
  }

  /*
   * getRelatedColumnsKept for a read across projects (#11438), by project:
   * each of the caller's projects with its own rows
   * (CallerPlan.inProjectWithoutPlan), as TenantPermission narrows each
   * project's query with them. Projects that keep no column are left out.
   */
  public static getRelatedColumnsKeptByProject<TBaseModel extends BaseModel>(
    modelType: { new (): TBaseModel },
    select: Select<TBaseModel> | null | undefined,
    props: DatabaseCommonInteractionProps,
  ): Map<string, Array<RelatedColumnsKept>> {
    const byProject: Map<string, Array<RelatedColumnsKept>> = new Map<
      string,
      Array<RelatedColumnsKept>
    >();

    if (
      !select ||
      props.isRoot ||
      props.isMasterAdmin ||
      !props.isMultiTenantRequest
    ) {
      return byProject;
    }

    for (const projectId of props.userGlobalAccessPermission?.projectIds ||
      []) {
      const kept: Array<RelatedColumnsKept> =
        RelatedRecordReach.getRelatedColumnsKept(
          modelType,
          select,
          CallerPlan.inProjectWithoutPlan(props, projectId),
        );

      if (kept.length > 0) {
        byProject.set(LabelAccess.readId(projectId), kept);
      }
    }

    return byProject;
  }

  /*
   * LEAVES THE RELATED COLUMNS KEPT (getRelatedColumnsKept) OUT OF THE
   * RELATED RECORDS THEIR REACH DOES NOT KEEP, on the rows a read hands
   * back: which related records a reach keeps is asked of the database by
   * its condition (getCondition), once per reach, in lookups of their ids
   * (`findRelatedIds`, a read as OneUptime). A related record read without
   * its id is left without the columns too. For a read across projects,
   * each row's related records are weighed by its own project's grants
   * (`keptByProject`); a row read without its project, by none - left
   * without every such column.
   */
  public static async withholdRelatedColumnsKept<
    TBaseModel extends BaseModel,
  >(data: {
    modelType: { new (): TBaseModel };
    rows: Array<TBaseModel>;
    // One project's read.
    kept?: ReadonlyArray<RelatedColumnsKept> | undefined;
    // A read across projects, by project.
    keptByProject?:
      | ReadonlyMap<string, ReadonlyArray<RelatedColumnsKept>>
      | undefined;
    props: DatabaseCommonInteractionProps;
    findRelatedIds: (
      relatedModelType: { new (): BaseModel },
      query: Query<BaseModel>,
    ) => Promise<Array<string>>;
  }): Promise<Array<TBaseModel>> {
    if (data.rows.length === 0) {
      return data.rows;
    }

    if (data.kept && data.kept.length > 0) {
      await RelatedRecordReach.withholdRelatedColumnsOfRows({
        rows: data.rows,
        kept: data.kept,
        props: data.props,
        findRelatedIds: data.findRelatedIds,
      });
    }

    if (!data.keptByProject || data.keptByProject.size === 0) {
      return data.rows;
    }

    const tenantColumn: string | null = new data.modelType().getTenantColumn();
    const rowsByProject: Map<string, Array<TBaseModel>> = new Map<
      string,
      Array<TBaseModel>
    >();

    for (const row of data.rows) {
      const projectId: string = tenantColumn
        ? LabelAccess.readId(
            (row as unknown as Dictionary<unknown>)[tenantColumn],
          )
        : "";

      if (!projectId) {
        for (const kept of data.keptByProject.values()) {
          RelatedRecordReach.withholdRelatedColumnsOfRow({
            row: row,
            kept: kept,
            isReached: (): boolean => {
              return false;
            },
          });
        }

        continue;
      }

      const projectRows: Array<TBaseModel> = rowsByProject.get(projectId) || [];
      projectRows.push(row);
      rowsByProject.set(projectId, projectRows);
    }

    for (const [projectId, projectRows] of rowsByProject.entries()) {
      const kept: ReadonlyArray<RelatedColumnsKept> | undefined =
        data.keptByProject.get(projectId);

      if (!kept || kept.length === 0) {
        continue;
      }

      await RelatedRecordReach.withholdRelatedColumnsOfRows({
        rows: projectRows,
        kept: kept,
        props: CallerPlan.inProjectWithoutPlan(
          data.props,
          new ObjectID(projectId),
        ),
        findRelatedIds: data.findRelatedIds,
      });
    }

    return data.rows;
  }

  // The related records a row read back through `relation`.
  private static getRelatedRecords(
    row: unknown,
    relation: string,
  ): Array<Dictionary<unknown>> {
    const value: unknown = (row as Dictionary<unknown>)[relation];
    const values: Array<unknown> = Array.isArray(value) ? value : [value];

    return values.filter((related: unknown): related is Dictionary<unknown> => {
      return Boolean(related) && typeof related === "object";
    });
  }

  private static async withholdRelatedColumnsOfRows<
    TBaseModel extends BaseModel,
  >(data: {
    rows: Array<TBaseModel>;
    kept: ReadonlyArray<RelatedColumnsKept>;
    props: DatabaseCommonInteractionProps;
    findRelatedIds: (
      relatedModelType: { new (): BaseModel },
      query: Query<BaseModel>,
    ) => Promise<Array<string>>;
  }): Promise<void> {
    // Each reach's related records looked up once, for every relation it keeps columns of.
    const reachedByKey: Map<string, Set<string>> = new Map<
      string,
      Set<string>
    >();

    for (const relation of data.kept) {
      const relatedIds: Array<string> = [];

      for (const row of data.rows) {
        for (const related of RelatedRecordReach.getRelatedRecords(
          row,
          relation.relation,
        )) {
          const id: string = LabelAccess.readId(
            related["_id"] || related["id"],
          );

          if (id && !relatedIds.includes(id)) {
            relatedIds.push(id);
          }
        }
      }

      for (const kept of relation.kept) {
        const key: string = `${relation.relation}#${RelatedRecordReach.getKey(
          kept.reach,
        )}`;

        if (reachedByKey.has(key)) {
          continue;
        }

        reachedByKey.set(
          key,
          await RelatedRecordReach.readReachedIds({
            reach: kept.reach,
            ids: relatedIds,
            props: data.props,
            findRelatedIds: data.findRelatedIds,
          }),
        );
      }

      for (const row of data.rows) {
        RelatedRecordReach.withholdRelatedColumnsOfRow({
          row: row,
          kept: [relation],
          isReached: (kept: RelatedColumnKept, relatedId: string): boolean => {
            return Boolean(
              relatedId &&
                reachedByKey
                  .get(
                    `${relation.relation}#${RelatedRecordReach.getKey(
                      kept.reach,
                    )}`,
                  )
                  ?.has(relatedId),
            );
          },
        });
      }
    }
  }

  /*
   * Of `ids` - records of the reach's model a read reached through a
   * relation - the ones the reach keeps, in lower case: none for a reach of
   * none, the rest asked of the database by the reach's condition, a
   * thousand ids at a time.
   */
  private static async readReachedIds(data: {
    reach: RelatedReach;
    ids: ReadonlyArray<string>;
    props: DatabaseCommonInteractionProps;
    findRelatedIds: (
      relatedModelType: { new (): BaseModel },
      query: Query<BaseModel>,
    ) => Promise<Array<string>>;
  }): Promise<Set<string>> {
    const reached: Set<string> = new Set<string>();

    if (data.reach.isNone || data.ids.length === 0) {
      return reached;
    }

    const condition: FindWhereProperty<any> =
      await RelatedRecordReach.getCondition(data.reach, data.props);

    for (
      let start: number = 0;
      start < data.ids.length;
      start += RELATED_IDS_PER_LOOKUP
    ) {
      const query: Query<BaseModel> = {
        _id: combineWithPrivacyClause(
          QueryHelper.any(
            data.ids.slice(start, start + RELATED_IDS_PER_LOOKUP) as Array<
              string
            >,
          ),
          condition,
        ),
      } as Query<BaseModel>;

      for (const id of await data.findRelatedIds(
        data.reach.relatedModelType,
        query,
      )) {
        reached.add(LabelAccess.readId(id));
      }
    }

    return reached;
  }

  // One row's related records, without each kept column its reach does not keep.
  private static withholdRelatedColumnsOfRow(data: {
    row: unknown;
    kept: ReadonlyArray<RelatedColumnsKept>;
    isReached: (column: RelatedColumnKept, relatedId: string) => boolean;
  }): void {
    for (const relation of data.kept) {
      for (const related of RelatedRecordReach.getRelatedRecords(
        data.row,
        relation.relation,
      )) {
        const relatedId: string = LabelAccess.readId(
          related["_id"] || related["id"],
        );

        for (const column of relation.kept) {
          if (!data.isReached(column, relatedId)) {
            related[column.column] = undefined;
          }
        }
      }
    }
  }

  /*
   * Why a select through a relation of a column held to its own read is
   * refused to a read that leaves nothing out per record - anything but
   * DatabaseService's own (RecordScopeOptions.relatedColumnsWithheldPerRecord)
   * - when the caller reads it on some of the related records only.
   */
  public static getSelectRefusal(data: {
    reach: RelatedReach;
    column: string;
    relationColumn: string;
    modelName: string;
  }): string {
    const related: BaseModel = new data.reach.relatedModelType();

    return ColumnRefusalMessage.getRelationSelectOutsideReachRefusal({
      column: data.column,
      relatedModelName: related.singularName || related.tableName || "",
      relatedModelPluralName: related.pluralName || related.tableName || "",
      relationColumn: data.relationColumn,
      modelName: data.modelName,
    });
  }

  /*
   * `query`, its filters through a relation kept to the related records
   * where the caller reads what they compare: each column of the related
   * record a filter names that is not a label every reader of the relation
   * reads - nor one of the ids and times every select may name - adds its
   * reach's condition under the relation, on the related record's id,
   * beside the caller's own filter there, which stays. A filter a level
   * deeper, under the related record's own relation, the same way, by that
   * model's rule. Every other key as sent; a copy where anything changed.
   * As it is for root, a master admin, and a reader every related record of
   * whose filters they read.
   */
  public static async addToRelationFilters<T>(
    modelType: { new (): BaseModel },
    query: T,
    props: DatabaseCommonInteractionProps,
  ): Promise<T> {
    if (
      !query ||
      typeof query !== "object" ||
      Array.isArray(query) ||
      props.isRoot ||
      props.isMasterAdmin
    ) {
      return query;
    }

    return (await RelatedRecordReach.narrowRelationFilters(
      modelType,
      query as unknown as Record<string, unknown>,
      props,
    )) as unknown as T;
  }

  private static async narrowRelationFilters(
    modelType: { new (): BaseModel },
    filter: Record<string, unknown>,
    props: DatabaseCommonInteractionProps,
  ): Promise<Record<string, unknown>> {
    const model: BaseModel = new modelType();
    const alwaysReadable: Array<string> =
      ColumnPermissions.getExcludedColumnNames();
    let narrowed: Record<string, unknown> | null = null;

    for (const key of Object.keys(filter)) {
      const relatedModelType: { new (): BaseModel } | null =
        RelatedRecordReach.getRelatedModelType(model, key);

      if (!relatedModelType) {
        continue;
      }

      const narrowOne: (value: unknown) => Promise<unknown> = async (
        value: unknown,
      ): Promise<unknown> => {
        if (!RelatedRecordReach.isPlainObject(value)) {
          return value;
        }

        // Its own relations first, by the related model's own rule.
        const related: Record<string, unknown> =
          await RelatedRecordReach.narrowRelationFilters(
            relatedModelType,
            value as Record<string, unknown>,
            props,
          );

        const relatedModel: BaseModel = new relatedModelType();
        const reaches: Map<string, RelatedReach> = new Map<
          string,
          RelatedReach
        >();

        for (const column of Object.keys(related)) {
          const metadata: TableColumnMetadata | undefined =
            relatedModel.getTableColumnMetadata(column);

          if (
            !metadata ||
            alwaysReadable.includes(column) ||
            RelationReadersUtil.isReadByEveryReaderOfTheRelation(metadata)
          ) {
            continue;
          }

          const reach: RelatedReach | null = RelatedRecordReach.getReach({
            relatedModelType: relatedModelType,
            column: column,
            props: props,
          });

          if (reach) {
            reaches.set(RelatedRecordReach.getKey(reach), reach);
          }
        }

        if (reaches.size === 0) {
          return related;
        }

        const conditions: Array<{ condition: FindWhereProperty<any> }> = [];

        for (const reach of reaches.values()) {
          conditions.push({
            condition: await RelatedRecordReach.getCondition(reach, props),
          });
        }

        return {
          ...related,
          _id: RelatedRecordReach.combineOnRelatedId(
            relatedModelType,
            related["_id"],
            QueryHelper.allOfConditions(conditions),
          ),
        };
      };

      const value: unknown = filter[key];
      const rewritten: unknown = Array.isArray(value)
        ? await Promise.all(value.map(narrowOne))
        : await narrowOne(value);

      if (
        Array.isArray(value)
          ? (rewritten as Array<unknown>).some(
              (each: unknown, index: number): boolean => {
                return each !== value[index];
              },
            )
          : rewritten !== value
      ) {
        narrowed = narrowed || { ...filter };
        narrowed[key] = rewritten;
      }
    }

    return narrowed || filter;
  }

  /*
   * The caller's filter on a related record's id and a reach's condition,
   * both: one of OneUptime's operators is written as SQL first, as the
   * related model writes it (QueryUtil.serializeQuery), so the caller's
   * filter is kept rather than dropped.
   */
  private static combineOnRelatedId(
    relatedModelType: { new (): BaseModel },
    existing: unknown,
    condition: FindWhereProperty<any>,
  ): FindWhereProperty<any> {
    let caller: unknown = existing;

    if (caller instanceof QueryOperator) {
      caller = (
        QueryUtil.serializeQuery(relatedModelType, {
          _id: caller,
        } as never) as Record<string, unknown>
      )["_id"];
    }

    return combineWithPrivacyClause(caller, condition);
  }

  /*
   * Refuses an order through a relation by a column of the related record
   * the caller reads on some of those records only (getReach) when a row
   * `where` matches - the read about to run, every condition of it - names
   * a related record the reach does not keep: where that row fell in the
   * order would say what the column holds there. A list whose rows name
   * only records the reach keeps sorts as asked. One query per such
   * relation, for the first such row. An order a level deeper is refused
   * before the read (SortValidator), and through a relation of many records
   * nothing sorts (SortValidator.checkSort).
   */
  public static async checkRelationSortOfRows(data: {
    modelType: { new (): BaseModel };
    sort: unknown;
    where: unknown;
    props: DatabaseCommonInteractionProps;
    repository: unknown;
    withDeleted: boolean;
  }): Promise<void> {
    if (
      !RelatedRecordReach.isPlainObject(data.sort) ||
      data.props.isRoot ||
      data.props.isMasterAdmin
    ) {
      return;
    }

    const model: BaseModel = new data.modelType();
    const alwaysReadable: Array<string> =
      ColumnPermissions.getExcludedColumnNames();

    for (const [relation, value] of Object.entries(
      data.sort as Dictionary<unknown>,
    )) {
      const relatedModelType: { new (): BaseModel } | null =
        RelatedRecordReach.getRelatedModelType(model, relation);

      if (!relatedModelType || !RelatedRecordReach.isPlainObject(value)) {
        continue;
      }

      const relatedModel: BaseModel = new relatedModelType();
      const reaches: Array<{ field: string; reach: RelatedReach }> = [];

      for (const [field, order] of Object.entries(
        value as Dictionary<unknown>,
      )) {
        const metadata: TableColumnMetadata | undefined =
          relatedModel.getTableColumnMetadata(field);

        if (
          order === undefined ||
          !metadata ||
          alwaysReadable.includes(field) ||
          RelationReadersUtil.isReadByEveryReaderOfTheRelation(metadata)
        ) {
          continue;
        }

        const refusal: NotAuthorizedException = new NotAuthorizedException(
          ColumnRefusalMessage.getRelationSortOutsideReachRefusal({
            column: field,
            relatedModelName:
              relatedModel.singularName || relatedModel.tableName || "",
            relatedModelPluralName:
              relatedModel.pluralName || relatedModel.tableName || "",
            relationColumn: relation,
          }),
        );

        /*
         * A read across projects: its rows cannot be asked about one
         * project's reach at a time here, so a reach that narrows in any of
         * them refuses the order.
         */
        if (data.props.isMultiTenantRequest) {
          for (const projectId of data.props.userGlobalAccessPermission
            ?.projectIds || []) {
            if (
              RelatedRecordReach.getReach({
                relatedModelType: relatedModelType,
                column: field,
                props: CallerPlan.inProjectWithoutPlan(data.props, projectId),
              })
            ) {
              throw refusal;
            }
          }

          continue;
        }

        const reach: RelatedReach | null = RelatedRecordReach.getReach({
          relatedModelType: relatedModelType,
          column: field,
          props: data.props,
        });

        if (reach) {
          reaches.push({ field: field, reach: reach });
        }
      }

      if (reaches.length === 0) {
        continue;
      }

      const refusal: NotAuthorizedException = new NotAuthorizedException(
        ColumnRefusalMessage.getRelationSortOutsideReachRefusal({
          column: reaches[0]!.field,
          relatedModelName:
            relatedModel.singularName || relatedModel.tableName || "",
          relatedModelPluralName:
            relatedModel.pluralName || relatedModel.tableName || "",
          relationColumn: relation,
        }),
      );

      const keyColumn: string | undefined = model.getTableColumnMetadata(
        relation,
      )?.manyToOneRelationColumn as string | undefined;

      if (!keyColumn || !(data.repository instanceof Repository)) {
        throw refusal;
      }

      const kept: Array<{ condition: FindWhereProperty<any> }> = [];

      for (const each of reaches) {
        kept.push({
          condition: await RelatedRecordReach.getCondition(
            each.reach,
            data.props,
          ),
        });
      }

      // The key names a record the reaches do not all keep.
      const outside: FindWhereProperty<any> = QueryHelper.allOfConditions([
        { condition: QueryHelper.notNull() },
        {
          condition: QueryHelper.namesNoRecordWhere({
            tableName: relatedModel.tableName || "",
            condition: QueryHelper.allOfConditions(kept),
          }),
        },
      ]);

      const branches: Array<Record<string, unknown>> = (
        Array.isArray(data.where) ? data.where : [data.where || {}]
      ) as Array<Record<string, unknown>>;

      const naming: BaseModel | null = await (
        data.repository as Repository<BaseModel>
      ).findOne({
        where: branches.map(
          (branch: Record<string, unknown>): Record<string, unknown> => {
            return {
              ...branch,
              [keyColumn]: combineWithPrivacyClause(
                branch[keyColumn],
                outside,
              ),
            };
          },
        ) as never,
        select: { _id: true } as never,
        withDeleted: data.withDeleted,
      });

      if (naming) {
        throw refusal;
      }
    }
  }

  /*
   * Whether an order a level deeper than the listed model's own relations
   * - `{ dataStore: { cloudAccount: { accountId: "ASC" } } }` - names a
   * column `props` read on some of the related records only: refused before
   * the read (SortValidator), since nothing can check it against the rows.
   */
  public static getDeepSortRefusal(data: {
    relatedModelType: { new (): BaseModel };
    column: string;
    relationPath: string;
    props: DatabaseCommonInteractionProps;
  }): string | null {
    const reach: RelatedReach | null = RelatedRecordReach.getReach({
      relatedModelType: data.relatedModelType,
      column: data.column,
      props: data.props,
    });

    if (!reach) {
      return null;
    }

    const related: BaseModel = new data.relatedModelType();

    return ColumnRefusalMessage.getDeepRelationSortOutsideReachRefusal({
      column: data.column,
      relatedModelName: related.singularName || related.tableName || "",
      relatedModelPluralName: related.pluralName || related.tableName || "",
      relationPath: data.relationPath,
    });
  }

  // The model a relation column reaches, or null for any other column.
  private static getRelatedModelType(
    model: BaseModel,
    column: string,
  ): { new (): BaseModel } | null {
    const metadata: TableColumnMetadata | undefined =
      model.getTableColumnMetadata(column);

    if (
      !metadata ||
      typeof metadata.modelType !== "function" ||
      (metadata.type !== TableColumnType.Entity &&
        metadata.type !== TableColumnType.EntityArray)
    ) {
      return null;
    }

    return metadata.modelType as { new (): BaseModel };
  }

  // A filter or a sort object: never an operator, an id, a date or a list.
  private static isPlainObject(value: unknown): boolean {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return false;
    }

    const prototype: unknown = Object.getPrototypeOf(value);

    return prototype === Object.prototype || prototype === null;
  }
}
