/*
 * Must stay the first import: the Dashboard's client builds its API URL from
 * HOST when UI/Config loads (ScopedRoleLocksPostgres says why).
 */
import "../../UI/Utils/API/DashboardHost";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import AuditLogService from "../../../Server/Services/AuditLogService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import AlertEpisodeMemberService from "../../../Server/Services/AlertEpisodeMemberService";
import IncidentAlertService from "../../../Server/Services/IncidentAlertService";
import IncidentEpisodeMemberService from "../../../Server/Services/IncidentEpisodeMemberService";
import IncidentPostmortemActionItemService from "../../../Server/Services/IncidentPostmortemActionItemService";
import MonitorGroupResourceService from "../../../Server/Services/MonitorGroupResourceService";
import MonitorProbeService from "../../../Server/Services/MonitorProbeService";
import MonitorTestService from "../../../Server/Services/MonitorTestService";
import OnCallDutyPolicyEscalationRuleScheduleService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleScheduleService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyExecutionLogTimelineService from "../../../Server/Services/OnCallDutyPolicyExecutionLogTimelineService";
import StatusPageAnnouncementService from "../../../Server/Services/StatusPageAnnouncementService";
import StatusPageAnnouncementTemplateService from "../../../Server/Services/StatusPageAnnouncementTemplateService";
import StatusPageResourceService from "../../../Server/Services/StatusPageResourceService";
import UserOnCallLogService from "../../../Server/Services/UserOnCallLogService";
import UserOnCallLogTimelineService from "../../../Server/Services/UserOnCallLogTimelineService";
import QueryUtil from "../../../Server/Types/Database/QueryUtil";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Entities from "../../../Models/DatabaseModels/Index";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import Dictionary from "../../../Types/Dictionary";
import { LabelVerdict } from "../../../Types/LabelAccess/LabelAccess";
import RecordParts, {
  OTHER_LABELLED_RECORDS_OF_PARTS,
  PARTS_NAMING_OTHER_LABELLED_RECORDS,
} from "../../../Types/LabelAccess/RecordParts";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import { PermissionHelper } from "../../../Types/PermissionHelper";
import UserType from "../../../Types/UserType";
import { getReadableOtherRecordRelations } from "../../../UI/Utils/PartRowLabels";
import PermissionGate, { ModelAction } from "../../../UI/Utils/PermissionGate";
import PermissionUtil from "../../../UI/Utils/Permission";
import { PartRowLock } from "../../../UI/Utils/RecordAccessScope";
import RecordLocks, { ModelPartLock } from "../../../UI/Utils/RecordLocks";
import { keepProjectPermissionsInTab } from "../../Helpers/TabProjectPermissions";
import { getJestSpyOn } from "../../Spy";
import { ON_HIGHEST_PLAN } from "../TestingUtils/RequestPlan";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource } from "typeorm";

