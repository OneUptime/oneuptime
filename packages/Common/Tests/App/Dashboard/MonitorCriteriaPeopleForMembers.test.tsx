import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  cleanup,
  configure,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import CappedListServer, { CappedListCall } from "./CappedListServer";
import MonitorStepsView from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorSteps/MonitorSteps";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentRole from "../../../Models/DatabaseModels/IncidentRole";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import Includes from "../../../Types/BaseDatabase/Includes";
import Email from "../../../Types/Email";
import { CriteriaAlert } from "../../../Types/Monitor/CriteriaAlert";
import { CriteriaIncident } from "../../../Types/Monitor/CriteriaIncident";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI, { ListResult } from "../../../UI/Utils/ModelAPI/ModelAPI";
import ModelListCache from "../../../UI/Utils/ModelListCache";
import ProjectUtil from "../../../UI/Utils/Project";
import { getJestSpyOn } from "../../Spy";

/*
 * #13790: A MONITOR'S CRITERIA, OPENED BY A PROJECT MEMBER WHO IS NOT A
 * MASTER ADMIN.
 *
 * Criteria name people by their ids - an incident's and an alert's owners,
 * the people an incident's roles go to - and the read-only view of them
 * (Components/Monitor/MonitorSteps/MonitorSteps) read those people from the
 * User model by their ids (#10646). The server lets a person read only
 * their own User: a list that names anyone else is refused whole for all
 * but a master admin. So a project owner signed in through SSO who opened a
 * monitor's Criteria read "You do not have permission to access another
 * user's User." where the criteria should be - while the "When this goes
 * down" card under it, worked out on the server, named everyone.
 *
 * The view reads them through their memberships of the project
 * (ProjectUser.readProjectUsersByIds): TeamMember is the project-scoped
 * link to User every member of the project may list, and it reads only the
 * project's own people. ModelAPI answers here as the server answers that
 * owner: their own User and nobody else's, the memberships of the project
 * they are in and no other's, and every other list from a project faked
 * whole (CappedListServer).
 */

configure({ asyncUtilTimeout: 10000 });
jest.setTimeout(60000);

const PROJECT_ID: string = "8f2a1b3c-4d5e-4f60-9a7b-1c2d3e4f5a6b";
const OTHER_PROJECT_ID: string = "9f2a1b3c-4d5e-4f60-9a7b-1c2d3e4f5a6c";

const OPERATIONAL_ID: string = "a0000000-0000-4000-8000-000000000001";
const OFFLINE_ID: string = "a0000000-0000-4000-8000-000000000002";
const INCIDENT_SEVERITY_ID: string = "a0000000-0000-4000-8000-000000000003";
const ALERT_SEVERITY_ID: string = "a0000000-0000-4000-8000-000000000004";
const COMMANDER_ROLE_ID: string = "f0000000-0000-4000-8000-000000000001";

// The person reading: an owner of the project, not a master admin.
const OLGA: Person = {
  id: "b0000000-0000-4000-8000-000000000001",
  name: "Olga Owner",
  email: "olga@example.com",
  projects: [PROJECT_ID],
};

// Another member of the project, in three of its teams.
const BEN: Person = {
  id: "b0000000-0000-4000-8000-000000000002",
  name: "Ben Builder",
  email: "ben@example.com",
  projects: [PROJECT_ID, PROJECT_ID, PROJECT_ID],
};

// A member of another project only.
const CAROL: Person = {
  id: "b0000000-0000-4000-8000-000000000003",
  name: "Carol Elsewhere",
  email: "carol@example.com",
  projects: [OTHER_PROJECT_ID],
};

// Someone the criteria still name, who is in no project now.
const GONE_ID: string = "b0000000-0000-4000-8000-0000000000ff";

const PEOPLE: Array<Person> = [OLGA, BEN, CAROL];

// What the server says to anyone but a master admin who lists another person's User.
const USER_MODEL_REFUSAL: string =
  "You do not have permission to access another user's User.";

const INCIDENT_TITLE: string = "Checkout webhook went quiet";
const ALERT_TITLE: string = "Checkout webhook is late";

interface Person {
  id: string;
  name: string;
  email: string;
  // The project of each of their team memberships.
  projects: Array<string>;
}

function userOf(person: Person): User {
  const user: User = new User();
  user._id = person.id;
  user.name = new Name(person.name);
  user.email = new Email(person.email);
  return user;
}

// The ids a query asks for in one column: an Includes, or one value.
function idsAskedFor(condition: unknown): Array<string> {
  if (condition instanceof Includes) {
    return condition.values.map((value: unknown): string => {
      return String(value).toLowerCase();
    });
  }

  return condition === undefined || condition === null
    ? []
    : [String(condition).toLowerCase()];
}

let server: CappedListServer;
let calls: Array<CappedListCall>;

type ListOptions = Parameters<typeof ModelAPI.getList<BaseModel>>[0];

