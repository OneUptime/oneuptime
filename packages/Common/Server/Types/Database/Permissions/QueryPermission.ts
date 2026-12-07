import DatabaseRequestType from "../../BaseDatabase/DatabaseRequestType";
import Query from "../Query";
import Select from "../Select";
import ColumnPermissions from "./ColumnPermission";
import ColumnRefusalMessage from "./ColumnRefusalMessage";
import OwnedScopePermission from "./OwnedScopePermission";
import OwnerOnlyColumnPermission from "./OwnerOnlyColumnPermission";
import RelatedRecordReach, { RelatedReach } from "./RelatedRecordReach";
import RelationListPermission from "./RelationListPermission";
import TablePermission from "./TablePermission";
import type { RecordScopeOptions } from "./BasePermission";
import OwnedByFilter, { OwnerTable, OwnerTablesOfKind } from "../OwnedByFilter";
import LinkedToLinkTables, { LinkTableRelation } from "../LinkedToLinkTables";
import FilterGroups, {
  FILTER_GROUPS_QUERY_KEY,
} from "../../../../Types/BaseDatabase/FilterGroups";
import BaseModel, {
  DatabaseBaseModelType,
} from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import MultiSearch from "../../../../Types/BaseDatabase/MultiSearch";
import OwnedBy, {
  OWNED_BY_QUERY_KEY,
  OwnedByMatch,
} from "../../../../Types/BaseDatabase/OwnedBy";
import LinkedTo, {
  LINKED_TO_QUERY_KEY,
} from "../../../../Types/BaseDatabase/LinkedTo";
import Columns from "../../../../Types/Database/Columns";
import { getCanonicalModelOrNew } from "../../../../Types/Database/CanonicalModelInstance";
import RelationReadersUtil, {
  NoneReadReason,
} from "../../../../Types/Database/RelationReadersUtil";
import { TableColumnMetadata } from "../../../../Types/Database/TableColumn";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import BadDataException from "../../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../../Types/JSON";
import Permission from "../../../../Types/Permission";
import HeldPermissionsUtil, {
  HeldPermissions,
} from "../../../../Types/HeldPermissions";
import Typeof from "../../../../Types/Typeof";
import PendingInviteeProfiles from "../../../Utils/TeamMember/PendingInviteeProfiles";