/*
 * THE DASHBOARD LOCKS EVERY ROW OF A PART THAT NAMES TWO LABELLED RECORDS AS
 * THE SERVER DECIDES IT, ON A MIGRATED POSTGRES (#11510).
 *
 * A record's part - a monitor's probe, a status page's resource, an
 * incident's alert, a policy's on-call log - names a second labelled record
 * besides the one its page is open on. The server lets a grant limited to
 * labels reach such a row through either record, and a block with labels
 * take it away through either (ReadPermission.getGrantedLabelsCondition).
 * The Dashboard locked these rows by the page record's labels' blocks and
 * owners only - a lower bound. Now a list of the part reads the other
 * records' labels and weighs each row by both (RecordLocks.getPartLock's
 * weighRow), so for every part of Types/LabelAccess/RecordParts
 * .OTHER_LABELLED_RECORDS_OF_PARTS:
 *
 *   - for a reader limited to a label, and one blocked on it, and a label
 *     on the page's record, on the other record, or on neither: the
 *     Dashboard locks a row's change and delete exactly where the server's
 *     own check of it (findOneUpdatableById, findOneDeletableById) refuses
 *     it, with the props the server builds from the same rows;
 *   - the one part whose rows name a record by an id no relation follows
 *     (an on-call execution log's workflow) stays a lower bound: the
 *     Dashboard never locks what the server allows.
 *
 * Every row is written by column type into copies of the migrated tables,
 * in a uniquely named schema that is dropped afterwards. Opt in with
 * RUN_POSTGRES_PART_ROW_LOCKS_TESTS=true, e.g.
 *
 *   RUN_POSTGRES_PART_ROW_LOCKS_TESTS=true \
 *   PART_ROW_LOCKS_TEST_DATABASE_HOST=127.0.0.1 \
 *   PART_ROW_LOCKS_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/API/PartRowLocksEveryPartPostgres.test.ts
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_PART_ROW_LOCKS_TESTS"] === "true"
    ? describe
    : describe.skip;

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

jest.mock("../../../Server/Infrastructure/Postgres/DataSourceOptions", () => {
  return {};
});

jest.mock("isolated-vm", () => {
  return {};
});

jest.setTimeout(20 * 60 * 1000);

type ModelType = { new (): BaseModel };

// Each part's own service: its reads' hooks are the server's answer too.
const PART_SERVICES: Record<string, DatabaseService<BaseModel>> = {
  AlertEpisodeMember:
    AlertEpisodeMemberService as unknown as DatabaseService<BaseModel>,
  IncidentAlert: IncidentAlertService as unknown as DatabaseService<BaseModel>,
  IncidentEpisodeMember:
    IncidentEpisodeMemberService as unknown as DatabaseService<BaseModel>,
  IncidentPostmortemActionItem:
    IncidentPostmortemActionItemService as unknown as DatabaseService<BaseModel>,
  MonitorGroupResource:
    MonitorGroupResourceService as unknown as DatabaseService<BaseModel>,
  MonitorProbe: MonitorProbeService as unknown as DatabaseService<BaseModel>,
  MonitorTest: MonitorTestService as unknown as DatabaseService<BaseModel>,
  OnCallDutyPolicyEscalationRuleSchedule:
    OnCallDutyPolicyEscalationRuleScheduleService as unknown as DatabaseService<BaseModel>,
  OnCallDutyPolicyExecutionLog:
    OnCallDutyPolicyExecutionLogService as unknown as DatabaseService<BaseModel>,
  OnCallDutyPolicyExecutionLogTimeline:
    OnCallDutyPolicyExecutionLogTimelineService as unknown as DatabaseService<BaseModel>,
  StatusPageAnnouncement:
    StatusPageAnnouncementService as unknown as DatabaseService<BaseModel>,
  StatusPageAnnouncementTemplate:
    StatusPageAnnouncementTemplateService as unknown as DatabaseService<BaseModel>,
  StatusPageResource:
    StatusPageResourceService as unknown as DatabaseService<BaseModel>,
  UserOnCallLog: UserOnCallLogService as unknown as DatabaseService<BaseModel>,
  UserOnCallLogTimeline:
    UserOnCallLogTimelineService as unknown as DatabaseService<BaseModel>,
};

const MODELS: Array<ModelType> = Entities as Array<ModelType>;

const modelNamed: (tableName: string) => ModelType = (
  tableName: string,
): ModelType => {
  return MODELS.find((modelType: ModelType): boolean => {
    return new modelType().tableName === tableName;
  })!;
};

// Where a label sits in a case: on the page's record, on the other record, or on neither.
type LabelPlace = "record" | "other" | "neither";

const PLACES: Array<LabelPlace> = ["record", "other", "neither"];

// A part, the record its page is open on, and the other record a row names.
interface PartCase {
  part: ModelType;
  record: ModelType;
  // The part's column naming the record; empty for a part on a list of records.
  recordKey: string;
  isList: boolean;
  // The relation naming the other record, and its key column (none for a list).
  otherRelation: string;
  otherKey: string;
  other: ModelType;
  // Whether a list of the part weighs its rows by both records (the parts listed).
  isWeighedByRow: boolean;
}

const getPartCase: (tableName: string) => PartCase = (
  tableName: string,
): PartCase => {
  const part: ModelType = modelNamed(tableName);
  const model: BaseModel = new part();
  const recordColumn: TableColumnMetadata = model.getTableColumnMetadata(
    model.canAccessIfCanReadOn as string,
  );
  const isList: boolean = recordColumn.type === TableColumnType.EntityArray;
  const listed: ReadonlyArray<string> | undefined =
    OTHER_LABELLED_RECORDS_OF_PARTS[tableName];

  // The other record: the first relation listed, or for the part left out its first other key's.
  let otherRelation: string = listed
    ? listed[0]!
    : model.getTableColumns().columns.find((column: string): boolean => {
        const metadata: TableColumnMetadata | undefined =
          model.getTableColumnMetadata(column);

        return Boolean(
          metadata &&
            metadata.type === TableColumnType.Entity &&
            metadata.manyToOneRelationColumn &&
            metadata.manyToOneRelationColumn !==
              recordColumn.manyToOneRelationColumn &&
            typeof metadata.modelType === "function" &&
            new (metadata.modelType as ModelType)().getAccessControlColumn(),
        );
      })!;

  if (isList) {
    otherRelation = model.canAccessIfCanReadOn as string;
  }

  const otherColumn: TableColumnMetadata =
    model.getTableColumnMetadata(otherRelation);

  return {
    part: part,
    record: recordColumn.modelType as ModelType,
    recordKey: isList ? "" : (recordColumn.manyToOneRelationColumn as string),
    isList: isList,
    otherRelation: otherRelation,
    otherKey: isList ? "" : (otherColumn.manyToOneRelationColumn as string),
    other: otherColumn.modelType as ModelType,
    isWeighedByRow: Boolean(listed),
  };
};

const CASES: Array<PartCase> =
  PARTS_NAMING_OTHER_LABELLED_RECORDS.map(getPartCase);

/*
 * A permission of `permissions` a role can hold limited to labels - the
 * part's own, never a role no scope narrows - or null for none.
 */
