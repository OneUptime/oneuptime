jest.mock("../../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn().mockReturnValue(null),
      isConnected: jest.fn().mockReturnValue(false),
    },
  };
});

import ActiveIncidentsQuery from "../../../../Server/Utils/Incident/ActiveIncidentsQuery";
import IncidentStateService from "../../../../Server/Services/IncidentStateService";
import Query from "../../../../Server/Types/Database/Query";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentState from "../../../../Models/DatabaseModels/IncidentState";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../../../Types/BaseDatabase/Includes";
import Search from "../../../../Types/BaseDatabase/Search";
import NotEqual from "../../../../Types/BaseDatabase/NotEqual";
import BadDataException from "../../../../Types/Exception/BadDataException";
import ObjectID from "../../../../Types/ObjectID";
import Permission, {
  UserGlobalAccessPermission,
} from "../../../../Types/Permission";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * THE INCIDENTS THAT ARE NOT RESOLVED YET, ACROSS PROJECTS (#12604).
 *
 * ActiveIncidentsQuery narrows a read of incidents to the states each
 * project counts as not resolved. It only ever narrows: what the caller
 * may read is decided after it, project by project (TenantPermission), and
 * ActiveIncidentsAcrossProjectsPostgres holds the whole read to that over
 * HTTP. Here: which projects' states are looked up, that the states come
 * from the project's own list by the one rule (a state after Resolved is
 * resolved too), that they go as one array parameter, and what the caller's
 * own filter on the state does.
 */

interface RawOperator {
  type: string;
  objectLiteralParameters: Record<string, unknown>;
  getSql: (aliasPath: string) => string;
}

function asRaw(operator: unknown): RawOperator {
  expect(operator).toBeInstanceOf(FindOperator);
  return operator as unknown as RawOperator;
}

// The state ids a narrowed query keeps, lower-cased; null for "none at all".
function stateIdsKeptBy(query: Query<Incident>): Array<string> | null {
  const operator: RawOperator = asRaw(
    (query as Record<string, unknown>)["currentIncidentStateId"],
  );
  const sql: string = operator.getSql('"Incident"."currentIncidentStateId"');

  if (sql === "TRUE = FALSE") {
    return null;
  }

  const names: Array<string> = Object.keys(operator.objectLiteralParameters);

  expect(names).toHaveLength(1);
  expect(sql).toBe(
    `("Incident"."currentIncidentStateId" = ANY(CAST(:${names[0]} AS uuid[])))`,
  );

  return (operator.objectLiteralParameters[names[0]!] as Array<string>)
    .map((id: string): string => {
      return id.toLowerCase();
    })
    .sort();
}

const PROJECT_A: ObjectID = new ObjectID(
  "12604000-0000-4000-8000-00000000000a",
);
const PROJECT_B: ObjectID = new ObjectID(
  "12604000-0000-4000-8000-00000000000b",
);
const PROJECT_C: ObjectID = new ObjectID(
  "12604000-0000-4000-8000-00000000000c",
);

const A_CREATED: string = "12604000-0000-4000-8000-0000000000a1";
const A_ACKNOWLEDGED: string = "12604000-0000-4000-8000-0000000000a2";
const A_RESOLVED: string = "12604000-0000-4000-8000-0000000000a3";
const A_CLOSED: string = "12604000-0000-4000-8000-0000000000a4";
const B_CREATED: string = "12604000-0000-4000-8000-0000000000b1";
const B_MITIGATED: string = "12604000-0000-4000-8000-0000000000b2";
const B_RESOLVED: string = "12604000-0000-4000-8000-0000000000b3";

function state(data: {
  id: string;
  name: string;
  order: number;
  isCreatedState?: boolean;
  isAcknowledgedState?: boolean;
  isResolvedState?: boolean;
}): IncidentState {
  const incidentState: IncidentState = new IncidentState();
  incidentState._id = data.id;
  incidentState.name = data.name;
  incidentState.order = data.order;
  incidentState.isCreatedState = Boolean(data.isCreatedState);
  incidentState.isAcknowledgedState = Boolean(data.isAcknowledgedState);
  incidentState.isResolvedState = Boolean(data.isResolvedState);
  return incidentState;
}