export default class QueryPermission {
  /**
   * Validates every column reached through a relation in the select.
   *
   * Takes the OUTER query as well as the select because two of the checks below
   * cannot be answered from the select alone. Which COLUMNS a relation may
   * expose is a property of the related model (canReadOnRelationQuery, the
   * column's own read permissions); which ROWS the relation will expose is a
   * property of the outer query, and nothing else - the related rows are
   * whichever ones the join drags in. An owner-only column needs both answers,
   * so the outer query is threaded down here rather than left behind in
   * BasePermission.
   *
   * Each column a relation reads is one of two kinds (RelationReaders,
   * #10281): a label every reader of the relation reads - the related
   * record's own read is not asked - or a column held to its own read, which
   * only those who may read it on the related record read through the
   * relation. A data store's name is the first kind on the data assets in the
   * store; its sensitivity, exposure and risk score are the second, which the
   * Security tiers read through a data security issue and a Viewer of the
   * assets does not. Which kind a column is, is the related model's to say,
   * and a label read by more roles than its own read lets in is so for a
   * reason written down (RelationReadsNoWiderThanTheColumn).
   *
   * A column held to its own read is read on the related records the caller
   * may read it on themselves - by their labels, owners and blocks - and
   * left out of the others (RelatedRecordReach, #10472). Only a read that
   * leaves it out per record does that (`options`
   * .relatedColumnsWithheldPerRecord: DatabaseService's); any other read is
   * refused such a column for a caller who reads it on some of the related
   * records only, rather than handed it on all of them.
   */
  public static checkRelationQueryPermission<TBaseModel extends BaseModel>(
    modelType: DatabaseBaseModelType,
    query: Query<TBaseModel>,
    select: Select<TBaseModel>,
    props: DatabaseCommonInteractionProps,
    options?: RecordScopeOptions | undefined,
  ): void {
    const model: BaseModel = getCanonicalModelOrNew(modelType);

    /*
     * What the caller holds, read the way the select check reads it
     * (ColumnPermission): allow rows grant, and a block with no labels takes
     * a permission away.
     */
    const held: HeldPermissions = HeldPermissionsUtil.fromRows({
      rows: ColumnPermissions.getColumnCheckRows(props),
    });

    const excludedColumnNames: Array<string> =
      ColumnPermissions.getExcludedColumnNamesForRead(props);

    /*
     * Whether the read's own query is pinned to the caller's own records
     * (canFilterOrOrderByRelatedColumn), asked once a column held to its
     * own read is selected through a relation.
     */
    let isReadPinnedToCaller: boolean | null = null;

    for (const key in select) {
      if (typeof (select as JSONObject)[key] === Typeof.Object) {
        const tableColumnMetadata: TableColumnMetadata =
          model.getTableColumnMetadata(key);

        if (!tableColumnMetadata.modelType) {
          throw new BadDataException(
            "Select not supported on " +
              key +
              " of " +
              model.singularName +
              " because this column modelType is not found.",
          );
        }

        const relatedModel: BaseModel = new tableColumnMetadata.modelType();

        if (
          tableColumnMetadata.type === TableColumnType.Entity ||
          tableColumnMetadata.type === TableColumnType.EntityArray
        ) {
          for (const innerKey in (select as any)[key]) {
            // check for permissions.
            if (typeof (select as any)[key][innerKey] === Typeof.Object) {
              throw new BadDataException(
                "You cannot query deep relations. Querying deep relations is not supported.",
              );
            }

            const getRelatedTableColumnMetadata: TableColumnMetadata =
              relatedModel.getTableColumnMetadata(innerKey);

            if (!getRelatedTableColumnMetadata) {
              throw new BadDataException(
                `Column ${innerKey} not found on ${relatedModel.singularName}`,
              );
            }

            /*
             * Owner-only columns are checked BEFORE the canReadOnRelationQuery
             * short-circuit below, and that ordering is the whole point.
             * canReadOnRelationQuery is a modelling flag meaning "this column is
             * safe to surface as a label on a joined row"; it skips every
             * permission check that follows it. The seven notification-method
             * models set it on their identifier columns so that a user's own
             * rule table can render "Email: jane@example.com" - which is
             * correct, and which is also exactly how an administrator's widened
             * read of the RULE table reaches into the METHOD table and lifts a
             * phone number, an email address or a webhook URL belonging to
             * somebody else. Nothing downstream of the `continue` can stop it,
             * so the check has to happen here.
             */
            OwnerOnlyColumnPermission.checkRelationSelect({
              modelType: modelType,
              relationColumnName: key,
              relatedModelType: tableColumnMetadata.modelType,
              relatedColumnName: innerKey,
              query: query as Query<BaseModel>,
              props: props,
            });

            if (
              !getRelatedTableColumnMetadata.canReadOnRelationQuery &&
              !excludedColumnNames.includes(innerKey)
            ) {
              throw new BadDataException(
                `Column ${innerKey} on ${relatedModel.singularName} does not support read on relation query.`,
              );
            }

            // A label on the joined row: every reader of the relation reads it.
            if (
              RelationReadersUtil.isReadByEveryReaderOfTheRelation(
                getRelatedTableColumnMetadata,
              )
            ) {
              continue;
            }

            /*
             * A column held to its own read through a relation
             * (RelationReaders.ColumnReaders): only by who may read it on
             * the related record itself - as a filter or an order by it
             * through the relation is held (#10281). A data store's
             * sensitivity, exposure and risk score are read through the data
             * security issue that names the store by the Security tiers,
             * and are no Viewer's who reads the data assets in it.
             */
            if (
              RelationReadersUtil.isHeldToItsOwnRead(
                getRelatedTableColumnMetadata,
              )
            ) {
              if (isReadPinnedToCaller === null) {
                isReadPinnedToCaller =
                  OwnerOnlyColumnPermission.isQueryPinnedToCurrentUser(
                    modelType,
                    query,
                    props,
                  );
              }

              if (
                !QueryPermission.mayReadRelatedColumnByItsOwnRead({
                  relatedModelType: tableColumnMetadata.modelType,
                  relatedModel: relatedModel,
                  column: innerKey,
                  held: held,
                  props: props,
                  isReadPinnedToCaller: isReadPinnedToCaller,
                })
              ) {
                throw new NotAuthorizedException(
                  ColumnRefusalMessage.getRelationSelectRefusal({
                    column: innerKey,
                    relatedModelName: relatedModel.singularName || "",
                    relationColumn: key,
                    modelName: model.singularName || "",
                    permissions: QueryPermission.getRelatedFilterPermissions(
                      relatedModel,
                      innerKey,
                    ),
                    why: QueryPermission.getNoneReadWhy(relatedModel, held),
                  }),
                );
              }

              if (!options?.relatedColumnsWithheldPerRecord) {
                const reach: RelatedReach | null = RelatedRecordReach.getReach({
                  relatedModelType: tableColumnMetadata.modelType,
                  column: innerKey,
                  props: props,
                });

                if (reach) {
                  throw new NotAuthorizedException(
                    RelatedRecordReach.getSelectRefusal({
                      reach: reach,
                      column: innerKey,
                      relationColumn: key,
                      modelName: model.singularName || "",
                    }),
                  );
                }
              }

              continue;
            }

            /*
             * Whether the caller may read this column of the related record,
             * by the rule every permission check follows (HeldPermissionsUtil),
             * as the select check reads a column: one of its read permissions
             * held, no block with no labels on any of them, and the related
             * table's operational-resource wildcard for a column that lets in
             * everyone its table does. A column without its own access
             * control is read with its table's permissions.
             */
            if (
              !QueryPermission.canReadRelatedColumn({
                relatedModel: relatedModel,
                column: innerKey,
                held: held,
              })
            ) {
              let readPermissions: Array<Permission> = [];
              if (relatedModel.getColumnAccessControlFor(innerKey)) {
                readPermissions =
                  relatedModel.getColumnAccessControlFor(innerKey)!.read;
              }

              throw new NotAuthorizedException(
                `You do not have permissions to read ${
                  relatedModel.singularName
                } on ${
                  model.singularName
                }. ${ColumnRefusalMessage.getWhoMay("query", readPermissions)}`,
              );
            }
          }
        }
      }
    }
  }