/*
 * ModelAPI.getList, answered as the server answers Olga in her project:
 *
 *   - the User model: her own row, and a read that names anyone else
 *     refused whole (TenantPermission.addCurrentUserScopeToQuery);
 *   - TeamMember: the memberships of the project she is in (the tenant her
 *     requests name), each with the person it is;
 *   - every other list, from the faked project.
 */
async function answerAsTheServer(
  options: ListOptions,
): Promise<ListResult<BaseModel>> {
  const query: Record<string, unknown> = (options.query || {}) as Record<
    string,
    unknown
  >;

  calls.push({
    modelType: options.modelType,
    query: query,
    select: (options.select || {}) as Record<string, unknown>,
    sort: (options.sort || {}) as Record<string, unknown>,
    limit: options.limit,
    skip: options.skip || 0,
  });

  if (options.modelType === User) {
    const asked: Array<string> = idsAskedFor(query["_id"]);

    if (
      asked.some((id: string): boolean => {
        return id !== OLGA.id;
      })
    ) {
      throw new Error(USER_MODEL_REFUSAL);
    }

    return { data: [userOf(OLGA)], count: 1, skip: 0, limit: 1 };
  }

  if (options.modelType === TeamMember) {
    const asked: Array<string> = idsAskedFor(query["userId"]);
    const members: Array<TeamMember> = [];

    for (const person of PEOPLE) {
      for (const projectId of person.projects) {
        // The tenant: Olga's requests name her project, whatever the query says.
        if (projectId !== PROJECT_ID) {
          continue;
        }

        if (asked.length > 0 && !asked.includes(person.id)) {
          continue;
        }

        const member: TeamMember = new TeamMember();
        member._id = ObjectID.generate().toString();
        member.projectId = new ObjectID(projectId);
        member.userId = new ObjectID(person.id);
        member.user = userOf(person);
        members.push(member);
      }
    }

    return {
      data: members.slice(0, options.limit),
      count: members.length,
      skip: 0,
      limit: options.limit,
    };
  }

  return server.list(options);
}

beforeAll(() => {
  server = new CappedListServer();

  server.add(MonitorStatus, [
    {
      _id: OPERATIONAL_ID,
      name: "Operational",
      isOperationalState: true,
      priority: 1,
    },
    { _id: OFFLINE_ID, name: "Offline", isOfflineState: true, priority: 2 },
  ]);
  server.add(IncidentSeverity, [
    { _id: INCIDENT_SEVERITY_ID, name: "Critical", order: 1 },
  ]);
  server.add(AlertSeverity, [
    { _id: ALERT_SEVERITY_ID, name: "High", order: 1 },
  ]);
  server.add(IncidentRole, [
    { _id: COMMANDER_ROLE_ID, name: "Incident Commander" },
  ]);
});

beforeEach(() => {
  calls = [];
  ModelListCache.invalidateAll();
  getJestSpyOn(ModelAPI, "getList").mockImplementation(
    answerAsTheServer as never,
  );
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  ModelListCache.invalidateAll();
});

/*
 * An Incoming Request monitor's steps, as the issue's: its first criteria
 * opens an incident owned by `incidentOwners`, its commander `commander`,
 * and an alert owned by `alertOwners`.
 */
function stepsNaming(people: {
  incidentOwners: Array<string>;
  commander?: string | undefined;
  alertOwners: Array<string>;
}): MonitorSteps {
  const steps: MonitorSteps = MonitorSteps.getDefaultMonitorSteps({
    monitorType: MonitorType.IncomingRequest,
    monitorName: "Checkout webhook",
    defaultMonitorStatusId: new ObjectID(OPERATIONAL_ID),
    onlineMonitorStatusId: new ObjectID(OPERATIONAL_ID),
    offlineMonitorStatusId: new ObjectID(OFFLINE_ID),
    defaultIncidentSeverityId: new ObjectID(INCIDENT_SEVERITY_ID),
    defaultAlertSeverityId: new ObjectID(ALERT_SEVERITY_ID),
  });

  const ids: (list: Array<string>) => Array<ObjectID> = (
    list: Array<string>,
  ): Array<ObjectID> => {
    return list.map((id: string): ObjectID => {
      return new ObjectID(id);
    });
  };

  const incident: CriteriaIncident = {
    id: "incident-1",
    title: INCIDENT_TITLE,
    description: "No request arrived from the payment provider.",
    incidentSeverityId: new ObjectID(INCIDENT_SEVERITY_ID),
    ownerUserIds: ids(people.incidentOwners),
    incidentMemberRoles: people.commander
      ? [
          {
            roleId: new ObjectID(COMMANDER_ROLE_ID),
            userId: new ObjectID(people.commander),
          },
        ]
      : [],
  };

  const alert: CriteriaAlert = {
    id: "alert-1",
    title: ALERT_TITLE,
    description: "The payment provider is slow to call back.",
    alertSeverityId: new ObjectID(ALERT_SEVERITY_ID),
    ownerUserIds: ids(people.alertOwners),
  };

  const instance: NonNullable<
    NonNullable<
      NonNullable<
        MonitorSteps["data"]
      >["monitorStepsInstanceArray"][number]["data"]
    >["monitorCriteria"]["data"]
  >["monitorCriteriaInstanceArray"][number] =
    steps.data!.monitorStepsInstanceArray[0]!.data!.monitorCriteria.data!
      .monitorCriteriaInstanceArray[0]!;

  instance.data!.createIncidents = true;
  instance.data!.incidents = [incident];
  instance.data!.createAlerts = true;
  instance.data!.alerts = [alert];

  return steps;
}

