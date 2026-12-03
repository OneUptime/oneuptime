/*
 * The incident creation path pulls the native isolated-vm addon through
 * its template renderer (MonitorIncident → MonitorTemplateUtil → VMAPI →
 * VMRunner). Nothing under test here touches the sandbox, so stub the module
 * out before anything imports it (see MonitorIncidentResourceLinking.test.ts).
 */
jest.mock("isolated-vm", () => {
  return {};
});

import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentMember from "../../../../Models/DatabaseModels/IncidentMember";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import IncidentMemberService from "../../../../Server/Services/IncidentMemberService";
import CreateBy from "../../../../Server/Types/Database/CreateBy";
import IncidentRoleFeedText from "../../../../Server/Utils/Incident/IncidentRoleFeedText";
import IncidentService from "../../../../Server/Services/IncidentService";
import NetworkDeviceOwnerUserService from "../../../../Server/Services/NetworkDeviceOwnerUserService";
import TeamMemberService from "../../../../Server/Services/TeamMemberService";
import ProjectScopedReferenceValidator from "../../../../Server/Utils/Database/ProjectScopedReferenceValidator";
import logger from "../../../../Server/Utils/Logger";
import MonitorIncident from "../../../../Server/Utils/Monitor/MonitorIncident";
import MonitorResourceContextUtil from "../../../../Server/Utils/Monitor/MonitorResourceContext";
import { SeriesResolvedResourceIds } from "../../../../Server/Utils/Monitor/SeriesResourceLinker";
import Dictionary from "../../../../Types/Dictionary";
import MonitorCriteriaInstance from "../../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import ProbeMonitorResponse from "../../../../Types/Probe/ProbeMonitorResponse";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import { mockProjectStates } from "../../TestingUtils/Services/ProjectStatesHelper";
import MonitorCreateAdditionsUtil, {
  MonitorCreateAdditions,
} from "../../../../Server/Utils/Monitor/MonitorCreateAdditions";

