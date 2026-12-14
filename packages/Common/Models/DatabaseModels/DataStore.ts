import ServerOwned from "../../Types/Database/ServerOwned";
import CloudAccount from "./CloudAccount";
import CloudConnection from "./CloudConnection";
import CloudResource from "./CloudResource";
import DatabaseServer from "./DatabaseServer";
import Label from "./Label";
import Probe from "./Probe";
import Project from "./Project";
import Service from "./Service";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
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
import EnableWorkflow from "../../Types/Database/EnableWorkflow";
import AccessControlColumn from "../../Types/Database/AccessControlColumn";
import RelationReaders from "../../Types/Database/RelationReaders";
import { DataStoreKind } from "../../Types/DataSecurity/DataStoreKind";
import DataStoreEnvironment from "../../Types/DataSecurity/DataStoreEnvironment";
import DataSensitivity from "../../Types/DataSecurity/DataSensitivity";
import DataCategory from "../../Types/DataSecurity/DataCategory";
import {
  DataStoreExposure,
  DataStorePostureFacts,
} from "../../Types/DataSecurity/DataStorePosture";
import {
  RecordLegalBasis,
  RecordPeople,
} from "../../Types/DataSecurity/RecordOfProcessing";
import SecuritySeverity from "../../Types/SecuritySeverity";
import { JSONArray, JSONObject } from "../../Types/JSON";

/*
 * One place data lives: a bucket, a database, a warehouse, or a service's
 * logs, traces, exceptions, replays or AI conversations in OneUptime itself.
 *
 * OneUptime discovers stores from cloud inventory, the Database product,
 * telemetry and the service map (DataSecurityDiscovery), reads their
 * configuration and access, samples their content, and keeps here what that
 * found: how sensitive the store is, which data types it holds, how exposed
 * it is, and the posture facts every check reads
 * (Types/DataSecurity/DataStorePosture). People add stores the scans cannot
 * find on their own, name owners, and say how a store may be scanned; the
 * rest is OneUptime's to write.
 *
 * It is security data, so the Security tiers read it and nobody else - which
 * buckets hold card numbers is exactly what an attacker wants to know.
 *
 * Through a relation too (#10281). A data asset, a data alert and a data
 * warehouse job name their store, and Data Observability's readers - Viewer,
 * Project Member, the Telemetry tiers - read them: of the store, they read
 * what says which store it is - its name, its kind, its environment, whether
 * it is archived - and nothing it holds, how exposed it is, what its issues
 * are or where it lives in a cloud. Every other column a relation reads is
 * held to the store's own read (RelationReaders.ColumnReaders): the Security
 * tiers read it on the issues, findings, accesses, flows and scans that name
 * the store, and a custom role that reads those but not stores does not.
 * Before, every column was read by every reader of the relation, and a
 * Viewer read every store's sensitivity, exposure, risk score, open issues
 * and cloud account through the data assets in it.
 */
const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.SecurityViewer,
  Permission.ReadDataStore,
];

const createPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.CreateDataStore,
];

const updatePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.EditDataStore,
];

const deletePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.DeleteDataStore,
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

const editableColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: createPermissions,
  read: readPermissions,
  update: updatePermissions,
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

// Written by people, never read back through the API.
const secretColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: createPermissions,
  read: [],
  update: updatePermissions,
};

// Working state of OneUptime's own jobs: nobody reads it through the API.
const hiddenColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: [],
  update: [],
};

// Counts and sizes run past 2^31, so the columns are bigint, read back as numbers.
const bigNumberTransformer: {
  to: (value: number | null | undefined) => string | null | undefined;
  from: (value: string | null | undefined) => number | null | undefined;
} = {
  to: (value: number | null | undefined): string | null | undefined => {
    if (value === undefined) {
      return undefined;
    }

    if (value === null) {
      return null;
    }

    return Math.trunc(value).toString();
  },
  from: (value: string | null | undefined): number | null | undefined => {
    if (value === undefined || value === null) {
      return value;
    }

    return Number(value);
  },
};

