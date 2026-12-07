import AlertService from "../../../Server/Services/AlertService";
import AlertStateService from "../../../Server/Services/AlertStateService";
import IncidentAlertService, {
  chooseLinkedAlertTargetState,
  LinkedAlertsMoved,
  getLinkedAlertStateTargets,
  IncidentStateChangePosting,
  LinkedAlertStateTargets,
  LinkedAlertSwitches,
  readLinkedAlertSwitches,
} from "../../../Server/Services/IncidentAlertService";
import IncidentFeedService from "../../../Server/Services/IncidentFeedService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentStateService from "../../../Server/Services/IncidentStateService";
import ProjectService from "../../../Server/Services/ProjectService";
import AlertStatesChange, {
  AlertMovedTogether,
  AlertStatesChangeResult,
} from "../../../Server/Utils/Alert/AlertStatesChange";
import logger from "../../../Server/Utils/Logger";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentAlert from "../../../Models/DatabaseModels/IncidentAlert";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import Project from "../../../Models/DatabaseModels/Project";
import { IncidentFeedEventType } from "../../../Models/DatabaseModels/IncidentFeed";
import URL from "../../../Types/API/URL";
import Color from "../../../Types/Color";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../../Types/ObjectID";
import { NotificationRuleUpdateKind } from "../../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * The lifecycle sync between an incident and the alerts linked to it.
 *
 * With the project's switches on - both are, in a new project - acknowledging an incident
 * acknowledges its linked alerts (which is what stops their paging) and
 * resolving it resolves them - except an alert another open incident is still
 * tracking. States are compared by order, custom states between Acknowledged
 * and Resolved included; an alert is never moved backwards, never moved to
 * where it already is, and one set of alerts failing never stops the rest.
 *
 * The alerts that go into one state are moved together (AlertStatesChange,
 * #12329), as OneUptime, with a cause that names the incident: each move a
 * row of the alert's timeline and an entry in its feed, told only in the
 * alert's own channels. Once they have moved, the incident's feed gets one
 * entry that counts them, posted where its state change is (#12682).
 *
 * The database is replaced by small in-memory tables. Every read the cascade
 * makes is answered from them, and every state change it asks for is recorded
 * instead of written.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0194b2f8-0000-4000-8000-000000000001",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "0194b2f8-0000-4000-8000-0000000000a1",
);
const OPEN_INCIDENT_ID: ObjectID = new ObjectID(
  "0194b2f8-0000-4000-8000-0000000000a2",
);
const RESOLVED_INCIDENT_ID: ObjectID = new ObjectID(
  "0194b2f8-0000-4000-8000-0000000000a3",
);

// Alert ids, named after the state each starts in.
const CREATED_ALERT: string = "0194b2f8-0000-4000-8000-0000000000b1";
const SECOND_CREATED_ALERT: string = "0194b2f8-0000-4000-8000-0000000000b2";
const ACKNOWLEDGED_ALERT: string = "0194b2f8-0000-4000-8000-0000000000b3";
const INVESTIGATING_ALERT: string = "0194b2f8-0000-4000-8000-0000000000b4";
const RESOLVED_ALERT: string = "0194b2f8-0000-4000-8000-0000000000b5";

interface StateRow {
  id: string;
  name: string;
  order: number;
  isAcknowledged?: boolean;
  isResolved?: boolean;
}

// Incident states. "Monitoring" is a custom state between ack and resolve.
const INCIDENT_CREATED: StateRow = {
  id: "0194b2f8-0000-4000-8000-0000000000c1",
  name: "Created",
  order: 1,
};
const INCIDENT_ACKNOWLEDGED: StateRow = {
  id: "0194b2f8-0000-4000-8000-0000000000c2",
  name: "Acknowledged",
  order: 2,
  isAcknowledged: true,
};
const INCIDENT_MONITORING: StateRow = {
  id: "0194b2f8-0000-4000-8000-0000000000c3",
  name: "Monitoring",
  order: 3,
};
const INCIDENT_RESOLVED: StateRow = {
  id: "0194b2f8-0000-4000-8000-0000000000c4",
  name: "Resolved",
  order: 4,
  isResolved: true,
};

// Alert states. "Investigating" is a custom state between ack and resolve.
const ALERT_CREATED: StateRow = {
  id: "0194b2f8-0000-4000-8000-0000000000d1",
  name: "Created",
  order: 1,
};
const ALERT_ACKNOWLEDGED: StateRow = {
  id: "0194b2f8-0000-4000-8000-0000000000d2",
  name: "Acknowledged",
  order: 2,
  isAcknowledged: true,
};
const ALERT_INVESTIGATING: StateRow = {
  id: "0194b2f8-0000-4000-8000-0000000000d3",
  name: "Investigating",
  order: 3,
};
const ALERT_RESOLVED: StateRow = {
  id: "0194b2f8-0000-4000-8000-0000000000d4",
  name: "Resolved",
  order: 4,
  isResolved: true,
};

/*
 * The project row's two switch values. Undefined is a row that holds no value
 * for that switch (never written, or not selected); null is no project at
 * all.
 */
interface Tables {
  switches: {
    acknowledge: boolean | undefined;
    resolve: boolean | undefined;
  } | null;
  incidentStates: Array<StateRow>;
  alertStates: Array<StateRow>;
  // incident id -> current state id
  incidents: Map<string, string>;
  // alert id -> current state id
  alerts: Map<string, string>;
  links: Array<{ incidentId: string; alertId: string }>;
}

let tables: Tables;

interface StateChange {
  alertId: string;
  alertStateId: string;
  rootCause: string;
  projectId: string;
}

let changes: Array<StateChange>;
// AlertStatesChange.change: one call for each set of alerts moved together.
let changeAlertState: jest.SpyInstance;
let sharedChannelsTold: jest.SpyInstance;
// An alert moved on its own, as a person's change moves one.
let changeOneAlertState: jest.SpyInstance;
let incidentStateLookup: jest.SpyInstance;
let alertStateLookup: jest.SpyInstance;
let linkLookup: jest.SpyInstance;
let alertLookup: jest.SpyInstance;
let errorLog: jest.SpyInstance;
// The incident's feed entries: the one that counts its linked alerts moved.
let incidentFeedEntries: jest.SpyInstance;

const INCIDENT_LINK: string = "https://oneuptime.test/incidents/inc-42";

function freshTables(): Tables {
  return {
    switches: { acknowledge: true, resolve: true },
    incidentStates: [
      INCIDENT_CREATED,
      INCIDENT_ACKNOWLEDGED,
      INCIDENT_MONITORING,
      INCIDENT_RESOLVED,
    ],
    alertStates: [
      ALERT_CREATED,
      ALERT_ACKNOWLEDGED,
      ALERT_INVESTIGATING,
      ALERT_RESOLVED,
    ],
    incidents: new Map([
      [INCIDENT_ID.toString(), INCIDENT_CREATED.id],
      [OPEN_INCIDENT_ID.toString(), INCIDENT_ACKNOWLEDGED.id],
      [RESOLVED_INCIDENT_ID.toString(), INCIDENT_RESOLVED.id],
    ]),
    alerts: new Map([
      [CREATED_ALERT, ALERT_CREATED.id],
      [SECOND_CREATED_ALERT, ALERT_CREATED.id],
      [ACKNOWLEDGED_ALERT, ALERT_ACKNOWLEDGED.id],
      [INVESTIGATING_ALERT, ALERT_INVESTIGATING.id],
      [RESOLVED_ALERT, ALERT_RESOLVED.id],
    ]),
    links: [],
  };
}

function link(alertId: string, incidentId: ObjectID = INCIDENT_ID): void {
  tables.links.push({ incidentId: incidentId.toString(), alertId: alertId });
}

// The ids a QueryHelper.any(...) filter matches, or the one plain value.
function idsIn(value: unknown): Set<string> | null {
  if (value === undefined) {
    return null;
  }

  if (value instanceof FindOperator) {
    const parameters: Array<unknown> = Object.values(
      value.objectLiteralParameters || {},
    );
    return new Set<string>(
      ((parameters[0] as Array<string>) || []).map((id: string) => {
        return id.toLowerCase();
      }),
    );
  }

  return new Set<string>([String(value).toLowerCase()]);
}

function matches(value: string, filter: Set<string> | null): boolean {
  return filter === null || filter.has(value.toLowerCase());
}

function incidentStateModel(row: StateRow): IncidentState {
  const state: IncidentState = new IncidentState();
  state._id = row.id;
  state.name = row.name;
  state.order = row.order;
  state.isAcknowledgedState = Boolean(row.isAcknowledged);
  state.isResolvedState = Boolean(row.isResolved);
  state.isCreatedState = row.order === 1;
  return state;
}

function alertStateModel(row: StateRow): AlertState {
  const state: AlertState = new AlertState();
  state._id = row.id;
  state.name = row.name;
  state.order = row.order;
  state.isAcknowledgedState = Boolean(row.isAcknowledged);
  state.isResolvedState = Boolean(row.isResolved);
  state.isCreatedState = row.order === 1;
  return state;
}

function incidentModel(id: string): Incident | null {
  const stateId: string | undefined = tables.incidents.get(id);

  if (!stateId) {
    return null;
  }

  const incident: Incident = new Incident();
  incident._id = id;
  incident.projectId = PROJECT_ID;
  incident.currentIncidentStateId = new ObjectID(stateId);
  incident.incidentNumber = 42;
  incident.incidentNumberWithPrefix = "INC-42";
  return incident;
}

beforeEach(() => {
  tables = freshTables();
  changes = [];

  jest
    .spyOn(ProjectService, "findOneById")
    .mockImplementation((async (): Promise<Project | null> => {
      if (!tables.switches) {
        return null;
      }
      const project: Project = new Project();
      project._id = PROJECT_ID.toString();
      if (tables.switches.acknowledge !== undefined) {
        project.acknowledgeLinkedAlertsWhenIncidentAcknowledged =
          tables.switches.acknowledge;
      }
      if (tables.switches.resolve !== undefined) {
        project.resolveLinkedAlertsWhenIncidentResolved =
          tables.switches.resolve;
      }
      return project;
    }) as never);

  incidentStateLookup = jest
    .spyOn(IncidentStateService, "getAllIncidentStates")
    .mockImplementation((async (): Promise<Array<IncidentState>> => {
      return tables.incidentStates.map(incidentStateModel);
    }) as never);

  /*
   * The project's list keeps no names or colours (getAllAlertStates'
   * columns): what needs them reads them.
   */
  alertStateLookup = jest
    .spyOn(AlertStateService, "getAllAlertStates")
    .mockImplementation((async (): Promise<Array<AlertState>> => {
      return tables.alertStates.map((row: StateRow): AlertState => {
        const state: AlertState = alertStateModel(row);
        delete (state as { name?: string }).name;
        return state;
      });
    }) as never);

  jest.spyOn(AlertStateService, "findBy").mockImplementation((async (args: {
    query: { _id?: unknown; projectId?: unknown };
  }): Promise<Array<AlertState>> => {
    expect(String(args.query.projectId)).toBe(PROJECT_ID.toString());
    const filter: Set<string> | null = idsIn(args.query._id);

    return tables.alertStates
      .filter((row: StateRow): boolean => {
        return matches(row.id, filter);
      })
      .map((row: StateRow): AlertState => {
        const state: AlertState = alertStateModel(row);
        state.color = new Color(row.order === 4 ? "#10b981" : "#f59e0b");
        return state;
      });
  }) as never);

  linkLookup = jest
    .spyOn(IncidentAlertService, "findBy")
    .mockImplementation((async (args: {
      query: { incidentId?: unknown; alertId?: unknown; projectId?: unknown };
      props: DatabaseCommonInteractionProps;
    }): Promise<Array<IncidentAlert>> => {
      expect(args.props).toEqual({ isRoot: true });
      expect(String(args.query.projectId)).toBe(PROJECT_ID.toString());

      const incidentFilter: Set<string> | null = idsIn(args.query.incidentId);
      const alertFilter: Set<string> | null = idsIn(args.query.alertId);

      return tables.links
        .filter((row: { incidentId: string; alertId: string }) => {
          return (
            matches(row.incidentId, incidentFilter) &&
            matches(row.alertId, alertFilter)
          );
        })
        .map((row: { incidentId: string; alertId: string }) => {
          const model: IncidentAlert = new IncidentAlert();
          model.incidentId = new ObjectID(row.incidentId);
          model.alertId = new ObjectID(row.alertId);
          model.projectId = PROJECT_ID;
          return model;
        });
    }) as never);

  alertLookup = jest
    .spyOn(AlertService, "findBy")
    .mockImplementation((async (args: {
      query: { _id?: unknown };
      props: DatabaseCommonInteractionProps;
    }): Promise<Array<Alert>> => {
      expect(args.props).toEqual({ isRoot: true });
      const filter: Set<string> | null = idsIn(args.query._id);

      return Array.from(tables.alerts.entries())
        .filter(([id]: [string, string]) => {
          return matches(id, filter);
        })
        .map(([id, stateId]: [string, string]) => {
          const alert: Alert = new Alert();
          alert._id = id;
          alert.currentAlertStateId = new ObjectID(stateId);
          return alert;
        });
    }) as never);

  jest.spyOn(IncidentService, "findBy").mockImplementation((async (args: {
    query: { _id?: unknown };
  }): Promise<Array<Incident>> => {
    const filter: Set<string> | null = idsIn(args.query._id);

    return Array.from(tables.incidents.keys())
      .filter((id: string) => {
        return matches(id, filter);
      })
      .map((id: string) => {
        return incidentModel(id)!;
      });
  }) as never);

  jest.spyOn(IncidentService, "findOneById").mockImplementation((async (args: {
    id: ObjectID;
  }): Promise<Incident | null> => {
    return incidentModel(args.id.toString());
  }) as never);

  changeAlertState = jest
    .spyOn(AlertStatesChange, "change")
    .mockImplementation((async (data: {
      projectId: ObjectID;
      alertStateId: ObjectID;
      alertIds: Array<ObjectID>;
      rootCause: string;
    }): Promise<AlertStatesChangeResult> => {
      for (const alertId of data.alertIds) {
        changes.push({
          alertId: alertId.toString(),
          alertStateId: data.alertStateId.toString(),
          rootCause: data.rootCause,
          projectId: data.projectId.toString(),
        });
      }

      return {
        movedAlertIds: data.alertIds,
        movedAlerts: movedTogether(data.alertIds),
        movedAloneAlertIds: [],
        failedAlertIds: [],
        followUp: Promise.resolve(),
      };
    }) as never);

  // The channels the alerts' rules name, told of those moved together (#12717).
  sharedChannelsTold = jest
    .spyOn(AlertStatesChange, "tellSharedChannels")
    .mockResolvedValue(undefined as never);

  changeOneAlertState = jest
    .spyOn(AlertService, "changeAlertState")
    .mockResolvedValue(undefined as never);

  errorLog = jest.spyOn(logger, "error").mockImplementation((() => {
    // quiet
  }) as never);

  jest
    .spyOn(IncidentService, "getIncidentLinkInDashboard")
    .mockResolvedValue(URL.fromString(INCIDENT_LINK));

  incidentFeedEntries = jest
    .spyOn(IncidentFeedService, "createIncidentFeedItem")
    .mockResolvedValue(undefined as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function setSwitches(
  acknowledge: boolean | undefined,
  resolve: boolean | undefined,
): void {
  tables.switches = { acknowledge, resolve };
}

// The alerts a move took together, as what is said of their move names them.
function movedTogether(alertIds: Array<ObjectID>): Array<AlertMovedTogether> {
  return alertIds.map((alertId: ObjectID): AlertMovedTogether => {
    return {
      alertId: alertId,
      previousStateId: alertId,
      numberDisplay: `#${alertId.toString().slice(-2)}`,
      link: `https://oneuptime.test/alerts/${alertId.toString()}`,
    };
  });
}

async function cascade(
  incidentState: StateRow,
  stateChangePosting?: IncidentStateChangePosting,
): Promise<void> {
  tables.incidents.set(INCIDENT_ID.toString(), incidentState.id);

  await IncidentAlertService.cascadeIncidentStateToLinkedAlerts({
    projectId: PROJECT_ID,
    incidentId: INCIDENT_ID,
    incidentStateId: new ObjectID(incidentState.id),
    ...(stateChangePosting ? { stateChangePosting: stateChangePosting } : {}),
  });
}

// alert id -> state it was moved to (by name), in the order they were moved.
function moved(): Array<[string, string]> {
  return changes.map((change: StateChange): [string, string] => {
    const state: StateRow | undefined = tables.alertStates.find(
      (row: StateRow) => {
        return row.id === change.alertStateId;
      },
    );
    return [change.alertId, state?.name || change.alertStateId];
  });
}

function linkEveryAlert(): void {
  link(CREATED_ALERT);
  link(ACKNOWLEDGED_ALERT);
  link(INVESTIGATING_ALERT);
  link(RESOLVED_ALERT);
}

describe("the project switches", () => {
  test("both off: nothing about the alerts is even read", async () => {
    setSwitches(false, false);
    linkEveryAlert();

    await cascade(INCIDENT_RESOLVED);

    expect(incidentStateLookup).not.toHaveBeenCalled();
    expect(alertStateLookup).not.toHaveBeenCalled();
    expect(linkLookup).not.toHaveBeenCalled();
    expect(alertLookup).not.toHaveBeenCalled();
    expect(changeAlertState).not.toHaveBeenCalled();
  });

  test("a project that cannot be read counts as both off", async () => {
    tables.switches = null;
    linkEveryAlert();

    await cascade(INCIDENT_RESOLVED);

    expect(changeAlertState).not.toHaveBeenCalled();
  });

  test("acknowledge only: an acknowledged incident acknowledges the alerts behind it", async () => {
    setSwitches(true, false);
    linkEveryAlert();

    await cascade(INCIDENT_ACKNOWLEDGED);

    // Acknowledged, Investigating and Resolved alerts are already there.
    expect(moved()).toEqual([[CREATED_ALERT, "Acknowledged"]]);
  });

  test("acknowledge only: a resolved incident still only acknowledges", async () => {
    setSwitches(true, false);
    linkEveryAlert();

    await cascade(INCIDENT_RESOLVED);

    expect(moved()).toEqual([[CREATED_ALERT, "Acknowledged"]]);
    expect(changes[0]!.rootCause).toBe(
      "Acknowledged because linked Incident INC-42 was resolved.",
    );
  });

  test("resolve only: an acknowledged incident changes nothing", async () => {
    setSwitches(false, true);
    linkEveryAlert();

    await cascade(INCIDENT_ACKNOWLEDGED);

    expect(changeAlertState).not.toHaveBeenCalled();
    expect(alertStateLookup).not.toHaveBeenCalled();
  });

  test("resolve only: a resolved incident resolves every alert that is not yet resolved", async () => {
    setSwitches(false, true);
    linkEveryAlert();

    await cascade(INCIDENT_RESOLVED);

    expect(moved()).toEqual([
      [CREATED_ALERT, "Resolved"],
      [ACKNOWLEDGED_ALERT, "Resolved"],
      [INVESTIGATING_ALERT, "Resolved"],
    ]);
  });

  test("both on: a resolved incident resolves, an acknowledged one acknowledges", async () => {
    setSwitches(true, true);
    linkEveryAlert();

    await cascade(INCIDENT_ACKNOWLEDGED);

    expect(moved()).toEqual([[CREATED_ALERT, "Acknowledged"]]);

    changes = [];
    await cascade(INCIDENT_RESOLVED);

    expect(moved()).toEqual([
      [CREATED_ALERT, "Resolved"],
      [ACKNOWLEDGED_ALERT, "Resolved"],
      [INVESTIGATING_ALERT, "Resolved"],
    ]);
  });

  test("an incident back in its created state changes nothing", async () => {
    setSwitches(true, true);
    linkEveryAlert();

    await cascade(INCIDENT_CREATED);

    expect(changeAlertState).not.toHaveBeenCalled();
    expect(linkLookup).not.toHaveBeenCalled();
  });
});

/*
 * Both switches are on by default. The sync reads a switch as on unless the
 * project says false, so a row with no value for it behaves like a new
 * project, while a project that turned a switch off keeps it off.
 */
describe("a switch is on unless the project says off", () => {
  test("a project row with no value for either switch counts as both on", async () => {
    setSwitches(undefined, undefined);
    linkEveryAlert();

    await cascade(INCIDENT_RESOLVED);

    expect(moved()).toEqual([
      [CREATED_ALERT, "Resolved"],
      [ACKNOWLEDGED_ALERT, "Resolved"],
      [INVESTIGATING_ALERT, "Resolved"],
    ]);
  });

  test("an unset acknowledge switch acknowledges when the incident is acknowledged", async () => {
    setSwitches(undefined, false);
    linkEveryAlert();

    await cascade(INCIDENT_ACKNOWLEDGED);

    expect(moved()).toEqual([[CREATED_ALERT, "Acknowledged"]]);
  });

  test("an acknowledge switch turned off stays off when the resolve switch is unset", async () => {
    setSwitches(false, undefined);
    linkEveryAlert();

    await cascade(INCIDENT_ACKNOWLEDGED);

    // Acknowledged is before Resolved, and the acknowledge switch is off.
    expect(changeAlertState).not.toHaveBeenCalled();

    await cascade(INCIDENT_RESOLVED);

    expect(moved()).toEqual([
      [CREATED_ALERT, "Resolved"],
      [ACKNOWLEDGED_ALERT, "Resolved"],
      [INVESTIGATING_ALERT, "Resolved"],
    ]);
  });

  test("a resolve switch turned off stays off when the acknowledge switch is unset", async () => {
    setSwitches(undefined, false);
    linkEveryAlert();

    await cascade(INCIDENT_RESOLVED);

    // Resolved is past Acknowledged, so the alerts are only acknowledged.
    expect(moved()).toEqual([[CREATED_ALERT, "Acknowledged"]]);
  });

  test("both turned off: an explicit false is kept, and nothing is read", async () => {
    setSwitches(false, false);
    linkEveryAlert();

    await cascade(INCIDENT_RESOLVED);

    expect(incidentStateLookup).not.toHaveBeenCalled();
    expect(linkLookup).not.toHaveBeenCalled();
    expect(changeAlertState).not.toHaveBeenCalled();
  });

  test("the link-time sync reads the switches the same way", async () => {
    setSwitches(undefined, undefined);
    tables.incidents.set(INCIDENT_ID.toString(), INCIDENT_RESOLVED.id);
    link(CREATED_ALERT);

    await IncidentAlertService.syncAlertWithLinkedIncidentState({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      alertId: new ObjectID(CREATED_ALERT),
    });

    expect(moved()).toEqual([[CREATED_ALERT, "Resolved"]]);
  });
});

describe("reading the switches off a project row", () => {
  function projectWith(values: {
    acknowledge?: boolean;
    resolve?: boolean;
  }): Project {
    const project: Project = new Project();

    if (values.acknowledge !== undefined) {
      project.acknowledgeLinkedAlertsWhenIncidentAcknowledged =
        values.acknowledge;
    }

    if (values.resolve !== undefined) {
      project.resolveLinkedAlertsWhenIncidentResolved = values.resolve;
    }

    return project;
  }

  test("no project means nothing to do", () => {
    expect(readLinkedAlertSwitches(null)).toBeNull();
    expect(readLinkedAlertSwitches(undefined)).toBeNull();
  });

  test("a project fresh from the model, holding no values, has both on", () => {
    expect(readLinkedAlertSwitches(new Project())).toEqual({
      acknowledge: true,
      resolve: true,
    });
  });

  test.each([
    // [acknowledge, resolve, expected]
    [true, true, { acknowledge: true, resolve: true }],
    [true, false, { acknowledge: true, resolve: false }],
    [false, true, { acknowledge: false, resolve: true }],
    [false, false, null],
    [undefined, undefined, { acknowledge: true, resolve: true }],
    [undefined, false, { acknowledge: true, resolve: false }],
    [false, undefined, { acknowledge: false, resolve: true }],
    [true, undefined, { acknowledge: true, resolve: true }],
    [undefined, true, { acknowledge: true, resolve: true }],
  ])(
    "acknowledge=%s resolve=%s",
    (
      acknowledge: boolean | undefined,
      resolve: boolean | undefined,
      expected: LinkedAlertSwitches | null,
    ) => {
      expect(
        readLinkedAlertSwitches(
          projectWith({
            ...(acknowledge === undefined ? {} : { acknowledge }),
            ...(resolve === undefined ? {} : { resolve }),
          }),
        ),
      ).toEqual(expected);
    },
  );
});

describe("states are compared by order", () => {
  test("an incident in a custom state past Acknowledged counts as acknowledged", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    link(INVESTIGATING_ALERT);

    await cascade(INCIDENT_MONITORING);

    expect(moved()).toEqual([[CREATED_ALERT, "Acknowledged"]]);
    expect(changes[0]!.rootCause).toBe(
      "Acknowledged because linked Incident INC-42 was acknowledged.",
    );
  });

  test("an incident in a custom state before Resolved does not resolve anything", async () => {
    setSwitches(false, true);
    link(CREATED_ALERT);

    await cascade(INCIDENT_MONITORING);

    expect(changeAlertState).not.toHaveBeenCalled();
  });

  test("an alert in a custom state past Acknowledged is not acknowledged again, or moved back", async () => {
    setSwitches(true, false);
    link(INVESTIGATING_ALERT);

    await cascade(INCIDENT_ACKNOWLEDGED);

    expect(changeAlertState).not.toHaveBeenCalled();
  });

  test("an alert that is already resolved is left alone", async () => {
    setSwitches(true, true);
    link(RESOLVED_ALERT);

    await cascade(INCIDENT_RESOLVED);

    expect(changeAlertState).not.toHaveBeenCalled();
  });

  test("custom state orders are honoured even when the flags would say otherwise", async () => {
    // A project whose Acknowledged alert state sits after a custom state.
    tables.alertStates = [
      ALERT_CREATED,
      { ...ALERT_INVESTIGATING, order: 2 },
      { ...ALERT_ACKNOWLEDGED, order: 3 },
      ALERT_RESOLVED,
    ];
    setSwitches(true, false);
    link(INVESTIGATING_ALERT);

    await cascade(INCIDENT_ACKNOWLEDGED);

    expect(moved()).toEqual([[INVESTIGATING_ALERT, "Acknowledged"]]);
  });
});

describe("an alert linked to more than one incident", () => {
  test("is not resolved while another linked incident is still open, but is acknowledged", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    link(CREATED_ALERT, OPEN_INCIDENT_ID);
    link(SECOND_CREATED_ALERT);
    link(SECOND_CREATED_ALERT, RESOLVED_INCIDENT_ID);

    await cascade(INCIDENT_RESOLVED);

    expect(moved()).toEqual([
      [CREATED_ALERT, "Acknowledged"],
      [SECOND_CREATED_ALERT, "Resolved"],
    ]);
  });

  test("with only the resolve switch on, an alert another open incident tracks is left alone", async () => {
    setSwitches(false, true);
    link(CREATED_ALERT);
    link(CREATED_ALERT, OPEN_INCIDENT_ID);

    await cascade(INCIDENT_RESOLVED);

    expect(changeAlertState).not.toHaveBeenCalled();
  });

  test("an already-acknowledged alert held open by another incident stays acknowledged", async () => {
    setSwitches(true, true);
    link(ACKNOWLEDGED_ALERT);
    link(ACKNOWLEDGED_ALERT, OPEN_INCIDENT_ID);

    await cascade(INCIDENT_RESOLVED);

    expect(changeAlertState).not.toHaveBeenCalled();
  });

  test("another incident whose state cannot be placed counts as open", async () => {
    setSwitches(false, true);
    tables.incidents.set(
      OPEN_INCIDENT_ID.toString(),
      "0194b2f8-0000-4000-8000-0000000000ff",
    );
    link(CREATED_ALERT);
    link(CREATED_ALERT, OPEN_INCIDENT_ID);

    await cascade(INCIDENT_RESOLVED);

    expect(changeAlertState).not.toHaveBeenCalled();
  });

  test("acknowledging does not look at the other incidents at all", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    link(CREATED_ALERT, OPEN_INCIDENT_ID);

    await cascade(INCIDENT_ACKNOWLEDGED);

    expect(moved()).toEqual([[CREATED_ALERT, "Acknowledged"]]);
    // Only the incident's own links were read.
    expect(linkLookup).toHaveBeenCalledTimes(1);
  });
});

describe("how each alert is moved", () => {
  test("together, as OneUptime, with a cause that names the incident", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);

    await cascade(INCIDENT_RESOLVED);

    expect(changes).toEqual([
      {
        alertId: CREATED_ALERT,
        alertStateId: ALERT_RESOLVED.id,
        rootCause: "Resolved because linked Incident INC-42 was resolved.",
        projectId: PROJECT_ID.toString(),
      },
    ]);
    // Moved together, not each on its own as a person's change moves one.
    expect(changeOneAlertState).not.toHaveBeenCalled();
  });

  test("the alerts going into one state are moved in one call, each state's with its own cause", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    link(SECOND_CREATED_ALERT);
    link(ACKNOWLEDGED_ALERT);
    // Held open by another incident: only acknowledged.
    link(SECOND_CREATED_ALERT, OPEN_INCIDENT_ID);

    await cascade(INCIDENT_RESOLVED);

    expect(changeAlertState).toHaveBeenCalledTimes(2);
    expect(
      changeAlertState.mock.calls.map(
        (
          call: Array<{
            alertStateId: ObjectID;
            alertIds: Array<ObjectID>;
            rootCause: string;
          }>,
        ) => {
          return [
            call[0]!.alertStateId.toString(),
            call[0]!.alertIds.map((alertId: ObjectID): string => {
              return alertId.toString();
            }),
            call[0]!.rootCause,
          ];
        },
      ),
    ).toEqual([
      [
        ALERT_RESOLVED.id,
        [CREATED_ALERT, ACKNOWLEDGED_ALERT],
        "Resolved because linked Incident INC-42 was resolved.",
      ],
      [
        ALERT_ACKNOWLEDGED.id,
        [SECOND_CREATED_ALERT],
        "Acknowledged because linked Incident INC-42 was resolved.",
      ],
    ]);
  });

  test("an incident with no prefixed number is named by #number", async () => {
    setSwitches(true, false);
    link(CREATED_ALERT);
    jest
      .spyOn(IncidentService, "findOneById")
      .mockImplementation((async (): Promise<Incident> => {
        const incident: Incident = new Incident();
        incident.incidentNumber = 9;
        return incident;
      }) as never);

    await cascade(INCIDENT_ACKNOWLEDGED);

    expect(changes[0]!.rootCause).toBe(
      "Acknowledged because linked Incident #9 was acknowledged.",
    );
  });

  test("one set of alerts failing does not stop the other", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    link(SECOND_CREATED_ALERT);
    // Held open by another incident: acknowledged, in a set of its own.
    link(SECOND_CREATED_ALERT, OPEN_INCIDENT_ID);

    const recordChange: (data: never) => Promise<AlertStatesChangeResult> =
      changeAlertState.getMockImplementation() as (
        data: never,
      ) => Promise<AlertStatesChangeResult>;

    changeAlertState.mockImplementation((async (data: {
      alertStateId: ObjectID;
    }): Promise<AlertStatesChangeResult> => {
      if (data.alertStateId.toString() === ALERT_RESOLVED.id) {
        throw new Error("The database went away.");
      }
      return recordChange(data as never);
    }) as never);

    await expect(cascade(INCIDENT_RESOLVED)).resolves.toBeUndefined();

    expect(changeAlertState).toHaveBeenCalledTimes(2);
    expect(moved()).toEqual([[SECOND_CREATED_ALERT, "Acknowledged"]]);
    expect(errorLog).toHaveBeenCalled();
  });

  test("every linked alert is moved, a page of links at a time: not the first 10,000 only", async () => {
    setSwitches(true, true);
    tables.alerts = new Map<string, string>();

    for (let index: number = 0; index < 10_001; index++) {
      const alertId: string = ObjectID.generate().toString();
      tables.alerts.set(alertId, ALERT_CREATED.id);
      link(alertId);
    }

    /*
     * The links as the database reads them a page at a time: in the order of
     * their ids (each link's id is its alert's here), past the last one read.
     */
    const linkRows: Array<{ incidentId: string; alertId: string }> = [
      ...tables.links,
    ].sort((a: { alertId: string }, b: { alertId: string }) => {
      return a.alertId.localeCompare(b.alertId);
    });

    linkLookup.mockImplementation((async (args: {
      query: { _id?: unknown; incidentId?: unknown; alertId?: unknown };
      limit?: number;
    }): Promise<Array<IncidentAlert>> => {
      const incidentFilter: Set<string> | null = idsIn(args.query.incidentId);
      const alertFilter: Set<string> | null = idsIn(args.query.alertId);
      const past: unknown = args.query._id;
      const after: string | null =
        past instanceof FindOperator
          ? String(
              Object.values(past.objectLiteralParameters || {})[0],
            ).toLowerCase()
          : null;

      return linkRows
        .filter((row: { incidentId: string; alertId: string }) => {
          return (
            matches(row.incidentId, incidentFilter) &&
            matches(row.alertId, alertFilter) &&
            (after === null || row.alertId > after)
          );
        })
        .slice(0, args.limit ?? linkRows.length)
        .map((row: { incidentId: string; alertId: string }) => {
          const model: IncidentAlert = new IncidentAlert();
          model._id = row.alertId;
          model.incidentId = new ObjectID(row.incidentId);
          model.alertId = new ObjectID(row.alertId);
          model.projectId = PROJECT_ID;
          return model;
        });
    }) as never);

    await cascade(INCIDENT_RESOLVED, {
      sendWorkspaceNotification: true,
      updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
    });

    expect(changes).toHaveLength(10_001);
    expect(
      changeAlertState.mock.calls.map(
        (call: Array<{ alertIds: Array<ObjectID> }>) => {
          return call[0]!.alertIds.length;
        },
      ),
    ).toEqual([
      ...Array.from({ length: 10 }, () => {
        return 1000;
      }),
      1,
    ]);

    // Every page counted in the incident's one entry (#12682).
    expect(incidentFeedEntries).toHaveBeenCalledTimes(1);
    expect(incidentFeedEntries.mock.calls[0]![0].feedInfoInMarkdown).toContain(
      "**10001 linked alerts** moved to **Resolved**",
    );
  });

  test("an alert whose current state is unknown is skipped and logged", async () => {
    setSwitches(true, false);
    tables.alerts.set(CREATED_ALERT, "0194b2f8-0000-4000-8000-0000000000ee");
    link(CREATED_ALERT);
    link(SECOND_CREATED_ALERT);

    await cascade(INCIDENT_ACKNOWLEDGED);

    expect(moved()).toEqual([[SECOND_CREATED_ALERT, "Acknowledged"]]);
    expect(errorLog).toHaveBeenCalled();
  });

  test("an incident with no linked alerts reads no alerts", async () => {
    setSwitches(true, true);

    await cascade(INCIDENT_RESOLVED);

    expect(alertLookup).not.toHaveBeenCalled();
    expect(changeAlertState).not.toHaveBeenCalled();
    expect(incidentFeedEntries).not.toHaveBeenCalled();
  });
});

