import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DataSecurityCheckSetting from "../../../Models/DatabaseModels/DataSecurityCheckSetting";
import DataSecurityComplianceSetting from "../../../Models/DatabaseModels/DataSecurityComplianceSetting";
import DataSecurityCustomDataType from "../../../Models/DatabaseModels/DataSecurityCustomDataType";
import DataSecurityFlow from "../../../Models/DatabaseModels/DataSecurityFlow";
import DataSecurityIssue from "../../../Models/DatabaseModels/DataSecurityIssue";
import DataSecurityIssueFeed from "../../../Models/DatabaseModels/DataSecurityIssueFeed";
import DataSecurityAiDecision from "../../../Models/DatabaseModels/DataSecurityAiDecision";
import DataSecurityAiProposal from "../../../Models/DatabaseModels/DataSecurityAiProposal";
import DataSecurityResidencyRule from "../../../Models/DatabaseModels/DataSecurityResidencyRule";
import DataSecurityScan from "../../../Models/DatabaseModels/DataSecurityScan";
import DataSecuritySetting from "../../../Models/DatabaseModels/DataSecuritySetting";
import DataStore from "../../../Models/DatabaseModels/DataStore";
import DataStoreAccess from "../../../Models/DatabaseModels/DataStoreAccess";
import DataSecurityIdentity from "../../../Models/DatabaseModels/DataSecurityIdentity";
import DataStoreFeed from "../../../Models/DatabaseModels/DataStoreFeed";
import DataStoreFinding from "../../../Models/DatabaseModels/DataStoreFinding";
import DataStoreLabelRule from "../../../Models/DatabaseModels/DataStoreLabelRule";
import DataStoreOwnerRule from "../../../Models/DatabaseModels/DataStoreOwnerRule";
import DataStoreOwnerTeam from "../../../Models/DatabaseModels/DataStoreOwnerTeam";
import DataStoreOwnerUser from "../../../Models/DatabaseModels/DataStoreOwnerUser";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import { getTableColumns } from "../../../Types/Database/TableColumn";
import Dictionary from "../../../Types/Dictionary";
import Permission, {
  PermissionGroup,
  PermissionProps,
} from "../../../Types/Permission";
import { PermissionHelper } from "../../../Types/PermissionHelper";
import { describe, expect, test } from "@jest/globals";

/*
 * Who may do what with Data Security's records, the whole matrix.
 *
 * Which buckets hold card numbers, and who can reach them, is exactly what an
 * attacker wants to know. So only the Security tiers read any of it (and a
 * custom role given a record's own permission), never the project's other
 * members; a Security Viewer reads and changes nothing; what the scans find
 * is OneUptime's alone to write; a timeline is never edited; and the
 * project-wide settings are the security admins'. The grants are read from
 * the models' decorators, as the API enforces them (DatabaseService and
 * ModelPermission read the same metadata).
 */

type ModelClass = new () => BaseModel;

const OWNER: Permission = Permission.ProjectOwner;
const ADMIN: Permission = Permission.ProjectAdmin;
const SECURITY_ADMIN: Permission = Permission.SecurityAdmin;
const SECURITY_MEMBER: Permission = Permission.SecurityMember;
const SECURITY_VIEWER: Permission = Permission.SecurityViewer;

// Everyone of the Security tiers reads; editors write; admins delete and own the settings.
const READERS: Array<Permission> = [
  OWNER,
  ADMIN,
  SECURITY_ADMIN,
  SECURITY_MEMBER,
  SECURITY_VIEWER,
];
const EDITORS: Array<Permission> = [
  OWNER,
  ADMIN,
  SECURITY_ADMIN,
  SECURITY_MEMBER,
];
const ADMINS: Array<Permission> = [OWNER, ADMIN, SECURITY_ADMIN];

// Nobody, through the API: OneUptime's own jobs write these records.
const NOBODY: Array<Permission> = [];

type Grants = {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
  delete: Array<Permission>;
};

