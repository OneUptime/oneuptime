import PostgresAppInstance from "../../../../../Server/Infrastructure/PostgresDatabase";
import ColumnRefusalMessage from "../../../../../Server/Types/Database/Permissions/ColumnRefusalMessage";
import OwnedScopePermission from "../../../../../Server/Types/Database/Permissions/OwnedScopePermission";
import QueryPermission from "../../../../../Server/Types/Database/Permissions/QueryPermission";
import ReadPermission from "../../../../../Server/Types/Database/Permissions/ReadPermission";
import RelatedRecordReach, {
  RelatedColumnKept,
  RelatedColumnsKept,
  RelatedReach,
} from "../../../../../Server/Types/Database/Permissions/RelatedRecordReach";
import SortValidator from "../../../../../Server/Types/Database/Permissions/SortValidator";
import Query from "../../../../../Server/Types/Database/Query";
import QueryHelper from "../../../../../Server/Types/Database/QueryHelper";
import BaseModel from "../../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DataAsset from "../../../../../Models/DatabaseModels/DataAsset";
import DataSecurityScan from "../../../../../Models/DatabaseModels/DataSecurityScan";
import DataStore from "../../../../../Models/DatabaseModels/DataStore";
import DataStoreFinding from "../../../../../Models/DatabaseModels/DataStoreFinding";
import Entities from "../../../../../Models/DatabaseModels/Index";
import NetworkDevice from "../../../../../Models/DatabaseModels/NetworkDevice";
import Probe from "../../../../../Models/DatabaseModels/Probe";
import SecurityBlock from "../../../../../Models/DatabaseModels/SecurityBlock";
import SecurityPlaybookRun from "../../../../../Models/DatabaseModels/SecurityPlaybookRun";
import ThreatIntelFeed from "../../../../../Models/DatabaseModels/ThreatIntelFeed";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { FindWhereProperty } from "../../../../../Types/BaseDatabase/Query";
import Search from "../../../../../Types/BaseDatabase/Search";
import SortOrder from "../../../../../Types/BaseDatabase/SortOrder";
import PermissionScope from "../../../../../Types/Database/AccessControl/PermissionScope";
import RelationReadersUtil from "../../../../../Types/Database/RelationReadersUtil";
import Dictionary from "../../../../../Types/Dictionary";
import NotAuthorizedException from "../../../../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../../../Types/Permission";
import UserType from "../../../../../Types/UserType";
import { ON_HIGHEST_PLAN } from "../../../TestingUtils/RequestPlan";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { DataSource, FindOperator, Repository } from "typeorm";

/*
 * WHERE A RELATED RECORD'S COLUMN IS READ THROUGH A RELATION (#10472) - the
 * rule, without a database, the models' metadata built as on one:
 *
 *   - which related records a column held to its own read is read on, by
 *     the column's grants limited to labels, scoped to Owned, blocked on
 *     some labels, and the read of the record a model is read through - and
 *     that a reach narrowing nothing is no reach;
 *   - the condition each reach keeps the related records by;
 *   - a select's related columns left out where the reach does not keep
 *     them, and refused to a read that cannot leave them out;
 *   - a filter through a relation narrowed to the related records the
 *     reach keeps;
 *   - an order through a relation refused where a row names a related
 *     record outside the reach, and through two relations outright.
 *
 * RelationReadsWeighRelatedRecordsPostgres shows the same through the
 * services, on a migrated Postgres.
 */

const PROJECT: ObjectID = new ObjectID("10472000-0000-4000-8000-000000000001");
const SECOND_PROJECT: ObjectID = new ObjectID(
  "10472000-0000-4000-8000-000000000002",
);
const MEMBER_ID: ObjectID = new ObjectID(
  "10472000-0000-4000-8000-000000000003",
);
const TEAM_ID: ObjectID = new ObjectID("10472000-0000-4000-8000-000000000004");
const PAYMENTS: ObjectID = new ObjectID("10472000-0000-4000-8000-0000000000a1");
const RETAIL: ObjectID = new ObjectID("10472000-0000-4000-8000-0000000000a2");