/*
 * THE INCIDENT SAYS HOW MANY LINKED ALERTS MOVED WITH IT (#12682).
 *
 * Each linked alert's move is told only in its own channels, so a channel
 * that hears of every alert is not told once an alert (#12329). Nothing
 * said how many moved: the incident's post said nothing of its alerts. Now,
 * once they have moved, its feed gets one entry that counts them, posted
 * where its state change is posted, as the same update.
 */
describe("the incident's entry that counts its linked alerts moved", () => {
  const RESOLVE_POSTED: IncidentStateChangePosting = {
    sendWorkspaceNotification: true,
    updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
  };

  interface CountEntry {
    incidentId: ObjectID;
    projectId: ObjectID;
    incidentFeedEventType: IncidentFeedEventType;
    displayColor: unknown;
    feedInfoInMarkdown: string;
    workspaceNotification: {
      sendWorkspaceNotification: boolean;
      updateKinds?: Array<NotificationRuleUpdateKind>;
    };
  }

  function entries(): Array<CountEntry> {
    return incidentFeedEntries.mock.calls.map(
      (call: Array<unknown>): CountEntry => {
        return call[0] as CountEntry;
      },
    );
  }

  test("REGRESSION: resolving the incident files one entry that counts the alerts it moved, posted where its state change is", async () => {
    setSwitches(true, true);
    linkEveryAlert();
    link(SECOND_CREATED_ALERT);

    await cascade(INCIDENT_RESOLVED, RESOLVE_POSTED);

    // Four were not resolved yet; the resolved one was left where it is.
    expect(changes).toHaveLength(4);
    expect(incidentFeedEntries).toHaveBeenCalledTimes(1);
    expect(entries()[0]).toEqual({
      incidentId: INCIDENT_ID,
      projectId: PROJECT_ID,
      incidentFeedEventType: IncidentFeedEventType.IncidentStateChanged,
      // The colour of the state they moved into, read with its name.
      displayColor: new Color("#10b981"),
      feedInfoInMarkdown: `✅ **4 linked alerts** moved to **Resolved** with **[Incident INC-42](${INCIDENT_LINK})**.`,
      workspaceNotification: {
        sendWorkspaceNotification: true,
        updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
      },
    });
  });

  test("acknowledging it counts the alerts it acknowledged, as a state change", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    link(ACKNOWLEDGED_ALERT);

    await cascade(INCIDENT_ACKNOWLEDGED, {
      sendWorkspaceNotification: true,
      updateKinds: [NotificationRuleUpdateKind.StateChanges],
    });

    expect(entries()).toHaveLength(1);
    expect(entries()[0]!.feedInfoInMarkdown).toBe(
      `👀 **1 linked alert** moved to **Acknowledged** with **[Incident INC-42](${INCIDENT_LINK})**.`,
    );
    expect(entries()[0]!.workspaceNotification.updateKinds).toEqual([
      NotificationRuleUpdateKind.StateChanges,
    ]);
  });

  test("an alert another open incident holds is counted where it went: the resolve first, then the acknowledgement", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    link(ACKNOWLEDGED_ALERT);
    link(SECOND_CREATED_ALERT);
    link(SECOND_CREATED_ALERT, OPEN_INCIDENT_ID);

    await cascade(INCIDENT_RESOLVED, RESOLVE_POSTED);

    expect(entries()).toHaveLength(1);
    expect(entries()[0]!.feedInfoInMarkdown).toBe(
      `✅ **2 linked alerts** moved to **Resolved**, and **1** to **Acknowledged**, with **[Incident INC-42](${INCIDENT_LINK})**.`,
    );
  });

  test("counts the alerts moved on their own too, and not those that failed", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    link(SECOND_CREATED_ALERT);
    link(ACKNOWLEDGED_ALERT);

    changeAlertState.mockImplementation((async (data: {
      alertIds: Array<ObjectID>;
    }): Promise<AlertStatesChangeResult> => {
      return {
        movedAlertIds: [data.alertIds[0]!],
        movedAlerts: movedTogether([data.alertIds[0]!]),
        movedAloneAlertIds: [data.alertIds[1]!],
        failedAlertIds: data.alertIds.slice(2),
        followUp: Promise.resolve(),
      };
    }) as never);

    await cascade(INCIDENT_RESOLVED, RESOLVE_POSTED);

    expect(entries()[0]!.feedInfoInMarkdown).toContain(
      "**2 linked alerts** moved to **Resolved**",
    );
  });

  test("the states are named as the project names them, read once: its list of states keeps no names", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    link(SECOND_CREATED_ALERT);
    link(SECOND_CREATED_ALERT, OPEN_INCIDENT_ID);
    tables.alertStates = tables.alertStates.map((row: StateRow): StateRow => {
      return row.id === ALERT_RESOLVED.id ? { ...row, name: "Fixed" } : row;
    });

    await cascade(INCIDENT_RESOLVED, RESOLVE_POSTED);

    expect(AlertStateService.findBy).toHaveBeenCalledTimes(1);
    expect(entries()[0]!.feedInfoInMarkdown).toBe(
      `✅ **1 linked alert** moved to **Fixed**, and **1** to **Acknowledged**, with **[Incident INC-42](${INCIDENT_LINK})**.`,
    );
  });

  test("no alert moved - each was there already - files nothing", async () => {
    setSwitches(true, true);
    link(RESOLVED_ALERT);

    await cascade(INCIDENT_RESOLVED, RESOLVE_POSTED);

    expect(changeAlertState).not.toHaveBeenCalled();
    expect(incidentFeedEntries).not.toHaveBeenCalled();
  });

  test("a state change that is not posted - the incident's first state - files the entry without posting it", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);

    await cascade(INCIDENT_RESOLVED, {
      sendWorkspaceNotification: false,
      updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
    });

    expect(entries()).toHaveLength(1);
    expect(entries()[0]!.workspaceNotification.sendWorkspaceNotification).toBe(
      false,
    );
  });

  test("told nothing of how the change is posted, the entry is only filed", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);

    await cascade(INCIDENT_RESOLVED);

    expect(entries()).toHaveLength(1);
    expect(entries()[0]!.workspaceNotification).toEqual({
      sendWorkspaceNotification: false,
    });
  });

  test("an entry that cannot be filed is logged, never thrown, and the alerts stay moved", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    incidentFeedEntries.mockRejectedValue(new Error("The database went away."));

    await expect(
      cascade(INCIDENT_RESOLVED, RESOLVE_POSTED),
    ).resolves.toBeUndefined();

    expect(moved()).toEqual([[CREATED_ALERT, "Resolved"]]);
    expect(errorLog).toHaveBeenCalled();
  });

  test("linking an alert to an incident that has moved on files no count: the incident's Alert Linked entry is its post", async () => {
    setSwitches(true, true);
    tables.incidents.set(INCIDENT_ID.toString(), INCIDENT_RESOLVED.id);

    await IncidentAlertService.syncAlertWithLinkedIncidentState({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      alertId: new ObjectID(CREATED_ALERT),
    });

    expect(moved()).toEqual([[CREATED_ALERT, "Resolved"]]);
    expect(incidentFeedEntries).not.toHaveBeenCalled();
  });
});

