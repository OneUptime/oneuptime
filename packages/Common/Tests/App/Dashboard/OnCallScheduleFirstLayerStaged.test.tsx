import "@testing-library/jest-dom";
import {
  RenderResult,
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { canAddScheduleLayers } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/CanAddScheduleLayers";
import Layers from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/Layers";
import OnCallDutyPolicySchedule from "../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayer from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import Includes from "../../../Types/BaseDatabase/Includes";
import OneUptimeDate from "../../../Types/Date";
import Email from "../../../Types/Email";
import EventInterval from "../../../Types/Events/EventInterval";
import Recurring from "../../../Types/Events/Recurring";
import { JSONObject } from "../../../Types/JSON";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import RestrictionTimes, {
  RestrictionType,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import Timezone from "../../../Types/Timezone";
import LeaveGuard from "../../../UI/Utils/LeaveGuard";

/*
 * A NEW SCHEDULE'S LAYERS PAGE STARTS IN ITS FIRST LAYER (#13777).
 *
 * A schedule created without "Who takes turns?" opened on an empty card
 * whose one button was Add Layer, and the layer it added came with three
 * amber warnings before anything was entered: "No users are assigned to
 * any layer" over the layers, "No users assigned" in the card, and "No one
 * is currently on call", 0% covered and a hatched calendar in the Final
 * schedule. And with one layer, its upcoming turns were listed twice: in
 * the layer, and in the Final schedule under it.
 *
 * Now the page stages Layer 1 itself, open, for a reader who may add
 * layers - in the draft only. Nothing is written because the page was
 * opened, and while Layer 1 is as staged it is no change: no Save bar, no
 * question on leaving. The warnings wait for layers that are saved, and a
 * layer lists its own turns only beside other layers.
 *
 * On the real Layers page, with the network stubbed.
 */

let mockPermissions: Array<string> = ["ProjectAdmin"];

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return mockPermissions;
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<string> } => {
        return { globalPermissions: mockPermissions };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      isLoggedIn: (): boolean => {
        return true;
      },
      getUserId: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "0d777000-0000-4000-8000-0000000000a1";
          },
        };
      },
      getProfilePictureRoute: (): string => {
        return "/picture";
      },
    },
  };
});

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();
// Any other write: none is expected.
const otherWriteMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
      getItem: (...args: Array<any>) => {
        return getItemMock(...args);
      },
      count: async (): Promise<number> => {
        return 0;
      },
      create: (...args: Array<any>) => {
        return createMock(...args);
      },
      createOrUpdate: (...args: Array<any>) => {
        return otherWriteMock("createOrUpdate", ...args);
      },
      updateById: (...args: Array<any>) => {
        return otherWriteMock("updateById", ...args);
      },
      deleteItem: (...args: Array<any>) => {
        return otherWriteMock("deleteItem", ...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "0d777000-0000-4000-8000-000000000001";
          },
        };
      },
      getCurrentProject: (): null => {
        return null;
      },
      getCurrentPlan: (): null => {
        return null;
      },
    },
  };
});

// The final schedule's calendar, as a list of its blocks.
jest.mock("../../../UI/Components/Calendar/Calendar", () => {
  return {
    __esModule: true,
    default: (props: any) => {
      return (
        <ul data-testid="calendar-events">
          {(props.events || []).map((event: any, index: number) => {
            return (
              <li key={index} data-testid="calendar-event">
                {event.title}
              </li>
            );
          })}
        </ul>
      );
    },
    DefaultCalendarView: {
      Month: "month",
      Week: "week",
      Day: "day",
      Agenda: "agenda",
    },
  };
});

jest.setTimeout(60000);

const PROJECT_ID: string = "0d777000-0000-4000-8000-000000000001";
const SCHEDULE_ID: string = "0d777000-0000-4000-8000-000000000002";
const PRIMARY: string = "0d777000-0000-4000-8000-000000000003";
const BACKUP: string = "0d777000-0000-4000-8000-000000000004";
const CREATED_LAYER: string = "0d777000-0000-4000-8000-000000000005";