@AccessControlColumn("labels")
@EnableDocumentation()
@EnableMCP()
@EnableAuditLog()
@EnableWorkflow({
  create: true,
  delete: true,
  update: true,
  read: true,
})
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/data-store"))
@TableMetadata({
  tableName: "DataStore",
  singularName: "Data Store",
  pluralName: "Data Stores",
  icon: IconProp.Database,
  tableDescription:
    "Every bucket, database, warehouse and telemetry stream Data Security knows: what sensitive data it holds, who can reach it and how it is configured.",
})
@TableAccessControl({
  create: createPermissions,
  read: readPermissions,
  update: updatePermissions,
  delete: deletePermissions,
})
/*
 * A probe asks for the stores whose tables it collects and whose content it
 * scans every five minutes (DataObservabilityProbeClaim,
 * DataSecurityProbeClaim): each a range of one of these, oldest first, that
 * stops at the claim's limit.
 */
/*
 * A Database Agent asks for the databases it reads for Data Observability
 * every minute (DataObservabilityAgentClaim): a range of its database
 * server's, oldest first, that stops at the claim's limit.
 */
/*
 * OneUptime's workers ask for the due stores no probe scans, of the kinds
 * they sample, every five minutes (DataSecurityWorkerClaim): a range of
 * each of those kinds, due ones only, so the stores of every other kind -
 * most of the table - are never read (OneUptime issue #8450). Partial on
 * the one condition no switch moves a store in or out of.
 */