/*
 * A CHANNEL THAT HEARS OF THE ALERTS BUT NOT OF THE INCIDENT (#12717): an
 * alert rule's #alerts, with no incident rule naming it, heard nothing when
 * the incident moved its alerts - not one message an alert, nor the
 * incident's entry counting them. Now it is told once of the alerts each
 * state took, once every link has moved.
 */
describe("the channels that hear of the linked alerts, but not of the incident", () => {
  const RESOLVE_POSTED: IncidentStateChangePosting = {
    sendWorkspaceNotification: true,
    updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
  };

  interface Told {
    projectId: ObjectID;
    alertStateId: ObjectID;
    alerts: Array<AlertMovedTogether>;
    movedWith: {
      notificationFor: { incidentId?: ObjectID };
      displayName: string;
      link: string;
      postedAs: { updateKinds: Array<NotificationRuleUpdateKind> } | null;
    };
  }

  function told(): Array<Told> {
    return sharedChannelsTold.mock.calls.map((call: Array<unknown>): Told => {
      return call[0] as Told;
    });
  }

  function alertIdsOf(entry: Told): Array<string> {
    return entry.alerts.map((alert: AlertMovedTogether): string => {
      return alert.alertId.toString();
    });
  }

  test("REGRESSION: resolving the incident tells them once of the alerts it moved, except where the incident's entry goes", async () => {
    setSwitches(true, true);
    linkEveryAlert();
    link(SECOND_CREATED_ALERT);

    await cascade(INCIDENT_RESOLVED, RESOLVE_POSTED);

    expect(told()).toHaveLength(1);
    expect(told()[0]!.projectId).toEqual(PROJECT_ID);
    expect(told()[0]!.alertStateId.toString()).toBe(ALERT_RESOLVED.id);
    expect([...alertIdsOf(told()[0]!)].sort()).toEqual(
      changes
        .map((change: StateChange): string => {
          return change.alertId;
        })
        .sort(),
    );
    expect(told()[0]!.movedWith).toEqual({
      notificationFor: { incidentId: INCIDENT_ID },
      displayName: "Incident INC-42",
      link: INCIDENT_LINK,
      // A channel that hears the incident's entry counting them is left out.
      postedAs: {
        updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
      },
    });
  });

  test("the alerts each state took are told apart: the resolved ones, then those another open incident holds", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    link(SECOND_CREATED_ALERT);
    link(SECOND_CREATED_ALERT, OPEN_INCIDENT_ID);

    await cascade(INCIDENT_RESOLVED, RESOLVE_POSTED);

    expect(
      told().map((entry: Told): string => {
        return entry.alertStateId.toString();
      }),
    ).toEqual([ALERT_RESOLVED.id, ALERT_ACKNOWLEDGED.id]);
    expect(alertIdsOf(told()[0]!)).toEqual([CREATED_ALERT.toString()]);
    expect(alertIdsOf(told()[1]!)).toEqual([SECOND_CREATED_ALERT.toString()]);
  });

  test("a state change that is not posted - the incident's first state - leaves no channel out", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);

    await cascade(INCIDENT_RESOLVED, {
      sendWorkspaceNotification: false,
      updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
    });

    expect(told()).toHaveLength(1);
    expect(told()[0]!.movedWith.postedAs).toBeNull();
  });

  test("an incident its episode moved with others tells none: each incident's alerts would be told apart", async () => {
    setSwitches(true, true);
    linkEveryAlert();

    await cascade(INCIDENT_RESOLVED, {
      sendWorkspaceNotification: false,
      updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
      tellAlertsSharedChannels: false,
    });

    // The alerts still move, and the count entry is still filed.
    expect(changes.length).toBeGreaterThan(0);
    expect(incidentFeedEntries).toHaveBeenCalledTimes(1);
    expect(sharedChannelsTold).not.toHaveBeenCalled();
  });

  test("alerts moved on their own told their channels themselves: only those moved together are told here", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    link(SECOND_CREATED_ALERT);

    changeAlertState.mockImplementation((async (data: {
      alertIds: Array<ObjectID>;
    }): Promise<AlertStatesChangeResult> => {
      return {
        movedAlertIds: [],
        movedAlerts: [],
        movedAloneAlertIds: data.alertIds,
        failedAlertIds: [],
        followUp: Promise.resolve(),
      };
    }) as never);

    await cascade(INCIDENT_RESOLVED, RESOLVE_POSTED);

    expect(sharedChannelsTold).not.toHaveBeenCalled();
  });

  test("no alert moved - each was there already - tells nothing", async () => {
    setSwitches(true, true);
    link(RESOLVED_ALERT);

    await cascade(INCIDENT_RESOLVED, RESOLVE_POSTED);

    expect(sharedChannelsTold).not.toHaveBeenCalled();
  });

  test("hands back what it moved, into each state, whether it tells them or leaves that to the episode (#12738)", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    link(SECOND_CREATED_ALERT);

    for (const tellAlertsSharedChannels of [undefined, false]) {
      sharedChannelsTold.mockClear();
      changes.length = 0;
      tables.incidents.set(INCIDENT_ID.toString(), INCIDENT_RESOLVED.id);

      const moved: Array<LinkedAlertsMoved> =
        await IncidentAlertService.cascadeIncidentStateToLinkedAlerts({
          projectId: PROJECT_ID,
          incidentId: INCIDENT_ID,
          incidentStateId: new ObjectID(INCIDENT_RESOLVED.id),
          stateChangePosting: {
            ...RESOLVE_POSTED,
            ...(tellAlertsSharedChannels === false
              ? { tellAlertsSharedChannels: false }
              : {}),
          },
        });

      expect(moved).toHaveLength(1);
      expect(moved[0]!.alertState._id?.toString()).toBe(ALERT_RESOLVED.id);
      expect(
        moved[0]!.together
          .map((alert: AlertMovedTogether): string => {
            return alert.alertId.toString();
          })
          .sort(),
      ).toEqual(
        [CREATED_ALERT.toString(), SECOND_CREATED_ALERT.toString()].sort(),
      );
      expect(sharedChannelsTold).toHaveBeenCalledTimes(
        tellAlertsSharedChannels === false ? 0 : 1,
      );
    }
  });

  test("hands back none when the switches move nothing, or the cascade cannot run", async () => {
    setSwitches(false, false);
    link(CREATED_ALERT);
    tables.incidents.set(INCIDENT_ID.toString(), INCIDENT_RESOLVED.id);

    await expect(
      IncidentAlertService.cascadeIncidentStateToLinkedAlerts({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
        incidentStateId: new ObjectID(INCIDENT_RESOLVED.id),
        stateChangePosting: RESOLVE_POSTED,
      }),
    ).resolves.toEqual([]);

    setSwitches(true, true);
    jest
      .spyOn(IncidentAlertService, "forEachBatchByKeyset")
      .mockRejectedValue(new Error("The database went away.") as never);

    await expect(
      IncidentAlertService.cascadeIncidentStateToLinkedAlerts({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
        incidentStateId: new ObjectID(INCIDENT_RESOLVED.id),
        stateChangePosting: RESOLVE_POSTED,
      }),
    ).resolves.toEqual([]);
    expect(errorLog).toHaveBeenCalled();
  });

  test("telling them fails: logged, never thrown, and the count entry is still filed", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    sharedChannelsTold.mockRejectedValue(new Error("Slack is down") as never);

    await expect(
      cascade(INCIDENT_RESOLVED, RESOLVE_POSTED),
    ).resolves.toBeUndefined();

    expect(incidentFeedEntries).toHaveBeenCalledTimes(1);
    expect(errorLog).toHaveBeenCalled();
  });
});