/*
 * Each project's states, as its list reads them. Project A has a state of
 * its own after Resolved ("Closed"), which counts as resolved though it is
 * not flagged; project B one between Created and Resolved ("Mitigated"),
 * which is not.
 */
const STATES_BY_PROJECT: Record<string, Array<IncidentState>> = {
  [PROJECT_A.toString()]: [
    state({ id: A_CREATED, name: "Created", order: 1, isCreatedState: true }),
    state({
      id: A_ACKNOWLEDGED,
      name: "Acknowledged",
      order: 2,
      isAcknowledgedState: true,
    }),
    state({
      id: A_RESOLVED,
      name: "Resolved",
      order: 3,
      isResolvedState: true,
    }),
    state({ id: A_CLOSED, name: "Closed", order: 4 }),
  ],
  [PROJECT_B.toString()]: [
    state({ id: B_CREATED, name: "Created", order: 1, isCreatedState: true }),
    state({ id: B_MITIGATED, name: "Mitigated", order: 2 }),
    state({
      id: B_RESOLVED,
      name: "Resolved",
      order: 3,
      isResolvedState: true,
    }),
  ],
  [PROJECT_C.toString()]: [],
};

/*
 * The state service's read of a project's list, answered from
 * STATES_BY_PROJECT: everything above it - the rule, the order, the cache -
 * is the real service's. Records the projects read, and as whom.
 */
