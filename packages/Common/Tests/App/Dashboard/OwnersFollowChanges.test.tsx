import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  render,
  renderHook,
  screen,
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * AN OWNER SOMEONE ELSE ADDS OR TAKES OFF SHOWS WITHOUT A RELOAD (#12715).
 *
 * The owner tables of incidents and alerts announce the owners added and
 * taken off (#12591). An incident's Owners page (OwnersCard) and its
 * overview's header (useEventOwners) used to read their owners only as they
 * loaded: an owner a teammate added from the list, or took off, showed only
 * after a reload. Now each hears the owner tables for the project on show:
 *
 *   - an owner added names only its new row, which may be any record's, so
 *     the record's owners are read once, to see;
 *   - an owner taken off is read for only when it is one on show, or while
 *     a read is on its way;
 *   - at once, then at most once every LIVE_ROWS_MIN_INTERVAL_IN_MS, never
 *     while the tab is hidden, and quietly: a read that fails keeps the
 *     owners on show;
 *   - an owner table that announces nothing - a monitor's - is not heard.
 *
 * The app's live connection is faked where the parts ask for it
 * (LiveConnection); the owner rows are served through ModelAPI, each read
 * of a list one request.
 */

interface Subscription {
  modelName: string;
  eventType: string;
  tenantId: string;
  onEvent: (modelId: unknown) => void;
  isStopped: boolean;
}

interface ListenRequest {
  modelType: { new (): { tableName: string } };
  eventType: string;
  tenantId: { toString: () => string };
}

interface OpenConnection {
  listenToModelEvent: (
    listen: ListenRequest,
    onEvent: (modelId: unknown) => void,
  ) => () => void;
}

const subscriptions: Array<Subscription> = [];

jest.mock("../../../UI/Utils/LiveConnection", () => {
  const connection: OpenConnection = {
    listenToModelEvent: (
      listen: ListenRequest,
      onEvent: (modelId: unknown) => void,
    ): (() => void) => {
      const subscription: Subscription = {
        modelName: new listen.modelType().tableName,
        eventType: listen.eventType,
        tenantId: listen.tenantId.toString(),
        onEvent: onEvent,
        isStopped: false,
      };

      subscriptions.push(subscription);

      return (): void => {
        subscription.isStopped = true;
      };
    },
  };

  return {
    __esModule: true,
    getOpenLiveConnection: (): OpenConnection => {
      return connection;
    },
  };
});

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      create: (): Promise<unknown> => {
        return Promise.resolve({});
      },
      deleteItem: (): Promise<unknown> => {
        return Promise.resolve({});
      },
    },
  };
});