const ALICE: string = "0d777000-0000-4000-8000-0000000000a1";
const BOB: string = "0d777000-0000-4000-8000-0000000000b1";

const PEOPLE: Record<string, { name: string; email: string }> = {
  [ALICE]: { name: "Alice Andersson", email: "alice@example.com" },
  [BOB]: { name: "Bob Berg", email: "bob@example.com" },
};

// The warnings a schedule nobody is on call in used to open with.
const PAGE_WARNING: string = "No users are assigned to any layer.";
const CARD_WARNING: string =
  "No users assigned - this layer never puts anyone on call";
const NOW_WARNING: string = "No one is currently on call in this schedule.";

// What the Final schedule says while nobody is added yet.
const WAITING_TITLE: string = "Nobody takes turns on this schedule yet";
const WAITING_SENTENCE: string =
  "Add people to a layer above to see who is on call, and when.";

interface StoredLayer {
  id: string;
  name: string;
  order: number;
}

interface StoredRow {
  id: string;
  layerId: string;
  userId: string;
  order: number;
}

// The layers and their people as the server holds them.
let stored: { layers: Array<StoredLayer>; rows: Array<StoredRow> };
let createdRows: number;

function list(data: Array<unknown>): JSONObject {
  return { data, count: data.length, skip: 0, limit: 50 } as JSONObject;
}

function user(id: string): User {
  const person: User = new User();
  person._id = id;
  person.name = new Name(PEOPLE[id]!.name);
  person.email = new Email(PEOPLE[id]!.email);
  return person;
}

// The ids an Includes query asks for, or every id when it asks for none.
function wanted(value: unknown, id: string): boolean {
  if (!(value instanceof Includes)) {
    return true;
  }

  return (value.values as Array<unknown>).some(
    (candidate: unknown): boolean => {
      return String(candidate).toLowerCase() === id.toLowerCase();
    },
  );
}

// Weekly turns that began a day ago, around the clock.
function layerModel(storedLayer: StoredLayer): OnCallDutyPolicyScheduleLayer {
  const layer: OnCallDutyPolicyScheduleLayer =
    new OnCallDutyPolicyScheduleLayer();
  const anchor: Date = OneUptimeDate.addRemoveDays(
    OneUptimeDate.getCurrentDate(),
    -1,
  );

  layer._id = storedLayer.id;
  layer.name = storedLayer.name;
  layer.order = storedLayer.order;
  layer.projectId = new ObjectID(PROJECT_ID);
  layer.onCallDutyPolicyScheduleId = new ObjectID(SCHEDULE_ID);
  layer.startsAt = anchor;
  layer.handOffTime = OneUptimeDate.addRemoveDays(anchor, 7);
  layer.rotation = Recurring.fromJSON({
    _type: "Recurring",
    value: {
      intervalType: EventInterval.Week,
      intervalCount: { _type: "PositiveNumber", value: 1 },
    },
  } as JSONObject);

  const restrictionTimes: RestrictionTimes = new RestrictionTimes();
  restrictionTimes.restictionType = RestrictionType.None;
  layer.restrictionTimes = restrictionTimes;

  return layer;
}

function rowModel(storedRow: StoredRow): OnCallDutyPolicyScheduleLayerUser {
  const row: OnCallDutyPolicyScheduleLayerUser =
    new OnCallDutyPolicyScheduleLayerUser();
  row._id = storedRow.id;
  row.order = storedRow.order;
  row.userId = new ObjectID(storedRow.userId);
  row.user = user(storedRow.userId);
  row.onCallDutyPolicyScheduleLayerId = new ObjectID(storedRow.layerId);
  row.onCallDutyPolicyScheduleId = new ObjectID(SCHEDULE_ID);
  row.projectId = new ObjectID(PROJECT_ID);
  return row;
}