describe("a project missing a state never throws", () => {
  test("no Acknowledged alert state: logged, nothing moved", async () => {
    setSwitches(true, false);
    tables.alertStates = [ALERT_CREATED, ALERT_RESOLVED];
    link(CREATED_ALERT);

    await expect(cascade(INCIDENT_ACKNOWLEDGED)).resolves.toBeUndefined();

    expect(changeAlertState).not.toHaveBeenCalled();
    expect(errorLog).toHaveBeenCalled();
  });

  test("no Resolved alert state: logged, and the alerts are still acknowledged", async () => {
    setSwitches(true, true);
    tables.alertStates = [ALERT_CREATED, ALERT_ACKNOWLEDGED];
    link(CREATED_ALERT);

    await cascade(INCIDENT_RESOLVED);

    expect(moved()).toEqual([[CREATED_ALERT, "Acknowledged"]]);
    expect(errorLog).toHaveBeenCalled();
  });

  test("no Acknowledged incident state: acknowledging never triggers", async () => {
    setSwitches(true, false);
    tables.incidentStates = [
      INCIDENT_CREATED,
      INCIDENT_MONITORING,
      INCIDENT_RESOLVED,
    ];
    link(CREATED_ALERT);

    await expect(cascade(INCIDENT_MONITORING)).resolves.toBeUndefined();

    expect(changeAlertState).not.toHaveBeenCalled();
  });

  test("an incident state that is not in the project: logged, nothing moved", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);

    await IncidentAlertService.cascadeIncidentStateToLinkedAlerts({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      incidentStateId: new ObjectID("0194b2f8-0000-4000-8000-0000000000fe"),
    });

    expect(changeAlertState).not.toHaveBeenCalled();
    expect(errorLog).toHaveBeenCalled();
  });

  test("a lookup that throws is logged, not thrown", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    alertStateLookup.mockRejectedValue(
      new Error("Acknowledged Alert State not found for this project") as never,
    );

    await expect(cascade(INCIDENT_RESOLVED)).resolves.toBeUndefined();

    expect(changeAlertState).not.toHaveBeenCalled();
    expect(errorLog).toHaveBeenCalled();
  });

  test("an incident that no longer exists is skipped", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue(null as never);

    await cascade(INCIDENT_RESOLVED);

    expect(changeAlertState).not.toHaveBeenCalled();
  });
});