const MATRIX: ReadonlyArray<[string, ModelClass, Grants]> = [
  [
    "DataStore",
    DataStore,
    {
      create: [...EDITORS, Permission.CreateDataStore],
      read: [...READERS, Permission.ReadDataStore],
      update: [...EDITORS, Permission.EditDataStore],
      delete: [...ADMINS, Permission.DeleteDataStore],
    },
  ],
  [
    "DataStoreFinding",
    DataStoreFinding,
    {
      create: NOBODY,
      read: [...READERS, Permission.ReadDataStoreFinding],
      update: [...EDITORS, Permission.EditDataStoreFinding],
      delete: [...ADMINS, Permission.DeleteDataStoreFinding],
    },
  ],
  [
    "DataStoreAccess",
    DataStoreAccess,
    {
      create: NOBODY,
      read: [...READERS, Permission.ReadDataStoreAccess],
      update: NOBODY,
      delete: [...ADMINS, Permission.DeleteDataStoreAccess],
    },
  ],
  [
    "DataSecurityIdentity",
    DataSecurityIdentity,
    {
      create: NOBODY,
      read: [...READERS, Permission.ReadDataSecurityIdentity],
      update: NOBODY,
      delete: NOBODY,
    },
  ],
  [
    "DataStoreFeed",
    DataStoreFeed,
    {
      create: [...EDITORS, Permission.CreateDataStoreFeed],
      read: [...READERS, Permission.ReadDataStoreFeed],
      update: NOBODY,
      delete: NOBODY,
    },
  ],
  [
    "DataStoreOwnerUser",
    DataStoreOwnerUser,
    {
      create: [...EDITORS, Permission.CreateDataStoreOwnerUser],
      read: [...READERS, Permission.ReadDataStoreOwnerUser],
      update: [...EDITORS, Permission.EditDataStoreOwnerUser],
      delete: [...EDITORS, Permission.DeleteDataStoreOwnerUser],
    },
  ],
  [
    "DataStoreOwnerTeam",
    DataStoreOwnerTeam,
    {
      create: [...EDITORS, Permission.CreateDataStoreOwnerTeam],
      read: [...READERS, Permission.ReadDataStoreOwnerTeam],
      update: [...EDITORS, Permission.EditDataStoreOwnerTeam],
      delete: [...EDITORS, Permission.DeleteDataStoreOwnerTeam],
    },
  ],
  [
    "DataStoreOwnerRule",
    DataStoreOwnerRule,
    {
      create: [...EDITORS, Permission.CreateDataStoreOwnerRule],
      read: [...READERS, Permission.ReadDataStoreOwnerRule],
      update: [...EDITORS, Permission.EditDataStoreOwnerRule],
      delete: [...EDITORS, Permission.DeleteDataStoreOwnerRule],
    },
  ],
  [
    "DataStoreLabelRule",
    DataStoreLabelRule,
    {
      create: [...EDITORS, Permission.CreateDataStoreLabelRule],
      read: [...READERS, Permission.ReadDataStoreLabelRule],
      update: [...EDITORS, Permission.EditDataStoreLabelRule],
      delete: [...EDITORS, Permission.DeleteDataStoreLabelRule],
    },
  ],
  [
    "DataSecurityFlow",
    DataSecurityFlow,
    {
      create: NOBODY,
      read: [...READERS, Permission.ReadDataSecurityFlow],
      update: NOBODY,
      delete: [...ADMINS, Permission.DeleteDataSecurityFlow],
    },
  ],
  [
    "DataSecurityIssue",
    DataSecurityIssue,
    {
      create: NOBODY,
      read: [...READERS, Permission.ReadDataSecurityIssue],
      update: [...EDITORS, Permission.EditDataSecurityIssue],
      delete: [...ADMINS, Permission.DeleteDataSecurityIssue],
    },
  ],
  [
    "DataSecurityIssueFeed",
    DataSecurityIssueFeed,
    {
      create: NOBODY,
      read: [...READERS, Permission.ReadDataSecurityIssueFeed],
      update: NOBODY,
      delete: NOBODY,
    },
  ],
  /*
   * What OneUptime AI proposes for an issue, and why it did or did not act
   * (#10364): OneUptime's own records, read by the issue's readers. A
   * proposal is approved, dismissed and undone only through Data
   * Security's routes, never through its CRUD.
   */
  [
    "DataSecurityAiProposal",
    DataSecurityAiProposal,
    {
      create: NOBODY,
      read: [...READERS, Permission.ReadDataSecurityAiProposal],
      update: NOBODY,
      delete: NOBODY,
    },
  ],
  [
    "DataSecurityAiDecision",
    DataSecurityAiDecision,
    {
      create: NOBODY,
      read: [...READERS, Permission.ReadDataSecurityAiDecision],
      update: NOBODY,
      delete: NOBODY,
    },
  ],
  [
    "DataSecurityScan",
    DataSecurityScan,
    {
      create: NOBODY,
      read: [...READERS, Permission.ReadDataSecurityScan],
      update: NOBODY,
      delete: [...ADMINS, Permission.DeleteDataSecurityScan],
    },
  ],
  [
    "DataSecurityCustomDataType",
    DataSecurityCustomDataType,
    {
      create: [...EDITORS, Permission.CreateDataSecurityCustomDataType],
      read: [...READERS, Permission.ReadDataSecurityCustomDataType],
      update: [...EDITORS, Permission.EditDataSecurityCustomDataType],
      delete: [...ADMINS, Permission.DeleteDataSecurityCustomDataType],
    },
  ],
  [
    "DataSecurityCheckSetting",
    DataSecurityCheckSetting,
    {
      create: [...EDITORS, Permission.CreateDataSecurityCheckSetting],
      read: [...READERS, Permission.ReadDataSecurityCheckSetting],
      update: [...EDITORS, Permission.EditDataSecurityCheckSetting],
      delete: [...ADMINS, Permission.DeleteDataSecurityCheckSetting],
    },
  ],
  /*
   * What a resource turned off of a compliance framework (#9555): it tunes
   * scoring as a check setting tunes the checks, so the same permissions.
   */
  [
    "DataSecurityComplianceSetting",
    DataSecurityComplianceSetting,
    {
      create: [...EDITORS, Permission.CreateDataSecurityCheckSetting],
      read: [...READERS, Permission.ReadDataSecurityCheckSetting],
      update: [...EDITORS, Permission.EditDataSecurityCheckSetting],
      delete: [...ADMINS, Permission.DeleteDataSecurityCheckSetting],
    },
  ],
  [
    "DataSecurityResidencyRule",
    DataSecurityResidencyRule,
    {
      create: [...EDITORS, Permission.CreateDataSecurityResidencyRule],
      read: [...READERS, Permission.ReadDataSecurityResidencyRule],
      update: [...EDITORS, Permission.EditDataSecurityResidencyRule],
      delete: [...ADMINS, Permission.DeleteDataSecurityResidencyRule],
    },
  ],
  [
    "DataSecuritySetting",
    DataSecuritySetting,
    {
      create: [...ADMINS, Permission.CreateDataSecuritySetting],
      read: [...READERS, Permission.ReadDataSecuritySetting],
      update: [...ADMINS, Permission.EditDataSecuritySetting],
      delete: [...ADMINS, Permission.DeleteDataSecuritySetting],
    },
  ],
];