import OwnersCard from "../../../../App/FeatureSet/Dashboard/src/Components/Owners/OwnersCard";
import useEventOwners, {
  EventOwnersState,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/useEventOwners";
import { isOwnerChangeRelevant } from "../../../../App/FeatureSet/Dashboard/src/Components/Owners/UseOwnersFollowChanges";
import { ResourceOwnerEntry } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/OwnerEntry";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AlertOwnerTeam from "../../../Models/DatabaseModels/AlertOwnerTeam";
import AlertOwnerUser from "../../../Models/DatabaseModels/AlertOwnerUser";
import IncidentOwnerTeam from "../../../Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "../../../Models/DatabaseModels/IncidentOwnerUser";
import MonitorOwnerTeam from "../../../Models/DatabaseModels/MonitorOwnerTeam";
import MonitorOwnerUser from "../../../Models/DatabaseModels/MonitorOwnerUser";
import Team from "../../../Models/DatabaseModels/Team";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import Email from "../../../Types/Email";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import ModelEventType from "../../../Types/Realtime/ModelEventType";
import { LIVE_ROWS_MIN_INTERVAL_IN_MS } from "../../../UI/Components/ModelTable/LiveRows";
import ProjectUtil from "../../../UI/Utils/Project";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const INCIDENT_ID: string = "22222222-2222-4222-8222-222222222221";
const ADA: string = "0000000e-0000-4000-8000-000000000001";
const BOB: string = "0000000e-0000-4000-8000-000000000002";
const PLATFORM: string = "0000000b-0000-4000-8000-000000000001";
const ADA_ROW: string = "33333333-3333-4333-8333-333333333331";
const PLATFORM_ROW: string = "33333333-3333-4333-8333-333333333332";
const BOB_ROW: string = "33333333-3333-4333-8333-333333333333";
// An owner row of another incident: taken off there, not here.
const ELSEWHERE_ROW: string = "33333333-3333-4333-8333-333333333399";

function makeUser(id: string, name: string, email: string): User {
  const user: User = new User();
  user._id = id;
  user.name = new Name(name);
  user.email = new Email(email);
  return user;
}

function makeTeam(id: string, name: string): Team {
  const team: Team = new Team();
  team._id = id;
  team.name = name;
  return team;
}

const ADA_LOVELACE: User = makeUser(ADA, "Ada Lovelace", "ada@example.com");
const BOB_STONE: User = makeUser(BOB, "Bob Stone", "bob@example.com");
const PLATFORM_TEAM: Team = makeTeam(PLATFORM, "Platform");

// The incident's owners as the server holds them now.
let userRows: Array<{ rowId: string; user: User }> = [];
let teamRows: Array<{ rowId: string; team: Team }> = [];
// A test holds the next owner read here, or fails it.
let heldReads: Array<() => void> = [];
let isNextReadHeld: boolean = false;
let isNextReadFailing: boolean = false;

function list(rows: Array<unknown>): {
  data: Array<unknown>;
  count: number;
  skip: number;
  limit: number;
} {
  return { data: rows, count: rows.length, skip: 0, limit: rows.length };
}

const OWNER_TABLES: Array<{ new (): BaseModel }> = [
  IncidentOwnerUser,
  IncidentOwnerTeam,
  AlertOwnerUser,
  AlertOwnerTeam,
  MonitorOwnerUser,
  MonitorOwnerTeam,
];

function isOwnerRead(request: { modelType: unknown }): boolean {
  return OWNER_TABLES.includes(request.modelType as { new (): BaseModel });
}

// The owner lists read so far: two a read, the people's and the teams'.
function ownerReads(): number {
  return getListMock.mock.calls.filter((call: Array<unknown>): boolean => {
    return isOwnerRead(call[0] as { modelType: unknown });
  }).length;
}

function serve(): void {
  getListMock.mockImplementation(
    async (request: { modelType: unknown }): Promise<unknown> => {
      if (isOwnerRead(request)) {
        // What the server holds when it is asked.
        const isUsers: boolean =
          request.modelType === IncidentOwnerUser ||
          request.modelType === AlertOwnerUser ||
          request.modelType === MonitorOwnerUser;
        const rows: Array<BaseModel> = isUsers
          ? userRows.map((row: { rowId: string; user: User }): BaseModel => {
              const owner: IncidentOwnerUser = new IncidentOwnerUser();
              owner._id = row.rowId;
              owner.user = row.user;
              return owner;
            })
          : teamRows.map((row: { rowId: string; team: Team }): BaseModel => {
              const owner: IncidentOwnerTeam = new IncidentOwnerTeam();
              owner._id = row.rowId;
              owner.team = row.team;
              return owner;
            });

        if (isNextReadFailing) {
          throw new Error("The owners could not be read.");
        }

        if (isNextReadHeld) {
          await new Promise<void>((resolve: () => void) => {
            heldReads.push(resolve);
          });
        }

        return list(rows);
      }

      if (request.modelType === TeamMember) {
        return list([]);
      }

      return list([]);
    },
  );
}

const active: () => Array<Subscription> = (): Array<Subscription> => {
  return subscriptions.filter((subscription: Subscription): boolean => {
    return !subscription.isStopped;
  });
};

// Lets every read started settle, and React draw what it read.
async function settle(): Promise<void> {
  await act(async (): Promise<void> => {
    for (let index: number = 0; index < 10; index++) {
      await Promise.resolve();
    }
  });
}

// The server announces one owner row of a table created or deleted.
async function announce(
  modelName: string,
  eventType: ModelEventType,
  rowId: string,
): Promise<void> {
  await act(async (): Promise<void> => {
    for (const subscription of active()) {
      if (
        subscription.modelName === modelName &&
        subscription.eventType === eventType
      ) {
        subscription.onEvent(rowId);
      }
    }
    await Promise.resolve();
  });
  await settle();
}

async function advance(ms: number): Promise<void> {
  await act(async (): Promise<void> => {
    jest.advanceTimersByTime(ms);
    await Promise.resolve();
  });
  await settle();
}

let visibility: DocumentVisibilityState = "visible";

async function setVisibility(state: DocumentVisibilityState): Promise<void> {
  visibility = state;
  await act(async (): Promise<void> => {
    document.dispatchEvent(new Event("visibilitychange"));
    await Promise.resolve();
  });
  await settle();
}

async function renderIncidentOwners(
  types: {
    user: { new (): BaseModel };
    team: { new (): BaseModel };
  } = { user: IncidentOwnerUser, team: IncidentOwnerTeam },
): Promise<void> {
  await act(async (): Promise<void> => {
    render(
      <OwnersCard<BaseModel, BaseModel>
        resourceId={new ObjectID(INCIDENT_ID)}
        resourceIdField="incidentId"
        resourceDisplayName="incident"
        ownerUserModelType={types.user}
        ownerTeamModelType={types.team}
      />,
    );
  });
  await settle();
}

function ownerShown(name: string): boolean {
  return Boolean(screen.queryByRole("button", { name: `Remove ${name}` }));
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.clearAllMocks();
  subscriptions.length = 0;
  heldReads = [];
  isNextReadHeld = false;
  isNextReadFailing = false;
  visibility = "visible";
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: (): DocumentVisibilityState => {
      return visibility;
    },
  });
  window.history.replaceState({}, "", `/dashboard/${PROJECT_ID}/incidents`);
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockImplementation(() => {
    return new ObjectID(PROJECT_ID);
  });
  userRows = [{ rowId: ADA_ROW, user: ADA_LOVELACE }];
  teamRows = [{ rowId: PLATFORM_ROW, team: PLATFORM_TEAM }];
  serve();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  jest.useRealTimers();
});