/*
 * A monitor criteria can assign incident roles ("make Alice the commander of
 * every incident this raises"). That is saved configuration: it outlives
 * Alice's membership of the project, and new incidents kept giving her the
 * role after she was removed. A user who is no longer a member is now
 * skipped; the other assignments still happen.
 *
 * The roles go with the incident's create, and its first steps give them
 * (MonitorCreateAdditions), so a server that stops right after the create
 * loses none (#12533): here the real MonitorIncident hands them over, and
 * they are given as the incident's first steps give them.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const SEVERITY_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);
const COMMANDER_ROLE: ObjectID = new ObjectID(
  "77777777-7777-4777-8777-777777777777",
);
const SCRIBE_ROLE: ObjectID = new ObjectID(
  "88888888-8888-4888-8888-888888888888",
);
const MEMBER: ObjectID = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
const DEPARTED: ObjectID = new ObjectID("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");

function monitor(): Monitor {
  const model: Monitor = new Monitor();
  model._id = MONITOR_ID.toString();
  model.projectId = PROJECT_ID;
  model.monitorType = MonitorType.Metrics;
  model.name = "Checkout API";
  return model;
}

function criteriaInstance(): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data!.id = "criteria-1";
  instance.data!.name = "Checkout is down";
  instance.data!.createIncidents = true;
  instance.data!.createAlerts = false;
  instance.data!.incidents = [
    {
      id: "incident-template-1",
      title: "Checkout is down",
      description: "The checkout API stopped responding.",
      incidentSeverityId: SEVERITY_ID,
      autoResolveIncident: false,
      incidentMemberRoles: [
        { roleId: COMMANDER_ROLE, userId: DEPARTED },
        { roleId: SCRIBE_ROLE, userId: MEMBER },
      ],
    },
  ];
  return instance;
}

const dataToProcess: ProbeMonitorResponse = {
  projectId: PROJECT_ID,
  monitorId: MONITOR_ID,
  monitoredAt: new Date("2026-09-23T03:33:00.000Z"),
} as unknown as ProbeMonitorResponse;

const NO_AUTO_RESOLVE: Dictionary<Array<string>> = {};

function emptyResourceContext(): SeriesResolvedResourceIds {
  return {
    hostIds: [],
    dockerHostIds: [],
    podmanHostIds: [],
    kubernetesClusterIds: [],
    serviceIds: [],
    proxmoxClusterIds: [],
    openStackCloudIds: [],
    vmwareVCenterIds: [],
    cephClusterIds: [],
    dockerSwarmClusterIds: [],
    iotFleetIds: [],
    databaseServerIds: [],
    storageArrayIds: [],
    xcpNgPoolIds: [],
    cloudResourceIds: [],
    networkDeviceIds: [],
  };
}

describe("MonitorIncident - incident roles from the criteria", () => {
  let memberCheck: any;
  let createdMembers: Array<CreateBy<IncidentMember>> = [];
  let incidentCreates: Array<CreateBy<Incident>> = [];

  beforeEach(() => {
    /*
     * The project's incident and alert states: open records are read by
     * the states that are not resolved (Common/Utils/ResolvedState).
     */
    mockProjectStates();
    createdMembers = [];
    incidentCreates = [];

    jest.spyOn(logger, "debug").mockImplementation((): void => {
      return undefined;
    });

    // No incident is already open for this monitor.
    jest.spyOn(IncidentService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(ProjectScopedReferenceValidator, "isUsableInProject")
      .mockResolvedValue(true);
    jest
      .spyOn(MonitorResourceContextUtil, "resolveResourceContextForMonitor")
      .mockResolvedValue(emptyResourceContext());

    // Linked by hand (Monitor > Overview > Linked Resources): nothing here.
    jest
      .spyOn(MonitorResourceContextUtil, "resolveLinkedResourcesForMonitor")
      .mockResolvedValue(MonitorResourceContextUtil.emptyContext());
    jest
      .spyOn(NetworkDeviceOwnerUserService, "getDeviceOwnersForMonitor")
      .mockResolvedValue({ ownerUserIds: [], ownerTeamIds: [] });
    jest
      .spyOn(IncidentService, "create")
      .mockImplementation(async (createBy: unknown): Promise<Incident> => {
        incidentCreates.push(createBy as CreateBy<Incident>);
        const incident: Incident = (createBy as { data: Incident }).data;
        incident._id = INCIDENT_ID.toString();
        return incident;
      });

    jest.spyOn(IncidentMemberService, "create").mockImplementation((async (
      createBy: CreateBy<IncidentMember>,
    ) => {
      createdMembers.push(createBy);
      return createBy.data;
    }) as never);
    jest
      .spyOn(IncidentMemberService, "countBy")
      .mockImplementation((async (args: {
        query: { userId: ObjectID; incidentRoleId: ObjectID };
      }) => {
        return new PositiveNumber(
          createdMembers.filter((member: CreateBy<IncidentMember>): boolean => {
            return (
              member.data.userId!.toString() === args.query.userId.toString() &&
              member.data.incidentRoleId!.toString() ===
                args.query.incidentRoleId.toString()
            );
          }).length,
        );
      }) as never);

    memberCheck = jest
      .spyOn(TeamMemberService, "isUserMemberOfProject")
      .mockImplementation(
        async (data: { projectId: ObjectID; userId: ObjectID }) => {
          return data.userId.toString() === MEMBER.toString();
        },
      );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function openIncident(openedBy: Monitor): Promise<void> {
    await MonitorIncident.criteriaMetCreateIncidentsAndUpdateMonitorStatus({
      criteriaInstance: criteriaInstance(),
      monitor: openedBy,
      dataToProcess: dataToProcess,
      rootCause: "Checkout returned 503",
      autoResolveCriteriaInstanceIdIncidentIdsDictionary: NO_AUTO_RESOLVE,
      props: {},
    });
  }

  // What the incident's create hands over, given as its first steps give it.
  async function giveHandedOverRoles(): Promise<void> {
    expect(incidentCreates).toHaveLength(1);

    const additions: MonitorCreateAdditions | null =
      MonitorCreateAdditionsUtil.fromCreate({
        miscDataProps: incidentCreates[0]!.miscDataProps,
        props: incidentCreates[0]!.props,
      });

    expect(additions).not.toBeNull();

    await MonitorCreateAdditionsUtil.applyToIncident({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      additions: additions!,
    });
  }

  it("hands every role over with the incident's create, as OneUptime's own, and gives none itself once the create returns", async () => {
    await openIncident(monitor());

    // Given by the incident's first steps - here, or in its follow-up job - not by the monitor.
    expect(createdMembers).toEqual([]);

    expect(incidentCreates).toHaveLength(1);
    expect(incidentCreates[0]!.props).toEqual({ isRoot: true });
    expect(
      MonitorCreateAdditionsUtil.fromCreate({
        miscDataProps: incidentCreates[0]!.miscDataProps,
        props: incidentCreates[0]!.props,
      }),
    ).toEqual({
      monitorName: "Checkout API",
      memberRoles: [
        { userId: DEPARTED.toString(), roleId: COMMANDER_ROLE.toString() },
        { userId: MEMBER.toString(), roleId: SCRIBE_ROLE.toString() },
      ],
    });
  });

  it("skips a user who has left the project and still assigns the others", async () => {
    await openIncident(monitor());
    await giveHandedOverRoles();

    expect(createdMembers).toHaveLength(1);
    expect(createdMembers[0]!.data.userId!.toString()).toBe(MEMBER.toString());
    expect(createdMembers[0]!.data.incidentRoleId!.toString()).toBe(
      SCRIBE_ROLE.toString(),
    );
    expect(createdMembers[0]!.data.incidentId!.toString()).toBe(
      INCIDENT_ID.toString(),
    );

    // Membership is asked in the monitor's project, for both users.
    const asked: Array<string> = memberCheck.mock.calls.map(
      (call: Array<any>): string => {
        expect(call[0].projectId.toString()).toBe(PROJECT_ID.toString());
        return call[0].userId.toString();
      },
    );
    expect(asked.sort()).toEqual(
      [DEPARTED.toString(), MEMBER.toString()].sort(),
    );
  });

  /*
   * The role is the monitor's to give, not anybody's by hand: the
   * incident's feed entry - and its Slack and Teams message - says
   * "Monitor Checkout API added ... as Scribe", and is by no one
   * (IncidentRoleFeedText). Its create says so, as OneUptime's own write.
   */
  it("gives each role as the monitor, which the incident's feed entry names", async () => {
    await openIncident(monitor());
    await giveHandedOverRoles();

    expect(createdMembers).toHaveLength(1);
    expect(createdMembers[0]!.props).toEqual({ isRoot: true });
    expect(
      IncidentRoleFeedText.readCause({
        miscDataProps: createdMembers[0]!.miscDataProps,
        props: createdMembers[0]!.props,
      }),
    ).toEqual({ kind: "monitor", monitorName: "Checkout API" });
  });

  it("a monitor read without its name gives the role with no cause: the line is as it was", async () => {
    const unnamed: Monitor = monitor();
    unnamed.name = undefined as never;

    await openIncident(unnamed);
    await giveHandedOverRoles();

    expect(createdMembers).toHaveLength(1);
    expect(createdMembers[0]!.miscDataProps).toBeUndefined();
    expect(createdMembers[0]!.props).toEqual({ isRoot: true });
  });

  it("gives a role once, however often its first steps run", async () => {
    await openIncident(monitor());
    await giveHandedOverRoles();
    await giveHandedOverRoles();

    expect(createdMembers).toHaveLength(1);
  });
});
