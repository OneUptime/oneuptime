import EnableRealtimeEventsOn from "../../../Types/Realtime/EnableRealtimeEventsOn";
import Route from "../../../Types/API/Route";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import ColumnLength from "../../../Types/Database/ColumnLength";
import RecordActorType, {
  RECORD_ACTOR_COLUMNS,
} from "../../../Types/Database/RecordActor";
import { CREATED_BY_USER_ID_COLUMN } from "../../../Types/Database/UserAttribution";
import type User from "../User";
import { getUserModelType } from "./UserModelType";
import ColumnBillingAccessControl from "../../../Types/BaseDatabase/ColumnBillingAccessControl";
import EnableAuditLogOn from "../../../Types/BaseDatabase/EnableAuditLogOn";
import { getCachedDefaultAuditLogOn } from "../../../Types/AuditLog/AuditLogCoverage";
import EnableWorkflowOn from "../../../Types/BaseDatabase/EnableWorkflowOn";
import ModelPermission from "../../../Types/BaseDatabase/ModelPermission";
import QueryOperator from "../../../Types/BaseDatabase/QueryOperator";
import { PlanType } from "../../../Types/Billing/SubscriptionPlan";
import ColumnAccessControlDecorator, {
  getColumnAccessControlForAllColumns,
} from "../../../Types/Database/AccessControl/ColumnAccessControl";
import { getColumnBillingAccessControlForAllColumns } from "../../../Types/Database/AccessControl/ColumnBillingAccessControl";
import { OwnedThroughMetadata } from "../../../Types/Database/AccessControl/OwnedThrough";
import { UniqueColumnsTogetherMetadata } from "../../../Types/Database/UniqueColumnsTogether";
import { ListOrderSettings } from "../../../Types/Database/ListOrderColumn";
import Columns from "../../../Types/Database/Columns";
import ColumnType from "../../../Types/Database/ColumnType";
import TableColumn, {
  TableColumnMetadata,
  TableColumnNames,
  getTableColumn,
  getTableColumnNames,
  getTableColumnsReadonly,
} from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import {
  coerceNumericColumnValue,
  isNumericTableColumnType,
} from "../../../Types/Database/NumericColumnValue";
import {
  coerceDateColumnValue,
  isDateTableColumnType,
} from "../../../Types/Database/DateColumnValue";
import {
  isBooleanTableColumnType,
  toStoredBoolean,
} from "../../../Types/Database/BooleanColumnValue";
import {
  coerceTextColumnValue,
  isTextTableColumnType,
} from "../../../Types/Database/TextColumnValue";
import { getFirstColorFieldColumn } from "../../../Types/Database/ColorField";
import Dictionary from "../../../Types/Dictionary";
import Email from "../../../Types/Email";
import BadDataException from "../../../Types/Exception/BadDataException";
import HashedString from "../../../Types/HashedString";
import IconProp from "../../../Types/Icon/IconProp";
import { JSONArray, JSONObject, JSONValue } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import Phone from "../../../Types/Phone";
import PositiveNumber from "../../../Types/PositiveNumber";
import Text from "../../../Types/Text";
import {
  BaseEntity,
  BeforeInsert,
  Column,
  CreateDateColumn,
  DeleteDateColumn,
  JoinColumn,
  ManyToOne,
  PrimaryGeneratedColumn,
  UpdateDateColumn,
  VersionColumn,
} from "typeorm";

export type DbTypes =
  | string
  | number
  | PositiveNumber
  | Email
  | HashedString
  | URL
  | Phone
  | JSONObject
  | ObjectID
  | JSONArray
  | Buffer;

/*
 * Metadata-only vanilla instances used by toJSONObject to read table-column
 * metadata. Frozen and never exported, so they can never be mutated or escape
 * this file. _fromJSON must never use this cache — it mutates and returns the
 * instance it constructs.
 */
const vanillaModelCache: WeakMap<
  { new (): DatabaseBaseModel },
  DatabaseBaseModel
> = new WeakMap();

function getVanillaModel(modelType: {
  new (): DatabaseBaseModel;
}): DatabaseBaseModel {
  let vanillaModel: DatabaseBaseModel | undefined =
    vanillaModelCache.get(modelType);

  if (!vanillaModel) {
    vanillaModel = new modelType();
    Object.freeze(vanillaModel);
    vanillaModelCache.set(modelType, vanillaModel);
  }

  return vanillaModel;
}

interface CachedMergedColumnAccessControl {
  read: Array<Permission>;
  create: Array<Permission>;
  update: Array<Permission>;
  dictionary: Dictionary<ColumnAccessControl>;
}

type ModelConstructor = new (...args: Array<never>) => DatabaseBaseModel;

const mergedColumnAccessControlCache: WeakMap<
  ModelConstructor,
  CachedMergedColumnAccessControl
> = new WeakMap();

const DEFAULT_ACCESS_CONTROL_COLUMNS: ReadonlyArray<string> = ["_id"];