  /*
   * Whether `held` may read one column of a record reached by a relation -
   * for a select through the relation here. `notCounted` are permissions
   * that let nobody read it this way (canFilterOrOrderByRelatedColumn). The
   * rule is the dashboard's too (RelationReadersUtil.canReadRelatedColumn).
   */
  public static canReadRelatedColumn(data: {
    relatedModel: BaseModel;
    column: string;
    held: HeldPermissions;
    notCounted?: ReadonlyArray<Permission> | undefined;
  }): boolean {
    return RelationReadersUtil.canReadRelatedColumn(data);
  }

  /*
   * A select as `props` may send it: every column of a related record held
   * to its own read through a relation (RelationReaders.ColumnReaders) that
   * the caller may not read on the related record left out, so a read on
   * the caller's behalf - an AI tool's, with the caller's own permissions -
   * is answered with the rest instead of refused whole (#10281). OneUptime
   * itself and a server admin read everything. The select handed in is
   * never changed.
   */
  public static getSelectReadableThroughRelations<
    TBaseModel extends BaseModel,
  >(data: {
    modelType: { new (): TBaseModel };
    select: Select<TBaseModel>;
    props: DatabaseCommonInteractionProps;
  }): Select<TBaseModel> {
    if (data.props.isRoot || data.props.isMasterAdmin) {
      return data.select;
    }

    const held: HeldPermissions = HeldPermissionsUtil.fromRows({
      rows: ColumnPermissions.getColumnCheckRows(data.props),
    });

    // The same keys, as the select a find takes (Server/Types/Database/Select).
    return RelationReadersUtil.getSelectReadableThroughRelations<TBaseModel>({
      model: new data.modelType(),
      select: data.select,
      mayRead: (relatedModel: BaseModel, column: string): boolean => {
        return QueryPermission.mayReadRelatedColumnByItsOwnRead({
          relatedModelType: relatedModel.constructor as DatabaseBaseModelType,
          relatedModel: relatedModel,
          column: column,
          held: held,
          props: data.props,
        });
      },
    }) as Select<TBaseModel>;
  }

  /*
   * READING A RELATED COLUMN BY ITS OWN READ: whether the caller may select,
   * filter or order by one column of a record a relation reaches that is
   * not a label every reader of the relation reads - a column held to its
   * own read (RelationReaders.ColumnReaders, #10281) in a select, any such
   * column in a filter or an order. One of its read permissions held
   * (canFilterOrOrderByRelatedColumn: never CurrentUser on a person's own
   * records, #9895, #10176), and never by a workflow's step when the
   * related model is a setting that holds credentials, whose read a step
   * acting as a Project Admin is not lent
   * (RelationListPermission.isReadWithheldFromWorkflow).
   */
  public static mayReadRelatedColumnByItsOwnRead(data: {
    relatedModelType: DatabaseBaseModelType;
    relatedModel: BaseModel;
    column: string;
    held: HeldPermissions;
    props: DatabaseCommonInteractionProps;
    isReadPinnedToCaller?: boolean | undefined;
  }): boolean {
    return (
      QueryPermission.canFilterOrOrderByRelatedColumn({
        relatedModel: data.relatedModel,
        column: data.column,
        held: data.held,
        isReadPinnedToCaller: data.isReadPinnedToCaller,
      }) &&
      !RelationListPermission.isReadWithheldFromWorkflow(
        data.relatedModelType,
        data.props,
      )
    );
  }