const STORE_A: string = "10472000-0000-4000-8000-0000000000c1";
const STORE_B: string = "10472000-0000-4000-8000-0000000000c2";
const PROBE_A: string = "10472000-0000-4000-8000-0000000000d1";
const PROBE_B: string = "10472000-0000-4000-8000-0000000000d2";

function allow(
  permission: Permission,
  data: { scope: PermissionScope; labelIds?: Array<ObjectID> },
): UserPermission {
  return {
    _type: "UserPermission",
    permission: permission,
    labelIds: data.labelIds || [],
    isBlockPermission: false,
    scope: data.scope,
    teamId: TEAM_ID,
  } as UserPermission;
}

function block(
  permission: Permission,
  labelIds: Array<ObjectID>,
): UserPermission {
  return {
    _type: "UserPermission",
    permission: permission,
    labelIds: labelIds,
    isBlockPermission: true,
    teamId: TEAM_ID,
  } as UserPermission;
}

function inProject(
  rows: Array<UserPermission>,
  projectId: ObjectID = PROJECT,
): DatabaseCommonInteractionProps {
  return {
    userId: MEMBER_ID,
    userType: UserType.User,
    tenantId: projectId,
    userGlobalAccessPermission: {
      _type: "UserGlobalAccessPermission",
      projectIds: [projectId],
      globalPermissions: [Permission.Public, Permission.User],
    },
    userTenantAccessPermission: {
      [projectId.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: projectId,
        permissions: rows,
      },
    },
    ...ON_HIGHEST_PLAN,
  } as DatabaseCommonInteractionProps;
}

function acrossProjects(
  first: Array<UserPermission>,
  second: Array<UserPermission>,
): DatabaseCommonInteractionProps {
  return {
    userId: MEMBER_ID,
    userType: UserType.User,
    isMultiTenantRequest: true,
    userGlobalAccessPermission: {
      _type: "UserGlobalAccessPermission",
      projectIds: [PROJECT, SECOND_PROJECT],
      globalPermissions: [Permission.Public, Permission.User],
    },
    userTenantAccessPermission: {
      [PROJECT.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT,
        permissions: first,
      },
      [SECOND_PROJECT.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: SECOND_PROJECT,
        permissions: second,
      },
    },
    ...ON_HIGHEST_PLAN,
  } as DatabaseCommonInteractionProps;
}

// Data Observability's Viewer, who reads the data assets in every store.
const VIEWER: UserPermission = allow(Permission.Viewer, {
  scope: PermissionScope.All,
});

const READERS: Record<string, Array<UserPermission>> = {
  overTheProject: [
    VIEWER,
    allow(Permission.SecurityViewer, { scope: PermissionScope.All }),
  ],
  onPayments: [
    VIEWER,
    allow(Permission.SecurityViewer, {
      scope: PermissionScope.Labels,
      labelIds: [PAYMENTS],
    }),
  ],
  ownedOnly: [
    VIEWER,
    allow(Permission.SecurityViewer, { scope: PermissionScope.Owned }),
  ],
  blockedOnPayments: [
    VIEWER,
    allow(Permission.SecurityViewer, { scope: PermissionScope.All }),
    block(Permission.SecurityViewer, [PAYMENTS]),
  ],
};

const reachOf: (
  relatedModelType: { new (): BaseModel },
  column: string,
  rows: Array<UserPermission>,
) => RelatedReach | null = (
  relatedModelType: { new (): BaseModel },
  column: string,
  rows: Array<UserPermission>,
): RelatedReach | null => {
  return RelatedRecordReach.getReach({
    relatedModelType: relatedModelType,
    column: column,
    props: inProject(rows),
  });
};

const ids: (values: ReadonlyArray<ObjectID> | null) => Array<string> | null = (
  values: ReadonlyArray<ObjectID> | null,
): Array<string> | null => {
  return values
    ? values.map((value: ObjectID): string => {
        return value.toString().toLowerCase();
      })
    : null;
};

// A condition as SQL, written on a record whose id is `"record"."_id"`.
const sqlOf: (condition: FindWhereProperty<any>) => string = (
  condition: FindWhereProperty<any>,
): string => {
  const operator: FindOperator<unknown> =
    condition as unknown as FindOperator<unknown>;

  return (operator.getSql as (alias: string) => string)(`"record"."_id"`);
};