function answerStateReads(): Array<{ projectId: string; isRoot: boolean }> {
  const reads: Array<{ projectId: string; isRoot: boolean }> = [];

  jest.spyOn(IncidentStateService, "findBy").mockImplementation((async (data: {
    query: { projectId: ObjectID };
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<IncidentState>> => {
    const projectId: string = data.query.projectId.toString();
    reads.push({ projectId: projectId, isRoot: data.props.isRoot === true });
    return STATES_BY_PROJECT[projectId] || [];
  }) as never);

  return reads;
}

function memberAcrossProjects(
  projectIds: Array<ObjectID>,
): DatabaseCommonInteractionProps {
  return {
    userId: ObjectID.generate(),
    isMultiTenantRequest: true,
    userGlobalAccessPermission: {
      _type: "UserGlobalAccessPermission",
      projectIds: projectIds,
      globalPermissions: [Permission.Public, Permission.User],
    } as UserGlobalAccessPermission,
  };
}

const UNRESOLVED_OF_A_AND_B: Array<string> = [
  A_CREATED,
  A_ACKNOWLEDGED,
  B_CREATED,
  B_MITIGATED,
].sort();

afterEach(() => {
  jest.restoreAllMocks();
});

describe("which projects a read of active incidents is of", () => {
  test("a request in one project: that project alone, whatever projects the caller belongs to", () => {
    const props: DatabaseCommonInteractionProps = {
      ...memberAcrossProjects([PROJECT_A, PROJECT_B]),
      isMultiTenantRequest: false,
      tenantId: PROJECT_B,
    };

    expect(
      ActiveIncidentsQuery.getProjectIdsOfRead(props).map(
        (id: ObjectID): string => {
          return id.toString();
        },
      ),
    ).toEqual([PROJECT_B.toString()]);
  });

  test("a request across projects: every project the caller belongs to, each once", () => {
    const props: DatabaseCommonInteractionProps = {
      ...memberAcrossProjects([
        PROJECT_A,
        PROJECT_B,
        new ObjectID(PROJECT_A.toString().toUpperCase()),
      ]),
      // The project the Dashboard has open says nothing across projects.
      tenantId: PROJECT_C,
    };

    expect(
      ActiveIncidentsQuery.getProjectIdsOfRead(props).map(
        (id: ObjectID): string => {
          return id.toString().toLowerCase();
        },
      ),
    ).toEqual([PROJECT_A.toString(), PROJECT_B.toString()]);
  });

  test("a request for no project reads the caller's projects, as TenantPermission does", () => {
    const props: DatabaseCommonInteractionProps = {
      ...memberAcrossProjects([PROJECT_A]),
      isMultiTenantRequest: false,
    };

    expect(
      ActiveIncidentsQuery.getProjectIdsOfRead(props).map(
        (id: ObjectID): string => {
          return id.toString();
        },
      ),
    ).toEqual([PROJECT_A.toString()]);
  });

  test("a caller with no project reads none", () => {
    expect(
      ActiveIncidentsQuery.getProjectIdsOfRead({ isMultiTenantRequest: true }),
    ).toEqual([]);
    expect(ActiveIncidentsQuery.getProjectIdsOfRead({})).toEqual([]);
  });
});

describe("the states an incident is still open in, by each project's own list", () => {
  test("a state after Resolved is resolved too; one between Created and Resolved is not", async () => {
    const reads: Array<{ projectId: string; isRoot: boolean }> =
      answerStateReads();

    const stateIds: Array<ObjectID> =
      await ActiveIncidentsQuery.getUnresolvedStateIds([
        PROJECT_A,
        PROJECT_B,
        PROJECT_C,
      ]);

    expect(
      stateIds
        .map((id: ObjectID): string => {
          return id.toString().toLowerCase();
        })
        .sort(),
    ).toEqual(UNRESOLVED_OF_A_AND_B);

    // Read as OneUptime: the states are never sent back, only matched against.
    expect(
      reads
        .map((read: { projectId: string; isRoot: boolean }): string => {
          return `${read.projectId} ${read.isRoot}`;
        })
        .sort(),
    ).toEqual([
      `${PROJECT_A.toString()} true`,
      `${PROJECT_B.toString()} true`,
      `${PROJECT_C.toString()} true`,
    ]);
  });

  test("no projects: nothing is read", async () => {
    const reads: Array<{ projectId: string; isRoot: boolean }> =
      answerStateReads();

    expect(await ActiveIncidentsQuery.getUnresolvedStateIds([])).toEqual([]);
    expect(reads).toEqual([]);
  });

  test("a few projects at a time, however many the caller belongs to", async () => {
    const projectIds: Array<ObjectID> = [];

    for (let index: number = 0; index < 30; index++) {
      projectIds.push(ObjectID.generate());
    }

    let inFlight: number = 0;
    let mostAtOnce: number = 0;

    jest
      .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
      .mockImplementation((async (
        projectId: ObjectID,
      ): Promise<Array<ObjectID>> => {
        inFlight++;
        mostAtOnce = Math.max(mostAtOnce, inFlight);
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 1);
        });
        inFlight--;
        return [new ObjectID(projectId.toString())];
      }) as never);

    const stateIds: Array<ObjectID> =
      await ActiveIncidentsQuery.getUnresolvedStateIds(projectIds);

    expect(stateIds).toHaveLength(30);
    expect(mostAtOnce).toBeGreaterThan(1);
    expect(mostAtOnce).toBeLessThanOrEqual(
      ActiveIncidentsQuery.PROJECT_CONCURRENCY,
    );
  });

  test("a project whose states cannot be read fails the read, rather than leaving its incidents out unsaid", async () => {
    jest
      .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
      .mockRejectedValue(new Error("connection lost") as never);

    await expect(
      ActiveIncidentsQuery.getUnresolvedStateIds([PROJECT_A]),
    ).rejects.toThrow("connection lost");
  });
});