  /*
   * Whether `held` may filter or order a list by one column of a record a
   * relation reaches - checkRelationFilterPermission here, and
   * SortValidator.checkSortPermission - the way canReadRelatedColumn reads
   * it, but for the permissions that let nobody read through a relation
   * (PendingInviteeProfiles.getPermissionsNotCountedThroughRelation): on a
   * person's own records, CurrentUser, which every signed-in person holds
   * and which means the record's own person - whom a relation never shows
   * the reader to be. Without it, a project member filtered its people by
   * `user.isEmailVerified` (whether an address it invited had an account
   * before), and by their language, time zone, company or phone (#9895);
   * and its SMS, call and WhatsApp logs by the on-call timeline entry,
   * notification rule and method of the person each was sent to (#10176).
   */
  public static canFilterOrOrderByRelatedColumn(data: {
    relatedModel: BaseModel;
    column: string;
    held: HeldPermissions;
    /*
     * Whether the read's own query is pinned to the caller's own records
     * (OwnerOnlyColumnPermission.isQueryPinnedToCurrentUser): then the
     * person's own records its relations reach are the caller's.
     */
    isReadPinnedToCaller?: boolean | undefined;
  }): boolean {
    return QueryPermission.canReadRelatedColumn({
      relatedModel: data.relatedModel,
      column: data.column,
      held: data.held,
      notCounted:
        PendingInviteeProfiles.getPermissionsNotCountedThroughRelation(
          data.relatedModel,
          { isReadPinnedToCaller: data.isReadPinnedToCaller },
        ),
    });
  }

  /*
   * Why the caller reads none of a related model's records, for a refusal
   * of one of its columns through a relation - said instead of who may read
   * the column, which they may hold already (#10472,
   * RelationReadersUtil.getWhyNoneIsRead) - or undefined when they may read
   * some.
   */
  public static getNoneReadWhy(
    relatedModel: BaseModel,
    held: HeldPermissions,
  ): string | undefined {
    const reason: NoneReadReason | null = RelationReadersUtil.getWhyNoneIsRead(
      relatedModel,
      held,
    );

    return reason
      ? ColumnRefusalMessage.getNoneReadSentence(relatedModel, reason)
      : undefined;
  }

  /*
   * Who may filter or order by one column of a related model, as a refusal
   * names them: its readers but those canFilterOrOrderByRelatedColumn does
   * not count.
   */
  public static getRelatedFilterPermissions(
    relatedModel: BaseModel,
    column: string,
  ): Array<Permission> {
    const notCounted: ReadonlyArray<Permission> =
      PendingInviteeProfiles.getPermissionsNotCountedThroughRelation(
        relatedModel,
      );

    return QueryPermission.getRelatedReadPermissions(
      relatedModel,
      column,
    ).filter((permission: Permission): boolean => {
      return !notCounted.includes(permission);
    });
  }