// The values a condition binds, flattened - through each part of an And.
const valuesOf: (condition: FindWhereProperty<any>) => Array<string> = (
  condition: FindWhereProperty<any>,
): Array<string> => {
  const operator: FindOperator<unknown> =
    condition as unknown as FindOperator<unknown>;

  if (operator.type === "and") {
    return (operator.value as unknown as Array<FindWhereProperty<any>>).flatMap(
      (part: FindWhereProperty<any>): Array<string> => {
        return valuesOf(part);
      },
    );
  }

  const parameters: Dictionary<unknown> =
    operator.objectLiteralParameters || {};

  return Object.values(parameters)
    .flatMap((value: unknown): Array<unknown> => {
      return Array.isArray(value) ? value : [value];
    })
    .map((value: unknown): string => {
      return String(value).toLowerCase();
    });
};

let dataSource: DataSource;

beforeAll(async () => {
  dataSource = new DataSource({ type: "postgres", entities: Entities });
  await (
    dataSource as unknown as { buildMetadatas: () => Promise<void> }
  ).buildMetadatas();
});

beforeEach(() => {
  // The join tables, from the models' metadata, as on a database.
  jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
  jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(dataSource);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("which related records a column held to its own read is read on", () => {
  test("over the whole project: every record, and no reach to weigh", () => {
    expect(
      reachOf(DataStore, "sensitivity", READERS["overTheProject"]!),
    ).toBeNull();
  });

  test("root, a master admin and a read across projects are weighed by nothing here", () => {
    for (const props of [
      { isRoot: true },
      { isMasterAdmin: true, userId: MEMBER_ID },
      acrossProjects(READERS["onPayments"]!, READERS["onPayments"]!),
    ] as Array<DatabaseCommonInteractionProps>) {
      expect(
        RelatedRecordReach.getReach({
          relatedModelType: DataStore,
          column: "sensitivity",
          props: props,
        }),
      ).toBeNull();
    }
  });

  test("limited to a label: the records carrying it", () => {
    const reach: RelatedReach = reachOf(
      DataStore,
      "sensitivity",
      READERS["onPayments"]!,
    )!;

    expect(reach.isNone).toBe(false);
    expect(ids(reach.grant.labelIds)).toEqual(ids([PAYMENTS]));
    expect(reach.grant.ownedTeamIds).toBeNull();
    expect(reach.ownedOnlyTeamIds).toBeNull();
    expect(reach.blockedLabelIds).toEqual([]);
    expect(reach.parent).toBeNull();
  });

  test("scoped to Owned, where owners narrow the reads: the records the reader or the grant's team owns", () => {
    const reach: RelatedReach = reachOf(
      DataStore,
      "sensitivity",
      READERS["ownedOnly"]!,
    )!;

    expect(reach.grant.labelIds).toEqual([]);
    expect(ids(reach.ownedOnlyTeamIds)).toEqual(ids([TEAM_ID]));
  });

  test("scoped to Owned where owners leave the reads alone - a probe, picked by every reader - narrows nothing", () => {
    expect(
      reachOf(Probe, "snmpTrapReceiver", [
        allow(Permission.ReadNetworkDevice, { scope: PermissionScope.All }),
        allow(Permission.ReadProjectProbe, { scope: PermissionScope.Owned }),
      ]),
    ).toBeNull();
  });

  test("a label beside Owned: the records carrying it, and the ones the grant's team owns", () => {
    const reach: RelatedReach = reachOf(DataStore, "sensitivity", [
      VIEWER,
      allow(Permission.SecurityViewer, {
        scope: PermissionScope.Labels,
        labelIds: [PAYMENTS],
      }),
      allow(Permission.SecurityMember, { scope: PermissionScope.Owned }),
    ])!;

    expect(ids(reach.grant.labelIds)).toEqual(ids([PAYMENTS]));
    expect(ids(reach.grant.ownedTeamIds)).toEqual(ids([TEAM_ID]));
    expect(reach.ownedOnlyTeamIds).toBeNull();
  });

  test("a block with labels on reading the model: every record but those carrying them", () => {
    const reach: RelatedReach = reachOf(
      DataStore,
      "sensitivity",
      READERS["blockedOnPayments"]!,
    )!;

    expect(reach.grant.labelIds).toEqual([]);
    expect(ids(reach.blockedLabelIds)).toEqual(ids([PAYMENTS]));
  });

  test("a block with no labels on reading the model: none of its records", () => {
    const reach: RelatedReach = reachOf(DataStore, "sensitivity", [
      VIEWER,
      allow(Permission.SecurityViewer, { scope: PermissionScope.All }),
      block(Permission.ReadDataStore, []),
    ])!;

    expect(reach.isNone).toBe(true);
  });

  test("a model with no labels of its own is weighed by the labelled records it names", () => {
    const reach: RelatedReach = reachOf(
      DataSecurityScan,
      "rowsRead",
      READERS["onPayments"]!,
    )!;

    expect(ids(reach.grant.labelIds)).toEqual(ids([PAYMENTS]));
  });

  test("a model whose rows name no labelled record is about no label: a grant limited to labels reaches every row", () => {
    const heldColumn: string = Object.keys(
      new ThreatIntelFeed().getColumnAccessControlForAllColumns(),
    ).find((column: string): boolean => {
      return RelationReadersUtil.isHeldToItsOwnRead(
        new ThreatIntelFeed().getTableColumnMetadata(column),
      );
    })!;

    expect(heldColumn).toBeTruthy();
    expect(ReadPermission.namesLabelledRecords(ThreatIntelFeed)).toBe(false);
    expect(
      reachOf(ThreatIntelFeed, heldColumn, [
        allow(Permission.SecurityViewer, {
          scope: PermissionScope.Labels,
          labelIds: [PAYMENTS],
        }),
      ]),
    ).toBeNull();
  });

  test("a model read through another record weighs that record's read too: a playbook run through its security case", () => {
    const reach: RelatedReach = reachOf(
      SecurityPlaybookRun,
      "status",
      READERS["onPayments"]!,
    )!;

    expect(reach.parent).not.toBeNull();
    expect(reach.parent!.relation).toBe("securityCase");
    expect(ids(reach.parent!.grant.labelIds)).toEqual(ids([PAYMENTS]));
  });

  test("a reader who may read none of the records a model is read through reads it on none", () => {
    // Read Security Playbook Run alone: no read of security cases.
    const reach: RelatedReach = reachOf(SecurityPlaybookRun, "status", [
      allow(Permission.ReadSecurityBlock, { scope: PermissionScope.All }),
      allow(Permission.ReadSecurityPlaybookRun, { scope: PermissionScope.All }),
    ])!;

    expect(reach.isNone).toBe(true);
  });

  test("the same reach is one key, whatever the order or case of its ids; another reach another", () => {
    const one: RelatedReach = reachOf(DataStore, "sensitivity", [
      VIEWER,
      allow(Permission.SecurityViewer, {
        scope: PermissionScope.Labels,
        labelIds: [PAYMENTS, RETAIL],
      }),
    ])!;
    const same: RelatedReach = reachOf(DataStore, "riskScore", [
      VIEWER,
      allow(Permission.SecurityViewer, {
        scope: PermissionScope.Labels,
        labelIds: [new ObjectID(RETAIL.toString().toUpperCase()), PAYMENTS],
      }),
    ])!;

    expect(RelatedRecordReach.getKey(one)).toBe(
      RelatedRecordReach.getKey(same),
    );
    expect(RelatedRecordReach.getKey(one)).not.toBe(
      RelatedRecordReach.getKey(
        reachOf(DataStore, "sensitivity", READERS["onPayments"]!)!,
      ),
    );
  });
});

describe("the condition a reach keeps the related records by", () => {
  test("limited to a label: the records the label join table links to it", async () => {
    const condition: FindWhereProperty<any> =
      await RelatedRecordReach.getCondition(
        reachOf(DataStore, "sensitivity", READERS["onPayments"]!)!,
        inProject(READERS["onPayments"]!),
      );

    expect(sqlOf(condition)).toContain(`"DataStoreLabel"`);
    expect(valuesOf(condition)).toContain(PAYMENTS.toString().toLowerCase());
  });

  test("blocked on a label: the records the join table does not link to it", async () => {
    const condition: FindWhereProperty<any> =
      await RelatedRecordReach.getCondition(
        reachOf(DataStore, "sensitivity", READERS["blockedOnPayments"]!)!,
        inProject(READERS["blockedOnPayments"]!),
      );

    expect(sqlOf(condition)).toContain(`NOT IN (SELECT "DataStoreLabel"`);
    expect(valuesOf(condition)).toContain(PAYMENTS.toString().toLowerCase());
  });

  test("scoped to Owned: the records the owners' answer names", async () => {
    const owned: SpyInstance<
      typeof OwnedScopePermission.getOwnedRecordsCondition
    > = jest
      .spyOn(OwnedScopePermission, "getOwnedRecordsCondition")
      .mockResolvedValue({
        columnName: null,
        condition: QueryHelper.any([STORE_B]),
      } as never);

    const condition: FindWhereProperty<any> =
      await RelatedRecordReach.getCondition(
        reachOf(DataStore, "sensitivity", READERS["ownedOnly"]!)!,
        inProject(READERS["ownedOnly"]!),
      );

    expect(owned).toHaveBeenCalledTimes(1);
    expect(ids(owned.mock.calls[0]![2] as Array<ObjectID>)).toEqual(
      ids([TEAM_ID]),
    );
    expect(valuesOf(condition)).toEqual([STORE_B]);
  });

  test("a model with no labels of its own: through the store a scan names", async () => {
    const condition: FindWhereProperty<any> =
      await RelatedRecordReach.getCondition(
        reachOf(DataSecurityScan, "rowsRead", READERS["onPayments"]!)!,
        inProject(READERS["onPayments"]!),
      );

    expect(sqlOf(condition)).toContain(`"record"."dataStoreId"`);
    expect(sqlOf(condition)).toContain(`"DataStoreLabel"`);
  });

  test("a model read through another record: through that record's own rule", async () => {
    const condition: FindWhereProperty<any> =
      await RelatedRecordReach.getCondition(
        reachOf(SecurityPlaybookRun, "status", READERS["onPayments"]!)!,
        inProject(READERS["onPayments"]!),
      );

    expect(sqlOf(condition)).toContain(`"record"."securityCaseId"`);
    expect(sqlOf(condition)).toContain(`FROM "SecurityCase"`);
  });

  test("none: no record at all", async () => {
    const condition: FindWhereProperty<any> =
      await RelatedRecordReach.getCondition(
        reachOf(DataStore, "sensitivity", [
          VIEWER,
          allow(Permission.SecurityViewer, { scope: PermissionScope.All }),
          block(Permission.ReadDataStore, []),
        ])!,
        inProject([]),
      );

    expect(sqlOf(condition)).toBe("(FALSE)");
  });
});

describe("a select through a relation", () => {
  test("only the held columns whose reach narrows are kept; a store's name, the relation's own, is not", () => {
    const kept: Array<RelatedColumnsKept> =
      RelatedRecordReach.getRelatedColumnsKept(
        DataAsset,
        {
          name: true,
          dataStore: { _id: true, name: true, sensitivity: true },
        } as never,
        inProject(READERS["ownedOnly"]!),
      );

    expect(kept.length).toBe(1);
    expect(kept[0]!.relation).toBe("dataStore");
    expect(kept[0]!.relatedModelType).toBe(DataStore);
    expect(
      kept[0]!.kept.map((column: RelatedColumnKept): string => {
        return column.column;
      }),
    ).toEqual(["sensitivity"]);
  });

  test("nothing kept over the whole project, for root, or across projects (weighed a project at a time)", () => {
    const select: unknown = { dataStore: { sensitivity: true } };

    expect(
      RelatedRecordReach.getRelatedColumnsKept(
        DataAsset,
        select as never,
        inProject(READERS["overTheProject"]!),
      ),
    ).toEqual([]);
    expect(
      RelatedRecordReach.getRelatedColumnsKept(DataAsset, select as never, {
        isRoot: true,
      }),
    ).toEqual([]);

    const props: DatabaseCommonInteractionProps = acrossProjects(
      READERS["onPayments"]!,
      READERS["overTheProject"]!,
    );

    expect(
      RelatedRecordReach.getRelatedColumnsKept(
        DataAsset,
        select as never,
        props,
      ),
    ).toEqual([]);
    expect(
      Array.from(
        RelatedRecordReach.getRelatedColumnsKeptByProject(
          DataAsset,
          select as never,
          props,
        ).keys(),
      ),
    ).toEqual([PROJECT.toString().toLowerCase()]);
  });

  test("the related records the reach does not keep are read without the column, in one lookup per reach", async () => {
    const rows: Array<Dictionary<unknown>> = [
      {
        _id: "device-a",
        probe: { _id: PROBE_A, name: "a", snmpTrapReceiver: { port: 162 } },
      },
      {
        _id: "device-b",
        probe: { _id: PROBE_B, name: "b", snmpTrapReceiver: { port: 162 } },
      },
      { _id: "device-c", probe: null },
      // A related record read without its id is left without the column.
      { _id: "device-d", probe: { name: "d", snmpTrapReceiver: { port: 9 } } },
    ];

    const rowsOfProbes: Array<UserPermission> = [
      allow(Permission.ReadNetworkDevice, { scope: PermissionScope.All }),
      allow(Permission.ReadProjectProbe, { scope: PermissionScope.All }),
      block(Permission.ReadProjectProbe, [PAYMENTS]),
    ];
    const props: DatabaseCommonInteractionProps = inProject(rowsOfProbes);
    const asked: Array<string> = [];

    await RelatedRecordReach.withholdRelatedColumnsKept({
      modelType: NetworkDevice,
      rows: rows as unknown as Array<NetworkDevice>,
      kept: RelatedRecordReach.getRelatedColumnsKept(
        NetworkDevice,
        { probe: { _id: true, snmpTrapReceiver: true } },
        props,
      ),
      props: props,
      findRelatedIds: async (
        relatedModelType: { new (): BaseModel },
        query: Query<BaseModel>,
      ): Promise<Array<string>> => {
        expect(relatedModelType).toBe(Probe);
        asked.push(JSON.stringify(valuesOf(query._id as never)));
        return [PROBE_B];
      },
    });

    expect(
      (rows[0]!["probe"] as Dictionary<unknown>)["snmpTrapReceiver"],
    ).toBeUndefined();
    expect((rows[0]!["probe"] as Dictionary<unknown>)["name"]).toBe("a");
    expect(
      (rows[1]!["probe"] as Dictionary<unknown>)["snmpTrapReceiver"],
    ).toEqual({ port: 162 });
    expect(rows[2]!["probe"]).toBeNull();
    expect(
      (rows[3]!["probe"] as Dictionary<unknown>)["snmpTrapReceiver"],
    ).toBeUndefined();

    expect(asked.length).toBe(1);
    expect(asked[0]).toContain(PROBE_A);
    expect(asked[0]).toContain(PROBE_B);
  });

  test("a reach of none leaves the column out everywhere and asks nothing", async () => {
    const rows: Array<Dictionary<unknown>> = [
      {
        _id: "asset-a",
        dataStore: { _id: STORE_A, sensitivity: "Restricted" },
      },
    ];
    const rowsOfReader: Array<UserPermission> = [
      VIEWER,
      allow(Permission.SecurityViewer, { scope: PermissionScope.All }),
      block(Permission.ReadDataStore, []),
    ];
    const props: DatabaseCommonInteractionProps = inProject(rowsOfReader);
    let lookups: number = 0;

    await RelatedRecordReach.withholdRelatedColumnsKept({
      modelType: DataAsset,
      rows: rows as unknown as Array<DataAsset>,
      kept: RelatedRecordReach.getRelatedColumnsKept(
        DataAsset,
        { dataStore: { _id: true, sensitivity: true } } as never,
        props,
      ),
      props: props,
      findRelatedIds: async (): Promise<Array<string>> => {
        lookups++;
        return [STORE_A];
      },
    });

    expect(lookups).toBe(0);
    expect(
      (rows[0]!["dataStore"] as Dictionary<unknown>)["sensitivity"],
    ).toBeUndefined();
  });

  test("a read that cannot leave the column out per record is refused it; one that can reads it", () => {
    const select: unknown = {
      name: true,
      dataStore: { _id: true, sensitivity: true },
    };

    expect(() => {
      QueryPermission.checkRelationQueryPermission(
        DataAsset,
        {},
        select as never,
        inProject(READERS["ownedOnly"]!),
      );
    }).toThrow(
      new NotAuthorizedException(
        RelatedRecordReach.getSelectRefusal({
          reach: reachOf(DataStore, "sensitivity", READERS["ownedOnly"]!)!,
          column: "sensitivity",
          relationColumn: "dataStore",
          modelName: new DataAsset().singularName || "",
        }),
      ),
    );

    expect(() => {
      QueryPermission.checkRelationQueryPermission(
        DataAsset,
        {},
        select as never,
        inProject(READERS["ownedOnly"]!),
        { relatedColumnsWithheldPerRecord: true },
      );
    }).not.toThrow();

    // Over the whole project, nothing to leave out: every read reads it.
    expect(() => {
      QueryPermission.checkRelationQueryPermission(
        DataAsset,
        {},
        select as never,
        inProject(READERS["overTheProject"]!),
      );
    }).not.toThrow();
  });
});

describe("a filter through a relation", () => {
  test("by a held column: the reach's condition under the relation, beside the filter, which stays", async () => {
    const query: Dictionary<unknown> = { dataStore: { riskScore: 91 } };

    const narrowed: Dictionary<unknown> =
      await RelatedRecordReach.addToRelationFilters(
        DataAsset,
        query,
        inProject(READERS["onPayments"]!),
      );

    const relation: Dictionary<unknown> = narrowed[
      "dataStore"
    ] as Dictionary<unknown>;

    expect(relation["riskScore"]).toBe(91);
    expect(sqlOf(relation["_id"] as never)).toContain(`"DataStoreLabel"`);
    // The query handed in is left as it was.
    expect(query).toEqual({ dataStore: { riskScore: 91 } });
  });

  test("the caller's own filter on the related record's id is kept beside the condition", async () => {
    const narrowed: Dictionary<unknown> =
      await RelatedRecordReach.addToRelationFilters(
        DataAsset,
        { dataStore: { _id: STORE_A, riskScore: 91 } },
        inProject(READERS["blockedOnPayments"]!),
      );

    const relationId: FindOperator<unknown> = (
      narrowed["dataStore"] as Dictionary<unknown>
    )["_id"] as FindOperator<unknown>;

    expect(relationId.type).toBe("and");
  });

  test("by a store's name, the relation's own label: left as sent", async () => {
    const query: Dictionary<unknown> = {
      dataStore: { name: new Search("payments") },
    };

    expect(
      await RelatedRecordReach.addToRelationFilters(
        DataAsset,
        query,
        inProject(READERS["onPayments"]!),
      ),
    ).toBe(query);
  });

  test("over the whole project, or as root: left as sent", async () => {
    const query: Dictionary<unknown> = { dataStore: { riskScore: 91 } };

    expect(
      await RelatedRecordReach.addToRelationFilters(
        DataAsset,
        query,
        inProject(READERS["overTheProject"]!),
      ),
    ).toBe(query);
    expect(
      await RelatedRecordReach.addToRelationFilters(DataAsset, query, {
        isRoot: true,
      }),
    ).toBe(query);
  });

  test("a level deeper, by the deeper model's rule: a scan's counts through a finding's last scan", async () => {
    const narrowed: Dictionary<unknown> =
      await RelatedRecordReach.addToRelationFilters(
        DataStoreFinding,
        { lastScan: { rowsRead: 3300 } },
        inProject([
          allow(Permission.ReadDataStoreFinding, {
            scope: PermissionScope.All,
          }),
          allow(Permission.SecurityViewer, {
            scope: PermissionScope.Labels,
            labelIds: [PAYMENTS],
          }),
        ]),
      );

    expect(
      sqlOf((narrowed["lastScan"] as Dictionary<unknown>)["_id"] as never),
    ).toContain(`"record"."dataStoreId"`);
  });
});

describe("an order through a relation", () => {
  const BY_RISK: Dictionary<unknown> = {
    dataStore: { riskScore: SortOrder.Descending },
  };

  const refusal: string =
    ColumnRefusalMessage.getRelationSortOutsideReachRefusal({
      column: "riskScore",
      relatedModelName: new DataStore().singularName || "",
      relatedModelPluralName: new DataStore().pluralName || "",
      relationColumn: "dataStore",
    });

  const repositoryFinding: (
    found: BaseModel | null,
  ) => Repository<BaseModel> = (
    found: BaseModel | null,
  ): Repository<BaseModel> => {
    const repository: Repository<BaseModel> = dataSource.getRepository(
      DataAsset,
    ) as unknown as Repository<BaseModel>;

    jest.spyOn(repository, "findOne").mockResolvedValue(found as never);

    return repository;
  };

  test("refused where a row the read matches names a store outside the reach", async () => {
    jest
      .spyOn(OwnedScopePermission, "getOwnedRecordsCondition")
      .mockResolvedValue({
        columnName: null,
        condition: QueryHelper.any([STORE_B]),
      } as never);

    await expect(
      RelatedRecordReach.checkRelationSortOfRows({
        modelType: DataAsset,
        sort: BY_RISK,
        where: { projectId: PROJECT.toString() },
        props: inProject(READERS["ownedOnly"]!),
        repository: repositoryFinding(new DataAsset()),
        withDeleted: false,
      }),
    ).rejects.toThrow(refusal);
  });

  test("as asked where every row names a store in the reach", async () => {
    jest
      .spyOn(OwnedScopePermission, "getOwnedRecordsCondition")
      .mockResolvedValue({
        columnName: null,
        condition: QueryHelper.any([STORE_B]),
      } as never);

    await expect(
      RelatedRecordReach.checkRelationSortOfRows({
        modelType: DataAsset,
        sort: BY_RISK,
        where: { projectId: PROJECT.toString() },
        props: inProject(READERS["ownedOnly"]!),
        repository: repositoryFinding(null),
        withDeleted: false,
      }),
    ).resolves.toBeUndefined();
  });

  test("across projects, refused when a project's reach narrows, without asking the rows", async () => {
    await expect(
      RelatedRecordReach.checkRelationSortOfRows({
        modelType: DataAsset,
        sort: BY_RISK,
        where: {},
        props: acrossProjects(
          READERS["overTheProject"]!,
          READERS["onPayments"]!,
        ),
        repository: repositoryFinding(null),
        withDeleted: false,
      }),
    ).rejects.toThrow(refusal);
  });

  test("by a store's name, or over the whole project: as asked", async () => {
    await expect(
      RelatedRecordReach.checkRelationSortOfRows({
        modelType: DataAsset,
        sort: { dataStore: { name: SortOrder.Ascending } },
        where: {},
        props: inProject(READERS["ownedOnly"]!),
        repository: repositoryFinding(new DataAsset()),
        withDeleted: false,
      }),
    ).resolves.toBeUndefined();
    await expect(
      RelatedRecordReach.checkRelationSortOfRows({
        modelType: DataAsset,
        sort: BY_RISK,
        where: {},
        props: inProject(READERS["overTheProject"]!),
        repository: repositoryFinding(new DataAsset()),
        withDeleted: false,
      }),
    ).resolves.toBeUndefined();
  });

  test("through two relations, refused before the read for a reader whose reach narrows", () => {
    const sort: Dictionary<unknown> = {
      securityPlaybookRun: { securityCase: { title: SortOrder.Ascending } },
    };
    const rows: Array<UserPermission> = [
      allow(Permission.SecurityViewer, {
        scope: PermissionScope.Labels,
        labelIds: [PAYMENTS],
      }),
    ];

    expect(() => {
      SortValidator.checkSortPermission({
        modelType: SecurityBlock,
        query: {},
        sort: sort,
        props: inProject(rows),
      });
    }).toThrow(
      RelatedRecordReach.getDeepSortRefusal({
        relatedModelType: new SecurityPlaybookRun().getTableColumnMetadata(
          "securityCase",
        )!.modelType as { new (): BaseModel },
        column: "title",
        relationPath: "securityPlaybookRun.securityCase",
        props: inProject(rows),
      })!,
    );

    expect(() => {
      SortValidator.checkSortPermission({
        modelType: SecurityBlock,
        query: {},
        sort: sort,
        props: inProject([
          allow(Permission.SecurityViewer, { scope: PermissionScope.All }),
        ]),
      });
    }).not.toThrow();
  });
});
