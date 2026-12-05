import Services from "../../../Server/Services/Index";
import DatabaseService from "../../../Server/Services/DatabaseService";
import MonitorService from "../../../Server/Services/MonitorService";
import OwnedScopePermission from "../../../Server/Types/Database/Permissions/OwnedScopePermission";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import BadDataException from "../../../Types/Exception/BadDataException";
import DatabaseNotConnectedException from "../../../Types/Exception/DatabaseNotConnectedException";
import NotAuthenticatedException from "../../../Types/Exception/NotAuthenticatedException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import UserType from "../../../Types/UserType";
import { afterEach, describe, expect, it, jest } from "@jest/globals";
import type { SpyInstance } from "jest-mock";

// Every refusal below is deliberate; @CaptureSpan logs each one's stack.
jest.mock("../../../Server/Utils/Logger");

/*
 * A GROUPED COUNT TELLS NO MORE THAN A LIST WOULD (#12436, #12442).
 *
 * POST <path>/count-by-group answers for every table with a CRUD API, and
 * how many records hold each value of a column says what the column holds
 * on each of them. A list read keeps some of that from some readers. Held
 * here, over every service the server registers, with no database (a read
 * that gets past every check meets DatabaseNotConnectedException):
 *
 *   - a column the reader reads only on the records they or their teams own
 *     (OwnedScopePermission.getColumnsKeptToOwners) is never grouped on: a
 *     list leaves it out of the others, and an order by it is refused;
 *   - no column that is secret, encrypted, hashed, shown once, unique or
 *     the record's own id is grouped on, on any table;
 *   - a service whose own read hooks keep records from some readers is
 *     refused, unless it narrows a grouped count as its count does, in the
 *     class that declares those hooks - incidents and exception groups;
 *   - someone who is not signed in, with no API key, is refused the grouped
 *     count of every table a list refuses them, before anything is read.
 *
 * What the reads let through, against a real database, is
 * CountByGroupReadsWhatAListReadsPostgres's.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12436000-0000-4000-8000-00000000c0de",
);

// The read hooks a service may keep records from some readers with.
const READ_HOOKS: ReadonlyArray<string> = [
  "onBeforeFind",
  "findBy",
  "countBy",
  "onCountSuccess",
];

const databaseServices: Array<DatabaseService<BaseModel>> = (
  Services as Array<unknown>
).filter((service: unknown): service is DatabaseService<BaseModel> => {
  return service instanceof DatabaseService;
});

// The class up from the service's own that declares a method, if any does.
function declaringClassOf(service: unknown, method: string): unknown {
  let owner: unknown = Object.getPrototypeOf(service);

  while (owner && !Object.prototype.hasOwnProperty.call(owner, method)) {
    owner = Object.getPrototypeOf(owner);
  }

  return owner;
}

function modelNameOf(service: DatabaseService<BaseModel>): string {
  return service.modelType.name;
}

function memberProps(): DatabaseCommonInteractionProps {
  const tenantPermission: UserTenantAccessPermission = {
    projectId: PROJECT_ID,
    _type: "UserTenantAccessPermission",
    permissions: [
      {
        _type: "UserPermission",
        permission: Permission.ProjectMember,
        labelIds: [],
        isBlockPermission: false,
      },
    ],
  };

  return {
    userId: ObjectID.generate(),
    tenantId: PROJECT_ID,
    userType: UserType.User,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: tenantPermission,
    },
  };
}

async function refusalOf(promise: Promise<unknown>): Promise<Error> {
  try {
    await promise;
  } catch (error) {
    return error as Error;
  }

  throw new Error("The grouped count answered, where it was to refuse.");
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a column the reader reads only on the records they own", () => {
  it("is never grouped on: refused before anything is read, as an order by it is", async () => {
    const kept: SpyInstance = jest
      .spyOn(OwnedScopePermission, "getColumnsKeptToOwners")
      .mockReturnValue([
        "currentMonitorStatusId",
      ] as never) as unknown as SpyInstance;
    const aggregate: SpyInstance = jest.spyOn(
      MonitorService,
      "aggregateBy",
    ) as unknown as SpyInstance;
    const props: DatabaseCommonInteractionProps = memberProps();

    const error: Error = await refusalOf(
      MonitorService.countByGroup({
        query: { projectId: PROJECT_ID },
        groupBy: ["disableActiveMonitoring", "currentMonitorStatusId"],
        props: props,
      }),
    );

    expect(error).toBeInstanceOf(NotAuthorizedException);
    expect(error.message).toBe(
      "Your access lets you read the Current Monitor Status ID only of the Monitors you or your teams own, so you cannot count Monitors by it.",
    );
    expect(kept).toHaveBeenCalledWith(MonitorService.modelType, props);
    expect(aggregate).not.toHaveBeenCalled();
  });

  it("is grouped on by a reader who reads it on every record", async () => {
    jest
      .spyOn(OwnedScopePermission, "getColumnsKeptToOwners")
      .mockReturnValue([] as never);

    const error: Error = await refusalOf(
      MonitorService.countByGroup({
        query: { projectId: PROJECT_ID },
        groupBy: ["currentMonitorStatusId"],
        props: memberProps(),
      }),
    );

    // Past every check: on to the database.
    expect(error).toBeInstanceOf(DatabaseNotConnectedException);
  });
});

describe("the columns no grouped count groups on, on any table", () => {
  it("secret, encrypted, hashed, shown once, unique, or the record's own id: refused before anything is read", async () => {
    let refusedColumns: number = 0;

    for (const service of databaseServices) {
      if (!service.canCountByGroup()) {
        continue;
      }

      const model: BaseModel = new service.modelType();

      for (const column of model.getTableColumns().columns) {
        const metadata: TableColumnMetadata =
          model.getTableColumnMetadata(column);

        if (
          column !== "_id" &&
          !metadata.secret &&
          !metadata.encrypted &&
          !metadata.hashed &&
          !metadata.shownOnce &&
          !metadata.unique
        ) {
          continue;
        }

        const error: Error = await refusalOf(
          service.countByGroup({
            query: {},
            groupBy: [column],
            props: { isRoot: true },
          }),
        );

        expect([modelNameOf(service), column, error]).toEqual([
          modelNameOf(service),
          column,
          expect.any(BadDataException),
        ]);
        expect(error.message).toContain(`Can't group by "${column}"`);
        refusedColumns++;
      }
    }

    // Every table's own id at least, and the secrets beside them.
    expect(refusedColumns).toBeGreaterThan(400);
  });
});

describe("the services whose own read hooks keep records from some readers", () => {
  it("are refused, but the two that narrow a grouped count as their count does, in the class that declares their hooks", () => {
    const answered: Array<string> = [];

    for (const service of databaseServices) {
      const hooks: Array<unknown> = READ_HOOKS.map((hook: string): unknown => {
        return declaringClassOf(service, hook);
      });
      const hasReadHookOfItsOwn: boolean = hooks.some(
        (declaredIn: unknown): boolean => {
          return declaredIn !== DatabaseService.prototype;
        },
      );

      if (!hasReadHookOfItsOwn) {
        // Read as DatabaseService reads: answered.
        expect([modelNameOf(service), service.canCountByGroup()]).toEqual([
          modelNameOf(service),
          true,
        ]);
        continue;
      }

      if (service.canCountByGroup()) {
        answered.push(modelNameOf(service));

        // Each of its own hooks is declared where its narrowing is.
        const narrowedIn: unknown = declaringClassOf(
          service,
          "narrowGroupedCountQuery",
        );

        expect(narrowedIn).not.toBe(DatabaseService.prototype);

        for (const declaredIn of hooks) {
          expect([
            modelNameOf(service),
            declaredIn === DatabaseService.prototype ||
              declaredIn === narrowedIn,
          ]).toEqual([modelNameOf(service), true]);
        }
      }
    }

    /*
     * A service added here narrows its grouped count's query exactly as its
     * read hooks narrow a list (narrowGroupedCountQuery, held alike by
     * ParallelListCountReadHooksGuard).
     */
    expect(answered.sort()).toEqual(["Incident", "TelemetryException"]);
  });

  it("refused, they say to count one value at a time, before anything is read", async () => {
    const refused: Array<DatabaseService<BaseModel>> = databaseServices.filter(
      (service: DatabaseService<BaseModel>): boolean => {
        return !service.canCountByGroup();
      },
    );

    expect(refused.length).toBeGreaterThan(10);

    for (const service of refused) {
      const error: Error = await refusalOf(
        service.countByGroup({
          query: {},
          groupBy: ["projectId"],
          props: { isRoot: true },
        }),
      );

      expect(error).toBeInstanceOf(BadDataException);
      expect(error.message).toMatch(
        /can't be counted by group\. Count them with \/count, one value at a time\.$/,
      );
    }
  });
});