describe("link-time sync: linking an alert to an incident that has moved on", () => {
  async function sync(alertId: string): Promise<void> {
    await IncidentAlertService.syncAlertWithLinkedIncidentState({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      alertId: new ObjectID(alertId),
    });
  }

  test("an alert linked to an acknowledged incident is acknowledged", async () => {
    setSwitches(true, true);
    tables.incidents.set(INCIDENT_ID.toString(), INCIDENT_ACKNOWLEDGED.id);
    link(CREATED_ALERT);

    await sync(CREATED_ALERT);

    expect(moved()).toEqual([[CREATED_ALERT, "Acknowledged"]]);
    expect(changes[0]!.rootCause).toBe(
      "Acknowledged because linked Incident INC-42 was acknowledged.",
    );
    // As the incident's own cascade moves them: together, as OneUptime.
    expect(changeOneAlertState).not.toHaveBeenCalled();
  });

  test("an alert linked to a resolved incident is resolved", async () => {
    setSwitches(true, true);
    tables.incidents.set(INCIDENT_ID.toString(), INCIDENT_RESOLVED.id);
    link(CREATED_ALERT);

    await sync(CREATED_ALERT);

    expect(moved()).toEqual([[CREATED_ALERT, "Resolved"]]);
  });

  test("only the alert that was linked is touched", async () => {
    setSwitches(true, true);
    tables.incidents.set(INCIDENT_ID.toString(), INCIDENT_RESOLVED.id);
    link(CREATED_ALERT);
    link(SECOND_CREATED_ALERT);

    await sync(SECOND_CREATED_ALERT);

    expect(moved()).toEqual([[SECOND_CREATED_ALERT, "Resolved"]]);
  });

  test("an alert still tracked by another open incident is only acknowledged", async () => {
    setSwitches(true, true);
    tables.incidents.set(INCIDENT_ID.toString(), INCIDENT_RESOLVED.id);
    link(CREATED_ALERT);
    link(CREATED_ALERT, OPEN_INCIDENT_ID);

    await sync(CREATED_ALERT);

    expect(moved()).toEqual([[CREATED_ALERT, "Acknowledged"]]);
  });

  test("an incident in its created state (a newly declared one) changes nothing", async () => {
    setSwitches(true, true);
    link(CREATED_ALERT);

    await sync(CREATED_ALERT);

    expect(changeAlertState).not.toHaveBeenCalled();
    expect(alertLookup).not.toHaveBeenCalled();
  });

  test("both switches off: the incident is not even read", async () => {
    setSwitches(false, false);
    const incidentRead: jest.SpyInstance = jest.spyOn(
      IncidentService,
      "findOneById",
    );

    await sync(CREATED_ALERT);

    expect(incidentRead).not.toHaveBeenCalled();
    expect(changeAlertState).not.toHaveBeenCalled();
  });

  test("an incident that cannot be read is skipped", async () => {
    setSwitches(true, true);
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue(null as never);

    await expect(sync(CREATED_ALERT)).resolves.toBeUndefined();

    expect(changeAlertState).not.toHaveBeenCalled();
  });

  test("a failure is logged, never thrown", async () => {
    setSwitches(true, true);
    tables.incidents.set(INCIDENT_ID.toString(), INCIDENT_RESOLVED.id);
    alertLookup.mockRejectedValue(new Error("database unavailable") as never);

    await expect(sync(CREATED_ALERT)).resolves.toBeUndefined();

    expect(errorLog).toHaveBeenCalled();
  });
});