  public static checkQueryPermission<TBaseModel extends BaseModel>(
    modelType: DatabaseBaseModelType,
    query: Query<TBaseModel>,
    props: DatabaseCommonInteractionProps,
  ): void {
    const model: BaseModel = getCanonicalModelOrNew(modelType);

    /*
     * A WHERE clause reads a value just as surely as a SELECT does, one guess
     * at a time. The name-intersection below authorises a predicate on any
     * column the caller may READ, and Permission.CurrentUser being auto-granted
     * means an owner-only column passes that intersection for everybody - so
     * `{ webhookUrl: "https://hooks.slack.com/services/T.../B.../x" }` is a
     * confirm/deny oracle over somebody else's credential that never appears in
     * any result set. Hold a predicate to the same standard as a select.
     */
    OwnerOnlyColumnPermission.checkQueryPermission(modelType, query, props);

    const canReadOnTheseColumns: Columns =
      ColumnPermissions.getModelColumnsByPermissions(
        modelType,
        ColumnPermissions.getColumnCheckRows(props),
        DatabaseRequestType.Read,
      );

    const tableColumns: Array<string> = model.getTableColumns().columns;

    const excludedColumnNames: Array<string> =
      ColumnPermissions.getExcludedColumnNamesForRead(props);

    /*
     * What the caller holds, read the way the select check reads it - for
     * the columns a relation filter names (checkRelationFilterPermission).
     */
    const held: HeldPermissions = HeldPermissionsUtil.fromRows({
      rows: ColumnPermissions.getColumnCheckRows(props),
    });

    /*
     * A read pinned to the caller's own records reaches their own records
     * through its relations too (canFilterOrOrderByRelatedColumn, #10176).
     */
    const isReadPinnedToCaller: boolean =
      OwnerOnlyColumnPermission.isQueryPinnedToCurrentUser(
        modelType,
        query,
        props,
      );

    // Now we need to check all columns.

    for (const key in query) {
      if (excludedColumnNames.includes(key)) {
        continue;
      }

      /*
       * MultiSearch is a synthetic operator: the key itself is not a column,
       * but the operator carries the list of fields it will ILIKE against
       * (QueryUtil.serializeQuery expands it into an OR over those fields).
       * Validate each inner field the same way we validate any other queried
       * column so a client can't search across columns the user can't read -
       * a marked one only on a read pinned to the caller
       * (OwnerOnlyColumnPermission, #11381): which rows a search of
       * somebody's phone matches confirms or denies a guess at it, as
       * `{ phone: "+1555..." }` does.
       */
      if (query[key] instanceof MultiSearch) {
        const multiSearch: MultiSearch = query[key] as unknown as MultiSearch;

        for (const field of multiSearch.fields) {
          if (excludedColumnNames.includes(field)) {
            continue;
          }

          if (!tableColumns.includes(field)) {
            throw new BadDataException(
              `Invalid column on ${model.singularName} - ${field}. Column does not exist.`,
            );
          }

          if (!canReadOnTheseColumns.columns.includes(field)) {
            throw new NotAuthorizedException(
              ColumnRefusalMessage.getQueryRefusal({
                column: field,
                permissions: model.getColumnAccessControlFor(field)?.read || [],
              }),
            );
          }
        }

        OwnerOnlyColumnPermission.checkColumnsFilteredWithin({
          modelType: modelType,
          query: query,
          columns: multiSearch.fields,
          props: props,
        });

        continue;
      }

      /*
       * WHO OWNS THE RECORDS (OwnedBy, under "owners") is no column of
       * theirs: it reads their owner tables. See checkOwnedByPermission.
       */
      if (query[key] instanceof OwnedBy) {
        QueryPermission.checkOwnedByPermission({
          modelType: modelType,
          key: key,
          ownedBy: query[key] as unknown as OwnedBy,
          props: props,
        });

        continue;
      }

      /*
       * THE RECORDS LINKED TO SOME RECORDS (LinkedTo, under "linkedTo",
       * #11073) is no column either: it filters through each relation it
       * names, so each is held to what a filter on that column itself is -
       * a column of the record, which the caller may read, a marked one
       * only on a read pinned to the caller (OwnerOnlyColumnPermission,
       * #11381). No marked column is one it can name today - it names ids
       * and lists of linked records, and every marked column is text - so
       * that last check holds for the day an id is marked.
       */
      if (query[key] instanceof LinkedTo) {
        if (key !== LINKED_TO_QUERY_KEY) {
          throw new BadDataException(
            `A filter by linked records goes under "${LINKED_TO_QUERY_KEY}", not "${key}".`,
          );
        }

        const linkedRelations: Array<string> = Object.keys(
          (query[key] as unknown as LinkedTo).relations,
        );

        for (const relation of linkedRelations) {
          /*
           * A relation kept in a table of its own (a team's members,
           * LinkedToLinkTables, #11211) reads that table: held to its read.
           */
          const linkTable: LinkTableRelation | null = LinkedToLinkTables.get(
            modelType,
            relation,
          );

          if (linkTable) {
            QueryPermission.checkLinkTableRelationPermission({
              relation: relation,
              linkTable: linkTable,
              held: held,
              props: props,
            });

            continue;
          }

          if (excludedColumnNames.includes(relation)) {
            continue;
          }

          if (!tableColumns.includes(relation)) {
            throw new BadDataException(
              `Invalid column on ${model.singularName} - ${relation}. Column does not exist.`,
            );
          }

          if (!canReadOnTheseColumns.columns.includes(relation)) {
            throw new NotAuthorizedException(
              ColumnRefusalMessage.getQueryRefusal({
                column: relation,
                permissions:
                  model.getColumnAccessControlFor(relation)?.read || [],
              }),
            );
          }
        }

        OwnerOnlyColumnPermission.checkColumnsFilteredWithin({
          modelType: modelType,
          query: query,
          columns: linkedRelations,
          props: props,
        });

        continue;
      }

      /*
       * THE RECORDS ONE OF SEVERAL FILTERS MATCHES (FilterGroups, under
       * "filterGroups", #11211) is no column either: each group filters
       * the record's own columns, so each column a group names is held to
       * what a filter on that column itself is - a column of the record,
       * which the caller may read, a marked one only on a read pinned to
       * the caller (OwnerOnlyColumnPermission).
       */
      if (query[key] instanceof FilterGroups) {
        if (key !== FILTER_GROUPS_QUERY_KEY) {
          throw new BadDataException(
            `A filter of several groups goes under "${FILTER_GROUPS_QUERY_KEY}", not "${key}".`,
          );
        }

        const columns: Array<string> = (query[key] as unknown as FilterGroups)
          .columns;

        for (const column of columns) {
          if (!tableColumns.includes(column)) {
            throw new BadDataException(
              `Invalid column on ${model.singularName} - ${column}. Column does not exist.`,
            );
          }

          if (
            !excludedColumnNames.includes(column) &&
            !canReadOnTheseColumns.columns.includes(column)
          ) {
            throw new NotAuthorizedException(
              ColumnRefusalMessage.getQueryRefusal({
                column: column,
                permissions:
                  model.getColumnAccessControlFor(column)?.read || [],
              }),
            );
          }
        }

        OwnerOnlyColumnPermission.checkColumnsFilteredWithin({
          modelType: modelType,
          query: query,
          columns: columns,
          props: props,
        });

        continue;
      }

      if (!canReadOnTheseColumns.columns.includes(key)) {
        if (!tableColumns.includes(key)) {
          throw new BadDataException(
            `Invalid column on ${model.singularName} - ${key}. Column does not exist.`,
          );
        }

        // Who may read it, or that nobody may (ColumnRefusalMessage).
        throw new NotAuthorizedException(
          ColumnRefusalMessage.getQueryRefusal({
            column: key,
            permissions: model.getColumnAccessControlFor(key)?.read || [],
          }),
        );
      }

      QueryPermission.checkRelationFilterPermission({
        model: model,
        relationColumn: key,
        filter: (query as Record<string, unknown>)[key],
        held: held,
        props: props,
        isReadPinnedToCaller: isReadPinnedToCaller,
      });
    }
  }

