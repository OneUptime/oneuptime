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
  configure,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import { JSONObject } from "../../../Types/JSON";
import Permission from "../../../Types/Permission";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A SCHEDULE SAYS WHEN SOMEBODY IS MEANT TO BE ON CALL (#12654).
 *
 * A customer's schedules were on call Monday to Friday, 08:00 to 16:00.
 * OneUptime called every evening and weekend a coverage gap: "No one is
 * currently on call", "23% covered", amber across the Schedule Timeline.
 *
 * The schedule's Overview now ends with its On-Call Hours: one switch,
 * "Only during the layers' active hours", saved the moment it is flipped.
 * The Final Schedule above it reads the schedule again at once. Where the
 * Final Schedule of a schedule around the clock shows gaps outside its
 * layers' active hours, it says once how to cover only those hours, with a
 * link that brings the switch into view - from the Layers page too.
 *
 * The page, FinalPreview, the switch card and the suggestion are the real
 * ones. The Final Schedule's calendar (LayersPreview) is a marker that
 * keeps what it is handed; the calendar and chat cards are markers; the
 * network and the permission snapshot are stubbed.
 */

configure({ asyncUtilTimeout: 15000 });

const PROJECT_ID: string = "5b1f0a0e-1111-4c1e-9a1e-000000000001";
const SCHEDULE_ID: string = "3a000000-0000-4000-8000-0000000000a1";
const LAYER_ID: string = "3b000000-0000-4000-8000-0000000000b1";

let mockLayers: Array<JSONObject> = [];
let mockCoversOnlyActiveHours: boolean | undefined = undefined;

// What the Final Schedule's calendar was last handed.
let mockPreviewProps: Record<string, unknown> | null = null;

const mockUpdateById: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayersPreview",
  () => {
    return {
      __esModule: true,
      default: (props: Record<string, unknown>): React.ReactElement => {
        mockPreviewProps = props;
        return <div data-testid="layers-preview" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/CalendarFeed/ScheduleSubscribeCard",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="schedule-subscribe-card" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/UserGroups/ScheduleUserGroupsCard",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="schedule-user-groups-card" />;
      },
    };
  },
);

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: async (data: {
        modelType: { new (): unknown };
      }): Promise<unknown> => {
        return Object.assign(new data.modelType() as Record<string, unknown>, {
          _id: SCHEDULE_ID,
          name: "Office hours",
          description: "Monday to Friday, 08:00 to 16:00.",
          timezone: "Europe/Copenhagen",
          ...(mockCoversOnlyActiveHours === undefined
            ? {}
            : { coversOnlyActiveHours: mockCoversOnlyActiveHours }),
        });
      },
      getList: async (data: {
        modelType: { new (): unknown };
      }): Promise<unknown> => {
        const tableName: string = String(
          (new data.modelType() as Record<string, unknown>)["tableName"],
        );
        const rows: Array<JSONObject> =
          tableName === "OnCallDutyPolicyScheduleLayer" ? mockLayers : [];

        return { data: rows, count: rows.length, skip: 0, limit: 10 };
      },
      count: async (): Promise<number> => {
        return 0;
      },
      updateById: (...args: Array<unknown>): unknown => {
        return mockUpdateById(...args);
      },
      getCommonHeaders: (): JSONObject => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<Permission> => {
        return [Permission.ProjectOwner, Permission.User, Permission.Public];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<Permission> } => {
        return {
          globalPermissions: [
            Permission.ProjectOwner,
            Permission.User,
            Permission.Public,
          ],
        };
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
      getUserId: (): null => {
        return null;
      },
    },
  };
});