describe("the decision, as pure functions", () => {
  test.each([
    // [incident order, ack switch, resolve switch, expected]
    [1, true, true, { acknowledge: false, resolve: false, reached: false }],
    [2, true, true, { acknowledge: true, resolve: false, reached: false }],
    [3, true, true, { acknowledge: true, resolve: false, reached: false }],
    [4, true, true, { acknowledge: true, resolve: true, reached: true }],
    [4, true, false, { acknowledge: true, resolve: false, reached: true }],
    [4, false, true, { acknowledge: false, resolve: true, reached: true }],
    [4, false, false, { acknowledge: false, resolve: false, reached: true }],
    [2, false, true, { acknowledge: false, resolve: false, reached: false }],
  ])(
    "an incident at order %i with ack=%s resolve=%s",
    (
      incidentStateOrder: number,
      acknowledgeSwitch: boolean,
      resolveSwitch: boolean,
      expected: { acknowledge: boolean; resolve: boolean; reached: boolean },
    ) => {
      const targets: LinkedAlertStateTargets = getLinkedAlertStateTargets({
        incidentStateOrder: incidentStateOrder,
        acknowledgedIncidentStateOrder: 2,
        resolvedIncidentStateOrder: 4,
        acknowledgeSwitch: acknowledgeSwitch,
        resolveSwitch: resolveSwitch,
      });

      expect(targets).toEqual({
        acknowledge: expected.acknowledge,
        resolve: expected.resolve,
        incidentReachedResolved: expected.reached,
      });
    },
  );

  test("a project without the incident state never reaches it", () => {
    expect(
      getLinkedAlertStateTargets({
        incidentStateOrder: 99,
        acknowledgedIncidentStateOrder: undefined,
        resolvedIncidentStateOrder: undefined,
        acknowledgeSwitch: true,
        resolveSwitch: true,
      }),
    ).toEqual({
      acknowledge: false,
      resolve: false,
      incidentReachedResolved: false,
    });
  });

  const ack: { name: string; order: number } = { name: "ack", order: 2 };
  const resolved: { name: string; order: number } = {
    name: "resolved",
    order: 4,
  };

  test.each([
    // [alert order, ack target, resolve target, blocked, expected]
    [1, ack, resolved, false, "resolved"],
    [1, ack, resolved, true, "ack"],
    [3, ack, resolved, true, null],
    [3, ack, resolved, false, "resolved"],
    [4, ack, resolved, false, null],
    [5, ack, resolved, false, null],
    [1, ack, undefined, false, "ack"],
    [2, ack, undefined, false, null],
    [1, undefined, resolved, true, null],
    [1, undefined, undefined, false, null],
  ])(
    "an alert at order %i",
    (
      alertStateOrder: number,
      acknowledgedAlertState: { name: string; order: number } | undefined,
      resolvedAlertState: { name: string; order: number } | undefined,
      isBlockedFromResolve: boolean,
      expected: string | null,
    ) => {
      const target: { name: string; order: number } | null =
        chooseLinkedAlertTargetState({
          alertStateOrder: alertStateOrder,
          acknowledgedAlertState: acknowledgedAlertState,
          resolvedAlertState: resolvedAlertState,
          isBlockedFromResolve: isBlockedFromResolve,
        });

      expect(target?.name ?? null).toBe(expected);
    },
  );
});