export default class DataStore extends BaseModel {
  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the project this data store belongs to.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project this data store belongs to.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: true,
    canReadOnRelationQuery: true,
    title: "Name",
    description:
      "The store's name: a bucket, database, dataset or service name.",
    serverOwned: ServerOwned.Shared,
  })
  public name?: string = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Description",
    description: "What the store is for, in your team's words.",
  })
  public description?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Store Key",
    description:
      "What identifies the store within the project: its provider, kind and native id. One row per store, however often it is discovered.",
  })
  public storeKey?: string = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataStoreKind),
    required: true,
    canReadOnRelationQuery: true,
    title: "Kind",
    description:
      "What kind of store it is: an S3 bucket, an RDS instance, a PostgreSQL database, a service's logs.",
  })
  public kind?: DataStoreKind = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Provider",
    description:
      "Where the store lives: aws, azure, gcp, self-managed or oneuptime.",
  })
  public provider?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Family",
    description:
      "The store's family: object storage, database, warehouse, search, cache, file system, snapshot or telemetry.",
  })
  public family?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Discovered From",
    description:
      "How OneUptime found the store: cloud inventory, the Database product, telemetry, the service map, or added by hand.",
  })
  public discoveredFrom?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "cloudAccountId",
    type: TableColumnType.Entity,
    modelType: CloudAccount,
    title: "Cloud Account",
    description: "Relation to the cloud account the store belongs to.",
  })
  public cloudAccount?: CloudAccount = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Cloud Account ID",
    description: "The cloud account the store belongs to, for a cloud store.",
  })
  public cloudAccountId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "cloudResourceId",
    type: TableColumnType.Entity,
    modelType: CloudResource,
    title: "Cloud Resource",
    description:
      "Relation to the cloud resource the store was discovered from.",
  })
  public cloudResource?: CloudResource = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Cloud Resource ID",
    description: "The cloud resource the store was discovered from, if any.",
  })
  public cloudResourceId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "cloudConnectionId",
    type: TableColumnType.Entity,
    modelType: CloudConnection,
    title: "Cloud Connection",
    description: "Relation to the cloud connection that reads the store.",
  })
  public cloudConnection?: CloudConnection = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Cloud Connection ID",
    description:
      "The cloud connection that reads the store's configuration, if any.",
  })
  public cloudConnectionId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "databaseServerId",
    type: TableColumnType.Entity,
    modelType: DatabaseServer,
    title: "Database Server",
    description: "Relation to the database server the store is.",
  })
  public databaseServer?: DatabaseServer = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Database Server ID",
    description:
      "The Database product server the store is, for a self-managed database.",
  })
  public databaseServerId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "serviceId",
    type: TableColumnType.Entity,
    modelType: Service,
    title: "Service",
    description: "Relation to the service whose telemetry the store is.",
  })
  public service?: Service = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Service ID",
    description:
      "The telemetry service whose logs, traces, exceptions, replays or AI conversations the store is.",
  })
  public serviceId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Provider Resource ID",
    description:
      "The store's id in its cloud: an ARN, an Azure resource id or a Google Cloud resource name.",
  })
  public providerResourceId?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Account",
    description:
      "The cloud's own id for the account: an AWS account id, an Azure subscription id or a Google Cloud project id.",
  })
  public cloudAccountNumber?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Region",
    description: "The region the store lives in.",
  })
  public region?: string = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataStoreEnvironment),
    required: true,
    canReadOnRelationQuery: true,
    title: "Environment",
    description:
      "Which environment the store serves: Production, Staging, Development, Test or Unknown. Read from its tags and name; people may set it.",
    defaultValue: "Unknown",
    isDefaultValueColumn: true,
    serverOwned: ServerOwned.Shared,
  })
  public environment?: DataStoreEnvironment = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataSensitivity),
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Sensitivity",
    description:
      "How sensitive the store is: Restricted, Confidential, Internal or Public, from the most sensitive data type found in it.",
    defaultValue: "Public",
    isDefaultValueColumn: true,
  })
  public sensitivity?: DataSensitivity = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataSensitivity),
    required: false,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Sensitivity Override",
    description:
      "A sensitivity people set by hand, which the store is treated as instead of what the scans found.",
  })
  public sensitivityOverride?: DataSensitivity = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    /*
     * Never readable through a relation, as the store's data categories and
     * subject countries are not (#10238). A label read on a relation query
     * skips every permission check (QueryPermission), and a Data Asset, a
     * Data Alert and a Data Warehouse Job join their store for every
     * member, viewer and Telemetry role who reads them: through any of them,
     * which kinds of data each store holds - what only the Security roles
     * read - was anyone's to read. A data security issue's page reads its
     * store's data types from the store itself (StoreDataTypes.ts), by the
     * store's own read permissions. The store's other security facts are
     * read through a relation by the store's own readers alone (#10281).
     */
    title: "Data Types",
    description:
      "The data types found in the store with at least Medium confidence.",
  })
  public dataTypeIds?: Array<string> = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Data Categories",
    description: "The categories of those data types.",
  })
  public dataCategories?: Array<DataCategory> = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Data Subject Countries",
    description:
      "Countries whose people's data the store holds, from country-bound data types (ISO 3166-1 alpha-2).",
  })
  public subjectCountries?: Array<string> = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataStoreExposure),
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Exposure",
    description:
      "Where the store sits relative to the internet and other organizations: Public, Other accounts, Internet reachable, Private or Unknown.",
    defaultValue: "Unknown",
    isDefaultValueColumn: true,
  })
  public exposure?: DataStoreExposure = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Configuration",
    description:
      "What the store's configuration says about its safety: public access, encryption, backups, logging and the rest.",
  })
  public posture?: DataStorePostureFacts = undefined;

  @ColumnAccessControl(hiddenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Fingerprints",
    description:
      "16-bit MinHash fingerprints of matched values by data type, used to find copies between stores.",
  })
  public fingerprints?: JSONObject = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Tags",
    description: "The store's tags or labels in its cloud.",
  })
  public cloudTags?: JSONObject = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.BigNumber,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Size (Bytes)",
    description:
      "How much data the store holds, from the metrics already collected.",
  })
  public sizeInBytes?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.BigNumber,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Objects",
    description:
      "How many objects, rows or documents the store holds, when known.",
  })
  public objectCount?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.BigNumber,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Estimated Sensitive Records",
    description:
      "An estimate of how many records with sensitive data the store holds, from its samples.",
  })
  public estimatedRecords?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Last Activity At",
    description:
      "When the store was last read or written, when its metrics or traces say.",
  })
  public lastActivityAt?: Date = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Public By Design",
    description:
      "The store is meant to be public, such as a website's assets. Public access checks pass for it.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  public isPublicByDesign?: boolean = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Used For AI",
    description: "The store holds data used to train or ground an AI model.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  public isAiData?: boolean = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Scan Content",
    description:
      "Whether Data Security samples the store's content. Configuration checks run either way.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  public isContentScanEnabled?: boolean = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "scanProbeId",
    type: TableColumnType.Entity,
    modelType: Probe,
    title: "Scan From Probe",
    description: "Relation to the probe that scans this store.",
  })
  public scanProbe?: Probe = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Scan From Probe ID",
    description:
      "A probe that scans the store's content from inside your network instead of OneUptime's workers.",
  })
  public scanProbeId?: ObjectID = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Probe Connection Variable",
    description:
      "For a database scanned from a probe: the environment variable on that probe that holds its connection string. The connection string itself never reaches OneUptime.",
  })
  public probeConnectionVariable?: string = undefined;

  @ColumnAccessControl(secretColumnAccess)
  @TableColumn({
    type: TableColumnType.VeryLongText,
    required: false,
    encrypted: true,
    title: "Connection String",
    description:
      "For a database scanned by OneUptime's workers: a read-only connection string. Encrypted at rest and never returned by the API.",
  })
  public connectionString?: string = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Scan Exclusions",
    description:
      "Path prefixes, tables or attribute keys the content scan skips.",
  })
  public scanExclusions?: Array<string> = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.VeryLongText,
    required: false,
    title: "Watched Paths",
    description:
      "The paths of a bucket Data Observability watches like tables, one per line.",
  })
  public watchedPaths?: string = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Watched Tables",
    description:
      "The tables of a Microsoft Dataverse environment Data Observability watches beside its core business tables and its own custom tables: logical names, such as msdyn_workorder.",
  })
  public watchedTables?: Array<string> = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Purpose",
    description:
      "Why the store holds personal data, for the GDPR record of processing.",
  })
  public purpose?: string = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Retention",
    description:
      "How long data is kept in the store, for the GDPR record of processing.",
  })
  public retention?: string = undefined;

  /*
   * The rest of what GDPR Article 30 asks of the store (#10375), written or
   * confirmed by a person: its lawful basis under Article 6, and the
   * categories of people its data is about. OneUptime AI's drafts of them,
   * and of Purpose and Retention, never land here: they are kept beside the
   * record (recordDrafts) until a person confirms one.
   */
  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    allowedValues: Object.values(RecordLegalBasis),
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Legal Basis",
    description:
      "The store's lawful basis under GDPR Article 6, for the record of processing: Consent, Contract, Legal obligation, Vital interests, Public task or Legitimate interests.",
  })
  public legalBasis?: RecordLegalBasis = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "People It Is About",
    description:
      "The categories of people the store's data is about, for the record of processing: Customers, Users, Prospects, Website visitors, Employees, Job applicants, Contractors, Business contacts, Patients, Students, Children or Members of the public.",
  })
  public dataSubjects?: Array<RecordPeople> = undefined;

  /*
   * OneUptime AI's drafts of the store's record (#10375), each with the
   * facts it rests on, and how a person confirmed one
   * (Types/DataSecurity/RecordOfProcessing). Never read through the API:
   * the record of processing's route serves them, each fact to who may
   * read the record.
   */
  @ColumnAccessControl(hiddenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Record Drafts",
    description:
      "OneUptime AI's drafts of the store's record of processing, with the facts each rests on, until a person confirms one.",
  })
  public recordDrafts?: JSONObject = undefined;

  /*
   * The store's data protection impact assessment (#10375): its parts, as
   * OneUptime AI drafted them or a person edited them, and the facts the
   * drafted parts rest on (Types/DataSecurity/ImpactAssessment). Served by
   * its own route, which holds a reader to the store's issues too.
   */
  @ColumnAccessControl(hiddenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Impact Assessment",
    description:
      "The store's data protection impact assessment, as OneUptime AI drafted it and people edited it.",
  })
  public impactAssessment?: JSONObject = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Configuration Read At",
    description: "When the store's configuration and access were last read.",
  })
  public configurationReadAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Content Scanned At",
    description: "When the store's content was last sampled.",
  })
  public contentScannedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.ShortText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Content Scan Status",
    description: "How the last content scan ended, or why it could not run.",
  })
  public contentScanStatus?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Next Content Scan At",
    description: "When the store's content is next sampled.",
  })
  public nextContentScanAt?: Date = undefined;

  @ColumnAccessControl(hiddenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Content Scan State",
    description:
      "Where the last content scan got to, so the next one skips what has not changed.",
  })
  public contentScanState?: JSONObject = undefined;

  /*
   * DATA OBSERVABILITY. Automatic table health collects the store's tables
   * on its own schedule, apart from Data Security's content scans: reading
   * the catalog is cheap and wanted every few minutes; sampling content is
   * neither. Utils/DataObservability writes these.
   */
  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Watch Table Health",
    description:
      "Data Observability collects the store's tables every few minutes: their columns, row counts, sizes and when they last changed. Only the catalog is read, never a row.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  public isTableHealthEnabled?: boolean = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Table Health Collected At",
    description: "When Data Observability last collected the store's tables.",
  })
  public tableHealthCollectedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Table Health Attempted At",
    description:
      "When the last collection of the store's tables ended, whether it collected them or failed.",
  })
  public tableHealthAttemptedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.ShortText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Table Health Status",
    description:
      "How the last collection of the store's tables ended: Collected, or Failed.",
  })
  public tableHealthStatus?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    computed: true,
    title: "Table Health Message",
    description: "Why the last collection failed, or what it had to leave out.",
  })
  public tableHealthMessage?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.Number,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Tables Watched",
    description: "How many tables and views the last collection found.",
  })
  public tableHealthAssetCount?: number = undefined;

  @ColumnAccessControl(hiddenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Table Health Target",
    description:
      "The database the last collection read - its name, host and port, never a credential - so the spans of the services using it can be tied to its tables.",
  })
  public tableHealthTarget?: JSONObject = undefined;

  /*
   * The tables the database keeps refusing (Types/DataObservability/
   * SkippedTables, #9541): a Dataverse table the app's role may not read,
   * or one Dataverse cannot count or describe. Collections skip each until
   * its next try instead of finding it again every five minutes, and the
   * database's page lists them. Collect Now clears it, so every table is
   * asked again at once.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Skipped Tables",
    description:
      "The tables the database keeps refusing, skipped until their next try: what is not read of each, why, and when it is asked again.",
  })
  public tableHealthSkippedTables?: JSONObject = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "New Personal Data Columns",
    description:
      "Columns added lately whose names say they hold personal data, as a collection saw them appear.",
  })
  public newPersonalDataColumns?: JSONArray = undefined;

  @ColumnAccessControl(hiddenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    title: "Next Table Health Collection At",
    description: "When the store's tables are next collected.",
  })
  public nextTableHealthCollectionAt?: Date = undefined;

  /*
   * When someone removed the database from Data Observability (#11147).
   * While it is set, Data Observability neither reads nor lists the
   * database, and offers it again among the databases the project knows
   * of; Data Security keeps the store, its connection and what its scans
   * found. Connecting the database again from Data Observability clears
   * it. Only Data Observability's own routes write it, as OneUptime.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    title: "Removed From Data Observability At",
    description:
      "When the database was removed from Data Observability. Data Security keeps it, with its connection and what its scans found.",
  })
  public tableHealthRemovedAt?: Date = undefined;

  /*
   * A Database Agent that already reaches the database (#11148): the
   * database server it reports as, whose agent reads this database's
   * catalog and runs its checks for Data Observability with the logins of
   * its own environment. Data Security's scans never use it: they keep the
   * store's connection string or probe. Only Data Observability's own
   * routes write it, as OneUptime; a server deleted leaves the database
   * with no way in, which its page says.
   */
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "tableHealthDatabaseServerId",
    type: TableColumnType.Entity,
    modelType: DatabaseServer,
    title: "Database Agent's Database Server",
    description:
      "The database server whose Database Agent reads this database for Data Observability.",
  })
  public tableHealthDatabaseServer?: DatabaseServer = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Database Agent's Database Server ID",
    description:
      "The database server whose Database Agent reads this database for Data Observability.",
  })
  public tableHealthDatabaseServerId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Database Agent's Database",
    description:
      "The database on that server the Database Agent reads for Data Observability.",
  })
  public tableHealthDatabaseName?: string = undefined;

  @ColumnAccessControl(hiddenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Field Suggestion State",
    description:
      "The fields the last content scan could not place, described by their names and the shapes of their values, and OneUptime AI's answers about them, so a field is asked about at most once a month.",
  })
  public fieldSuggestionState?: JSONObject = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.Number,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Findings",
    description: "How many data types were found at how many locations.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  public findingCount?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.Number,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Open Issues",
    description: "How many of the store's issues are open.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  public openIssueCount?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecuritySeverity),
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Highest Issue Severity",
    description: "The severity of the store's worst open issue.",
  })
  public highestIssueSeverity?: SecuritySeverity = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Risk Score",
    description:
      "The risk score of the store's worst open issue, from 0 to 100.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  public riskScore?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Archived",
    description:
      "The store is gone from its cloud or source; it is kept with its history.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  public isArchived?: boolean = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "First Seen At",
    description: "When OneUptime first found the store.",
  })
  public firstSeenAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Last Seen At",
    description: "When OneUptime last found the store.",
  })
  public lastSeenAt?: Date = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: Label,
    title: "Labels",
    description: "Labels to group and filter by.",
    serverOwned: ServerOwned.Shared,
  })
  public labels?: Array<Label> = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created By User",
    description: "Relation to the user who created this data store.",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created By User ID",
    description: "ID of the user who created this data store.",
  })
  public createdByUserId?: ObjectID = undefined;
}