describe("an incident's Owners page", () => {
  test("hears the owners added and taken off of the incident tables, in the project on show", async () => {
    await renderIncidentOwners();

    expect(
      active()
        .map((subscription: Subscription): string => {
          return `${subscription.modelName}:${subscription.eventType}:${subscription.tenantId}`;
        })
        .sort(),
    ).toEqual(
      [
        `IncidentOwnerTeam:Create:${PROJECT_ID}`,
        `IncidentOwnerTeam:Delete:${PROJECT_ID}`,
        `IncidentOwnerUser:Create:${PROJECT_ID}`,
        `IncidentOwnerUser:Delete:${PROJECT_ID}`,
      ].sort(),
    );
  });

  test("an owner someone else adds shows, read once", async () => {
    await renderIncidentOwners();
    expect(ownerShown("Ada Lovelace")).toBe(true);
    expect(ownerShown("Bob Stone")).toBe(false);
    expect(ownerReads()).toBe(2);

    userRows = [...userRows, { rowId: BOB_ROW, user: BOB_STONE }];
    await announce("IncidentOwnerUser", ModelEventType.Create, BOB_ROW);

    expect(ownerReads()).toBe(4);
    expect(ownerShown("Bob Stone")).toBe(true);
    // Nothing went: the others stay, and nothing loaded.
    expect(ownerShown("Ada Lovelace")).toBe(true);
    expect(ownerShown("Platform")).toBe(true);
  });

  test("an owner taken off that is on show goes", async () => {
    await renderIncidentOwners();
    expect(ownerShown("Platform")).toBe(true);

    teamRows = [];
    await announce("IncidentOwnerTeam", ModelEventType.Delete, PLATFORM_ROW);

    expect(ownerReads()).toBe(4);
    expect(ownerShown("Platform")).toBe(false);
    expect(ownerShown("Ada Lovelace")).toBe(true);
  });

  test("an owner row's id is matched whatever its case", async () => {
    await renderIncidentOwners();

    userRows = [];
    await announce(
      "IncidentOwnerUser",
      ModelEventType.Delete,
      ADA_ROW.toUpperCase(),
    );

    expect(ownerReads()).toBe(4);
    expect(ownerShown("Ada Lovelace")).toBe(false);
  });

  test("an owner taken off another incident reads nothing", async () => {
    await renderIncidentOwners();

    await announce("IncidentOwnerUser", ModelEventType.Delete, ELSEWHERE_ROW);
    await announce("IncidentOwnerTeam", ModelEventType.Delete, ELSEWHERE_ROW);
    await advance(LIVE_ROWS_MIN_INTERVAL_IN_MS * 3);

    expect(ownerReads()).toBe(2);
  });

  test("with nothing changing, it reads nothing beyond its own load", async () => {
    await renderIncidentOwners();

    await advance(30 * 60 * 1000);

    expect(ownerReads()).toBe(2);
  });

  test("owners added in a burst: read at once, then once more after the interval, and no more", async () => {
    await renderIncidentOwners();

    for (let index: number = 0; index < 50; index++) {
      await announce(
        "IncidentOwnerUser",
        ModelEventType.Create,
        `44444444-4444-4444-8444-${String(index).padStart(12, "0")}`,
      );
    }

    expect(ownerReads()).toBe(4);

    userRows = [...userRows, { rowId: BOB_ROW, user: BOB_STONE }];
    await advance(LIVE_ROWS_MIN_INTERVAL_IN_MS);

    expect(ownerReads()).toBe(6);
    expect(ownerShown("Bob Stone")).toBe(true);

    await advance(LIVE_ROWS_MIN_INTERVAL_IN_MS * 10);
    expect(ownerReads()).toBe(6);
  });

  test("a hidden tab reads nothing, and once when it is looked at again", async () => {
    await renderIncidentOwners();

    await setVisibility("hidden");
    userRows = [...userRows, { rowId: BOB_ROW, user: BOB_STONE }];
    await announce("IncidentOwnerUser", ModelEventType.Create, BOB_ROW);
    await advance(LIVE_ROWS_MIN_INTERVAL_IN_MS * 4);

    expect(ownerReads()).toBe(2);

    await setVisibility("visible");

    expect(ownerReads()).toBe(4);
    expect(ownerShown("Bob Stone")).toBe(true);
  });

  test("a read after a change that fails keeps the owners on show, and says nothing", async () => {
    await renderIncidentOwners();

    isNextReadFailing = true;
    await announce("IncidentOwnerUser", ModelEventType.Create, BOB_ROW);

    expect(ownerShown("Ada Lovelace")).toBe(true);
    expect(ownerShown("Platform")).toBe(true);
    expect(screen.queryByText("The owners could not be read.")).toBeNull();
  });

  test("an owner taken off while the load is out is read for: the load may still hold them", async () => {
    isNextReadHeld = true;
    await renderIncidentOwners();
    expect(heldReads.length).toBeGreaterThan(0);

    // Taken off after the load read them: it would show them.
    isNextReadHeld = false;
    userRows = [];
    await announce("IncidentOwnerUser", ModelEventType.Delete, ADA_ROW);

    await act(async (): Promise<void> => {
      for (const release of heldReads) {
        release();
      }
      await Promise.resolve();
    });
    await settle();

    // The read after the change answers last, and stands.
    expect(ownerReads()).toBe(4);
    expect(ownerShown("Ada Lovelace")).toBe(false);
    expect(ownerShown("Platform")).toBe(true);
  });

  test("an owner table that announces nothing - a monitor's - is not heard", async () => {
    await renderIncidentOwners({
      user: MonitorOwnerUser,
      team: MonitorOwnerTeam,
    });

    expect(active()).toHaveLength(0);
    expect(ownerReads()).toBe(2);
  });

  test("once the page has gone: no subscription, no read, no timer", async () => {
    await renderIncidentOwners();

    await announce("IncidentOwnerUser", ModelEventType.Create, BOB_ROW);
    await announce("IncidentOwnerUser", ModelEventType.Create, BOB_ROW);
    const reads: number = ownerReads();

    cleanup();

    expect(active()).toHaveLength(0);
    await advance(LIVE_ROWS_MIN_INTERVAL_IN_MS * 4);
    expect(ownerReads()).toBe(reads);
    expect(jest.getTimerCount()).toBe(0);
  });
});