/*
 * Timestamp columns mirror the table's access control except the SSO marker
 * (#11705): a session awaiting its project's SSO sign-in reads only what sends
 * it to sign in (the project's id, name, slug and sign-in rules), not when the
 * project was created or last changed. Where the table named the SSO marker
 * for API keys too, Project API Key stands in its place so every member and
 * API key keeps the exact same read access.
 */
const TIMESTAMP_ACCESS_CONTROL_COLUMNS: ReadonlyArray<string> = [
  "createdAt",
  "deletedAt",
  "updatedAt",
];

function buildMergedColumnAccessControl(
  model: DatabaseBaseModel,
): Dictionary<ColumnAccessControl> {
  const dictionary: Dictionary<ColumnAccessControl> = {
    ...getColumnAccessControlForAllColumns(model),
  };

  const defaultAcl: ColumnAccessControl = {
    read: model.readRecordPermissions,
    create: model.createRecordPermissions,
    update: model.updateRecordPermissions,
  };

  for (const key of DEFAULT_ACCESS_CONTROL_COLUMNS) {
    dictionary[key] = defaultAcl;
  }

  const timestampReadPermissions: Array<Permission> =
    Array.isArray(model.readRecordPermissions) &&
    model.readRecordPermissions.includes(Permission.UnAuthorizedSsoUser)
      ? Array.from(
          new Set<Permission>(
            model.readRecordPermissions.map(
              (permission: Permission): Permission => {
                return permission === Permission.UnAuthorizedSsoUser
                  ? Permission.ProjectApiKey
                  : permission;
              },
            ),
          ),
        )
      : model.readRecordPermissions;

  const timestampAcl: ColumnAccessControl = {
    read: timestampReadPermissions,
    create: model.createRecordPermissions,
    update: model.updateRecordPermissions,
  };

  for (const key of TIMESTAMP_ACCESS_CONTROL_COLUMNS) {
    dictionary[key] = timestampAcl;
  }

  /*
   * What created the record and what last changed it: read by whoever may
   * read who created it, written by no request (getRecordActorReaders).
   */
  const recordActorReaders: Array<Permission> = getRecordActorReaders({
    createdByUserReaders: dictionary[CREATED_BY_USER_ID_COLUMN]?.read,
    recordReaders: model.readRecordPermissions,
  });

  const recordActorAcl: ColumnAccessControl = {
    read: recordActorReaders,
    create: [],
    update: [],
  };

  for (const key of RECORD_ACTOR_COLUMNS) {
    dictionary[key] = recordActorAcl;
  }

  return dictionary;
}

function getMergedColumnAccessControlReadonly(
  model: DatabaseBaseModel,
): Readonly<Dictionary<ColumnAccessControl>> {
  const ctor: ModelConstructor | undefined = model.constructor as unknown as
    | ModelConstructor
    | undefined;

  if (typeof ctor === "function") {
    const cached: CachedMergedColumnAccessControl | undefined =
      mergedColumnAccessControlCache.get(ctor);

    if (
      cached &&
      cached.read === model.readRecordPermissions &&
      cached.create === model.createRecordPermissions &&
      cached.update === model.updateRecordPermissions
    ) {
      return cached.dictionary;
    }

    const dictionary: Dictionary<ColumnAccessControl> =
      buildMergedColumnAccessControl(model);

    if (!cached) {
      mergedColumnAccessControlCache.set(ctor, {
        read: model.readRecordPermissions,
        create: model.createRecordPermissions,
        update: model.updateRecordPermissions,
        dictionary,
      });
    }

    return dictionary;
  }

  return buildMergedColumnAccessControl(model);
}

/*
 * Who may read what created a record and what last changed it (#10290):
 * whoever may read who created it, on a model that says so, and the
 * record's own readers otherwise - as they read when it was created. Never
 * a status page's anonymous visitor, whatever the record lets them read: a
 * name of someone at the company is not a public status page's to show.
 */
const getRecordActorReaders: (data: {
  createdByUserReaders: Array<Permission> | undefined;
  recordReaders: Array<Permission> | undefined;
}) => Array<Permission> = (data: {
  createdByUserReaders: Array<Permission> | undefined;
  recordReaders: Array<Permission> | undefined;
}): Array<Permission> => {
  return (data.createdByUserReaders || data.recordReaders || []).filter(
    (permission: Permission): boolean => {
      return permission !== Permission.Public;
    },
  );
};

export default class DatabaseBaseModel extends BaseEntity {
  @TableColumn({
    title: "ID",
    type: TableColumnType.ObjectID,
    description: "ID of this object",
    computed: true,
    canReadOnRelationQuery: true,
  })
  @PrimaryGeneratedColumn("uuid")
  public _id?: string = undefined;

  @TableColumn({
    title: "Created At",
    type: TableColumnType.Date,
    computed: true,
    description: "Date and Time when the object was created.",
  })
  @CreateDateColumn({
    type: ColumnType.Date,
  })
  public createdAt?: Date = undefined;

  /*
   * Every write moves it, OneUptime's own included - a monitor's check, a
   * host's report - so it is volatile: the Terraform provider leaves it out
   * of its resources, which read lastModifiedAt below instead (#12470).
   */
  @TableColumn({
    title: "Updated At",
    type: TableColumnType.Date,
    computed: true,
    volatile: true,
    description: "Date and Time when the object was updated.",
  })
  @UpdateDateColumn({
    type: ColumnType.Date,
  })
  public updatedAt?: Date = undefined;