describe("someone not signed in, with no API key", () => {
  it("is refused the grouped count of every table a list refuses them, before anything is read", async () => {
    const anonymous: DatabaseCommonInteractionProps = {
      userType: UserType.Public,
      tenantId: PROJECT_ID,
    };
    const readByAnyone: Array<string> = [];
    let refusedTables: number = 0;

    for (const service of databaseServices) {
      if (!service.canCountByGroup()) {
        continue;
      }

      const model: BaseModel = new service.modelType();
      const isReadByAnyone: boolean = model
        .getReadPermissions()
        .includes(Permission.Public);

      /*
       * The first column the table may be grouped on: the others are
       * refused by what they are, before who asks is weighed.
       */
      let answer: Error | null = null;

      for (const column of model.getTableColumns().columns) {
        const error: Error = await refusalOf(
          service.countByGroup({
            query: {},
            groupBy: [column],
            props: anonymous,
          }),
        );

        if (
          error instanceof BadDataException &&
          error.message.startsWith(`Can't group by "${column}"`)
        ) {
          continue;
        }

        answer = error;
        break;
      }

      if (!answer) {
        continue;
      }

      if (isReadByAnyone) {
        // As a list of it is read: on to the database.
        expect([modelNameOf(service), answer]).toEqual([
          modelNameOf(service),
          expect.any(DatabaseNotConnectedException),
        ]);
        readByAnyone.push(modelNameOf(service));
        continue;
      }

      expect([modelNameOf(service), answer]).toEqual([
        modelNameOf(service),
        expect.any(NotAuthenticatedException),
      ]);
      refusedTables++;
    }

    // The resellers OneUptime lists on its own site, and nothing else.
    expect(readByAnyone).toEqual(["Reseller"]);
    expect(refusedTables).toBeGreaterThan(400);
  });
});
