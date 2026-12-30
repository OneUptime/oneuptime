import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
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

/*
 * "SKIP UNTIL..." ON THE LAYERS PAGE, END TO END IN THE BROWSER (task
 * oncall-skip-user-until).
 *
 * The real Layers page of a schedule, with only the network stubbed: click
 * "Skip until..." on a person in a layer, set when they are back, save - and
 * the page saves a skip for the schedule, reads the overrides again, and
 * draws the result where people look: the person's row says they are away,
 * and their next turn is the next person's, covering for them.
 */

let signedInUserId: string = "";

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return ["ProjectAdmin"];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<string> } => {
        return { globalPermissions: ["ProjectAdmin"] };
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
            return signedInUserId;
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
const createOrUpdateMock: MockFunction = getJestMockFunction();

/*
 * The arrow wrappers are load bearing: jest.mock is hoisted above the
 * consts, so they are dereferenced at call time.
 */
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
      createOrUpdate: (...args: Array<any>) => {
        return createOrUpdateMock(...args);
      },
      updateById: async (): Promise<void> => {
        return undefined;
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
            return "0d600000-0000-4000-8000-000000000001";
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

import Layers from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/Layers";
import { formatShiftInstant } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayerSummary";
import OnCallDutyPolicySchedule from "../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayer from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import OnCallDutyPolicyUserOverride from "../../../Models/DatabaseModels/OnCallDutyPolicyUserOverride";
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
import { DEFINED_TERM_DEFINITION_TEST_ID } from "../../../UI/Components/Glossary/DefinedTerm";
import { clearGlossaryReads } from "../../../UI/Utils/Glossary";

jest.setTimeout(30000);

const PROJECT_ID: string = "0d600000-0000-4000-8000-000000000001";
const SCHEDULE_ID: string = "0d600000-0000-4000-8000-000000000002";
const LAYER_ID: string = "0d600000-0000-4000-8000-000000000003";

const ALICE: string = "0d600000-0000-4000-8000-0000000000a1";
const BOB: string = "0d600000-0000-4000-8000-0000000000b1";
const CAROL: string = "0d600000-0000-4000-8000-0000000000c1";

const PEOPLE: Record<string, { name: string; email: string }> = {
  [ALICE]: { name: "Alice Andersson", email: "alice@example.com" },
  [BOB]: { name: "Bob Berg", email: "bob@example.com" },
  [CAROL]: { name: "Carol Chen", email: "carol@example.com" },
};

const ROTATION: Array<string> = [ALICE, BOB, CAROL];

let overrides: Array<OnCallDutyPolicyUserOverride> = [];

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

/*
 * Daily turns, Alice -> Bob -> Carol, handing off six hours off the current
 * time of day, 30 days in: Alice's turn began six hours ago, Bob's begins in
 * eighteen.
 */
function makeLayer(): OnCallDutyPolicyScheduleLayer {
  const layer: OnCallDutyPolicyScheduleLayer =
    new OnCallDutyPolicyScheduleLayer();
  const anchor: Date = OneUptimeDate.addRemoveHours(
    OneUptimeDate.addRemoveDays(OneUptimeDate.getCurrentDate(), -30),
    -6,
  );

  layer._id = LAYER_ID;
  layer.name = "Primary";
  layer.order = 1;
  layer.projectId = new ObjectID(PROJECT_ID);
  layer.onCallDutyPolicyScheduleId = new ObjectID(SCHEDULE_ID);
  layer.startsAt = anchor;
  layer.handOffTime = anchor;
  layer.rotation = Recurring.fromJSON({
    _type: "Recurring",
    value: {
      intervalType: EventInterval.Day,
      intervalCount: { _type: "PositiveNumber", value: 1 },
    },
  } as JSONObject);

  const restrictionTimes: RestrictionTimes = new RestrictionTimes();
  restrictionTimes.restictionType = RestrictionType.None;
  layer.restrictionTimes = restrictionTimes;

  return layer;
}

function layerUsers(): Array<OnCallDutyPolicyScheduleLayerUser> {
  return ROTATION.map((id: string, index: number) => {
    const row: OnCallDutyPolicyScheduleLayerUser =
      new OnCallDutyPolicyScheduleLayerUser();
    row._id = `0d600000-0000-4000-8000-00000000010${index}`;
    row.order = index + 1;
    row.userId = new ObjectID(id);
    row.user = user(id);
    row.onCallDutyPolicyScheduleLayerId = new ObjectID(LAYER_ID);
    row.onCallDutyPolicyScheduleId = new ObjectID(SCHEDULE_ID);
    row.projectId = new ObjectID(PROJECT_ID);
    return row;
  });
}

beforeEach(() => {
  signedInUserId = ALICE;
  overrides = [];
  OneUptimeDate.setUserTimezone(Timezone.UTC);

  getItemMock.mockImplementation(async (params: any): Promise<any> => {
    if (params.modelType === OnCallDutyPolicySchedule) {
      const schedule: OnCallDutyPolicySchedule = new OnCallDutyPolicySchedule();
      schedule._id = SCHEDULE_ID;
      schedule.timezone = Timezone.UTC;
      return schedule;
    }

    if (params.modelType === OnCallDutyPolicyScheduleLayer) {
      return makeLayer();
    }

    return null;
  });

  getListMock.mockImplementation(async (params: any): Promise<any> => {
    const query: Record<string, unknown> = params.query || {};

    if (params.modelType === OnCallDutyPolicyScheduleLayer) {
      return list([makeLayer()]);
    }

    if (params.modelType === OnCallDutyPolicyScheduleLayerUser) {
      return list(layerUsers());
    }

    if (params.modelType === OnCallDutyPolicyUserOverride) {
      return list(overrides);
    }

    // The people pickers, and who is a member of the project.
    if (params.modelType === TeamMember) {
      return list(
        ROTATION.filter((id: string): boolean => {
          return wanted(query["userId"], id);
        }).map((id: string): TeamMember => {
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

  // Saved: the server would list it with the person away, as stored.
  createOrUpdateMock.mockImplementation(async (data: any): Promise<any> => {
    const saved: OnCallDutyPolicyUserOverride = data.model;
    const stored: OnCallDutyPolicyUserOverride =
      new OnCallDutyPolicyUserOverride();
    stored._id = "0d600000-0000-4000-8000-0000000000f1";
    stored.projectId = new ObjectID(PROJECT_ID);
    stored.overrideUserId = new ObjectID(String(saved.overrideUserId));
    stored.overrideUser = user(String(saved.overrideUserId));
    stored.startsAt = OneUptimeDate.fromString(saved.startsAt!);
    stored.endsAt = OneUptimeDate.fromString(saved.endsAt!);
    overrides = [stored];
    return { data: saved };
  });
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  getItemMock.mockReset();
  createOrUpdateMock.mockReset();
  jest.restoreAllMocks();
  OneUptimeDate.setUserTimezone(null);
});

async function renderLayers(): Promise<void> {
  render(
    <MemoryRouter>
      <Layers
        onCallDutyPolicyScheduleId={new ObjectID(SCHEDULE_ID)}
        projectId={new ObjectID(PROJECT_ID)}
      />
    </MemoryRouter>,
  );

  // The first layer opens by itself, with its people listed.
  await screen.findAllByTestId("layer-user-skip-button", undefined, {
    timeout: 10000,
  });

  /*
   * And the page at rest before anything is clicked: what its first draw
   * set going in effects drawn too. The layers' people come with the
   * page's own read, so the list can show before those effects are.
   */
  await act(async (): Promise<void> => {
    await Promise.resolve();
  });
}

function skipButtonOf(id: string): HTMLElement {
  return screen.getByRole("button", {
    name: `Skip ${PEOPLE[id]!.name} until a date`,
  });
}

function timeInput(modal: HTMLElement, title: string): HTMLInputElement {
  const label: HTMLLabelElement | undefined = Array.from(
    modal.querySelectorAll("label"),
  ).find((candidate: HTMLLabelElement): boolean => {
    return (candidate.textContent || "").trim().startsWith(title);
  });

  if (!label) {
    throw new Error(`No field ${title}`);
  }

  return modal.querySelector(
    `[id="${label.getAttribute("for")}"]`,
  ) as HTMLInputElement;
}

function chipIds(modal: HTMLElement, question: string): Array<string | null> {
  return within(within(modal).getByRole("group", { name: question }))
    .queryAllByTestId("people-chip")
    .map((chip: HTMLElement): string | null => {
      return chip.getAttribute("data-id");
    });
}

async function openSkip(id: string): Promise<HTMLElement> {
  fireEvent.click(skipButtonOf(id));

  const modal: HTMLElement = await screen.findByTestId("modal");

  await waitFor(() => {
    expect(chipIds(modal, "Who is away?")).toEqual([id]);
    expect(timeInput(modal, "Starts").value).not.toBe("");
  });

  return modal;
}

function overrideFetches(): number {
  return getListMock.mock.calls.filter((call: Array<any>): boolean => {
    return call[0].modelType === OnCallDutyPolicyUserOverride;
  }).length;
}

describe("Skip until... on the Layers page", () => {
  test("every person in the layer can be skipped from their row", async () => {
    await renderLayers();

    for (const id of ROTATION) {
      expect(skipButtonOf(id)).toBeInTheDocument();
    }
    expect(screen.queryByTestId("layer-user-away-now")).toBeNull();
  });

  test("opens 'Skip <name>' for that person, with the rotation covering", async () => {
    await renderLayers();

    const modal: HTMLElement = await openSkip(BOB);

    expect(
      within(modal).getByRole("heading", { name: "Skip Bob Berg" }),
    ).toBeInTheDocument();
    expect(chipIds(modal, "Who covers?")).toEqual([]);
    expect(
      within(modal).getByTestId("people-picker-nobody-picked"),
    ).toHaveTextContent("Next person in the rotation");
  });

  test("saved, it skips them on this schedule, and the page shows it at once", async () => {
    await renderLayers();

    const fetchesBefore: number = overrideFetches();
    const back: Date = OneUptimeDate.addRemoveDays(
      OneUptimeDate.getCurrentDate(),
      3,
    );
    // To the minute, as the field takes it.
    back.setUTCSeconds(0, 0);

    const modal: HTMLElement = await openSkip(BOB);

    fireEvent.change(timeInput(modal, "Ends"), {
      target: { value: OneUptimeDate.toDateTimeLocalString(back) },
    });

    await act(async (): Promise<void> => {
      fireEvent.click(
        within(modal).getByRole("button", {
          name: "Skip Bob Berg",
          exact: true,
        }),
      );
    });

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const sent: OnCallDutyPolicyUserOverride = (
      createOrUpdateMock.mock.calls[0]![0] as any
    ).model;

    expect(String(sent.overrideUserId)).toBe(BOB);
    expect(sent.routeAlertsToUserId).toBeFalsy();
    // This schedule, and nothing else (#16273).
    expect(String(sent.onCallDutyPolicyScheduleId)).toBe(SCHEDULE_ID);
    expect(sent.onCallDutyPolicyId).toBeFalsy();
    expect(OneUptimeDate.fromString(sent.endsAt!).toISOString()).toBe(
      back.toISOString(),
    );

    // The dialog closes, and the page reads the overrides again.
    await waitFor(() => {
      expect(screen.queryByTestId("modal")).toBeNull();
    });
    await waitFor(() => {
      expect(overrideFetches()).toBeGreaterThan(fetchesBefore);
    });

    // Bob's row says he is away, and until when.
    const badge: HTMLElement = await screen.findByTestId(
      "layer-user-away-now",
      undefined,
      { timeout: 10000 },
    );
    expect(badge).toHaveTextContent(
      `Away until ${formatShiftInstant(back, "UTC")}`,
    );

    /*
     * His next turn is Carol's, covering for him: in the final schedule,
     * which lists the one layer's turns (#13777) - on its Up next card or
     * among the hand-offs after it.
     */
    await waitFor(() => {
      const marks: Array<string> = [
        ...screen.queryAllByTestId("up-next-override"),
        ...screen.queryAllByTestId("upcoming-override-pill"),
      ].map((mark: HTMLElement): string => {
        return mark.textContent || "";
      });
      expect(
        marks.some((mark: string): boolean => {
          return mark.includes("Covering for Bob Berg");
        }),
      ).toBe(true);
    });
  });

  test("Cancel saves nothing and changes nothing", async () => {
    await renderLayers();

    const modal: HTMLElement = await openSkip(CAROL);

    fireEvent.click(within(modal).getByRole("button", { name: "Cancel" }));

    await waitFor(() => {
      expect(screen.queryByTestId("modal")).toBeNull();
    });
    expect(createOrUpdateMock).not.toHaveBeenCalled();
    expect(screen.queryByTestId("layer-user-away-now")).toBeNull();
  });

  /*
   * Issue #7898: a skip that overlaps another override of the person is
   * said under Ends as the times are picked, and "Edit that override"
   * opens that one's Edit in the Skip dialog's place, as the schedule's
   * user overrides card on the same page opens one.
   */
  test("an overlap is said under Ends, and Edit that override opens that one's Edit in the dialog's place", async () => {
    const other: OnCallDutyPolicyUserOverride =
      new OnCallDutyPolicyUserOverride();
    other._id = "0d600000-0000-4000-8000-0000000000f9";
    other.projectId = new ObjectID(PROJECT_ID);
    other.onCallDutyPolicyScheduleId = new ObjectID(SCHEDULE_ID);
    other.overrideUserId = new ObjectID(BOB);
    other.overrideUser = user(BOB);
    other.routeAlertsToUserId = new ObjectID(CAROL);
    other.routeAlertsToUser = user(CAROL);
    other.startsAt = OneUptimeDate.addRemoveDays(
      OneUptimeDate.getCurrentDate(),
      1,
    );
    other.endsAt = OneUptimeDate.addRemoveDays(
      OneUptimeDate.getCurrentDate(),
      2,
    );
    // To the minute, as its Edit holds it.
    (other.startsAt as Date).setUTCSeconds(0, 0);
    (other.endsAt as Date).setUTCSeconds(0, 0);
    other.createdAt = OneUptimeDate.addRemoveDays(
      OneUptimeDate.getCurrentDate(),
      -1,
    );
    overrides = [other];

    getItemMock.mockImplementation(async (params: any): Promise<any> => {
      if (params.modelType === OnCallDutyPolicyUserOverride) {
        return other;
      }

      if (params.modelType === OnCallDutyPolicySchedule) {
        const schedule: OnCallDutyPolicySchedule =
          new OnCallDutyPolicySchedule();
        schedule._id = SCHEDULE_ID;
        schedule.timezone = Timezone.UTC;
        return schedule;
      }

      if (params.modelType === OnCallDutyPolicyScheduleLayer) {
        return makeLayer();
      }

      return null;
    });

    await renderLayers();

    const modal: HTMLElement = await openSkip(BOB);

    fireEvent.change(timeInput(modal, "Ends"), {
      target: {
        value: OneUptimeDate.toDateTimeLocalString(
          OneUptimeDate.addRemoveDays(OneUptimeDate.getCurrentDate(), 3),
        ),
      },
    });

    const conflict: HTMLElement = await within(modal).findByTestId(
      "user-override-overlap-conflict",
      {},
      { timeout: 3000 },
    );

    fireEvent.click(
      within(conflict).getByRole("button", { name: "Edit that override" }),
    );

    const editing: HTMLElement = await screen.findByRole("heading", {
      name: "Edit User Override",
    });

    expect(screen.getAllByTestId("modal")).toHaveLength(1);

    const editModal: HTMLElement = editing.closest(
      '[data-testid="modal"]',
    ) as HTMLElement;

    await waitFor(() => {
      expect(timeInput(editModal, "Ends").value).toBe(
        OneUptimeDate.toDateTimeLocalString(other.endsAt as Date).slice(0, 16),
      );
    });
    expect(createOrUpdateMock).not.toHaveBeenCalled();
  });
});

/*
 * THE PAGE'S HEADING, WITH ITS WORD'S DEFINITION OPEN (#7594).
 *
 * This file draws the real Layers page with its layers, so the heading over
 * them is held here too. "Rotation layers" is a defined term, and its
 * definition - a dialog named by its word - was drawn inside the heading:
 * while it showed, the heading was named "Rotation layers Rotation layers".
 * It is drawn on the page's body now, as every tooltip is (TooltipLayer),
 * never inside the heading.
 */
describe("the Rotation layers heading, with its word's definition open", () => {
  const originalFetch: unknown = (globalThis as Record<string, unknown>)[
    "fetch"
  ];

  afterEach(() => {
    (globalThis as Record<string, unknown>)["fetch"] = originalFetch;
    clearGlossaryReads();
  });

  test("holds its words alone: the definition is drawn on the page's body", async () => {
    // The glossary answers its read; the rest of the network is stubbed above.
    (globalThis as Record<string, unknown>)["fetch"] = (
      url: unknown,
    ): Promise<unknown> => {
      if (!String(url).includes("/glossary/")) {
        return Promise.reject(new Error(`Not read here: ${String(url)}`));
      }

      return Promise.resolve({
        ok: true,
        status: 200,
        json: (): Promise<unknown> => {
          return Promise.resolve({
            lang: "en",
            entries: [
              {
                id: "layer",
                term: "Layer",
                definition: "One rotation of people in an on-call schedule.",
              },
            ],
          });
        },
      });
    };

    await renderLayers();

    const word: HTMLElement = screen.getByRole("button", {
      name: "Rotation layers",
    });
    const heading: HTMLElement = word.closest("h2") as HTMLElement;

    fireEvent.click(word);

    const open: HTMLElement = await waitFor((): HTMLElement => {
      const dialog: HTMLElement = screen.getByRole("dialog", {
        name: "Rotation layers",
      });

      expect(
        within(dialog).getByTestId(DEFINED_TERM_DEFINITION_TEST_ID),
      ).toBeInTheDocument();

      return dialog;
    });

    expect((heading.textContent || "").replace(/\s+/g, " ").trim()).toBe(
      "Rotation layers",
    );
    expect(heading).not.toContainElement(open);
    // On the page's body (TooltipLayer), outside whatever holds the heading.
    expect(open.closest<HTMLElement>("[data-tippy-root]")?.parentElement).toBe(
      document.body,
    );
  });
});