  /*
   * A FILTER THROUGH A LINK TABLE IS A READ OF THE LINK TABLE (#11211).
   *
   * `{ linkedTo: LinkedTo({ relations: { members: [...] } }) }` on a list of
   * teams matches the teams some people are in, which is what TeamMember
   * holds (LinkedToLinkTables): a row naming the team beside one of them.
   * So it is held to what listing those rows by the same people would be
   * held to: the table's read permission, no block on it, and the read of
   * the two columns it compares - by one of their own read permissions,
   * never by CurrentUser alone, which reads only the caller's own rows of a
   * person's records (canFilterOrOrderByRelatedColumn, #9895) - and none of
   * them read only on the records the caller's teams own. The link rows are
   * read through the record they name, so the records this query reaches
   * are already the ones whose links the caller may read.
   */
  private static checkLinkTableRelationPermission(data: {
    relation: string;
    linkTable: LinkTableRelation;
    held: HeldPermissions;
    props: DatabaseCommonInteractionProps;
  }): void {
    const linkModelType: DatabaseBaseModelType = data.linkTable
      .modelType as DatabaseBaseModelType;
    const linkModel: BaseModel = new linkModelType();

    TablePermission.checkTableLevelPermissions(
      linkModelType,
      data.props,
      DatabaseRequestType.Read,
    );

    TablePermission.checkTableLevelBlockPermissions(
      linkModelType,
      data.props,
      DatabaseRequestType.Read,
    );

    const keptToOwners: Array<string> =
      OwnedScopePermission.getColumnsKeptToOwners(linkModelType, data.props);

    for (const column of [
      data.linkTable.recordColumnName,
      data.linkTable.linkedColumnName,
    ]) {
      if (keptToOwners.includes(column)) {
        throw new NotAuthorizedException(
          OwnedScopePermission.getColumnKeptToOwnersRefusal(
            linkModelType,
            column,
          ),
        );
      }

      if (
        !QueryPermission.mayReadRelatedColumnByItsOwnRead({
          relatedModelType: linkModelType,
          relatedModel: linkModel,
          column: column,
          held: data.held,
          props: data.props,
        })
      ) {
        throw new NotAuthorizedException(
          ColumnRefusalMessage.getRelationQueryRefusal({
            column: column,
            relatedModelName:
              linkModel.singularName || linkModel.tableName || "",
            relationColumn: data.relation,
            permissions: QueryPermission.getRelatedFilterPermissions(
              linkModel,
              column,
            ),
            why: QueryPermission.getNoneReadWhy(linkModel, data.held),
          }),
        );
      }
    }
  }