beforeEach(() => {
  mockPermissions = ["ProjectAdmin"];
  OneUptimeDate.setUserTimezone(Timezone.UTC);
  LeaveGuard.reset();

  // A schedule created without anyone taking turns: no layers yet.
  stored = { layers: [], rows: [] };
  createdRows = 0;

  getItemMock.mockImplementation(async (params: any): Promise<any> => {
    if (params.modelType === OnCallDutyPolicySchedule) {
      const schedule: OnCallDutyPolicySchedule = new OnCallDutyPolicySchedule();
      schedule._id = SCHEDULE_ID;
      schedule.timezone = Timezone.UTC;
      return schedule;
    }

    return null;
  });

  getListMock.mockImplementation(async (params: any): Promise<any> => {
    const query: Record<string, unknown> = params.query || {};

    if (params.modelType === OnCallDutyPolicyScheduleLayer) {
      return list(stored.layers.map(layerModel));
    }

    if (params.modelType === OnCallDutyPolicyScheduleLayerUser) {
      return list(stored.rows.map(rowModel));
    }

    // The people picker, and who is a member of the project.
    if (params.modelType === TeamMember) {
      return list(
        [ALICE, BOB]
          .filter((id: string): boolean => {
            return wanted(query["userId"], id);
          })
          .map((id: string): TeamMember => {
            const member: TeamMember = new TeamMember();
            member.userId = new ObjectID(id);
            member.user = user(id);
            member.hasAcceptedInvitation = true;
            return member;
          }),
      );
    }

    return list([]);
  });

  // The server keeps what Save creates, so the page reads it back.
  createMock.mockImplementation(async (data: any): Promise<any> => {
    if (data.modelType === OnCallDutyPolicyScheduleLayer) {
      const layer: OnCallDutyPolicyScheduleLayer = data.model;
      layer._id = CREATED_LAYER;
      stored.layers.push({
        id: CREATED_LAYER,
        name: layer.name?.toString() || "",
        order: layer.order || 1,
      });
      return { data: layer };
    }

    const row: OnCallDutyPolicyScheduleLayerUser = data.model;
    createdRows++;
    const rowId: string = `0d777000-0000-4000-8000-00000000010${createdRows}`;
    row._id = rowId;
    stored.rows.push({
      id: rowId,
      layerId: row.onCallDutyPolicyScheduleLayerId!.toString(),
      userId: row.userId!.toString(),
      order: row.order || 1,
    });
    return { data: row };
  });

  otherWriteMock.mockImplementation(async (): Promise<never> => {
    throw new Error("The page wrote something nobody asked for");
  });
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  getItemMock.mockReset();
  createMock.mockReset();
  otherWriteMock.mockReset();
  jest.restoreAllMocks();
  LeaveGuard.reset();
  OneUptimeDate.setUserTimezone(null);
});

function layersPage(): ReactElement {
  return (
    <MemoryRouter>
      <Layers
        onCallDutyPolicyScheduleId={new ObjectID(SCHEDULE_ID)}
        projectId={new ObjectID(PROJECT_ID)}
      />
    </MemoryRouter>
  );
}

async function renderLayers(): Promise<RenderResult> {
  const view: RenderResult = render(layersPage());

  await waitFor(
    () => {
      expect(screen.queryByTestId("schedule-timezone-button")).not.toBeNull();
    },
    { timeout: 10000 },
  );

  await act(async (): Promise<void> => {
    await Promise.resolve();
  });

  return view;
}

// The name field of the open layer's form.
function nameField(): HTMLInputElement {
  return screen.getByTestId("layer-name-input") as HTMLInputElement;
}

async function rename(name: string): Promise<void> {
  await act(async () => {
    fireEvent.change(nameField(), { target: { value: name } });
  });
}

async function addToOpenLayer(id: string): Promise<void> {
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Add User" }));
  });

  const pick: HTMLElement = await screen.findByRole(
    "button",
    { name: new RegExp(PEOPLE[id]!.name) },
    { timeout: 5000 },
  );

  await act(async () => {
    fireEvent.click(pick);
  });
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Add to layer" }));
  });
}