const getScopedPermission: (
  permissions: Array<Permission>,
) => Permission | null = (
  permissions: Array<Permission>,
): Permission | null => {
  return (
    permissions.find((permission: Permission): boolean => {
      return (
        PermissionHelper.isScopeApplicable(permission) &&
        permission !== Permission.ProjectOwner &&
        permission !== Permission.ProjectAdmin
      );
    }) || null
  );
};

describePostgres(
  "every part naming two labelled records is locked as the server decides, on Postgres",
  () => {
    const schema: string = `part_rows_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;

    let database: DataSource;

    const projectId: ObjectID = ObjectID.generate();
    const readerId: ObjectID = ObjectID.generate();
    const teamId: ObjectID = ObjectID.generate();
    const labelId: ObjectID = ObjectID.generate();

    // The columns each table needs a value in, by name: their types.
    const requiredColumns: Map<string, Dictionary<string>> = new Map<
      string,
      Dictionary<string>
    >();
    const createdTables: Set<string> = new Set<string>();
    let textsWritten: number = 0;

    const createTable: (table: string) => Promise<void> = async (
      table: string,
    ): Promise<void> => {
      if (createdTables.has(table)) {
        return;
      }

      createdTables.add(table);

      await database.query(
        `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
      );

      const rows: Array<{
        column_name: string;
        data_type: string;
        character_maximum_length: number | null;
      }> = await database.query(
        `SELECT column_name, data_type, character_maximum_length FROM information_schema.columns WHERE table_schema = 'public' AND table_name = $1 AND is_nullable = 'NO' AND column_default IS NULL`,
        [table],
      );

      const required: Dictionary<string> = {};

      for (const row of rows) {
        required[row.column_name] = row.character_maximum_length
          ? `${row.data_type}:${row.character_maximum_length}`
          : row.data_type;
      }

      requiredColumns.set(table, required);
    };

    // A value of `type` for a column a row must fill.
    const valueOf: (type: string) => unknown = (type: string): unknown => {
      if (type === "uuid") {
        return ObjectID.generate().toString();
      }

      if (type === "boolean") {
        return false;
      }

      if (
        [
          "integer",
          "bigint",
          "smallint",
          "numeric",
          "double precision",
          "real",
        ].includes(type)
      ) {
        return 0;
      }

      if (type.startsWith("timestamp") || type === "date") {
        return new Date();
      }

      if (type === "jsonb" || type === "json") {
        return JSON.stringify({});
      }

      if (type === "ARRAY") {
        return "{}";
      }

      // Text of its own, as long as the column holds: a unique index (a slug) takes any one once.
      textsWritten++;

      const text: string = `x${textsWritten}-${ObjectID.generate().toString()}`;
      const maxLength: number = Number(type.split(":")[1] || "0");

      return maxLength > 0 ? text.slice(0, maxLength) : text;
    };

    // Inserts a row, every required column the row does not name filled by its type.
    const insert: (
      table: string,
      row: Dictionary<unknown>,
    ) => Promise<void> = async (
      table: string,
      row: Dictionary<unknown>,
    ): Promise<void> => {
      await createTable(table);

      const values: Dictionary<unknown> = { ...row };

      for (const [column, type] of Object.entries(
        requiredColumns.get(table) || {},
      )) {
        if (values[column] === undefined) {
          values[column] = valueOf(type);
        }
      }

      const columns: Array<string> = Object.keys(values);

      await database.query(
        `INSERT INTO "${schema}"."${table}" (${columns
          .map((column: string): string => {
            return `"${column}"`;
          })
          .join(", ")}) VALUES (${columns
          .map((_column: string, index: number): string => {
            return `$${index + 1}`;
          })
          .join(", ")})`,
        columns.map((column: string): unknown => {
          const value: unknown = values[column];
          return value instanceof ObjectID ? value.toString() : value;
        }),
      );
    };

    // The join table a model's labels are kept in, and its columns.
    const labelsTableOf: (modelType: ModelType) => {
      joinTableName: string;
      ownerColumnName: string;
      relationColumnName: string;
    } = (modelType: ModelType) => {
      return QueryUtil.getManyToManyRelationMetadata(
        modelType,
        new modelType().getAccessControlColumn() as string,
      )!;
    };

    // A labelled record of `modelType`, carrying the label or not.
    const labelledRecord: (
      modelType: ModelType,
      isLabelled: boolean,
    ) => Promise<ObjectID> = async (
      modelType: ModelType,
      isLabelled: boolean,
    ): Promise<ObjectID> => {
      const id: ObjectID = ObjectID.generate();

      await insert(new modelType().tableName as string, {
        _id: id,
        projectId: projectId,
      });

      const labels: {
        joinTableName: string;
        ownerColumnName: string;
        relationColumnName: string;
      } = labelsTableOf(modelType);

      await createTable(labels.joinTableName);

      if (isLabelled) {
        await database.query(
          `INSERT INTO "${schema}"."${labels.joinTableName}" ("${labels.ownerColumnName}", "${labels.relationColumnName}") VALUES ($1, $2)`,
          [id.toString(), labelId.toString()],
        );
      }

      return id;
    };

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host: process.env["PART_ROW_LOCKS_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["PART_ROW_LOCKS_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["PART_ROW_LOCKS_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        synchronize: false,
        extra: { options: `-c search_path=${schema},public` },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      getJestSpyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      getJestSpyOn(PostgresAppInstance, "getDataSource").mockReturnValue(
        database,
      );
      getJestSpyOn(GlobalCache, "getJSONObject").mockResolvedValue(
        null as never,
      );
      getJestSpyOn(GlobalCache, "setJSON").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(AuditLogService, "recordUpdate").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(AuditLogService, "recordDelete").mockResolvedValue(
        undefined as never,
      );

      for (const table of ["User", "Project", "Team", "TeamMember", "Label"]) {
        await createTable(table);
      }

      await insert("Project", {
        _id: projectId,
        name: "Acme",
        slug: projectId.toString(),
      });
      await insert("User", {
        _id: readerId,
        name: "Ana Lima",
        email: `${readerId.toString()}@example.com`,
        slug: readerId.toString(),
      });
      await insert("Team", {
        _id: teamId,
        projectId: projectId,
        name: "Support",
        slug: teamId.toString(),
      });
      await insert("Label", {
        _id: labelId,
        projectId: projectId,
        name: "Production",
        slug: labelId.toString(),
        color: "#000000",
      });
    });

    afterAll(async () => {
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(() => {
      window.localStorage.clear();
      window.sessionStorage.clear();
      PermissionGate.clearPermissionPropsCache();
    });

    // The reader's rows: the props the server checks with, and the Dashboard's snapshot.
    const readerWith: (
      rows: Array<UserPermission>,
    ) => DatabaseCommonInteractionProps = (
      rows: Array<UserPermission>,
    ): DatabaseCommonInteractionProps => {
      const projectRows: Array<UserPermission> = [
        {
          _type: "UserPermission",
          permission: Permission.ProjectUser,
          labelIds: [],
          isBlockPermission: false,
          teamId: teamId,
        } as UserPermission,
        ...rows,
      ];

      PermissionUtil.setGlobalPermissions({
        _type: "UserGlobalAccessPermission",
        globalPermissions: [
          Permission.Public,
          Permission.User,
          Permission.CurrentUser,
        ],
        projectIds: [projectId],
      });
      keepProjectPermissionsInTab({
        _type: "UserTenantAccessPermission",
        projectId: projectId,
        permissions: projectRows,
      });
      PermissionGate.clearPermissionPropsCache();

      return {
        userId: readerId,
        userType: UserType.User,
        tenantId: projectId,
        userTeamIds: [teamId],
        userGlobalAccessPermission: {
          _type: "UserGlobalAccessPermission",
          projectIds: [projectId],
          globalPermissions: [Permission.Public, Permission.User],
        },
        userTenantAccessPermission: {
          [projectId.toString()]: {
            _type: "UserTenantAccessPermission",
            projectId: projectId,
            permissions: projectRows,
          },
        },
        ...ON_HIGHEST_PLAN,
      } as DatabaseCommonInteractionProps;
    };

    const allow: (
      permission: Permission,
      labelIds?: Array<ObjectID>,
    ) => UserPermission = (
      permission: Permission,
      labelIds?: Array<ObjectID>,
    ): UserPermission => {
      return {
        _type: "UserPermission",
        permission: permission,
        labelIds: labelIds || [],
        isBlockPermission: false,
        scope: labelIds ? PermissionScope.Labels : PermissionScope.All,
        teamId: teamId,
      } as UserPermission;
    };

    const block: (permission: Permission) => UserPermission = (
      permission: Permission,
    ): UserPermission => {
      return {
        _type: "UserPermission",
        permission: permission,
        labelIds: [labelId],
        isBlockPermission: true,
        teamId: teamId,
      } as UserPermission;
    };

    // The part's service: its own, by name, or one of the model alone.
    const serviceOf: (part: ModelType) => DatabaseService<BaseModel> = (
      part: ModelType,
    ): DatabaseService<BaseModel> => {
      return (
        PART_SERVICES[new part().tableName as string] ||
        new DatabaseService<BaseModel>(part)
      );
    };

    // Whether the server's own check of a change or a delete of the row finds it.
    const serverAllows: (data: {
      part: ModelType;
      rowId: ObjectID;
      action: ModelAction.Update | ModelAction.Delete;
      props: DatabaseCommonInteractionProps;
    }) => Promise<boolean> = async (data: {
      part: ModelType;
      rowId: ObjectID;
      action: ModelAction.Update | ModelAction.Delete;
      props: DatabaseCommonInteractionProps;
    }): Promise<boolean> => {
      const service: DatabaseService<BaseModel> = serviceOf(data.part);
      const asked: {
        id: ObjectID;
        select: Dictionary<boolean>;
        props: DatabaseCommonInteractionProps;
      } = { id: data.rowId, select: { _id: true }, props: data.props };

      try {
        return Boolean(
          data.action === ModelAction.Update
            ? await service.findOneUpdatableById(asked as never)
            : await service.findOneDeletableById(asked as never),
        );
      } catch {
        return false;
      }
    };

    // What the Dashboard offers on the row: its own permissions, then its part's lock.
    const dashboardAllows: (data: {
      partCase: PartCase;
      action: ModelAction.Update | ModelAction.Delete;
      recordLabelIds: Array<string>;
      otherLabelIds: Array<string>;
    }) => boolean = (data: {
      partCase: PartCase;
      action: ModelAction.Update | ModelAction.Delete;
      recordLabelIds: Array<string>;
      otherLabelIds: Array<string>;
    }): boolean => {
      const part: BaseModel = new data.partCase.part();

      if (!PermissionGate.check(part, data.action).isAllowed) {
        return false;
      }

      const lock: ModelPartLock | null = RecordLocks.getPartLock(
        part,
        new data.partCase.record(),
      );

      if (!lock) {
        return true;
      }

      // As a list of the part decides it reads the other records' labels.
      const rowLock: PartRowLock | null =
        lock.otherRecordRelations && lock.labelIds.length > 0
          ? {
              relations: lock.otherRecordRelations,
              getRefusal: (): null => {
                return null;
              },
            }
          : null;
      const readsOthers: boolean = Boolean(
        rowLock && getReadableOtherRecordRelations(part, rowLock || undefined),
      );

      const verdict: LabelVerdict = readsOthers
        ? lock.weighRow(
            data.action,
            data.recordLabelIds,
            data.otherLabelIds,
            null,
          )
        : lock.weigh(data.action, data.recordLabelIds, null);

      return verdict.isAllowed;
    };

    // A row of the part naming the record and the other record, as `place` labels them.
    const partRow: (
      partCase: PartCase,
      place: LabelPlace,
    ) => Promise<{
      rowId: ObjectID;
      recordLabelIds: Array<string>;
      otherLabelIds: Array<string>;
    }> = async (
      partCase: PartCase,
      place: LabelPlace,
    ): Promise<{
      rowId: ObjectID;
      recordLabelIds: Array<string>;
      otherLabelIds: Array<string>;
    }> => {
      const recordId: ObjectID = await labelledRecord(
        partCase.record,
        place === "record",
      );
      const otherId: ObjectID = await labelledRecord(
        partCase.other,
        place === "other",
      );
      const rowId: ObjectID = ObjectID.generate();
      const partTable: string = new partCase.part().tableName as string;

      if (partCase.isList) {
        await insert(partTable, { _id: rowId, projectId: projectId });

        const links: {
          joinTableName: string;
          ownerColumnName: string;
          relationColumnName: string;
        } = QueryUtil.getManyToManyRelationMetadata(
          partCase.part,
          partCase.otherRelation,
        )!;

        await createTable(links.joinTableName);

        for (const parentId of [recordId, otherId]) {
          await database.query(
            `INSERT INTO "${schema}"."${links.joinTableName}" ("${links.ownerColumnName}", "${links.relationColumnName}") VALUES ($1, $2)`,
            [rowId.toString(), parentId.toString()],
          );
        }
      } else {
        await insert(partTable, {
          _id: rowId,
          projectId: projectId,
          [partCase.recordKey]: recordId,
          [partCase.otherKey]: otherId,
        });
      }

      const labelled: Array<string> = [labelId.toString().toLowerCase()];

      return {
        rowId: rowId,
        recordLabelIds: place === "record" ? labelled : [],
        // For a part on several records, every one of them: the page's too.
        otherLabelIds: partCase.isList
          ? place === "neither"
            ? []
            : labelled
          : place === "other"
            ? labelled
            : [],
      };
    };

    const compared: Array<string> = [];

    for (const partCase of CASES) {
      const partName: string = new partCase.part().tableName as string;

      test(`${partName}: a row's change and delete, by both records' labels`, async () => {
        const part: BaseModel = new partCase.part();
        const disagreements: Array<string> = [];

        for (const action of [ModelAction.Update, ModelAction.Delete] as Array<
          ModelAction.Update | ModelAction.Delete
        >) {
          const permissions: Array<Permission> =
            action === ModelAction.Update
              ? part.getUpdatePermissions()
              : part.getDeletePermissions();
          const scoped: Permission | null = getScopedPermission(permissions);

          // Nobody may do it, or no permission of it is one a label narrows.
          if (!scoped) {
            continue;
          }

          /*
           * A reader of the part's list: Viewer, and the read of the part
           * and of both records where Viewer's is not enough - a row the
           * Dashboard lists, which a write needs the read of.
           */
          const reads: Array<UserPermission> = [allow(Permission.Viewer)];

          for (const modelType of [
            partCase.part,
            partCase.record,
            partCase.other,
          ]) {
            const readPermissions: Array<Permission> =
              new modelType().getReadPermissions();

            if (!readPermissions.includes(Permission.Viewer)) {
              const read: Permission | null =
                getScopedPermission(readPermissions);

              if (read) {
                reads.push(allow(read));
              }
            }
          }

          const readers: Array<[string, Array<UserPermission>]> = [
            [
              `Viewer, and ${scoped} on Production`,
              [...reads, allow(scoped, [labelId])],
            ],
            [
              `Viewer and ${scoped}, ${scoped} blocked on Production`,
              [...reads, allow(scoped), block(scoped)],
            ],
          ];

          for (const [readerName, rows] of readers) {
            for (const place of PLACES) {
              const row: {
                rowId: ObjectID;
                recordLabelIds: Array<string>;
                otherLabelIds: Array<string>;
              } = await partRow(partCase, place);

              const props: DatabaseCommonInteractionProps = readerWith(rows);

              const server: boolean = await serverAllows({
                part: partCase.part,
                rowId: row.rowId,
                action: action,
                props: props,
              });
              const dashboard: boolean = dashboardAllows({
                partCase: partCase,
                action: action,
                recordLabelIds: row.recordLabelIds,
                otherLabelIds: row.otherLabelIds,
              });

              compared.push(`${partName} ${action} ${readerName} ${place}`);

              const isWrong: boolean = partCase.isWeighedByRow
                ? dashboard !== server
                : !dashboard && server;

              if (isWrong) {
                disagreements.push(
                  `${action} by ${readerName}, the label on ${place}: server ${server}, Dashboard ${dashboard}`,
                );
              }
            }
          }
        }

        expect(disagreements).toEqual([]);
      });
    }

    test("every part was compared, both ways round", () => {
      const parts: Set<string> = new Set<string>(
        compared.map((entry: string): string => {
          return entry.split(" ")[0]!;
        }),
      );

      expect(parts.size).toBeGreaterThanOrEqual(10);
      expect(compared.length).toBeGreaterThan(60);
      expect(
        RecordParts.getOtherRecordRelations(new (modelNamed("MonitorProbe"))()),
      ).toEqual(["probe"]);
    });
  },
);