  /*
   * A FILTER BY OWNERS IS A READ OF THE OWNER TABLES.
   *
   * `{ owners: OwnedBy }` matches the records some people or teams own, which
   * is what <Kind>OwnerUser and <Kind>OwnerTeam hold - the people a filter
   * names are read in the one, the teams in the other, and both when it asks
   * whether a record has owners at all. So it is held to what listing those
   * tables by the same owners would be held to: the table's read permission,
   * no block on it, and the read of the two columns it compares (the record's
   * key and userId or teamId). Owner rows are read through their record, so
   * the records this query reaches are already the ones whose owners the
   * caller may read. Only a kind with owners of its own is filtered by them
   * (OwnedByFilter), and only under "owners".
   */
  private static checkOwnedByPermission(data: {
    modelType: DatabaseBaseModelType;
    key: string;
    ownedBy: OwnedBy;
    props: DatabaseCommonInteractionProps;
  }): void {
    if (data.key !== OWNED_BY_QUERY_KEY) {
      throw new BadDataException(
        `A filter by owners goes under "${OWNED_BY_QUERY_KEY}", not "${data.key}".`,
      );
    }

    const tables: OwnerTablesOfKind | null = OwnedByFilter.getOwnerTables(
      data.modelType,
    );

    if (!tables) {
      throw OwnedByFilter.getNoOwnersException(data.modelType);
    }

    const readsEveryOwner: boolean =
      data.ownedBy.match === OwnedByMatch.AnyOwner ||
      data.ownedBy.match === OwnedByMatch.NoOwner;

    const tablesRead: Array<OwnerTable> = [];

    /*
     * People named by id or as me, the person asking, read the people's
     * table; teams by id or as myTeams, their teams, the teams' table - even
     * for someone in no team, whose teams the filter reads all the same.
     */
    if (readsEveryOwner || data.ownedBy.namesPeople) {
      tablesRead.push(tables.userTable);
    }

    if (readsEveryOwner || data.ownedBy.namesTeams) {
      tablesRead.push(tables.teamTable);
    }

    for (const table of tablesRead) {
      TablePermission.checkTableLevelPermissions(
        table.modelType,
        data.props,
        DatabaseRequestType.Read,
      );

      TablePermission.checkTableLevelBlockPermissions(
        table.modelType,
        data.props,
        DatabaseRequestType.Read,
      );

      const readableColumns: Columns =
        ColumnPermissions.getModelColumnsByPermissions(
          table.modelType,
          ColumnPermissions.getColumnCheckRows(data.props),
          DatabaseRequestType.Read,
        );

      const ownerTable: BaseModel = new table.modelType();

      for (const column of [table.resourceColumnName, table.ownerColumnName]) {
        if (!readableColumns.columns.includes(column)) {
          throw new NotAuthorizedException(
            ColumnRefusalMessage.getRelationQueryRefusal({
              column: column,
              relatedModelName: ownerTable.singularName || table.tableName,
              relationColumn: OWNED_BY_QUERY_KEY,
              permissions:
                ownerTable.getColumnAccessControlFor(column)?.read || [],
            }),
          );
        }
      }
    }
  }