// The records OneUptime's scans and jobs write, and nobody else.
const WRITTEN_BY_ONEUPTIME: ReadonlyArray<ModelClass> = [
  DataStoreFinding,
  DataStoreAccess,
  DataSecurityIdentity,
  DataSecurityFlow,
  DataSecurityIssue,
  DataSecurityIssueFeed,
  DataSecurityAiProposal,
  DataSecurityAiDecision,
  DataSecurityScan,
];

// The columns every record has, which the base model grants as its table does.
const BASE_COLUMNS: ReadonlyArray<string> = [
  "_id",
  "createdAt",
  "updatedAt",
  "deletedAt",
];

function sorted(permissions: Array<Permission> | undefined): Array<string> {
  return [...(permissions || [])].map(String).sort();
}

function grantsOf(model: BaseModel): Grants {
  return {
    create: model.createRecordPermissions,
    read: model.readRecordPermissions,
    update: model.updateRecordPermissions,
    delete: model.deleteRecordPermissions,
  };
}

function columnsOf(model: BaseModel): Dictionary<ColumnAccessControl> {
  return model.getColumnAccessControlForAllColumns();
}

// A model's own columns a person may change, the base model's left out.
function editableColumns(model: BaseModel): Array<string> {
  return Object.entries(columnsOf(model))
    .filter(([column, access]: [string, ColumnAccessControl]): boolean => {
      return !BASE_COLUMNS.includes(column) && (access.update || []).length > 0;
    })
    .map(([column]: [string, ColumnAccessControl]): string => {
      return column;
    })
    .sort();
}

