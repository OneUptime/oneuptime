import Alert from "../../../../Models/DatabaseModels/Alert";
import IncidentMember from "../../../../Models/DatabaseModels/IncidentMember";
import AlertService from "../../../../Server/Services/AlertService";
import DataAlertService from "../../../../Server/Services/DataAlertService";
import IncidentMemberService from "../../../../Server/Services/IncidentMemberService";
import TeamMemberService from "../../../../Server/Services/TeamMemberService";
import CreateBy from "../../../../Server/Types/Database/CreateBy";
import DataAlertCause, {
  DataAlertSubject,
} from "../../../../Server/Utils/DataObservability/DataAlertCause";
import IncidentRoleFeedText from "../../../../Server/Utils/Incident/IncidentRoleFeedText";
import logger from "../../../../Server/Utils/Logger";
import MonitorCreateAdditionsUtil, {
  MONITOR_CREATE_ADDITIONS_KEY,
  MonitorCreateAdditions,
} from "../../../../Server/Utils/Monitor/MonitorCreateAdditions";
import OpenStackProjectNotices, {
  OpenStackIncidentNotices,
} from "../../../../Server/Utils/OpenStack/OpenStackProjectNotices";
import OpenStackScopedRules, {
  OpenStackScopedRulesMatch,
} from "../../../../Server/Utils/OpenStack/OpenStackScopedRules";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHAT A MONITOR HANDS OVER WITH THE INCIDENT OR ALERT IT OPENS (#12533):
 * carried in the create, kept with its follow-up job, and added by the
 * record's first steps - here, or in the job when the server that made it
 * stopped first. So it is read back from whatever JSON it was written to,
 * only for OneUptime's own create, and adding it twice adds nothing twice.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12533100-0000-4000-8000-000000000001",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "12533100-0000-4000-8000-000000000002",
);
const ALERT_ID: ObjectID = new ObjectID("12533100-0000-4000-8000-000000000003");
const CAUSE_ALERT_ID: string = "12533100-0000-4000-8000-000000000004";
const CLOUD_ID: string = "12533100-0000-4000-8000-000000000005";
const NOTICE_ID: string = "12533100-0000-4000-8000-000000000006";
const DATA_ASSET_ID: string = "12533100-0000-4000-8000-000000000007";
const MEMBER: string = "12533100-0000-4000-8000-0000000000a1";
const OTHER_MEMBER: string = "12533100-0000-4000-8000-0000000000a2";
const DEPARTED: string = "12533100-0000-4000-8000-0000000000a3";
const SCRIBE_ROLE: string = "12533100-0000-4000-8000-0000000000b1";
const COMMANDER_ROLE: string = "12533100-0000-4000-8000-0000000000b2";
const LABEL_ID: string = "12533100-0000-4000-8000-0000000000c1";
const OWNER_ID: string = "12533100-0000-4000-8000-0000000000c2";

function openStackRules(): OpenStackScopedRulesMatch {
  return {
    labelIds: [LABEL_ID],
    labelRuleNames: ["Payments project"],
    owners: [{ notify: true, userIds: [OWNER_ID], teamIds: [] }],
    ownerRuleNames: ["Payments owners"],
    ownersProjects: [
      {
        ruleName: "Payments owners",
        project: { projectId: "os-project-1", name: "payments" },
      },
    ],
  };
}

function openStackNotices(): OpenStackIncidentNotices {
  return {
    openStackCloudId: CLOUD_ID,
    partKey: "hypervisor:compute-7",
    told: [
      {
        openStackProjectNoticeId: NOTICE_ID,
        openStackProjectId: "os-project-1",
        facts: { partName: "compute-7" },
      },
    ],
    line: "Told the payments project.",
  };
}