function barLines(): Array<string> {
  return within(screen.getByTestId("layers-save-bar"))
    .queryAllByRole("listitem")
    .map((item: HTMLElement): string => {
      return (item.textContent || "").trim();
    });
}

function expectNothingHeld(): void {
  expect(screen.queryByTestId("layers-save-bar")).toBeNull();
  expect(screen.queryByTestId("layer-card-unsaved")).toBeNull();
  expect(screen.queryByTestId("final-schedule-unsaved")).toBeNull();
  expect(LeaveGuard.isHeld()).toBe(false);
}

describe("a schedule with no layers, for someone who may add them", () => {
  test("opens on Layer 1, open for its people, and writes nothing", async () => {
    await renderLayers();

    expect(nameField().value).toBe("Layer 1");
    expect(screen.queryByText("Build your on-call rotation")).toBeNull();

    // Its people list asks for them.
    expect(screen.getByText("No users yet")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Add User" })).toBeEnabled();

    // Opened where the page starts: its name does not take the cursor (#7812).
    expect(document.activeElement).toBe(document.body);

    // Staged, not saved: nothing written, nothing held, nothing to ask.
    expect(createMock).not.toHaveBeenCalled();
    expect(otherWriteMock).not.toHaveBeenCalled();
    expectNothingHeld();
  });

  test("says nothing is wrong before anything is entered", async () => {
    await renderLayers();

    expect(screen.queryByText(PAGE_WARNING)).toBeNull();
    expect(screen.queryByText(CARD_WARNING)).toBeNull();
    expect(screen.queryByText(NOW_WARNING)).toBeNull();
    expect(screen.queryByTestId("layer-card-live-status")).toBeNull();
    expect(screen.queryByTestId("final-schedule-coverage-strip")).toBeNull();
    expect(screen.queryByTestId("calendar-events")).toBeNull();

    // The Final schedule waits for people, in the Overview's words.
    expect(screen.getByText(WAITING_TITLE)).toBeInTheDocument();
    expect(screen.getByText(WAITING_SENTENCE)).toBeInTheDocument();

    // The chip says, without alarm, that nobody is in it yet.
    expect(screen.getByText("No users assigned")).toBeInTheDocument();
  });

  test("someone added makes it a change, and Save creates Layer 1 with them", async () => {
    await renderLayers();

    await addToOpenLayer(ALICE);

    await waitFor(() => {
      expect(barLines()).toContain("Layer 1 will be added");
    });
    expect(LeaveGuard.isHeld()).toBe(true);
    expect(screen.getByTestId("layer-card-unsaved")).toBeInTheDocument();

    // The Final schedule now shows who is on call, as it will be.
    expect(screen.queryByText(WAITING_TITLE)).toBeNull();
    expect(screen.getByTestId("final-schedule-unsaved")).toBeInTheDocument();
    expect(createMock).not.toHaveBeenCalled();

    await act(async () => {
      fireEvent.click(screen.getByTestId("layers-save-bar-save"));
    });

    await waitFor(() => {
      expect(createMock).toHaveBeenCalledTimes(2);
    });

    const layer: OnCallDutyPolicyScheduleLayer = (
      createMock.mock.calls[0]![0] as any
    ).model;
    expect(layer).toBeInstanceOf(OnCallDutyPolicyScheduleLayer);
    expect(layer.name).toBe("Layer 1");
    expect(layer.order).toBe(1);
    expect(layer.restrictionTimes?.restictionType).toBe(RestrictionType.None);

    const row: OnCallDutyPolicyScheduleLayerUser = (
      createMock.mock.calls[1]![0] as any
    ).model;
    expect(row).toBeInstanceOf(OnCallDutyPolicyScheduleLayerUser);
    expect(row.userId?.toString()).toBe(ALICE);
    expect(row.onCallDutyPolicyScheduleLayerId?.toString()).toBe(CREATED_LAYER);
    expect(otherWriteMock).not.toHaveBeenCalled();

    // Read back as saved: Layer 1 with Alice in it, and nothing held.
    await waitFor(() => {
      expect(screen.queryByTestId("layer-card-unsaved")).toBeNull();
    });
    expect(screen.getAllByText(PEOPLE[ALICE]!.name).length).toBeGreaterThan(0);
    expect(LeaveGuard.isHeld()).toBe(false);
  });

  test("a change undone leaves nothing to save", async () => {
    await renderLayers();

    await rename("Weekday primary");

    await waitFor(() => {
      expect(barLines()).toContain("Weekday primary will be added");
    });
    expect(LeaveGuard.isHeld()).toBe(true);

    await rename("Layer 1");

    await waitFor(() => {
      expectNothingHeld();
    });
    expect(createMock).not.toHaveBeenCalled();
  });

  test("Discard puts Layer 1 back as the page staged it", async () => {
    await renderLayers();

    await rename("Nights");
    await waitFor(() => {
      expect(screen.getByTestId("layers-save-bar")).toBeInTheDocument();
    });

    await act(async () => {
      fireEvent.click(screen.getByTestId("layers-save-bar-discard"));
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Discard Changes" }));
    });

    await waitFor(() => {
      expect(nameField().value).toBe("Layer 1");
    });
    expectNothingHeld();
    expect(createMock).not.toHaveBeenCalled();
  });

  test("Delete layer on it asks for a layer again, with nothing to save", async () => {
    const view: RenderResult = await renderLayers();

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Delete layer" }));
    });

    expect(
      await screen.findByText("Build your on-call rotation"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("layer-name-input")).toBeNull();
    expectNothingHeld();
    expect(createMock).not.toHaveBeenCalled();

    // Drawn again, it stays as the reader left it.
    view.rerender(layersPage());

    expect(screen.getByText("Build your on-call rotation")).toBeInTheDocument();
    expect(screen.queryByTestId("layer-name-input")).toBeNull();
  });

  test("Add Layer beside it makes both layers the reader's, each named on the bar", async () => {
    await renderLayers();

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Add Layer" }));
    });

    await waitFor(() => {
      expect(barLines()).toEqual(
        expect.arrayContaining([
          "Layer 1 will be added",
          "Layer 2 will be added",
        ]),
      );
    });
    expect(LeaveGuard.isHeld()).toBe(true);
  });
});