const MODELS: ReadonlyArray<ModelClass> = MATRIX.map(
  (row: [string, ModelClass, Grants]): ModelClass => {
    return row[1];
  },
);

describe("Data Security's permission matrix", () => {
  test.each(MATRIX)(
    "%s: who may create, read, edit and delete it",
    (_name: string, Model: ModelClass, expected: Grants) => {
      const actual: Grants = grantsOf(new Model());

      expect(sorted(actual.create)).toEqual(sorted(expected.create));
      expect(sorted(actual.read)).toEqual(sorted(expected.read));
      expect(sorted(actual.update)).toEqual(sorted(expected.update));
      expect(sorted(actual.delete)).toEqual(sorted(expected.delete));
    },
  );

  test("the matrix covers every Data Security model, each once", () => {
    expect(new Set(MODELS).size).toBe(20);
    expect(
      MATRIX.map((row: [string, ModelClass, Grants]): string => {
        return new row[1]().tableName!;
      }),
    ).toEqual(
      MATRIX.map((row: [string, ModelClass, Grants]): string => {
        return row[0];
      }),
    );
  });

  test("only the Security tiers read Data Security, and no record or column is the whole project's", () => {
    const everyMember: Array<Permission> = [
      Permission.ProjectMember,
      Permission.ProjectUser,
      Permission.AuthenticatedRequest,
      Permission.User,
      Permission.CurrentUser,
      Permission.Public,
    ];

    for (const Model of MODELS) {
      const model: BaseModel = new Model();
      const granted: Array<Permission> = [
        ...grantsOf(model).create,
        ...grantsOf(model).read,
        ...grantsOf(model).update,
        ...grantsOf(model).delete,
        ...Object.values(columnsOf(model)).flatMap(
          (access: ColumnAccessControl): Array<Permission> => {
            return [
              ...(access.create || []),
              ...(access.read || []),
              ...(access.update || []),
            ];
          },
        ),
      ];

      for (const member of everyMember) {
        expect(granted).not.toContain(member);
      }
    }
  });

  test("a Security Viewer reads every record and changes none of them, nor any of their columns", () => {
    for (const Model of MODELS) {
      const model: BaseModel = new Model();

      expect(grantsOf(model).read).toContain(SECURITY_VIEWER);
      expect(grantsOf(model).create).not.toContain(SECURITY_VIEWER);
      expect(grantsOf(model).update).not.toContain(SECURITY_VIEWER);
      expect(grantsOf(model).delete).not.toContain(SECURITY_VIEWER);

      for (const access of Object.values(columnsOf(model))) {
        expect(access.create || []).not.toContain(SECURITY_VIEWER);
        expect(access.update || []).not.toContain(SECURITY_VIEWER);
      }
    }
  });

  test("what the scans find is OneUptime's to write: nobody creates a finding, an access entry, a flow, an issue, its timeline or a scan", () => {
    for (const Model of WRITTEN_BY_ONEUPTIME) {
      const model: BaseModel = new Model();

      expect(grantsOf(model).create).toEqual([]);

      for (const [column, access] of Object.entries(columnsOf(model))) {
        if (!BASE_COLUMNS.includes(column)) {
          expect([column, access.create || []]).toEqual([column, []]);
        }
      }
    }
  });

  test("a timeline is never rewritten: nobody edits or deletes a store's or an issue's", () => {
    for (const Model of [
      DataStoreFeed,
      DataSecurityIssueFeed,
      DataSecurityAiDecision,
    ]) {
      const model: BaseModel = new Model();

      expect(grantsOf(model).update).toEqual([]);
      expect(grantsOf(model).delete).toEqual([]);
      expect(editableColumns(model)).toEqual([]);
    }
  });

  /*
   * Why it is not an issue (#10369) is a person's, as the accepted risk's
   * reason is: written with the Not an issue status, which the service
   * holds it to (DataSecurityIssueService), from the Dashboard's dialog.
   */
  test("on an issue, a person decides only its status, the accepted risk, why it is not an issue and who it is assigned to", () => {
    expect(editableColumns(new DataSecurityIssue())).toEqual(
      [
        "status",
        "acceptedReason",
        "acceptedUntil",
        "notAnIssueReason",
        "assignedToUser",
        "assignedToUserId",
        "assignedToTeam",
        "assignedToTeamId",
      ].sort(),
    );
  });

  /*
   * Whether it is sensitive at all, and why not - or that it holds what the
   * scan, or OneUptime AI, was not sure of. Never its confidence, its
   * counts or whether OneUptime AI suggested it: those are OneUptime's.
   */
  test("on a finding, a person decides only whether it is suppressed and why, and whether it is confirmed", () => {
    expect(editableColumns(new DataStoreFinding())).toEqual(
      ["isConfirmed", "isSuppressed", "suppressedReason"].sort(),
    );
  });

  test("an access entry, an identity, a flow and a scan are read only, column by column", () => {
    for (const Model of [
      DataStoreAccess,
      DataSecurityIdentity,
      DataSecurityFlow,
      DataSecurityScan,
    ]) {
      expect(editableColumns(new Model())).toEqual([]);
    }
  });

  test("an identity is OneUptime's alone: nobody makes, edits or deletes one", () => {
    const identity: BaseModel = new DataSecurityIdentity();

    expect(grantsOf(identity).create).toEqual([]);
    expect(grantsOf(identity).update).toEqual([]);
    expect(grantsOf(identity).delete).toEqual([]);
  });

  test("a store's connection string is written, never read back, and kept encrypted; the scans' working state is read by nobody", () => {
    const store: DataStore = new DataStore();
    const columns: Dictionary<ColumnAccessControl> = columnsOf(store);

    expect(columns["connectionString"]!.read).toEqual([]);
    expect(sorted(columns["connectionString"]!.create)).toEqual(
      sorted([...EDITORS, Permission.CreateDataStore]),
    );
    expect(sorted(columns["connectionString"]!.update)).toEqual(
      sorted([...EDITORS, Permission.EditDataStore]),
    );
    expect(getTableColumns(store)["connectionString"]!.encrypted).toBe(true);

    /*
     * The fields a scan could not place are named in fieldSuggestionState,
     * with OneUptime AI's answers: working state too, read by nobody.
     */
    for (const column of [
      "fingerprints",
      "contentScanState",
      "fieldSuggestionState",
    ]) {
      expect([column, columns[column]!.read]).toEqual([column, []]);
      expect([column, columns[column]!.create]).toEqual([column, []]);
      expect([column, columns[column]!.update]).toEqual([column, []]);
    }

    // And nothing else of a store is hidden from the people who may read it.
    expect(
      Object.entries(columns)
        .filter(([, access]: [string, ColumnAccessControl]): boolean => {
          return (access.read || []).length === 0;
        })
        .map(([column]: [string, ColumnAccessControl]): string => {
          return column;
        })
        .sort(),
    ).toEqual([
      "connectionString",
      "contentScanState",
      "fieldSuggestionState",
      "fingerprints",
      // The store's impact assessment: served by its own route (see the next test).
      "impactAssessment",
      // Data Observability's schedule: when the store's tables are next collected.
      "nextTableHealthCollectionAt",
      // OneUptime AI's drafts of the store's record: served by the record's route.
      "recordDrafts",
      // The database a collection read, for tying services' spans to its tables.
      "tableHealthTarget",
    ]);
  });

  /*
   * A store's compliance paperwork (#10375): its data protection impact
   * assessment, and OneUptime AI's drafts of its record of processing. No
   * role reads or writes either through the API. Their own routes serve
   * them to whoever may read the store, read as the caller first
   * (RecordOfProcessingReader), and the assessment only to whoever may read
   * the store's issues too (ImpactAssessmentDrafter). They are changed, as
   * OneUptime, only for someone who may update that store's own row
   * (StoreChangeAccess). A grant on the column itself would get past both.
   */
  test("a store's impact assessment and its record's drafts are read and written only through their own routes, never the API", () => {
    const columns: Dictionary<ColumnAccessControl> = columnsOf(new DataStore());

    for (const column of ["impactAssessment", "recordDrafts"]) {
      expect([column, columns[column]!.read]).toEqual([column, []]);
      expect([column, columns[column]!.create]).toEqual([column, []]);
      expect([column, columns[column]!.update]).toEqual([column, []]);
    }

    /*
     * What a person writes or confirms in the record is the store's own
     * column, read and edited through the API like its name.
     */
    for (const column of [
      "purpose",
      "retention",
      "legalBasis",
      "dataSubjects",
    ]) {
      expect([column, sorted(columns[column]!.read)]).toEqual([
        column,
        sorted([...READERS, Permission.ReadDataStore]),
      ]);
      expect([column, sorted(columns[column]!.update)]).toEqual([
        column,
        sorted([...EDITORS, Permission.EditDataStore]),
      ]);
    }
  });

  test("what a scan works out about a store is OneUptime's: its key, kind of exposure, sensitivity, posture, counts and risk", () => {
    const columns: Dictionary<ColumnAccessControl> = columnsOf(new DataStore());

    for (const column of [
      "storeKey",
      "sensitivity",
      "exposure",
      "posture",
      "dataTypeIds",
      "findingCount",
      "openIssueCount",
      "highestIssueSeverity",
      "riskScore",
      "lastSeenAt",
    ]) {
      expect([
        column,
        columns[column]!.create,
        columns[column]!.update,
      ]).toEqual([column, [], []]);
    }

    // A person's word on a store: what it is for, and whether it is public on purpose.
    for (const column of [
      "name",
      "sensitivityOverride",
      "isPublicByDesign",
      "isContentScanEnabled",
      "scanExclusions",
      "purpose",
      "retention",
    ]) {
      expect(sorted(columns[column]!.update)).toEqual(
        sorted([...EDITORS, Permission.EditDataStore]),
      );
    }
  });

  test("every record's own permission is in the Security group, and a custom role can be given it", () => {
    const catalogue: Dictionary<PermissionProps> =
      PermissionHelper.getAllPermissionPropsAsDictionary();
    let count: number = 0;

    for (const [, Model, grants] of MATRIX) {
      const model: BaseModel = new Model();
      // A record with labels is scoped by them: its permissions can be limited to some labels.
      const scopedByLabels: boolean = Boolean(model.getAccessControlColumn());
      const own: Array<Permission> = [
        ...grants.create,
        ...grants.read,
        ...grants.update,
        ...grants.delete,
      ].filter((permission: Permission): boolean => {
        return !READERS.includes(permission);
      });

      for (const permission of own) {
        const props: PermissionProps | undefined = catalogue[permission];

        count++;
        expect([permission, props?.group]).toEqual([
          permission,
          PermissionGroup.Security,
        ]);
        expect([permission, props?.isAssignableToTenant]).toEqual([
          permission,
          true,
        ]);
        expect([permission, props?.isAccessControlPermission]).toEqual([
          permission,
          scopedByLabels,
        ]);
      }
    }

    expect(count).toBeGreaterThanOrEqual(50);
  });

  test("a data store can be limited by its labels, as monitors and services are", () => {
    expect(new DataStore().getAccessControlColumn()).toBe("labels");
  });
});