  /*
   * A FILTER THROUGH A RELATION IS HELD TO THE RELATED COLUMN'S READ.
   *
   * A query may filter a record by a column of a record it names -
   * `{ user: { name: Search("jo") } }` on a team member - and the database
   * joins the related table to answer it. The check above holds the
   * relation itself to the caller's read, but nothing held the related
   * column: a filter on a status page's `callSmsConfig.twilioAuthToken`, or
   * on its `smtpConfig.password`, was answered for anyone who may read the
   * page. Which records a filter matches says something about the value it
   * compares, so a WHERE reads a value as surely as a SELECT does.
   *
   * So each column a relation filter names is held to the related column's
   * read: a label every reader of the relation may select
   * (canReadOnRelationQuery, RelationReadersUtil
   * .isReadByEveryReaderOfTheRelation), or one of the id and timestamp
   * columns every select may name, is filtered on freely; any other - a
   * column a relation reads only for those who may read it itself
   * (RelationReaders.ColumnReaders: a data store's sensitivity through the
   * data assets in it, #10281) among them - only by a caller who may read
   * that column of the related model (mayReadRelatedColumnByItsOwnRead:
   * never through CurrentUser on a person's own records, #9895, #10176) - and
   * never by a workflow's step when the related model is a setting that
   * holds credentials, whose read a step acting as a Project Admin is not
   * lent (RelationListPermission.isReadWithheldFromWorkflow): whoever may
   * edit a workflow decides what its Find steps filter by. A filter a level
   * deeper is held to the same rule from there. Root and master admin reads
   * never reach this check.
   */
  private static checkRelationFilterPermission(data: {
    model: BaseModel;
    relationColumn: string;
    filter: unknown;
    held: HeldPermissions;
    props: DatabaseCommonInteractionProps;
    // The read's own query pinned to the caller's own records.
    isReadPinnedToCaller: boolean;
  }): void {
    const filters: Array<unknown> = Array.isArray(data.filter)
      ? data.filter
      : [data.filter];

    const relationFilters: Array<Record<string, unknown>> = filters.filter(
      (filter: unknown): filter is Record<string, unknown> => {
        return QueryPermission.isPlainObject(filter);
      },
    );

    if (relationFilters.length === 0) {
      return;
    }

    const tableColumnMetadata: TableColumnMetadata | undefined =
      data.model.getTableColumnMetadata(data.relationColumn);

    if (
      !tableColumnMetadata ||
      !tableColumnMetadata.modelType ||
      (tableColumnMetadata.type !== TableColumnType.Entity &&
        tableColumnMetadata.type !== TableColumnType.EntityArray)
    ) {
      return;
    }

    const relatedModel: BaseModel = new tableColumnMetadata.modelType();

    const excludedColumnNames: Array<string> =
      ColumnPermissions.getExcludedColumnNamesForRead(data.props);

    /*
     * The related model's columns the caller reads only on the records they
     * or their teams own (a Runner's key: OwnedScopePermission
     * .getColumnsKeptToOwners). A filter through the relation would match
     * every other record by them too, so it is refused.
     */
    const keptToOwners: Array<string> =
      OwnedScopePermission.getColumnsKeptToOwners(
        tableColumnMetadata.modelType,
        data.props,
      );

    for (const relationFilter of relationFilters) {
      for (const relatedColumn of Object.keys(relationFilter)) {
        if (keptToOwners.includes(relatedColumn)) {
          throw new NotAuthorizedException(
            OwnedScopePermission.getColumnKeptToOwnersRefusal(
              tableColumnMetadata.modelType,
              relatedColumn,
            ),
          );
        }

        const relatedColumnMetadata: TableColumnMetadata | undefined =
          relatedModel.getTableColumnMetadata(relatedColumn);

        if (!relatedColumnMetadata) {
          throw new BadDataException(
            `Column ${relatedColumn} not found on ${relatedModel.singularName}`,
          );
        }

        /*
         * A person's account dates say when they were last active: never
         * a filter through a relation (#9823, PendingInviteeProfiles).
         */
        PendingInviteeProfiles.assertMayReadThroughRelation({
          relatedModel: relatedModel,
          column: relatedColumn,
          props: data.props,
        });

        if (
          !excludedColumnNames.includes(relatedColumn) &&
          !RelationReadersUtil.isReadByEveryReaderOfTheRelation(
            relatedColumnMetadata,
          ) &&
          !QueryPermission.mayReadRelatedColumnByItsOwnRead({
            relatedModelType: tableColumnMetadata.modelType,
            relatedModel: relatedModel,
            column: relatedColumn,
            held: data.held,
            props: data.props,
            isReadPinnedToCaller: data.isReadPinnedToCaller,
          })
        ) {
          throw new NotAuthorizedException(
            ColumnRefusalMessage.getRelationQueryRefusal({
              column: relatedColumn,
              relatedModelName: relatedModel.singularName || "",
              relationColumn: data.relationColumn,
              permissions: QueryPermission.getRelatedFilterPermissions(
                relatedModel,
                relatedColumn,
              ),
              why: QueryPermission.getNoneReadWhy(relatedModel, data.held),
            }),
          );
        }

        QueryPermission.checkRelationFilterPermission({
          model: relatedModel,
          relationColumn: relatedColumn,
          filter: relationFilter[relatedColumn],
          held: data.held,
          props: data.props,
          isReadPinnedToCaller: data.isReadPinnedToCaller,
        });
      }
    }
  }

  // Who may read one column of a related model, as a refusal names them.
  public static getRelatedReadPermissions(
    relatedModel: BaseModel,
    column: string,
  ): Array<Permission> {
    return (
      relatedModel.getColumnAccessControlFor(column)?.read ||
      relatedModel.getReadPermissions() ||
      []
    );
  }

  /*
   * A filter object: what a relation filter is. Never an operator
   * (Search, Includes...), an id or a date, which are values a column is
   * compared with.
   */
  private static isPlainObject(value: unknown): boolean {
    if (!value || typeof value !== Typeof.Object || Array.isArray(value)) {
      return false;
    }

    const prototype: unknown = Object.getPrototypeOf(value);

    return prototype === Object.prototype || prototype === null;
  }
}