function everything(): MonitorCreateAdditions {
  return {
    monitorName: "Checkout API",
    memberRoles: [{ userId: MEMBER, roleId: SCRIBE_ROLE }],
    openStackRules: openStackRules(),
    openStackNotices: openStackNotices(),
    dataAlert: {
      dataAssetId: DATA_ASSET_ID,
      dataPipelineId: null,
      dataStoreId: null,
      causeAlertId: CAUSE_ALERT_ID,
    },
  };
}

// As the create's miscDataProps and the follow-up job's context hold it: JSON.
function asJson(value: unknown): unknown {
  return JSON.parse(JSON.stringify(value));
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("MonitorCreateAdditions in the create", () => {
  test("carries what it is handed, and reads back as it was written, through JSON", () => {
    const miscDataProps: JSONObject =
      MonitorCreateAdditionsUtil.toMiscDataProps(everything());

    expect(Object.keys(miscDataProps)).toEqual([MONITOR_CREATE_ADDITIONS_KEY]);
    expect(
      MonitorCreateAdditionsUtil.read(
        asJson(miscDataProps[MONITOR_CREATE_ADDITIONS_KEY]),
      ),
    ).toEqual(everything());
  });

  test("carries nothing when there is nothing to add: no member role, no OpenStack rule or notice, no data alert", () => {
    expect(
      MonitorCreateAdditionsUtil.toMiscDataProps({
        monitorName: "Checkout API",
        memberRoles: [],
        openStackRules: {
          labelIds: [],
          labelRuleNames: [],
          owners: [],
          ownerRuleNames: [],
          ownersProjects: [],
        },
      }),
    ).toEqual({});
  });

  test("leaves out what would not read back: a role with no user, ids that are not ids", () => {
    const miscDataProps: JSONObject =
      MonitorCreateAdditionsUtil.toMiscDataProps({
        memberRoles: [
          { userId: MEMBER, roleId: SCRIBE_ROLE },
          { userId: "", roleId: COMMANDER_ROLE },
          { userId: "not-an-id", roleId: COMMANDER_ROLE },
        ],
      });

    expect(
      MonitorCreateAdditionsUtil.read(
        miscDataProps[MONITOR_CREATE_ADDITIONS_KEY],
      ),
    ).toEqual({ memberRoles: [{ userId: MEMBER, roleId: SCRIBE_ROLE }] });
  });

  test("is read only from OneUptime's own create: a request's miscDataProps is whatever its body says", () => {
    const miscDataProps: JSONObject =
      MonitorCreateAdditionsUtil.toMiscDataProps(everything());

    expect(
      MonitorCreateAdditionsUtil.fromCreate({
        miscDataProps,
        props: { isRoot: true },
      }),
    ).toEqual(everything());

    for (const props of [
      {},
      { isRoot: false },
      { userId: new ObjectID(MEMBER), tenantId: PROJECT_ID },
      { isMasterAdmin: true, userId: new ObjectID(MEMBER) },
    ]) {
      expect(
        MonitorCreateAdditionsUtil.fromCreate({ miscDataProps, props }),
      ).toBeNull();
    }

    expect(
      MonitorCreateAdditionsUtil.fromCreate({
        miscDataProps: undefined,
        props: { isRoot: true },
      }),
    ).toBeNull();
    expect(
      MonitorCreateAdditionsUtil.fromCreate({
        miscDataProps: { ownerUsers: [] },
        props: { isRoot: true },
      }),
    ).toBeNull();
  });

  test.each([
    ["nothing", undefined],
    ["a string", "monitor additions"],
    ["an array", [everything()]],
    ["an empty object", {}],
    ["a monitor's name alone", { monitorName: "Checkout API" }],
  ])("reads %s as nothing", (_label: string, value: unknown) => {
    expect(MonitorCreateAdditionsUtil.read(value)).toBeNull();
  });

  test("reads only the notices that say which cloud and part, and whom they tell", () => {
    expect(
      MonitorCreateAdditionsUtil.read({
        openStackNotices: { ...openStackNotices(), openStackCloudId: "cloud" },
      }),
    ).toBeNull();
    expect(
      MonitorCreateAdditionsUtil.read({
        openStackNotices: { ...openStackNotices(), partKey: 7 },
      }),
    ).toBeNull();
    expect(
      MonitorCreateAdditionsUtil.read({
        openStackNotices: {
          ...openStackNotices(),
          told: [{ openStackProjectNoticeId: NOTICE_ID }],
          line: null,
        },
      }),
    ).toBeNull();

    // Nobody told, but a line for the incident's feed: still something to write.
    expect(
      MonitorCreateAdditionsUtil.read({
        openStackNotices: { ...openStackNotices(), told: [] },
      }),
    ).toEqual({
      openStackNotices: { ...openStackNotices(), told: [] },
    });
  });

  test("reads a data alert only when it says what it is about", () => {
    expect(
      MonitorCreateAdditionsUtil.read({
        dataAlert: {
          dataAssetId: null,
          dataPipelineId: "pipeline",
          dataStoreId: null,
          causeAlertId: CAUSE_ALERT_ID,
        },
      }),
    ).toBeNull();
  });

  test("hands its owners over to be told, and nobody when there is nobody", () => {
    expect(
      MonitorCreateAdditionsUtil.ownersToMiscDataProps({
        userIds: [new ObjectID(MEMBER)],
        teamIds: [],
      }),
    ).toEqual({
      ownerUsers: [new ObjectID(MEMBER)],
      ownerTeams: [],
      notifyOwners: true,
    });
    expect(
      MonitorCreateAdditionsUtil.ownersToMiscDataProps({
        userIds: [],
        teamIds: [],
      }),
    ).toEqual({});
  });

  test("carries the criteria's member roles as ids, leaving out one that names no role or no user", () => {
    expect(
      MonitorCreateAdditionsUtil.memberRolesOf([
        { roleId: new ObjectID(SCRIBE_ROLE), userId: new ObjectID(MEMBER) },
        { roleId: COMMANDER_ROLE, userId: OTHER_MEMBER },
        { roleId: new ObjectID(SCRIBE_ROLE), userId: undefined },
        { roleId: null, userId: new ObjectID(MEMBER) },
      ]),
    ).toEqual([
      { userId: MEMBER, roleId: SCRIBE_ROLE },
      { userId: OTHER_MEMBER, roleId: COMMANDER_ROLE },
    ]);
    expect(MonitorCreateAdditionsUtil.memberRolesOf(undefined)).toEqual([]);
  });
});

describe("MonitorCreateAdditions added to an incident", () => {
  let order: Array<string>;
  let members: Array<CreateBy<IncidentMember>>;
  // The roles the incident gives already: user and role.
  let given: Array<string>;

  beforeEach(() => {
    order = [];
    members = [];
    given = [];

    jest.spyOn(logger, "error").mockImplementation((() => {
      // read by the tests
    }) as never);
    jest.spyOn(logger, "debug").mockImplementation((() => {
      // quiet
    }) as never);

    jest
      .spyOn(OpenStackScopedRules, "finishIncident")
      .mockImplementation((async () => {
        order.push("openstack rules");
      }) as never);
    jest
      .spyOn(OpenStackProjectNotices, "recordPreparedForIncident")
      .mockImplementation((async () => {
        order.push("openstack notices");
      }) as never);
    jest
      .spyOn(TeamMemberService, "isUserMemberOfProject")
      .mockImplementation((async (data: { userId: ObjectID }) => {
        return data.userId.toString() !== DEPARTED;
      }) as never);
    jest
      .spyOn(IncidentMemberService, "countBy")
      .mockImplementation((async (args: {
        query: { userId: ObjectID; incidentRoleId: ObjectID };
      }) => {
        return new PositiveNumber(
          given.includes(
            `${args.query.userId.toString()}:${args.query.incidentRoleId.toString()}`,
          )
            ? 1
            : 0,
        );
      }) as never);
    jest.spyOn(IncidentMemberService, "create").mockImplementation((async (
      createBy: CreateBy<IncidentMember>,
    ) => {
      order.push("member role");
      members.push(createBy);
      given.push(
        `${createBy.data.userId!.toString()}:${createBy.data.incidentRoleId!.toString()}`,
      );
      return createBy.data;
    }) as never);
  });

  test("adds what the OpenStack rules add, then who is to be told, then the member roles, by the monitor", async () => {
    await MonitorCreateAdditionsUtil.applyToIncident({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      additions: everything(),
    });

    expect(order).toEqual([
      "openstack rules",
      "openstack notices",
      "member role",
    ]);
    expect(OpenStackScopedRules.finishIncident).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      match: openStackRules(),
    });
    expect(
      OpenStackProjectNotices.recordPreparedForIncident,
    ).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      notices: openStackNotices(),
    });

    expect(members).toHaveLength(1);
    expect(members[0]!.data.incidentId!.toString()).toBe(
      INCIDENT_ID.toString(),
    );
    expect(members[0]!.data.projectId!.toString()).toBe(PROJECT_ID.toString());
    expect(members[0]!.data.userId!.toString()).toBe(MEMBER);
    expect(members[0]!.data.incidentRoleId!.toString()).toBe(SCRIBE_ROLE);
    expect(members[0]!.props).toEqual({ isRoot: true });
    expect(
      IncidentRoleFeedText.readCause({
        miscDataProps: members[0]!.miscDataProps,
        props: members[0]!.props,
      }),
    ).toEqual({ kind: "monitor", monitorName: "Checkout API" });
  });

  test("gives no role to somebody who has left the project, and still gives the others", async () => {
    await MonitorCreateAdditionsUtil.applyToIncident({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      additions: {
        memberRoles: [
          { userId: DEPARTED, roleId: COMMANDER_ROLE },
          { userId: MEMBER, roleId: SCRIBE_ROLE },
        ],
      },
    });

    expect(
      members.map((member: CreateBy<IncidentMember>): string => {
        return member.data.userId!.toString();
      }),
    ).toEqual([MEMBER]);
  });

  test("adds nothing a second time when it runs again - after a server stopped part-way through it", async () => {
    const additions: MonitorCreateAdditions = {
      monitorName: "Checkout API",
      memberRoles: [
        { userId: MEMBER, roleId: SCRIBE_ROLE },
        { userId: OTHER_MEMBER, roleId: COMMANDER_ROLE },
      ],
    };

    // The server gave the first role, and stopped.
    given.push(`${MEMBER}:${SCRIBE_ROLE}`);

    await MonitorCreateAdditionsUtil.applyToIncident({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      additions,
    });
    await MonitorCreateAdditionsUtil.applyToIncident({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      additions,
    });

    expect(
      members.map((member: CreateBy<IncidentMember>): string => {
        return `${member.data.userId!.toString()}:${member.data.incidentRoleId!.toString()}`;
      }),
    ).toEqual([`${OTHER_MEMBER}:${COMMANDER_ROLE}`]);
  });

  test("a role that cannot be given is logged, and the others are given", async () => {
    jest
      .spyOn(IncidentMemberService, "create")
      .mockImplementationOnce((async () => {
        throw new Error("The database is away");
      }) as never);

    await MonitorCreateAdditionsUtil.applyToIncident({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      additions: {
        memberRoles: [
          { userId: MEMBER, roleId: SCRIBE_ROLE },
          { userId: OTHER_MEMBER, roleId: COMMANDER_ROLE },
        ],
      },
    });

    expect(members).toHaveLength(1);
    expect(members[0]!.data.userId!.toString()).toBe(OTHER_MEMBER);
    expect(
      String((logger.error as unknown as jest.Mock).mock.calls[0]?.[0]),
    ).toContain(
      "Failed to assign incident member role: Error: The database is away",
    );
  });

  test("a monitor read without its name gives the role with no cause: the feed line is as it was", async () => {
    await MonitorCreateAdditionsUtil.applyToIncident({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      additions: { memberRoles: [{ userId: MEMBER, roleId: SCRIBE_ROLE }] },
    });

    expect(members).toHaveLength(1);
    expect(members[0]!.miscDataProps).toBeUndefined();
    expect(members[0]!.props).toEqual({ isRoot: true });
  });
});