describe("who may add layers, asked by the Layers page and the schedules page alike", () => {
  test("is whoever may create both a layer and the people in it", () => {
    for (const permission of [
      "ProjectOwner",
      "ProjectAdmin",
      "ProjectMember",
      "OnCallAdmin",
      "OnCallMember",
      "CreateOnCallDutyPolicyScheduleLayer",
    ]) {
      mockPermissions = [permission];
      expect(canAddScheduleLayers()).toBe(true);
    }
  });

  test("is nobody who may only read layers, nor anybody before their permissions have loaded", () => {
    mockPermissions = ["ReadOnCallDutyPolicyScheduleLayer"];
    expect(canAddScheduleLayers()).toBe(false);

    mockPermissions = [];
    expect(canAddScheduleLayers()).toBe(false);
  });
});

describe("a schedule with no layers, for someone who may not add them", () => {
  test("asks for a layer as it did, and stages none", async () => {
    mockPermissions = [];

    await renderLayers();

    expect(
      await screen.findByText("Build your on-call rotation"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("layer-name-input")).toBeNull();
    expectNothingHeld();
  });

  test("permissions that land after the layers stage Layer 1 then, writing nothing", async () => {
    mockPermissions = [];

    const view: RenderResult = await renderLayers();

    expect(
      await screen.findByText("Build your on-call rotation"),
    ).toBeInTheDocument();

    // The dashboard draws every page again when the permissions land.
    mockPermissions = ["ProjectAdmin"];
    view.rerender(layersPage());

    await waitFor(() => {
      expect(nameField().value).toBe("Layer 1");
    });
    expect(screen.queryByText("Build your on-call rotation")).toBeNull();
    expectNothingHeld();
    expect(createMock).not.toHaveBeenCalled();
    expect(otherWriteMock).not.toHaveBeenCalled();
  });
});

describe("the warnings wait for layers that are saved", () => {
  test("a saved layer nobody is in still says so, over the layers and on its card", async () => {
    stored.layers = [{ id: PRIMARY, name: "Primary", order: 1 }];

    await renderLayers();

    expect(await screen.findByText(PAGE_WARNING)).toBeInTheDocument();
    expect(screen.getByTestId("layer-card-live-status")).toHaveTextContent(
      CARD_WARNING,
    );
    expect(screen.queryByText(WAITING_TITLE)).toBeNull();
  });

  test("a layer added beside saved ones is not warned about until it is saved", async () => {
    stored.layers = [{ id: PRIMARY, name: "Primary", order: 1 }];
    stored.rows = [
      {
        id: "0d777000-0000-4000-8000-000000000201",
        layerId: PRIMARY,
        userId: ALICE,
        order: 1,
      },
    ];

    await renderLayers();

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Add Layer" }));
    });

    await waitFor(() => {
      expect(screen.getByDisplayValue("Layer 2")).toBeInTheDocument();
    });

    // Primary's live line, and none for the new layer nobody is in yet.
    expect(screen.getAllByTestId("layer-card-live-status")).toHaveLength(1);
    expect(screen.queryByText(CARD_WARNING)).toBeNull();
    expect(screen.queryByText(PAGE_WARNING)).toBeNull();
  });
});

