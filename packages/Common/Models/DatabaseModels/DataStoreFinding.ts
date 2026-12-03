import DataSecurityScan from "./DataSecurityScan";
import DataStore from "./DataStore";
import Project from "./Project";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import EnableMCP from "../../Types/Database/EnableMCP";
import EnableAuditLog from "../../Types/Database/EnableAuditLog";
import DataCategory from "../../Types/DataSecurity/DataCategory";
import DataSensitivity from "../../Types/DataSecurity/DataSensitivity";
import DataConfidence from "../../Types/DataSecurity/DataConfidence";
import { DataStoreFindingVerdict } from "../../Types/DataSecurity/DataStoreFindingVerdict";
import { FindingSampleRecord } from "../../Types/DataSecurity/FindingSampleRecord";
import { JSONObject } from "../../Types/JSON";
import ColumnLength from "../../Types/Database/ColumnLength";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

/*
 * One data type at one location of one store - a column, a JSON field, a
 * path pattern of objects, a telemetry attribute - and what the scans found
 * there: how sure they are, how many values matched, how many different
 * values there were, and at most three masked samples
 * (Utils/DataSecurity/Masking).
 *
 * OneUptime writes every row; people mark a finding "not sensitive", which
 * keeps it out of the store's sensitivity and its checks and tunes the next
 * scans, or confirm one the scan was not sure of, which makes it count. No
 * row ever holds a raw value.
 *
 * A row can be OneUptime AI's suggestion for a field no detector placed
 * (isAiSuggested, with its reason): it is Low confidence and matched no
 * value, so it counts only once a person confirms it.
 *
 * A finding that waits for a person carries OneUptime AI's verdict on it
 * (aiVerdict, #10372) - Confirm, Not sensitive or Cannot tell - with the
 * team's earlier decisions on findings like it that the verdict cites.
 * People decide: OneUptime AI never marks a finding not sensitive, and
 * confirms one on its own only where an AI rule says so (isConfirmedByAi).
 */
const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.SecurityViewer,
  Permission.ReadDataStoreFinding,
];

const createPermissions: Array<Permission> = [];

const updatePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.EditDataStoreFinding,
];

const deletePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.DeleteDataStoreFinding,
];

/*
 * Masked samples are still evidence about real records, so the Security
 * Viewer tier, which reads everything else, does not read them.
 */
const restrictedReadPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.ReadDataStoreFinding,
];

// Columns OneUptime writes; people read them.
const serverWrittenColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: readPermissions,
  update: [],
};

const createOnlyColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: createPermissions,
  read: readPermissions,
  update: [],
};

// Columns OneUptime sets when it creates the row, and people change after.
const peopleEditableColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: readPermissions,
  update: updatePermissions,
};

// OneUptime's own bookkeeping, read through no route.
const hiddenColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: [],
  update: [],
};

const restrictedColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: restrictedReadPermissions,
  update: [],
};

@EnableDocumentation()
@EnableMCP()
/*
 * A person's verdict on a finding is kept; OneUptime's own writes would bury
 * the log. The verdict is part of its store's history: it rolls up to the
 * store, and shows on the store's Audit Logs page.
 */