  @TableColumn({
    title: "Deleted At",
    type: TableColumnType.Date,
    computed: true,
    description: "Date and Time when the object was deleted.",
  })
  @DeleteDateColumn({
    type: ColumnType.Date,
  })
  public deletedAt?: Date = undefined;

  @TableColumn({
    title: "Version",
    type: TableColumnType.Number,
    computed: true,
    description: "Object version",
    hideColumnInDocumentation: true,
  })
  @VersionColumn()
  public version?: number = undefined;

  /*
   * WHAT CREATED THIS RECORD AND WHAT LAST CHANGED IT, ON EVERY RECORD
   * (#10290; Types/Database/RecordActor says what each kind is).
   *
   * Nullable, so adding them is a change of each table's catalog entry and
   * nothing else, and a record written before them reads empty - which says
   * nothing either way. DatabaseService stamps them; no request writes them
   * (UserAttribution closes them, as it closes createdByUserId). Read by
   * whoever may read who created the record (getRecordActorReaders).
   *
   * "Last modified" is not updatedAt: OneUptime rewrites many records all day
   * - a monitor's status at every check, a host's last report - and each of
   * those moves updatedAt. These move only when a person, an API key, a
   * workflow, an MCP client or a server admin changes the record.
   *
   * Documented on every resource, read only: in the OpenAPI spec, the API
   * reference, the Terraform and Crossplane providers and the MCP server's
   * tools, and on the record line of each resource's page (#10527). The
   * spec describes each once, as a schema of its own that every resource
   * refers to (ModelSchema.RECORD_ACTOR_SCHEMA_NAMES): written out on each
   * resource they were 4.4 MB of it, past its budget (#8853).
   */
  @ColumnAccessControlDecorator({ create: [], read: [], update: [] })
  @TableColumn({
    title: "Created By Actor Type",
    type: TableColumnType.ShortText,
    computed: true,
    allowedValues: Object.values(RecordActorType),
    description:
      "What created this object: User, ApiKey, Workflow, McpClient (for a person), MasterAdmin or System (OneUptime). Empty if made before it was recorded.",
    example: "ApiKey",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public createdByActorType?: RecordActorType = undefined;

  @ColumnAccessControlDecorator({ create: [], read: [], update: [] })
  @TableColumn({
    title: "Created By Actor ID",
    type: TableColumnType.ObjectID,
    computed: true,
    description:
      "ID of the API key, workflow or MCP client authorization that created this object. Empty when a person or OneUptime itself created it.",
    example: "a7c3e1d2-4b5f-4a6e-9c8d-1f2e3d4c5b6a",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByActorId?: ObjectID = undefined;

  @ColumnAccessControlDecorator({ create: [], read: [], update: [] })
  @TableColumn({
    title: "Last Modified At",
    type: TableColumnType.Date,
    computed: true,
    description:
      "When a person, an API key, a workflow or an MCP client last changed this object. OneUptime's own updates do not count. Empty until it is changed.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public lastModifiedAt?: Date = undefined;

  @ColumnAccessControlDecorator({ create: [], read: [], update: [] })
  @TableColumn({
    title: "Last Modified By Actor Type",
    type: TableColumnType.ShortText,
    computed: true,
    allowedValues: Object.values(RecordActorType),
    description:
      "What last changed this object: User, ApiKey, Workflow, McpClient (for a person) or MasterAdmin. Empty until it is changed after it is created.",
    example: "User",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public lastModifiedByActorType?: RecordActorType = undefined;

  @ColumnAccessControlDecorator({ create: [], read: [], update: [] })
  @TableColumn({
    title: "Last Modified By Actor ID",
    type: TableColumnType.ObjectID,
    computed: true,
    description:
      "ID of the API key, workflow or MCP client authorization that last changed this object. Empty when a person last changed it.",
    example: "b8d4f2e3-5c6a-4b7f-8d9e-2a3b4c5d6e7f",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public lastModifiedByActorId?: ObjectID = undefined;

  /*
   * No foreign key: one on every table would be added and validated with a
   * scan of each, and would make every user's deletion set this to null in
   * every table - each a full scan, as nothing indexes it. A person no longer
   * in OneUptime reads as no one (the relation finds no user).
   *
   * User extends this class, so the relation reads it when first resolved,
   * never from an import here (UserModelType).
   */
  @ColumnAccessControlDecorator({ create: [], read: [], update: [] })
  @TableColumn({
    manyToOneRelationColumn: "lastModifiedByUserId",
    type: TableColumnType.Entity,
    modelTypeThunk: getUserModelType,
    title: "Last Modified by User",
    description:
      "Relation to the person who last changed this object, or the member an MCP client changed it for. Empty when an API key or a workflow last changed it.",
  })
  @ManyToOne(getUserModelType, {
    eager: false,
    nullable: true,
    createForeignKeyConstraints: false,
  })
  @JoinColumn({ name: "lastModifiedByUserId" })
  public lastModifiedByUser?: User = undefined;

  @ColumnAccessControlDecorator({ create: [], read: [], update: [] })
  @TableColumn({
    title: "Last Modified by User ID",
    type: TableColumnType.ObjectID,
    computed: true,
    description:
      "ID of the person who last changed this object, or the member an MCP client changed it for. Empty when an API key or a workflow last changed it.",
    example: "c9e5a3f4-6d7b-4c8a-9e0f-3b4c5d6e7f8a",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public lastModifiedByUserId?: ObjectID = undefined;

  public createRecordPermissions!: Array<Permission>;
  public readRecordPermissions!: Array<Permission>;
  public deleteRecordPermissions!: Array<Permission>;
  public updateRecordPermissions!: Array<Permission>;

  // Billing Plans.
  public createBillingPlan!: PlanType | null;
  public readBillingPlan!: PlanType | null;
  public updateBillingPlan!: PlanType | null;
  public deleteBillingPlan!: PlanType | null;

  /*
   * Set by @TableBillingAccessControl({ readableBelowPlan: true }) on
   * configuration that keeps working after a downgrade (SSO providers, API
   * keys, schedules...): below its read plan, the records a project has stay
   * readable. And by deleteStaysGated on a table whose records restrict
   * something (an API key's block permissions): below its delete plan they
   * are not deleted. See Types/Billing/PlanGatedTable.
   */
  public readableBelowPlan!: boolean;
  public deleteStaysGated!: boolean;

  /*
   * Edition gating. When true, the model is only available on the
   * Enterprise self-hosted edition or on the cloud Enterprise plan.
   * Set by the @TableEditionAccessControl decorator.
   */
  public requiresEnterprise!: boolean;

  public allowAccessIfSubscriptionIsUnpaid!: boolean;

  public enableWorkflowOn!: EnableWorkflowOn;

  /*
   * What the audit log records of this model's changes. A model that
   * declares @EnableAuditLog has exactly what it declares: the decorator sets
   * it on the model's prototype, through the setter below, and that own
   * value is read before this getter is ever reached. A model that declares
   * nothing is audited by default when it holds a project's records, unless
   * it is exempt (Types/AuditLog/AuditLogCoverage, issue #6187).
   */
  public get enableAuditLogOn(): EnableAuditLogOn | undefined {
    return getCachedDefaultAuditLogOn(this);
  }

  public set enableAuditLogOn(value: EnableAuditLogOn | undefined) {
    // An own value on whatever it is set on, as a plain assignment made it.
    Object.defineProperty(this, "enableAuditLogOn", {
      value: value,
      writable: true,
      configurable: true,
      enumerable: true,
    });
  }

  public enableDocumentation!: boolean;
  public isMasterAdminApiDocs!: boolean;

  public enableMCP!: boolean;

  public currentUserCanAccessColumnBy!: string | null;
  public slugifyColumn!: string | null;
  public saveSlugToColumn!: string | null;
  public singularName!: string | null;
  public pluralName!: string | null;
  // Set by @TableMetadata's displayNameColumn; see getDisplayNameColumn.
  public displayNameColumn!: string | null;
  // Set by @TableMetadata's formerSingularName: what the model was called before.
  public formerSingularName!: string | null;
  /*
   * Set by @TableMetadata's apiSingularName and apiPluralName: the names a
   * model renamed on screen keeps in the API, Terraform, the CLI, the MCP
   * server and the audit log. Read them through Common/Utils/ModelApiName.
   */
  public apiSingularName!: string | null;
  public apiPluralName!: string | null;

  // realtime events.
  public enableRealtimeEventsOn!: EnableRealtimeEventsOn | null;

  /*
   * Set by the @OperationalResource() decorator. When true, *AllOperationalResources
   * wildcard permissions (ReadAllOperationalResources, EditAllOperationalResources, etc.) cover this
   * model in the table-level permission short-circuit. Settings/admin models
   * (Team, TeamPermission, Project, Label, Billing, Integration credentials)
   * remain off.
   */
  public isOperationalResource!: boolean;

  /*
   * Set by the @OwnedThrough(fkColumn, parentModel) decorator. When present,
   * ownership for the `Owned` permission scope resolves through the named FK
   * to the parent model — e.g., MonitorStatusTimeline.monitorId → Monitor.
   * Resolved at request time by walking one hop.
   */
  public ownedThrough!: OwnedThroughMetadata | null;

  // total items  by
  public totalItemsByColumnName!: string | null;
  public totalItemsNumber!: number | null;
  public totalItemsErrorMessage!: string | null;

  // set by the @UniqueColumnsTogether() decorator.
  public uniqueColumnsTogether!: Array<UniqueColumnsTogetherMetadata> | null;

  /*
   * Set by the @ListOrderColumn() decorator: this model is a list people put
   * in order by dragging rows, and DatabaseService keeps the number column
   * that says where each row sits. See Types/Database/ListOrderColumn.
   */
  public listOrder!: ListOrderSettings | null;

  public isPermissionIf: Dictionary<JSONObject> = {};

  public isMultiTenantRequestAllowed!: boolean | null;
  public allowUserQueryWithoutTenant!: boolean | null;

  public crudApiPath!: Route | null;

  // If this resource is by projectId, which column does projectId belong to?
  public tenantColumn!: string | null;

  public accessControlColumn!: string | null;

  public icon!: IconProp | null;

  public tableDescription!: string | null;

  public tableName!: string | null;

  public canAccessIfCanReadOn!: string | null;

  // Read without a read of that record too (CanAccessIfCanReadOn's options).
  public isParentReadOptional!: boolean;

  /*
   * Set by the @TimeOrderedIds() decorator: a new row of this table takes a
   * time-ordered id, not a random one (Types/Database/TimeOrderedIds).
   */
  public hasTimeOrderedIds!: boolean | null;

  public constructor(id?: ObjectID) {
    super();
    if (id) {
      this.id = id;
    }
  }

  /*
   * The column lists below are made once per class (getTableColumnNames)
   * and copied here, as each call used to build a fresh one.
   */
  public getHashedColumns(): Columns {
    const names: TableColumnNames = getTableColumnNames(this);
    return new Columns([...names.hashed]);
  }

  public getDisplayColumnPlaceholderAs(columnName: string): string | null {
    return getTableColumn(this, columnName)?.placeholder || null;
  }

  public getDisplayColumnTitleAs(columnName: string): string | null {
    return getTableColumn(this, columnName)?.title || null;
  }

  public getDisplayColumnDescriptionAs(columnName: string): string | null {
    return getTableColumn(this, columnName)?.description || null;
  }

  public getEncryptedColumns(): Columns {
    const names: TableColumnNames = getTableColumnNames(this);
    return new Columns([...names.encrypted]);
  }

  public getTableColumns(): Columns {
    const names: TableColumnNames = getTableColumnNames(this);
    return new Columns([...names.all]);
  }

  public getFirstColorColumn(): string | null {
    return getFirstColorFieldColumn(this);
  }

  public canQueryMultiTenant(): boolean {
    return Boolean(this.isMultiTenantRequestAllowed);
  }

  public isUserQueryWithoutTenantAllowed(): boolean {
    return Boolean(this.allowUserQueryWithoutTenant);
  }

  public getTableColumnMetadata(columnName: string): TableColumnMetadata {
    return getTableColumn(this, columnName);
  }

  public hasColumn(columnName: string): boolean {
    return Boolean(getTableColumn(this, columnName));
  }

  public getColumnBillingAccessControl(
    columnName: string,
  ): ColumnBillingAccessControl {
    const dictionary: Dictionary<ColumnBillingAccessControl> =
      getColumnBillingAccessControlForAllColumns(this);
    return dictionary[columnName] as ColumnBillingAccessControl;
  }

  public getColumnAccessControlFor(
    columnName: string,
  ): ColumnAccessControl | null {
    const dictionary: Readonly<Dictionary<ColumnAccessControl>> =
      this.getColumnAccessControlForAllColumns ===
      DatabaseBaseModel.prototype.getColumnAccessControlForAllColumns
        ? getMergedColumnAccessControlReadonly(this)
        : this.getColumnAccessControlForAllColumns();

    return Object.prototype.hasOwnProperty.call(dictionary, columnName)
      ? dictionary[columnName] || null
      : null;
  }

  public getColumnAccessControlForAllColumns(): Dictionary<ColumnAccessControl> {
    // Copy: the cached dictionary is shared per class and must stay pristine.
    return {
      ...getMergedColumnAccessControlReadonly(this),
    };
  }

  public hasValue(columnName: string): boolean {
    return Boolean((this as any)[columnName]);
  }

  public getValue<T extends DbTypes>(columnName: string): T {
    return (this as any)[columnName] as T;
  }

  public setValue<T extends DbTypes>(columnName: string, value: T): void {
    (this as any)[columnName] = value;
  }

  public removeValue(columnName: string): void {
    (this as any)[columnName] = undefined;
  }

  public doesPermissionHaveConditions(
    permission: Permission,
  ): JSONObject | null {
    return this.isPermissionIf[permission]
      ? (this.isPermissionIf[permission] as JSONObject)
      : null;
  }

  public getUniqueColumns(): Columns {
    const names: TableColumnNames = getTableColumnNames(this);
    return new Columns([...names.unique]);
  }

  public setSlugifyColumn(columnName: string): void {
    this.slugifyColumn = columnName;
  }

  public getTotalItemsByColumnName(): string | null {
    return this.totalItemsByColumnName;
  }

  public getTotalItemsByErrorMessage(): string | null {
    return this.totalItemsErrorMessage;
  }

  public getTotalItemsNumber(): number | null {
    return this.totalItemsNumber;
  }

  public getUniqueColumnsTogether(): Array<UniqueColumnsTogetherMetadata> {
    return this.uniqueColumnsTogether || [];
  }

  /*
   * The number column that holds each row's place in its list, the columns
   * that say which list a row is in, and which end is the top. Null for a
   * model whose rows are not put in order by hand.
   */
  public getListOrder(): ListOrderSettings | null {
    return this.listOrder || null;
  }

  public getRequiredColumns(): Columns {
    const names: TableColumnNames = getTableColumnNames(this);
    return new Columns([...names.required]);
  }

  public getSlugifyColumn(): string | null {
    return this.slugifyColumn;
  }

  /*
   * The column the model declares names one of its records, or null when it
   * declares none. Most models leave it to UI/Utils/ModelDisplayName to work
   * out; read the name through that, not through this alone.
   */
  public getDisplayNameColumn(): string | null {
    return this.displayNameColumn || null;
  }

  public getCrudApiPath(): Route | null {
    return this.crudApiPath;
  }

  public getSaveSlugToColumn(): string | null {
    return this.saveSlugToColumn;
  }

  public getTenantColumn(): string | null {
    return this.tenantColumn;
  }

  public getAccessControlColumn(): string | null {
    return this.accessControlColumn;
  }

  public getUserColumn(): string | null {
    return this.currentUserCanAccessColumnBy;
  }

  public get id(): ObjectID | null {
    return this._id ? new ObjectID(this._id) : null;
  }

  public set id(value: ObjectID | null) {
    if (value) {
      this._id = value.toString();
    }
  }

  /*
   * The id a new row of this table takes when it is given none: a
   * time-ordered one where the table has them (@TimeOrderedIds), else a
   * random one, like the column's own default.
   */
  public generateIdForNewRow(): ObjectID {
    return this.hasTimeOrderedIds
      ? ObjectID.generateTimeOrdered()
      : ObjectID.generate();
  }

  /*
   * A new row of a table with time-ordered ids (@TimeOrderedIds) takes its
   * id here as TypeORM inserts it, through save() or an INSERT of model
   * instances, unless it was given one. This runs during the insert, not
   * before save(): save() first reads any row whose id it is handed, to tell
   * an update from an insert, so an id set before it would cost every
   * create a SELECT. A row of any other table still takes the column's
   * default (uuid_generate_v4()).
   */
  @BeforeInsert()
  public stampTimeOrderedIdOnInsert(): void {
    if (this.hasTimeOrderedIds && !this._id) {
      this._id = ObjectID.generateTimeOrdered().toString();
    }
  }

  public isDefaultValueColumn(columnName: string): boolean {
    return Boolean(getTableColumn(this, columnName).isDefaultValueColumn);
  }

  public getColumnValue(
    columnName: string,
  ): JSONValue | DatabaseBaseModel | Array<DatabaseBaseModel> | null {
    if (getTableColumn(this, columnName) && (this as any)[columnName]) {
      return (this as any)[columnName] as JSONValue;
    }

    return null;
  }

  public setColumnValue(
    columnName: string,
    value: JSONValue | DatabaseBaseModel | Array<DatabaseBaseModel>,
  ): void {
    if (getTableColumn(this, columnName)) {
      return ((this as any)[columnName] = value as any);
    }
  }

  public isTableColumn(columnName: string): boolean {
    return Boolean(getTableColumn(this, columnName));
  }

  public isEntityColumn(columnName: string): boolean {
    const tableColumnType: TableColumnMetadata = getTableColumn(
      this,
      columnName,
    );

    if (!tableColumnType) {
      throw new BadDataException(
        "TableColumnMetadata not found for " + columnName + " column",
      );
    }

    return Boolean(
      tableColumnType.type === TableColumnType.Entity ||
        tableColumnType.type === TableColumnType.EntityArray,
    );
  }

  public isHashedStringColumn(columnName: string): boolean {
    const tableColumnType: TableColumnMetadata = getTableColumn(
      this,
      columnName,
    );

    if (!tableColumnType) {
      throw new BadDataException(
        "TableColumnMetadata not found for " + columnName + " column",
      );
    }

    return Boolean(tableColumnType.type === TableColumnType.HashedString);
  }

  public isFileColumn(columnName: string): boolean {
    const tableColumnType: TableColumnMetadata = getTableColumn(
      this,
      columnName,
    );

    if (!tableColumnType || !tableColumnType.modelType) {
      return false;
    }

    const fileModel: DatabaseBaseModel = new tableColumnType.modelType();

    if (fileModel.isFileModel()) {
      return true;
    }

    return false;
  }

  public hasPermission(_permissions: Array<Permission>): boolean {
    return false;
  }

  public isTenantModel(): boolean {
    return false;
  }

  public isFileModel(): boolean {
    return false;
  }

  public isAccessControlModel(): boolean {
    return false;
  }

  public isUserModel(): boolean {
    return false;
  }

  public hasCreatePermissions(
    userProjectPermissions: UserTenantAccessPermission | Array<Permission>,
    columnName?: string,
  ): boolean {
    let modelPermission: Array<Permission> = this.createRecordPermissions;

    if (columnName) {
      const columnAccessControl: ColumnAccessControl | null =
        this.getColumnAccessControlFor(columnName);
      if (columnAccessControl) {
        modelPermission = columnAccessControl.create;
      }
    }

    return ModelPermission.hasPermissions(
      userProjectPermissions,
      modelPermission,
    );
  }

  public getReadPermissions(): Array<Permission> {
    return this.readRecordPermissions;
  }

  public getReadBillingPlan(): PlanType | null {
    return this.readBillingPlan;
  }

  public getCreateBillingPlan(): PlanType | null {
    return this.createBillingPlan;
  }

  public getUpdateBillingPlan(): PlanType | null {
    return this.updateBillingPlan;
  }

  public getDeleteBillingPlan(): PlanType | null {
    return this.deleteBillingPlan;
  }

  public getCreatePermissions(): Array<Permission> {
    return this.createRecordPermissions;
  }

  public getUpdatePermissions(): Array<Permission> {
    return this.updateRecordPermissions;
  }

  public getDeletePermissions(): Array<Permission> {
    return this.deleteRecordPermissions;
  }

  public hasReadPermissions(
    userProjectPermissions: UserTenantAccessPermission | Array<Permission>,
    columnName?: string,
  ): boolean {
    let modelPermission: Array<Permission> = this.readRecordPermissions;

    if (columnName) {
      const columnAccessControl: ColumnAccessControl | null =
        this.getColumnAccessControlFor(columnName);
      if (columnAccessControl) {
        modelPermission = columnAccessControl.read;
      }
    }

    return ModelPermission.hasPermissions(
      userProjectPermissions,
      modelPermission,
    );
  }

  public hasDeletePermissions(
    userProjectPermissions: UserTenantAccessPermission | Array<Permission>,
  ): boolean {
    const modelPermission: Array<Permission> = this.deleteRecordPermissions;
    return ModelPermission.hasPermissions(
      userProjectPermissions,
      modelPermission,
    );
  }

  public hasUpdatePermissions(
    userProjectPermissions: UserTenantAccessPermission | Array<Permission>,
    columnName?: string,
  ): boolean {
    let modelPermission: Array<Permission> = this.updateRecordPermissions;

    if (columnName) {
      const columnAccessControl: ColumnAccessControl | null =
        this.getColumnAccessControlFor(columnName);
      if (columnAccessControl) {
        modelPermission = columnAccessControl.update;
      }
    }

    return ModelPermission.hasPermissions(
      userProjectPermissions,
      modelPermission,
    );
  }

  public getAPIDocumentationPath(): string {
    return Text.pascalCaseToDashes(this.tableName as string);
  }

  /*
   * JSON.stringify calls a value's toJSON with the value's key, so a value
   * that holds a model class (a table's modelType, a form's props) calls this
   * with a key and no model type. The class turns into its name rather than
   * throwing: Jest's workers send a failed assertion's values to the parent
   * as JSON, and a throw here reported "Test suite failed to run" in place of
   * the assertion's diff (#13483). A call with a model and its type is
   * unchanged.
   */
  public static toJSON(key: string): string;
  public static toJSON(
    model: DatabaseBaseModel,
    modelType: DatabaseBaseModelType,
  ): JSONObject;
  public static toJSON(
    model: DatabaseBaseModel | string,
    modelType?: DatabaseBaseModelType,
  ): JSONObject | string {
    if (typeof model === "string" && modelType === undefined) {
      return this.name;
    }

    const json: JSONObject = this.toJSONObject(
      model as DatabaseBaseModel,
      modelType as DatabaseBaseModelType,
    );
    return JSONFunctions.serialize(json);
  }

  public static toJSONObject(
    model: DatabaseBaseModel,
    modelType: DatabaseBaseModelType,
  ): JSONObject {
    const json: JSONObject = {};

    const vanillaModel: DatabaseBaseModel = getVanillaModel(modelType);
    const columnNames: ReadonlyArray<string> =
      getTableColumnNames(vanillaModel).all;
    const columnsDict: Readonly<Dictionary<TableColumnMetadata>> =
      getTableColumnsReadonly(vanillaModel);

    for (const key of columnNames) {
      const value: unknown = (model as any)[key];

      if (value === undefined) {
        continue;
      }

      const tableColumnMetadata: TableColumnMetadata | undefined =
        columnsDict[key];

      if (tableColumnMetadata) {
        if (
          value &&
          tableColumnMetadata.modelType &&
          tableColumnMetadata.type === TableColumnType.Entity &&
          value instanceof DatabaseBaseModel
        ) {
          (json as any)[key] = this.toJSONObject(
            value,
            tableColumnMetadata.modelType,
          );
        } else if (
          value &&
          Array.isArray(value) &&
          value.length > 0 &&
          tableColumnMetadata.modelType &&
          tableColumnMetadata.type === TableColumnType.EntityArray
        ) {
          (json as any)[key] = this.toJSONObjectArray(
            value as Array<DatabaseBaseModel>,
            tableColumnMetadata.modelType,
          );
        } else {
          (json as any)[key] = value;
        }
      }
    }

    return json;
  }

  public static toJSONObjectArray(
    list: Array<DatabaseBaseModel>,
    modelType: DatabaseBaseModelType,
  ): JSONArray {
    const array: JSONArray = [];

    for (const item of list) {
      array.push(this.toJSONObject(item, modelType));
    }

    return array;
  }

  public static toJSONArray(
    list: Array<DatabaseBaseModel>,
    modelType: DatabaseBaseModelType,
  ): JSONArray {
    const array: JSONArray = [];

    for (const item of list) {
      array.push(this.toJSON(item, modelType));
    }

    return array;
  }

  private static _fromJSON<T extends DatabaseBaseModel>(
    json: JSONObject | T,
    type: { new (): T },
  ): T {
    if (json instanceof DatabaseBaseModel) {
      return json;
    }

    json = JSONFunctions.deserialize(json);
    const baseModel: T = new type();

    for (let key of Object.keys(json)) {
      if (key === "id") {
        key = "_id";
        json["_id"] = json["id"];
        delete json["id"];
      }

      const tableColumnMetadata: TableColumnMetadata =
        baseModel.getTableColumnMetadata(key);
      if (tableColumnMetadata) {
        if (
          tableColumnMetadata.type !== TableColumnType.JSON &&
          json[key] instanceof QueryOperator
        ) {
          throw new BadDataException(
            `Invalid value for ${tableColumnMetadata.title || key}. Query operators cannot be used as field values.`,
          );
        }

        if (
          json[key] &&
          tableColumnMetadata.modelType &&
          tableColumnMetadata.type === TableColumnType.Entity
        ) {
          if (
            json[key] &&
            Array.isArray(json[key]) &&
            (json[key] as Array<any>).length > 0
          ) {
            json[key] = (json[key] as Array<any>)[0];
          }

          (baseModel as any)[key] = this.fromJSON(
            json[key] as JSONObject,
            tableColumnMetadata.modelType,
          );
        } else if (
          json[key] &&
          tableColumnMetadata.modelType &&
          tableColumnMetadata.type === TableColumnType.EntityArray
        ) {
          if (json[key] && !Array.isArray(json[key])) {
            json[key] = [json[key]];
          }

          (baseModel as any)[key] = this.fromJSONArray(
            json[key] as JSONArray,
            tableColumnMetadata.modelType,
          );
        } else if (isNumericTableColumnType(tableColumnMetadata.type)) {
          /*
           * An `<input type="number">` hands back a string, so the dashboard
           * posts "10" for a number column. This is the one place that knows
           * the column's declared type, and it runs on both sides of the
           * wire — ModelForm on the way out, BaseAPI on the way in — so a
           * number column holds a number before any hook or validator reads
           * it. See Types/Database/NumericColumnValue.
           */
          (baseModel as any)[key] = coerceNumericColumnValue(json[key]);
        } else if (isDateTableColumnType(tableColumnMetadata.type)) {
          /*
           * An `<input type="date">` hands back a string too, and until this
           * ran a date column held that string all the way through the save —
           * TypeORM returns the entity it was given, so a hook reading the
           * saved row got "2027-01-01" where it expected a Date. See
           * Types/Database/DateColumnValue.
           */
          (baseModel as any)[key] = coerceDateColumnValue(json[key]);
        } else if (isBooleanTableColumnType(tableColumnMetadata.type)) {
          /*
           * A switch the API, Terraform or a workflow sends as "true",
           * "yes" or 1 is the boolean the database stores for it, so a
           * hook reading the new record sees true, not text. A value the
           * database would refuse is left as it is, for DatabaseService
           * to refuse. See Types/Database/BooleanColumnValue.
           */
          (baseModel as any)[key] = toStoredBoolean(json[key]);
        } else if (isTextTableColumnType(tableColumnMetadata.type)) {
          /*
           * A name sent as the person's-name object, as the API asked for
           * thirty-one names before they were text, is the text it holds -
           * not a Name the column would store as its JSON. See
           * Types/Database/TextColumnValue.
           */
          (baseModel as any)[key] = coerceTextColumnValue(json[key]);
        } else {
          (baseModel as any)[key] = json[key];
        }
      }
    }

    return baseModel as T;
  }

  public static fromJSON<T extends DatabaseBaseModel>(
    json: JSONObject | JSONArray | DatabaseBaseModel | Array<DatabaseBaseModel>,
    type: { new (): T },
  ): T | Array<T> {
    if (Array.isArray(json)) {
      const arr: Array<T> = [];

      for (const item of json) {
        if (item instanceof DatabaseBaseModel) {
          arr.push(item as T);
          continue;
        }

        arr.push(this._fromJSON<T>(item, type));
      }

      return arr;
    }

    if (json instanceof DatabaseBaseModel) {
      return json as T;
    }

    return this._fromJSON<T>(json, type);
  }

  public static fromJSONObject<T extends DatabaseBaseModel>(
    json: JSONObject | T,
    type: { new (): T },
  ): T {
    if (json instanceof DatabaseBaseModel) {
      return json;
    }

    return this.fromJSON<T>(json, type) as T;
  }

  public static fromJSONArray<T extends DatabaseBaseModel>(
    json: Array<JSONObject | T>,
    type: { new (): T },
  ): Array<T> {
    const arr: Array<T> = [];

    for (const item of json) {
      arr.push(this._fromJSON<T>(item, type));
    }

    return arr;
  }
}

export type DatabaseBaseModelType = { new (): DatabaseBaseModel };