describe("an incident's or an alert's overview header", () => {
  async function renderHeaderOwners(
    types: {
      user: { new (): BaseModel };
      team: { new (): BaseModel };
      field: string;
    } = {
      user: IncidentOwnerUser,
      team: IncidentOwnerTeam,
      field: "incidentId",
    },
  ): Promise<{ result: { current: EventOwnersState } }> {
    let rendered: { result: { current: EventOwnersState } } | null = null;

    await act(async (): Promise<void> => {
      rendered = renderHook((): EventOwnersState => {
        return useEventOwners({
          ownerUserModelType: types.user,
          ownerTeamModelType: types.team,
          resourceIdField: types.field,
          resourceId: new ObjectID(INCIDENT_ID),
        });
      });
    });
    await settle();

    return rendered as unknown as { result: { current: EventOwnersState } };
  }

  function namesOf(state: EventOwnersState): Array<string> {
    return (state.owners || []).map((owner: ResourceOwnerEntry): string => {
      return owner.kind === "team"
        ? owner.team.name?.toString() || ""
        : owner.user.name?.toString() || "";
    });
  }

  test("an owner someone else adds shows in the header, teams first", async () => {
    const header: { result: { current: EventOwnersState } } =
      await renderHeaderOwners();
    expect(namesOf(header.result.current)).toEqual([
      "Platform",
      "Ada Lovelace",
    ]);

    userRows = [...userRows, { rowId: BOB_ROW, user: BOB_STONE }];
    await announce("IncidentOwnerUser", ModelEventType.Create, BOB_ROW);

    expect(ownerReads()).toBe(4);
    expect(namesOf(header.result.current)).toEqual([
      "Platform",
      "Ada Lovelace",
      "Bob Stone",
    ]);
  });

  test("an owner taken off that is on show goes; one taken off elsewhere reads nothing", async () => {
    const header: { result: { current: EventOwnersState } } =
      await renderHeaderOwners();

    await announce("IncidentOwnerTeam", ModelEventType.Delete, ELSEWHERE_ROW);
    expect(ownerReads()).toBe(2);

    teamRows = [];
    await announce("IncidentOwnerTeam", ModelEventType.Delete, PLATFORM_ROW);

    expect(ownerReads()).toBe(4);
    expect(namesOf(header.result.current)).toEqual(["Ada Lovelace"]);
  });

  test("an alert's header hears the alert owner tables", async () => {
    await renderHeaderOwners({
      user: AlertOwnerUser,
      team: AlertOwnerTeam,
      field: "alertId",
    });

    expect(
      active()
        .map((subscription: Subscription): string => {
          return `${subscription.modelName}:${subscription.eventType}`;
        })
        .sort(),
    ).toEqual(
      [
        "AlertOwnerTeam:Create",
        "AlertOwnerTeam:Delete",
        "AlertOwnerUser:Create",
        "AlertOwnerUser:Delete",
      ].sort(),
    );
  });

  test("a read after a change that fails keeps the owners on show", async () => {
    const header: { result: { current: EventOwnersState } } =
      await renderHeaderOwners();

    isNextReadFailing = true;
    await announce("IncidentOwnerUser", ModelEventType.Create, BOB_ROW);

    expect(namesOf(header.result.current)).toEqual([
      "Platform",
      "Ada Lovelace",
    ]);
    expect(header.result.current.error).toBe("");
  });
});

describe("which changes are read for", () => {
  const onShow: ReadonlySet<string> = new Set<string>([ADA_ROW]);

  test("an owner added always; one taken off when it is on show, or while a read is out", () => {
    const relevant: (
      eventType: ModelEventType,
      modelId: string,
      isReadInFlight: boolean,
    ) => boolean = (
      eventType: ModelEventType,
      modelId: string,
      isReadInFlight: boolean,
    ): boolean => {
      return isOwnerChangeRelevant({
        change: {
          modelType: IncidentOwnerUser,
          eventType,
          modelId,
        },
        ownerRowIdsOnShow: onShow,
        isReadInFlight,
      });
    };

    expect(relevant(ModelEventType.Create, ELSEWHERE_ROW, false)).toBe(true);
    expect(relevant(ModelEventType.Delete, ADA_ROW, false)).toBe(true);
    expect(relevant(ModelEventType.Delete, ELSEWHERE_ROW, false)).toBe(false);
    expect(relevant(ModelEventType.Delete, ELSEWHERE_ROW, true)).toBe(true);
  });
});