import ScheduleOverview from "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedule/Index";
import OnCallHoursSuggestion, {
  OnCallHoursSuggestionProps,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/OnCallHoursSuggestion";
import {
  SCHEDULE_ON_CALL_HOURS_COLUMN,
  SCHEDULE_ON_CALL_HOURS_PLACE,
  SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID,
  SCHEDULE_ON_CALL_HOURS_TEST_ID,
  ScheduleOnCallHoursCopy,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/ScheduleOnCallHoursCopy";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap, {
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";
import { PAGE_ANCHOR_LANDED_ATTRIBUTE } from "../../../UI/Utils/PageAnchor";
import { getJestSpyOn } from "../../Spy";
import { refuseRequestsTo } from "../../Helpers/RealNetworkRequests";

refuseRequestsTo(["/used-by/on-call-schedule/*"]);

const OVERVIEW_PATH: string = `/dashboard/${PROJECT_ID}/on-call-duty/schedules/${SCHEDULE_ID}`;

const scrollIntoView: MockFunction = getJestMockFunction();

beforeEach(() => {
  mockLayers = [];
  mockCoversOnlyActiveHours = undefined;
  mockPreviewProps = null;
  mockUpdateById.mockReset();
  mockUpdateById.mockImplementation(async (): Promise<unknown> => {
    return {};
  });
  scrollIntoView.mockReset();
  (Element.prototype as unknown as { scrollIntoView: unknown }).scrollIntoView =
    scrollIntoView;
  getJestSpyOn(Navigation, "navigate").mockImplementation((): void => {
    return undefined;
  });
  window.history.pushState({}, "", OVERVIEW_PATH);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function settle(): Promise<void> {
  await act(async (): Promise<void> => {
    for (let i: number = 0; i < 5; i++) {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 0);
      });
    }
  });
}

async function renderOverview(): Promise<void> {
  const props: PageComponentProps = {
    pageRoute: new Route("/dashboard/:projectId/on-call-duty/schedules/:id"),
  } as unknown as PageComponentProps;

  render(
    <MemoryRouter>
      <ScheduleOverview {...props} />
    </MemoryRouter>,
  );
  await settle();
}

function aLayer(): JSONObject {
  return {
    _id: LAYER_ID,
    name: "Office",
    order: 1,
    onCallDutyPolicyScheduleId: SCHEDULE_ID,
  };
}

// The switch, once it has read the schedule.
async function theSwitch(): Promise<HTMLElement> {
  return await screen.findByTestId(SCHEDULE_ON_CALL_HOURS_TEST_ID);
}

function theCard(): HTMLElement {
  return document.getElementById(SCHEDULE_ON_CALL_HOURS_PLACE) as HTMLElement;
}

describe("a schedule's On-Call Hours, on its Overview", () => {
  test("REGRESSION (#12654): a schedule with layers ends with one switch, off, saying it covers around the clock", async () => {
    mockLayers = [aLayer()];

    await renderOverview();

    const control: HTMLElement = await theSwitch();

    expect(control).toHaveAttribute("aria-checked", "false");

    const card: HTMLElement = theCard();

    expect(card).not.toBeNull();
    expect(card).toHaveTextContent(ScheduleOnCallHoursCopy.cardTitle);
    expect(card).toHaveTextContent(ScheduleOnCallHoursCopy.cardDescription);
    expect(card).toHaveTextContent(ScheduleOnCallHoursCopy.switchTitle);
    expect(card).toHaveTextContent(
      ScheduleOnCallHoursCopy.switchOffDescription,
    );

    // Last: after the Final Schedule and the calendar links.
    const subscribe: HTMLElement = screen.getByTestId(
      "schedule-subscribe-card",
    );

    expect(
      subscribe.compareDocumentPosition(card) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      screen.getByTestId("layers-preview").compareDocumentPosition(card) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("flipped on, it saves the schedule's on-call hours, and the Final Schedule reads the schedule against them at once", async () => {
    mockLayers = [aLayer()];

    await renderOverview();

    expect(mockPreviewProps?.["coversOnlyActiveHours"]).toBe(false);

    await act(async () => {
      fireEvent.click(await theSwitch());
    });
    await settle();

    expect(mockUpdateById).toHaveBeenCalledTimes(1);

    const call: { id: ObjectID; data: JSONObject } = mockUpdateById.mock
      .calls[0]![0] as { id: ObjectID; data: JSONObject };

    expect(call.id.toString()).toBe(SCHEDULE_ID);
    expect(call.data).toEqual({ [SCHEDULE_ON_CALL_HOURS_COLUMN]: true });

    await waitFor(() => {
      expect(mockPreviewProps?.["coversOnlyActiveHours"]).toBe(true);
    });
    expect(theCard()).toHaveTextContent(
      ScheduleOnCallHoursCopy.switchOnDescription,
    );
  });

  test("a schedule that covers only its layers' active hours reads so, and its Final Schedule is read against them", async () => {
    mockLayers = [aLayer()];
    mockCoversOnlyActiveHours = true;

    await renderOverview();

    expect(await theSwitch()).toHaveAttribute("aria-checked", "true");
    expect(mockPreviewProps?.["coversOnlyActiveHours"]).toBe(true);
    expect(theCard()).toHaveTextContent(
      ScheduleOnCallHoursCopy.switchOnDescription,
    );
  });

  test("flipped back off, the Final Schedule reads around the clock again", async () => {
    mockLayers = [aLayer()];
    mockCoversOnlyActiveHours = true;

    await renderOverview();

    await act(async () => {
      fireEvent.click(await theSwitch());
    });
    await settle();

    expect(
      (mockUpdateById.mock.calls[0]![0] as { data: JSONObject }).data,
    ).toEqual({ [SCHEDULE_ON_CALL_HOURS_COLUMN]: false });

    await waitFor(() => {
      expect(mockPreviewProps?.["coversOnlyActiveHours"]).toBe(false);
    });
  });

  test("a schedule nobody takes turns on yet has no switch: there are no hours to speak of", async () => {
    await renderOverview();

    expect(
      screen.queryByTestId(SCHEDULE_ON_CALL_HOURS_TEST_ID),
    ).not.toBeInTheDocument();
    expect(theCard()).toBeNull();
  });

  test("the Final Schedule is offered the suggestion, for this schedule", async () => {
    mockLayers = [aLayer()];

    await renderOverview();

    const suggestion: OnCallHoursSuggestionProps = mockPreviewProps?.[
      "onCallHoursSuggestion"
    ] as OnCallHoursSuggestionProps;

    expect(suggestion).toBeDefined();
    expect(suggestion.scheduleId.toString()).toBe(SCHEDULE_ID);
    expect(typeof suggestion.onShowSwitch).toBe("function");
  });

  test("the suggestion brings the switch into view where it is, and marks it for a moment", async () => {
    mockLayers = [aLayer()];

    await renderOverview();
    await theSwitch();

    const suggestion: OnCallHoursSuggestionProps = mockPreviewProps?.[
      "onCallHoursSuggestion"
    ] as OnCallHoursSuggestionProps;

    await act(async () => {
      suggestion.onShowSwitch?.();
    });

    expect(theCard()).toHaveAttribute(PAGE_ANCHOR_LANDED_ATTRIBUTE, "true");

    // Once the browser has drawn it.
    await waitFor(() => {
      expect(scrollIntoView).toHaveBeenCalled();
    });
  });

  test("opened at #on-call-hours - the Layers page's link - the page lands on the switch once the layers are read", async () => {
    mockLayers = [aLayer()];
    window.history.pushState(
      {},
      "",
      `${OVERVIEW_PATH}#${SCHEDULE_ON_CALL_HOURS_PLACE}`,
    );

    await renderOverview();
    await theSwitch();

    await waitFor(() => {
      expect(theCard()).toHaveAttribute(PAGE_ANCHOR_LANDED_ATTRIBUTE, "true");
    });

    // Once the browser has drawn it.
    await waitFor(() => {
      expect(scrollIntoView).toHaveBeenCalled();
    });
  });

  test("opened without it, the page stays at its top", async () => {
    mockLayers = [aLayer()];

    await renderOverview();
    await theSwitch();

    expect(theCard()).not.toHaveAttribute(PAGE_ANCHOR_LANDED_ATTRIBUTE);
    expect(scrollIntoView).not.toHaveBeenCalled();
  });
});

describe("the suggestion to cover only the layers' active hours", () => {
  function renderSuggestion(props?: Partial<OnCallHoursSuggestionProps>): void {
    render(
      <MemoryRouter>
        <OnCallHoursSuggestion
          scheduleId={new ObjectID(SCHEDULE_ID)}
          {...props}
        />
      </MemoryRouter>,
    );
  }

  test("says it in one sentence, with the link inside it", () => {
    renderSuggestion();

    const suggestion: HTMLElement = screen.getByTestId(
      SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID,
    );

    expect(suggestion).toHaveTextContent(
      "If nobody is meant to be on call outside the layers' active hours, cover only those hours.",
    );
    expect(
      within(suggestion).getByRole("link", {
        name: ScheduleOnCallHoursCopy.suggestionLink,
      }),
    ).toBeInTheDocument();
  });

  test("links to the switch: the schedule's Overview, at its On-Call Hours", () => {
    renderSuggestion();

    const link: HTMLElement = screen.getByRole("link", {
      name: ScheduleOnCallHoursCopy.suggestionLink,
    });

    expect(link.getAttribute("href")).toBe(
      `${RouteUtil.populateRouteParams(
        RouteMap[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW] as Route,
        { modelId: new ObjectID(SCHEDULE_ID) },
      ).toString()}#${SCHEDULE_ON_CALL_HOURS_PLACE}`,
    );
  });

  test("on the page the switch is on, a click brings it into view there too", () => {
    const onShowSwitch: MockFunction = getJestMockFunction();

    renderSuggestion({
      onShowSwitch: (): void => {
        onShowSwitch();
      },
    });

    fireEvent.click(
      screen.getByRole("link", {
        name: ScheduleOnCallHoursCopy.suggestionLink,
      }),
    );

    expect(onShowSwitch).toHaveBeenCalledTimes(1);
  });
});

/*
 * The words, checked as the rulebook has them (Docs/ux/README.md): a card
 * title in Title Case, a switch's sentence short enough to read at a glance,
 * and no word of jargon a person new to OneUptime would trip on.
 */
describe("the On-Call Hours copy", () => {
  test("the card's title is in Title Case and its description is one short sentence", () => {
    expect(ScheduleOnCallHoursCopy.cardTitle).toBe("On-Call Hours");
    expect(ScheduleOnCallHoursCopy.cardDescription.length).toBeLessThanOrEqual(
      210,
    );
    expect(ScheduleOnCallHoursCopy.cardDescription).toMatch(/\.$/);
  });

  test("each of the switch's sentences says what it does in under 150 characters", () => {
    for (const sentence of [
      ScheduleOnCallHoursCopy.switchOnDescription,
      ScheduleOnCallHoursCopy.switchOffDescription,
    ]) {
      expect(sentence.length).toBeLessThanOrEqual(150);
      expect(sentence).toMatch(/\.$/);
    }
  });

  test("on, it says what happens to a page that finds nobody: it waits, it is not lost", () => {
    expect(ScheduleOnCallHoursCopy.switchOnDescription).toContain(
      "not a coverage gap",
    );
    expect(ScheduleOnCallHoursCopy.switchOnDescription).toContain("waits");
  });

  test("off, it says what the schedule has always done: any time nobody is on call is a gap", () => {
    expect(ScheduleOnCallHoursCopy.switchOffDescription).toContain(
      "Around the clock",
    );
    expect(ScheduleOnCallHoursCopy.switchOffDescription).toContain(
      "coverage gap",
    );
  });

  test("the suggestion has one link, its own words, and nothing else to fill in", () => {
    expect(ScheduleOnCallHoursCopy.suggestion.match(/\{\{/g)).toHaveLength(1);
    expect(ScheduleOnCallHoursCopy.suggestion).toContain("{{link}}");
  });
});