describe("MonitorCreateAdditions added to an alert", () => {
  let recorded: Array<{
    alert: Alert;
    subject: DataAlertSubject;
    cause: Alert | null;
  }>;
  let dataAlerts: number;

  beforeEach(() => {
    recorded = [];
    dataAlerts = 0;

    jest.spyOn(logger, "error").mockImplementation((() => {
      // read by the tests
    }) as never);
    jest
      .spyOn(OpenStackScopedRules, "finishAlert")
      .mockResolvedValue(undefined as never);
    jest.spyOn(DataAlertService, "countBy").mockImplementation((async () => {
      return new PositiveNumber(dataAlerts);
    }) as never);
    jest.spyOn(AlertService, "findOneById").mockImplementation((async (args: {
      id: ObjectID;
    }) => {
      const alert: Alert = new Alert();
      alert.id = args.id;
      alert.projectId = PROJECT_ID;
      return alert;
    }) as never);
    jest.spyOn(DataAlertCause, "record").mockImplementation((async (data: {
      alert: Alert;
      subject: DataAlertSubject;
      cause: Alert | null;
    }) => {
      recorded.push(data);
      dataAlerts++;
    }) as never);
  });

  test("adds what the OpenStack rules add, and records what the data alert is about, with the alert that caused it", async () => {
    await MonitorCreateAdditionsUtil.applyToAlert({
      projectId: PROJECT_ID,
      alertId: ALERT_ID,
      additions: everything(),
    });

    expect(OpenStackScopedRules.finishAlert).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      alertId: ALERT_ID,
      match: openStackRules(),
    });
    expect(recorded).toHaveLength(1);
    expect(recorded[0]!.alert.id!.toString()).toBe(ALERT_ID.toString());
    expect(recorded[0]!.subject).toEqual({
      dataAssetId: new ObjectID(DATA_ASSET_ID),
      dataPipelineId: null,
      dataStoreId: null,
    });
    expect(recorded[0]!.cause!.id!.toString()).toBe(CAUSE_ALERT_ID);
  });

  test("records it once: a second run finds it recorded", async () => {
    for (let run: number = 0; run < 2; run++) {
      await MonitorCreateAdditionsUtil.applyToAlert({
        projectId: PROJECT_ID,
        alertId: ALERT_ID,
        additions: { dataAlert: everything().dataAlert },
      });
    }

    expect(recorded).toHaveLength(1);
    expect(OpenStackScopedRules.finishAlert).not.toHaveBeenCalled();
  });

  test("records nothing for an alert that is gone", async () => {
    jest.spyOn(AlertService, "findOneById").mockResolvedValue(null);

    await MonitorCreateAdditionsUtil.applyToAlert({
      projectId: PROJECT_ID,
      alertId: ALERT_ID,
      additions: { dataAlert: everything().dataAlert },
    });

    expect(recorded).toEqual([]);
  });

  test("a record that fails is logged, never thrown", async () => {
    jest
      .spyOn(DataAlertCause, "record")
      .mockRejectedValue(new Error("The database is away"));

    await expect(
      MonitorCreateAdditionsUtil.applyToAlert({
        projectId: PROJECT_ID,
        alertId: ALERT_ID,
        additions: { dataAlert: everything().dataAlert },
      }),
    ).resolves.toBeUndefined();

    expect(
      String((logger.error as unknown as jest.Mock).mock.calls[0]?.[0]),
    ).toContain("Could not record what a data alert is about");
  });
});
