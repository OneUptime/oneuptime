import AnalyticsBaseModel from "./AnalyticsBaseModel/AnalyticsBaseModel";
import Route from "../../Types/API/Route";
import AnalyticsTableEngine from "../../Types/AnalyticsDatabase/AnalyticsTableEngine";
import AnalyticsTableName from "../../Types/AnalyticsDatabase/AnalyticsTableName";
import AnalyticsTableColumn, {
  SkipIndexType,
} from "../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../Types/AnalyticsDatabase/TableColumnType";
import { RETENTION_TTL_ROUNDED_UP_TO_DAY } from "../../Types/AnalyticsDatabase/RetentionTtl";
import { JSONArray } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";

/*
 * Immutable audit trail. Nobody creates an entry through the API or as a
 * project user: every entry is written by the Enterprise Edition's audit-log
 * recorder, as root. So create is empty at table level and on every column,
 * and AuditLogService refuses any create that is not root (a master admin's
 * included, whom these lists do not bind). Update and delete are empty too;
 * entries leave only through the retention TTL.
 */
export default class AuditLog extends AnalyticsBaseModel {
  public constructor() {
    const projectIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "projectId",
      title: "Project ID",
      description: "ID of the project this audit log belongs to.",
      required: true,
      type: TableColumnType.ObjectID,
      isTenantId: true,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
      },
    });

    const resourceTypeColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "resourceType",
      /*
       * ZSTD(1) on the resource, user, API key, MCP client and workflow
       * columns: it keeps them in a sixth to a half of what LZ4 did, and an
       * audit log row in 51 bytes instead of 97 (#12232). The project and
       * the kind of actor, long runs of one value, stay on LZ4
       * (TelemetryColumnCodecs.test.ts lists them).
       */
      codec: { codec: "ZSTD", level: 1 },
      title: "Resource Type",
      description:
        "Type of the resource that was changed (e.g. Incident, Monitor).",
      required: true,
      type: TableColumnType.Text,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
      },
    });

    const resourceIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "resourceId",
      codec: { codec: "ZSTD", level: 1 },
      title: "Resource ID",
      description: "ID of the resource that was changed.",
      required: true,
      type: TableColumnType.ObjectID,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
      },
    });

    const resourceNameColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "resourceName",
      codec: { codec: "ZSTD", level: 1 },
      title: "Resource Name",
      description:
        'Display name of the resource at the time of the change. "[HIDDEN]" when you may not read the resource itself.',
      required: false,
      type: TableColumnType.Text,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
      },
    });

    /*
     * The top-level resource a change belongs to. A top-level resource's rows
     * point at themselves; a child's rows point at its parent (an SLO burn
     * rate rule's at its SLO), which is what lets a resource's audit page list
     * its children's history with one filter. See
     * EnableAuditLogOn.rootResource. Nullable: rows written before these
     * columns existed are backfilled by the BackfillAuditLogRootResource data
     * migration.
     */
    const rootResourceTypeColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "rootResourceType",
        codec: { codec: "ZSTD", level: 1 },
        title: "Root Resource Type",
        description:
          "Type of the top-level resource this change belongs to. The same as Resource Type for a top-level resource, and the parent's type for a child resource (e.g. Service Level Objective for an SLO Burn Rate Rule).",
        required: false,
        type: TableColumnType.Text,
        accessControl: {
          read: [
            Permission.ProjectOwner,
            Permission.ProjectAdmin,
            Permission.SettingsAdmin,
            Permission.ReadAuditLog,
          ],
          create: [],
          update: [],
        },
      });

    const rootResourceIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn(
      {
        key: "rootResourceId",
        codec: { codec: "ZSTD", level: 1 },
        title: "Root Resource ID",
        description:
          "ID of the top-level resource this change belongs to. The same as Resource ID for a top-level resource, and the parent's ID for a child resource.",
        required: false,
        type: TableColumnType.ObjectID,
        /*
         * A resource's audit page filters on this column. It cannot join the
         * sort key (an existing MergeTree's ORDER BY is fixed), so a bloom
         * filter lets ClickHouse skip the granules of the project's range that
         * cannot hold the id.
         */
        skipIndex: {
          name: "idx_root_resource_id",
          type: SkipIndexType.BloomFilter,
          params: [0.01],
          granularity: 1,
        },
        accessControl: {
          read: [
            Permission.ProjectOwner,
            Permission.ProjectAdmin,
            Permission.SettingsAdmin,
            Permission.ReadAuditLog,
          ],
          create: [],
          update: [],
        },
      },
    );

    const actionColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "action",
      codec: { codec: "ZSTD", level: 1 },
      title: "Action",
      description:
        "The action performed: Create, Update, Delete, or Download (a packet capture file was downloaded); for a person's session, SignIn, SignOut, SessionTimeout or SessionRevoked.",
      required: true,
      type: TableColumnType.Text,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
      },
    });

    const userIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "userId",
      codec: { codec: "ZSTD", level: 1 },
      title: "User ID",
      description: "ID of the user who performed the action, if any.",
      required: false,
      type: TableColumnType.ObjectID,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
      },
    });

    const userNameColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "userName",
      codec: { codec: "ZSTD", level: 1 },
      title: "User Name",
      description: "Display name of the user at the time of the action.",
      required: false,
      type: TableColumnType.Text,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
      },
    });

    const userEmailColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "userEmail",
      codec: { codec: "ZSTD", level: 1 },
      title: "User Email",
      description: "Email of the user at the time of the action.",
      required: false,
      type: TableColumnType.Text,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
      },
    });

    const userTypeColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "userType",
      title: "User Type",
      description:
        "Type of actor: User, API, Automation, MasterAdmin, or System.",
      required: false,
      type: TableColumnType.Text,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
      },
    });

    const apiKeyIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "apiKeyId",
      codec: { codec: "ZSTD", level: 1 },
      title: "API Key ID",
      description:
        "ID of the API key used for this action, if performed via API.",
      required: false,
      type: TableColumnType.ObjectID,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
      },
    });

    const apiKeyNameColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "apiKeyName",
      codec: { codec: "ZSTD", level: 1 },
      title: "API Key Name",
      description: "Display name of the API key at the time of the action.",
      required: false,
      type: TableColumnType.Text,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
      },
    });

    /*
     * Set when the change was made by an MCP client a member connected by
     * signing in with OAuth. The actor columns above still name the member -
     * the client acts as them, with their permissions - and these two say
     * that it was the client, and which one, rather than the member at the
     * dashboard. The grant id is the row to revoke if the change was not
     * wanted (Settings -> MCP Server).
     */
    const mcpOAuthGrantIdColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "mcpOAuthGrantId",
        codec: { codec: "ZSTD", level: 1 },
        title: "MCP Client Authorization ID",
        description:
          "ID of the MCP client authorization this action was performed through, if it was performed by a connected MCP client.",
        required: false,
        type: TableColumnType.ObjectID,
        accessControl: {
          read: [
            Permission.ProjectOwner,
            Permission.ProjectAdmin,
            Permission.SettingsAdmin,
            Permission.ReadAuditLog,
          ],
          create: [],
          update: [],
        },
      });

    const mcpClientNameColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "mcpClientName",
      codec: { codec: "ZSTD", level: 1 },
      title: "MCP Client Name",
      description:
        "Name of the connected MCP client that performed this action on the user's behalf, at the time of the action.",
      required: false,
      type: TableColumnType.Text,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
      },
    });

    /*
     * Set when the change was made by a step of one of the project's
     * workflows (UserType.Workflow). A workflow is no person, so no user is
     * named: these two name the workflow instead - which one, and what it was
     * called at the time. Nullable: rows written before these columns existed
     * read NULL, which is true of them (AddAuditLogWorkflowColumns).
     */
    const workflowIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "workflowId",
      codec: { codec: "ZSTD", level: 1 },
      title: "Workflow ID",
      description:
        "ID of the workflow whose step performed this action, if a workflow performed it.",
      required: false,
      type: TableColumnType.ObjectID,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
      },
    });

    const workflowNameColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "workflowName",
      codec: { codec: "ZSTD", level: 1 },
      title: "Workflow Name",
      description:
        "Name of the workflow whose step performed this action, at the time of the action.",
      required: false,
      type: TableColumnType.Text,
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
      },
    });

    /*
     * What the workflow whose step made the change ran as, and with whose
     * permissions (#9766): Default, ProjectOwner or CustomRole - the role by
     * its name at the time - and, for the last two, its giver: the person or
     * the project API key that gave them, by id and by name at the time. Set
     * only on a workflow's entries (beside workflowId); nullable, so the
     * rows written before these columns existed read NULL, which says
     * nothing either way (AddAuditLogWorkflowRunAsColumns).
     *
     * The giver's columns are named for the giver, as userId and apiKeyId
     * are for whoever made the change. No analytics model names a column
     * "<act> by user": the rule that closes such a column to every write is
     * the database models' own (UserAttributionColumns). They were
     * workflowRunAsGivenBy{UserId,ApiKeyId,Name} at first, and what an
     * install recorded under those names is copied into these
     * (CopyAuditLogWorkflowRunAsGiverColumns).
     */
    const auditLogReaders: Array<Permission> = [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.SettingsAdmin,
      Permission.ReadAuditLog,
    ];

    const workflowRunAsColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "workflowRunAs",
      codec: { codec: "ZSTD", level: 1 },
      title: "Workflow Ran As",
      description:
        "What the workflow whose step performed this action ran as: Default, ProjectOwner or CustomRole. Empty unless a workflow performed it.",
      required: false,
      type: TableColumnType.Text,
      accessControl: {
        read: [...auditLogReaders],
        create: [],
        update: [],
      },
    });

    const workflowRunAsCustomRoleNameColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "workflowRunAsCustomRoleName",
        codec: { codec: "ZSTD", level: 1 },
        title: "Workflow Ran As Custom Role",
        description:
          "Name of the custom role the workflow ran as, at the time of the action. Empty unless it ran as a custom role.",
        required: false,
        type: TableColumnType.Text,
        accessControl: {
          read: [...auditLogReaders],
          create: [],
          update: [],
        },
      });

    const workflowRunAsGiverUserIdColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "workflowRunAsGiverUserId",
        codec: { codec: "ZSTD", level: 1 },
        title: "Workflow Permissions Given by User ID",
        description:
          "ID of the person whose permissions the workflow ran with, when it ran as Project Owner or a custom role and a person gave them.",
        required: false,
        type: TableColumnType.ObjectID,
        accessControl: {
          read: [...auditLogReaders],
          create: [],
          update: [],
        },
      });

    const workflowRunAsGiverApiKeyIdColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "workflowRunAsGiverApiKeyId",
        codec: { codec: "ZSTD", level: 1 },
        title: "Workflow Permissions Given by API Key ID",
        description:
          "ID of the project API key whose permissions the workflow ran with, when it ran as Project Owner or a custom role and a key gave them.",
        required: false,
        type: TableColumnType.ObjectID,
        accessControl: {
          read: [...auditLogReaders],
          create: [],
          update: [],
        },
      });

    const workflowRunAsGiverNameColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "workflowRunAsGiverName",
        codec: { codec: "ZSTD", level: 1 },
        title: "Workflow Permissions Given By",
        description:
          "Name of the person or API key whose permissions the workflow ran with, at the time of the action. Empty when it ran with the default permissions.",
        required: false,
        type: TableColumnType.Text,
        accessControl: {
          read: [...auditLogReaders],
          create: [],
          update: [],
        },
      });

    const changesColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "changes",
      title: "Changes",
      description:
        'Field-level changes for Update actions, or full snapshot for Create/Delete. Redacted fields are omitted. A field you may not read on the resource itself is still named, with "[HIDDEN]" in place of its values and valueHidden set to true.',
      required: true,
      defaultValue: [],
      type: TableColumnType.JSONArray,
      codec: { codec: "ZSTD", level: 3 },
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
      },
    });

    const retentionDateColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "retentionDate",
      codec: [{ codec: "DoubleDelta" }, { codec: "ZSTD", level: 1 }],
      title: "Retention Date",
      description:
        "Date after which this row is eligible for TTL deletion, computed at ingest time as createdAt plus the project's audit log retention: from 7 to 180 days, 7 when it has none.",
      required: true,
      type: TableColumnType.Date,
      defaultValue: undefined,
    });

    super({
      tableName: AnalyticsTableName.AuditLog,
      tableEngine: AnalyticsTableEngine.MergeTree,
      singularName: "Audit Log",
      pluralName: "Audit Logs",
      accessControl: {
        read: [
          Permission.ProjectOwner,
          Permission.ProjectAdmin,
          Permission.SettingsAdmin,
          Permission.ReadAuditLog,
        ],
        create: [],
        update: [],
        delete: [],
      },
      tableBillingAccessControl: {
        create: PlanType.Enterprise,
        read: PlanType.Enterprise,
        update: PlanType.Enterprise,
        delete: PlanType.Enterprise,
      },
      crudApiPath: new Route("/audit-log"),
      enableDocumentation: true,
      tableDescription:
        "Immutable audit-trail records of actions taken within your project.",
      tableColumns: [
        projectIdColumn,
        resourceTypeColumn,
        resourceIdColumn,
        resourceNameColumn,
        rootResourceTypeColumn,
        rootResourceIdColumn,
        actionColumn,
        userIdColumn,
        userNameColumn,
        userEmailColumn,
        userTypeColumn,
        apiKeyIdColumn,
        apiKeyNameColumn,
        mcpOAuthGrantIdColumn,
        mcpClientNameColumn,
        workflowIdColumn,
        workflowNameColumn,
        workflowRunAsColumn,
        workflowRunAsCustomRoleNameColumn,
        workflowRunAsGiverUserIdColumn,
        workflowRunAsGiverApiKeyIdColumn,
        workflowRunAsGiverNameColumn,
        changesColumn,
        retentionDateColumn,
      ],
      projections: [],
      sortKeys: ["projectId", "createdAt", "resourceType", "resourceId"],
      primaryKeys: ["projectId", "createdAt"],
      partitionKey: "toYYYYMM(createdAt)",
      // Shard by the audited resource so its history co-locates; spreads across shards.
      shardingKey: "cityHash64(projectId, resourceId)",
      /*
       * No ttl_only_drop_parts (#12222). A month's partition holds every
       * project's entries, each kept for its project's retention (7 to 180
       * days, AuditLogRetention), and merges into a few parts that span the
       * month; with the setting a part goes only once its longest-kept entry
       * expires, so a 7-day entry stayed on disk for the rest of its month
       * plus 180 days. Rounded up to the midnight after retentionDate
       * (RetentionTtl), the entries of one day and retention expire together,
       * in one merge a day while the month's entries expire. The partition
       * key cannot change in place (UnpinMonthPartitionsFromLongestRetention).
       */
      tableSettings: "non_replicated_deduplication_window = 10000",
      ttlExpression: RETENTION_TTL_ROUNDED_UP_TO_DAY,
      /*
       * `createdAt` already participates in the AuditLog sort key
       * (position 2 after `projectId`), so the legacy `createdAt
       * DESC` default was already efficient here. Set it explicitly
       * so the choice is intentional rather than inherited from the
       * base class.
       */
      defaultSortColumn: "createdAt",
    });
  }

  public get projectId(): ObjectID | undefined {
    return this.getColumnValue("projectId") as ObjectID | undefined;
  }
  public set projectId(v: ObjectID | undefined) {
    this.setColumnValue("projectId", v);
  }

  public get resourceType(): string | undefined {
    return this.getColumnValue("resourceType") as string | undefined;
  }
  public set resourceType(v: string | undefined) {
    this.setColumnValue("resourceType", v);
  }

  public get resourceId(): ObjectID | undefined {
    return this.getColumnValue("resourceId") as ObjectID | undefined;
  }
  public set resourceId(v: ObjectID | undefined) {
    this.setColumnValue("resourceId", v);
  }

  public get resourceName(): string | undefined {
    return this.getColumnValue("resourceName") as string | undefined;
  }
  public set resourceName(v: string | undefined) {
    this.setColumnValue("resourceName", v);
  }

  public get rootResourceType(): string | undefined {
    return this.getColumnValue("rootResourceType") as string | undefined;
  }
  public set rootResourceType(v: string | undefined) {
    this.setColumnValue("rootResourceType", v);
  }

  public get rootResourceId(): ObjectID | undefined {
    return this.getColumnValue("rootResourceId") as ObjectID | undefined;
  }
  public set rootResourceId(v: ObjectID | undefined) {
    this.setColumnValue("rootResourceId", v);
  }

  public get action(): string | undefined {
    return this.getColumnValue("action") as string | undefined;
  }
  public set action(v: string | undefined) {
    this.setColumnValue("action", v);
  }

  public get userId(): ObjectID | undefined {
    return this.getColumnValue("userId") as ObjectID | undefined;
  }
  public set userId(v: ObjectID | undefined) {
    this.setColumnValue("userId", v);
  }

  public get userName(): string | undefined {
    return this.getColumnValue("userName") as string | undefined;
  }
  public set userName(v: string | undefined) {
    this.setColumnValue("userName", v);
  }

  public get userEmail(): string | undefined {
    return this.getColumnValue("userEmail") as string | undefined;
  }
  public set userEmail(v: string | undefined) {
    this.setColumnValue("userEmail", v);
  }

  public get userType(): string | undefined {
    return this.getColumnValue("userType") as string | undefined;
  }
  public set userType(v: string | undefined) {
    this.setColumnValue("userType", v);
  }

  public get apiKeyId(): ObjectID | undefined {
    return this.getColumnValue("apiKeyId") as ObjectID | undefined;
  }
  public set apiKeyId(v: ObjectID | undefined) {
    this.setColumnValue("apiKeyId", v);
  }

  public get apiKeyName(): string | undefined {
    return this.getColumnValue("apiKeyName") as string | undefined;
  }
  public set apiKeyName(v: string | undefined) {
    this.setColumnValue("apiKeyName", v);
  }

  public get mcpOAuthGrantId(): ObjectID | undefined {
    return this.getColumnValue("mcpOAuthGrantId") as ObjectID | undefined;
  }
  public set mcpOAuthGrantId(v: ObjectID | undefined) {
    this.setColumnValue("mcpOAuthGrantId", v);
  }

  public get mcpClientName(): string | undefined {
    return this.getColumnValue("mcpClientName") as string | undefined;
  }
  public set mcpClientName(v: string | undefined) {
    this.setColumnValue("mcpClientName", v);
  }

  public get workflowId(): ObjectID | undefined {
    return this.getColumnValue("workflowId") as ObjectID | undefined;
  }
  public set workflowId(v: ObjectID | undefined) {
    this.setColumnValue("workflowId", v);
  }

  public get workflowName(): string | undefined {
    return this.getColumnValue("workflowName") as string | undefined;
  }
  public set workflowName(v: string | undefined) {
    this.setColumnValue("workflowName", v);
  }

  public get workflowRunAs(): string | undefined {
    return this.getColumnValue("workflowRunAs") as string | undefined;
  }
  public set workflowRunAs(v: string | undefined) {
    this.setColumnValue("workflowRunAs", v);
  }

  public get workflowRunAsCustomRoleName(): string | undefined {
    return this.getColumnValue("workflowRunAsCustomRoleName") as
      | string
      | undefined;
  }
  public set workflowRunAsCustomRoleName(v: string | undefined) {
    this.setColumnValue("workflowRunAsCustomRoleName", v);
  }

  public get workflowRunAsGiverUserId(): ObjectID | undefined {
    return this.getColumnValue("workflowRunAsGiverUserId") as
      | ObjectID
      | undefined;
  }
  public set workflowRunAsGiverUserId(v: ObjectID | undefined) {
    this.setColumnValue("workflowRunAsGiverUserId", v);
  }

  public get workflowRunAsGiverApiKeyId(): ObjectID | undefined {
    return this.getColumnValue("workflowRunAsGiverApiKeyId") as
      | ObjectID
      | undefined;
  }
  public set workflowRunAsGiverApiKeyId(v: ObjectID | undefined) {
    this.setColumnValue("workflowRunAsGiverApiKeyId", v);
  }

  public get workflowRunAsGiverName(): string | undefined {
    return this.getColumnValue("workflowRunAsGiverName") as string | undefined;
  }
  public set workflowRunAsGiverName(v: string | undefined) {
    this.setColumnValue("workflowRunAsGiverName", v);
  }

  public get changes(): JSONArray | undefined {
    return this.getColumnValue("changes") as JSONArray | undefined;
  }
  public set changes(v: JSONArray | undefined) {
    this.setColumnValue("changes", v);
  }

  public get retentionDate(): Date | undefined {
    return this.getColumnValue("retentionDate") as Date | undefined;
  }
  public set retentionDate(v: Date | undefined) {
    this.setColumnValue("retentionDate", v);
  }
}