function showCriteria(steps: MonitorSteps): void {
  render(
    <MemoryRouter>
      <MonitorStepsView
        monitorType={MonitorType.IncomingRequest}
        monitorSteps={steps}
      />
    </MemoryRouter>,
  );
}

function readsOf(modelType: { new (): BaseModel }): Array<CappedListCall> {
  return calls.filter((call: CappedListCall): boolean => {
    return call.modelType === modelType;
  });
}

// The ids of everyone a membership read asked for, lower-cased and sorted.
function peopleAskedFor(): Array<string> {
  return readsOf(TeamMember)
    .flatMap((call: CappedListCall): Array<string> => {
      return idsAskedFor(call.query["userId"]);
    })
    .sort();
}

describe("a monitor's criteria, opened by a project member who is not a master admin (#13790)", () => {
  test("REGRESSION: show the criteria and the people they name - never the refusal of the User model", async () => {
    showCriteria(
      stepsNaming({
        incidentOwners: [BEN.id, OLGA.id],
        commander: BEN.id,
        alertOwners: [BEN.id],
      }),
    );

    expect(await screen.findByText(INCIDENT_TITLE)).toBeInTheDocument();
    expect(screen.getByText(ALERT_TITLE)).toBeInTheDocument();

    // The incident's owners, its commander and the alert's owner, by name.
    expect(screen.getAllByText(BEN.name)).toHaveLength(3);
    expect(screen.getAllByText(OLGA.name)).toHaveLength(1);
    expect(screen.getByText("Incident Commander")).toBeInTheDocument();

    expect(screen.queryByText(USER_MODEL_REFUSAL)).toBeNull();
    expect(document.body).not.toHaveTextContent("another user's User");
  });

  test("reads the people through the project's memberships, by exactly the ids the criteria hold - never from the User model", async () => {
    showCriteria(
      stepsNaming({
        incidentOwners: [BEN.id, OLGA.id],
        commander: BEN.id,
        alertOwners: [BEN.id],
      }),
    );

    await screen.findByText(INCIDENT_TITLE);

    expect(readsOf(User)).toHaveLength(0);
    expect(readsOf(TeamMember)).toHaveLength(1);

    const read: CappedListCall = readsOf(TeamMember)[0]!;

    // In the project the page is in, and only for the people named, each once.
    expect(String(read.query["projectId"])).toBe(PROJECT_ID);
    expect(read.query["userId"]).toBeInstanceOf(Includes);
    expect(peopleAskedFor()).toEqual([BEN.id, OLGA.id].sort());
  });

  test("reads of each person only their name, email and picture", async () => {
    showCriteria(
      stepsNaming({
        incidentOwners: [BEN.id],
        alertOwners: [],
      }),
    );

    await screen.findByText(INCIDENT_TITLE);

    expect(readsOf(TeamMember)[0]!.select).toEqual({
      _id: true,
      user: {
        _id: true,
        name: true,
        email: true,
        profilePictureId: true,
      },
    });
  });

  test("names nobody outside the project - a member of another project, or of none - and still shows the criteria", async () => {
    showCriteria(
      stepsNaming({
        incidentOwners: [CAROL.id, GONE_ID],
        commander: CAROL.id,
        alertOwners: [GONE_ID],
      }),
    );

    expect(await screen.findByText(INCIDENT_TITLE)).toBeInTheDocument();
    expect(screen.getByText(ALERT_TITLE)).toBeInTheDocument();

    // Asked for, as the criteria hold them; answered with nobody.
    expect(peopleAskedFor()).toEqual([CAROL.id, GONE_ID].sort());
    expect(screen.queryByText(CAROL.name)).toBeNull();
    expect(document.body).not.toHaveTextContent(CAROL.email);
    expect(screen.queryByText(USER_MODEL_REFUSAL)).toBeNull();
  });

  test("criteria that name nobody read no people at all", async () => {
    showCriteria(
      stepsNaming({
        incidentOwners: [],
        alertOwners: [],
      }),
    );

    expect(await screen.findByText(INCIDENT_TITLE)).toBeInTheDocument();

    await waitFor(() => {
      expect(screen.getByText(ALERT_TITLE)).toBeInTheDocument();
    });

    expect(readsOf(TeamMember)).toHaveLength(0);
    expect(readsOf(User)).toHaveLength(0);
  });
});