@EnableAuditLog({
  create: false,
  update: true,
  delete: true,
  rootResource: { resourceType: "Data Store", column: "dataStoreId" },
})
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/data-store-finding"))
@Entity({
  name: "DataStoreFinding",
})
@TableMetadata({
  tableName: "DataStoreFinding",
  singularName: "Data Store Finding",
  pluralName: "Data Store Findings",
  // What's Inside's and Sensitive Data's icon, so its empty lists look like them.
  icon: IconProp.Fingerprint,
  tableDescription:
    "What Data Security found in a store: one data type at one location, with its confidence, counts and masked samples.",
})
@TableAccessControl({
  create: createPermissions,
  read: readPermissions,
  update: updatePermissions,
  delete: deletePermissions,
})
@Index(["dataStoreId", "findingKey"], { unique: true })
@Index(["projectId", "dataTypeId"])
@Index(["projectId", "sensitivity"])
export default class DataStoreFinding extends BaseModel {
  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the project this finding belongs to.",
  })
  @ManyToOne(
    () => {
      return Project;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "projectId" })
  public project?: Project = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project this finding belongs to.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "dataStoreId",
    type: TableColumnType.Entity,
    modelType: DataStore,
    title: "Data Store",
    description: "Relation to the store the finding is in.",
  })
  @ManyToOne(
    () => {
      return DataStore;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "dataStoreId" })
  public dataStore?: DataStore = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Data Store ID",
    description: "The store the finding is in.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public dataStoreId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Finding Key",
    description:
      "The data type and location, which identify the finding within its store.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: false,
  })
  public findingKey?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Data Type",
    description:
      "The data type found: a built-in id such as credit-card-number, or custom: and a custom type's id.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
  })
  public dataTypeId?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Data Type Name",
    description: "The data type's name when it was found.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public dataTypeName?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataCategory),
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Category",
    description: "The data type's category.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public dataCategory?: DataCategory = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataSensitivity),
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Sensitivity",
    description: "The data type's sensitivity.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public sensitivity?: DataSensitivity = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Location",
    description:
      "Where in the store it was found: a table and column, a field path, an object path pattern, or a telemetry attribute.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: false,
  })
  public location?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Location Kind",
    description:
      "What the location is: Column, Field, Object, Attribute, Body or Text.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public locationKind?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataConfidence),
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Confidence",
    description: "How sure the scan is: High, Medium or Low.",
    defaultValue: "Low",
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
    default: "Low",
  })
  public confidence?: DataConfidence = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Matches",
    description: "How many sampled values matched.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 0,
  })
  public matchCount?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Values Sampled",
    description: "How many values were sampled at the location.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 0,
  })
  public valueCount?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Match Percent",
    description: "The share of sampled values that matched, from 0 to 100.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 0,
  })
  public matchPercent?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Distinct Values",
    description:
      "How many different values matched, estimated from hashes that never leave the scan.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 0,
  })
  public distinctValues?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Test Values",
    description:
      "How many matches were well-known test values, which are never findings.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 0,
  })
  public testValueCount?: number = undefined;

  @ColumnAccessControl(restrictedColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Masked Samples",
    description:
      "At most three masked samples, such as j***@e******.com. Never a raw value.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public maskedSamples?: Array<string> = undefined;

  /*
   * A telemetry finding's only: which records of the sample held it
   * (FindingSampleRecord), so its records are read again exactly. Read like
   * the masked samples: they point at real records.
   */
  @ColumnAccessControl(restrictedColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Sample Records",
    description:
      "Telemetry only: up to ten records the last scan found it in, by when each was written and its trace, span or session. Never a value.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public sampleRecords?: Array<FindingSampleRecord> = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Free Text",
    description:
      "The location holds free text, so the finding is about values inside it rather than the whole field.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isFreeText?: boolean = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Name Hinted",
    description: "The location's name hints at the data type.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isNameHinted?: boolean = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Found By Name",
    description:
      "Found from the location's name alone, for a data type no value pattern can confirm.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isFoundByName?: boolean = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Found By Model",
    description:
      "Found in free text by the names-and-addresses model that runs inside the scanner, not by a pattern.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isFoundByModel?: boolean = undefined;

  /*
   * Whether some of its values were found only with what is around them
   * (#11502): beside a word that names their type - a US ZIP code beside
   * "zip", a lone coordinate beside "lat" - or under a location whose name
   * names it, a whole value of its type's shape there among them. A Custom
   * Regex rule Scrub It made from the type's detectors that need no
   * context reads neither, so Data Security's coverage counts one only for
   * a finding that is not (TelemetryScrubCoverage). Kept once seen: a later
   * scan's sample may hold none of those values while the place still
   * sends them. Null for a finding written before it was kept - not
   * known, and read as found so where its type can be.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Found By Context",
    description:
      "Some of its values were found only by the words beside them or the location's name, not by their shape alone. Empty for a finding written before this was kept.",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
  })
  public isFoundByContext?: boolean | null = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Scrubbed",
    description:
      "For telemetry: a scrub rule already masks this data at ingest.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isScrubbed?: boolean = undefined;

  @ColumnAccessControl(peopleEditableColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    canReadOnRelationQuery: true,
    title: "Not Sensitive",
    description:
      "A person marked the finding as not sensitive. It no longer counts toward the store's sensitivity or checks.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isSuppressed?: boolean = undefined;

  @ColumnAccessControl(peopleEditableColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    canReadOnRelationQuery: true,
    title: "Why Not Sensitive",
    description: "Why the finding was marked not sensitive.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
  })
  public suppressedReason?: string = undefined;

  @ColumnAccessControl(peopleEditableColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    canReadOnRelationQuery: true,
    title: "Confirmed",
    description:
      "A person confirmed the finding holds this data. A confirmed finding counts as High confidence toward the store's sensitivity and checks, whatever the scan or OneUptime AI was sure of.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isConfirmed?: boolean = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Suggested by OneUptime AI",
    description:
      "OneUptime AI suggested this data type for a field no detector placed, from the field's name, the names beside it and the shapes of its values - never a value. It counts only once a person confirms it.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isAiSuggested?: boolean = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Why OneUptime AI Suggested It",
    description: "OneUptime AI's reason for its suggestion, in a sentence.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
  })
  public aiReason?: string = undefined;

  /*
   * OneUptime AI's verdict on a finding that waits for a person (#10372):
   * Confirm, Not sensitive or Cannot tell, from the finding's facts and the
   * team's earlier decisions on findings like it
   * (Types/DataSecurity/DataStoreFindingVerdict). A proposal, never a
   * decision: OneUptime AI never marks a finding Not Sensitive, and
   * confirms one only where an AI rule says so.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataStoreFindingVerdict),
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "OneUptime AI's Verdict",
    description:
      "OneUptime AI's verdict on a finding that waits for a person: Confirm, NotSensitive or CannotTell. A person decides.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public aiVerdict?: DataStoreFindingVerdict = undefined;

  /*
   * The verdict's reason, the reason a person could give for Not
   * Sensitive, and the earlier decisions it cites - each the finding, its
   * store, its location and the person's reason - in the project's
   * language (DataStoreFindingVerdictRecord).
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Why OneUptime AI Gave Its Verdict",
    description:
      "OneUptime AI's reason for its verdict, a reason a person could give, and the earlier decisions on findings like it that it cites.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public aiVerdictAnalysis?: JSONObject = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "OneUptime AI's Verdict At",
    description: "When OneUptime AI last gave its verdict on the finding.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public aiVerdictAt?: Date = undefined;

  /*
   * What the verdict was written from, hashed: a scan that changed nothing
   * of it makes no model call. OneUptime's own, read through no route.
   */
  @ColumnAccessControl(hiddenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    computed: true,
    title: "OneUptime AI's Verdict Input Hash",
    description:
      "A hash of what OneUptime AI's verdict was written from, so an unchanged finding is not judged again.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public aiVerdictInputHash?: string = undefined;

  /*
   * What OneUptime AI was told when it last wrote a scrub rule for this
   * place, hashed (#10752): its data type, where it sits, the names of the
   * attributes beside it and the shapes of its values
   * (ScrubRuleWriter.getScrubRuleWriterInputHash). An evaluation of the
   * issue that tells it the same reuses the answer below and makes no model
   * call. OneUptime's own, read through no route.
   */
  @ColumnAccessControl(hiddenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    computed: true,
    title: "OneUptime AI's Scrub Rule Input Hash",
    description:
      "A hash of what OneUptime AI was told when it last wrote a scrub rule for this place, so a place told the same is not asked again.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public aiScrubRuleInputHash?: string = undefined;

  /*
   * What OneUptime AI wrote for this place from that input (#10752): its
   * rules - a pattern, or the place's attribute to hide whole - or none,
   * which is an answer too. Proven again on the newest records before it
   * is offered, as a fresh answer is. OneUptime's own, read through no
   * route.
   */
  @ColumnAccessControl(hiddenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "OneUptime AI's Scrub Rules",
    description:
      "The scrub rules OneUptime AI last wrote for this place, a pattern or the attribute to hide whole, or none when it could write none.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public aiScrubRules?: JSONObject = undefined;

  /*
   * OneUptime AI confirmed the finding on its own, where an AI rule sets
   * Judge to Without asking (#10372). Its own confirmations are never
   * precedent for its verdicts. A person's decision clears it.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Confirmed by OneUptime AI",
    description:
      "OneUptime AI confirmed the finding without asking, as one of the project's AI rules allows. Undo it from Data Security > AI.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isConfirmedByAi?: boolean = undefined;

  /*
   * When the finding was last confirmed or marked not sensitive: newer
   * decisions are cited first as precedent (#10372).
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Decided At",
    description: "When the finding was last confirmed or marked not sensitive.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public decidedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "lastScanId",
    type: TableColumnType.Entity,
    modelType: DataSecurityScan,
    title: "Last Scan",
    description: "Relation to the scan that last saw the finding.",
  })
  @ManyToOne(
    () => {
      return DataSecurityScan;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "lastScanId" })
  public lastScan?: DataSecurityScan = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Last Scan ID",
    description: "The scan that last saw the finding.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public lastScanId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "First Seen At",
    description: "When a scan first found it.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public firstSeenAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @Index()
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Last Seen At",
    description: "When a scan last found it.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public lastSeenAt?: Date = undefined;

  /*
   * For telemetry: when a code fix stopped this finding, as production
   * proved it (#10368) - the service's new version writes no more of the
   * data. What was stored before is old data waiting for its retention,
   * so it no longer keeps its issue open. A scan that finds it again is
   * the leak coming back, and the issue opens again, naming the version.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Fixed At",
    description:
      "For telemetry: when a code fix was verified to have stopped this finding in production. It no longer counts toward its issue unless a scan finds it again.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public fixedAt?: Date = undefined;
}