describe("narrowing a read to the incidents that are not resolved", () => {
  test("keeps the open states of every project the read is of, as one array parameter", async () => {
    answerStateReads();

    const narrowed: Query<Incident> = await ActiveIncidentsQuery.narrowToActive(
      {
        query: {},
        props: memberAcrossProjects([PROJECT_A, PROJECT_B]),
      },
    );

    expect(stateIdsKeptBy(narrowed)).toEqual(UNRESOLVED_OF_A_AND_B);
  });

  test("a request in one project keeps that project's open states alone", async () => {
    answerStateReads();

    const narrowed: Query<Incident> = await ActiveIncidentsQuery.narrowToActive(
      {
        query: {},
        props: {
          ...memberAcrossProjects([PROJECT_A, PROJECT_B]),
          isMultiTenantRequest: false,
          tenantId: PROJECT_B,
        },
      },
    );

    expect(stateIdsKeptBy(narrowed)).toEqual([B_CREATED, B_MITIGATED].sort());
  });

  test("keeps every other condition of the caller's, and changes nothing the caller sent", async () => {
    answerStateReads();

    const asked: Query<Incident> = {
      title: new Search("checkout"),
      projectId: PROJECT_A,
      currentIncidentState: {
        isCreatedState: true,
      } as never,
    };

    const narrowed: Query<Incident> = await ActiveIncidentsQuery.narrowToActive(
      {
        query: asked,
        props: memberAcrossProjects([PROJECT_A, PROJECT_B]),
      },
    );

    expect(narrowed.title).toBe(asked.title);
    expect(narrowed.projectId).toBe(PROJECT_A);
    expect(narrowed.currentIncidentState).toEqual({ isCreatedState: true });
    expect(stateIdsKeptBy(narrowed)).toEqual(UNRESOLVED_OF_A_AND_B);

    // The caller's own object is left as it was.
    expect(
      (asked as Record<string, unknown>)["currentIncidentStateId"],
    ).toBeUndefined();
  });

  test("no query at all is a read of every active incident", async () => {
    answerStateReads();

    for (const query of [null, undefined]) {
      const narrowed: Query<Incident> =
        await ActiveIncidentsQuery.narrowToActive({
          query: query,
          props: memberAcrossProjects([PROJECT_A]),
        });

      expect(Object.keys(narrowed)).toEqual(["currentIncidentStateId"]);
      expect(stateIdsKeptBy(narrowed)).toEqual(
        [A_CREATED, A_ACKNOWLEDGED].sort(),
      );
    }
  });

  test("a caller in no project, or in projects with no open state, matches nothing", async () => {
    answerStateReads();

    const noProject: Query<Incident> =
      await ActiveIncidentsQuery.narrowToActive({
        query: {},
        props: { isMultiTenantRequest: true, userId: ObjectID.generate() },
      });

    expect(stateIdsKeptBy(noProject)).toBeNull();

    const noOpenState: Query<Incident> =
      await ActiveIncidentsQuery.narrowToActive({
        query: {},
        props: memberAcrossProjects([PROJECT_C]),
      });

    expect(stateIdsKeptBy(noOpenState)).toBeNull();
  });

  describe("the caller's own filter on the state", () => {
    test("one open state: that state alone", async () => {
      answerStateReads();

      for (const asked of [
        new ObjectID(B_MITIGATED),
        B_MITIGATED,
        B_MITIGATED.toUpperCase(),
      ]) {
        const narrowed: Query<Incident> =
          await ActiveIncidentsQuery.narrowToActive({
            query: { currentIncidentStateId: asked as never },
            props: memberAcrossProjects([PROJECT_A, PROJECT_B]),
          });

        expect(stateIdsKeptBy(narrowed)).toEqual([B_MITIGATED]);
      }
    });

    test("a list of states: the open ones of them", async () => {
      answerStateReads();

      const narrowed: Query<Incident> =
        await ActiveIncidentsQuery.narrowToActive({
          query: {
            currentIncidentStateId: new Includes([
              A_ACKNOWLEDGED,
              A_RESOLVED,
              A_CLOSED,
              B_CREATED,
            ]) as never,
          },
          props: memberAcrossProjects([PROJECT_A, PROJECT_B]),
        });

      expect(stateIdsKeptBy(narrowed)).toEqual(
        [A_ACKNOWLEDGED, B_CREATED].sort(),
      );
    });

    test("only resolved states, or a state of a project the read is not of: nothing", async () => {
      answerStateReads();

      for (const asked of [
        new Includes([A_RESOLVED, A_CLOSED]),
        new ObjectID(B_CREATED),
      ]) {
        const narrowed: Query<Incident> =
          await ActiveIncidentsQuery.narrowToActive({
            query: { currentIncidentStateId: asked as never },
            props: memberAcrossProjects([PROJECT_A]),
          });

        expect(stateIdsKeptBy(narrowed)).toBeNull();
      }
    });

    test("any other condition on the state is refused, never read as a list it is not", async () => {
      answerStateReads();

      for (const asked of [
        new NotEqual(A_CREATED),
        new Search("Created"),
        new Includes(["not-an-id"]),
        { _type: "ObjectID" },
        42,
        null,
      ]) {
        await expect(
          ActiveIncidentsQuery.narrowToActive({
            query: { currentIncidentStateId: asked as never },
            props: memberAcrossProjects([PROJECT_A]),
          }),
        ).rejects.toThrow(
          new BadDataException(ActiveIncidentsQuery.STATE_FILTER_MESSAGE),
        );
      }
    });
  });
});