describe("a layer lists its own turns only beside other layers", () => {
  test("with one layer, its turns are the Final schedule's, listed once", async () => {
    stored.layers = [{ id: PRIMARY, name: "Primary", order: 1 }];
    stored.rows = [
      {
        id: "0d777000-0000-4000-8000-000000000201",
        layerId: PRIMARY,
        userId: ALICE,
        order: 1,
      },
      {
        id: "0d777000-0000-4000-8000-000000000202",
        layerId: PRIMARY,
        userId: BOB,
        order: 2,
      },
    ];

    await renderLayers();

    expect(await screen.findByTestId("upcoming-hand-offs")).toBeInTheDocument();
    expect(screen.queryByText("Who is on call, and when")).toBeNull();
    expect(screen.queryByTestId("layer-upcoming-turns")).toBeNull();
  });

  test("with two layers, the open layer lists its own turns too", async () => {
    stored.layers = [
      { id: PRIMARY, name: "Primary", order: 1 },
      { id: BACKUP, name: "Backup", order: 2 },
    ];
    stored.rows = [
      {
        id: "0d777000-0000-4000-8000-000000000201",
        layerId: PRIMARY,
        userId: ALICE,
        order: 1,
      },
      {
        id: "0d777000-0000-4000-8000-000000000202",
        layerId: PRIMARY,
        userId: BOB,
        order: 2,
      },
      {
        id: "0d777000-0000-4000-8000-000000000203",
        layerId: BACKUP,
        userId: BOB,
        order: 1,
      },
    ];

    await renderLayers();

    expect(
      await screen.findByText("Who is on call, and when"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("layer-upcoming-turns")).toBeInTheDocument();
    expect(screen.getByTestId("upcoming-hand-offs")).toBeInTheDocument();
  });
});

describe("Add Layer beside the layers", () => {
  test("is an outline button: it adds to what the page builds, Save changes saves it", async () => {
    stored.layers = [{ id: PRIMARY, name: "Primary", order: 1 }];

    await renderLayers();

    const add: HTMLElement = await screen.findByRole("button", {
      name: "Add Layer",
    });

    expect(add.className).not.toContain("bg-indigo-600");
    expect(add.className).toContain("bg-white");
  });
});
