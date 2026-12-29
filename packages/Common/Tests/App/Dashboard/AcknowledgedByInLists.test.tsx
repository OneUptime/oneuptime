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
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React, { ReactElement, ReactNode } from "react";
import { Location } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * WHO ACKNOWLEDGED IT, IN THE LISTS OF INCIDENTS, ALERTS AND THEIR EPISODES
 * (#21627).
 *
 * The alerts list said that an alert was acknowledged and never by whom: a
 * responder opened one alert after another to see what a colleague already
 * had. Each of the four lists now has an Acknowledged By column - a picture
 * and a name, when it was under the pointer, a dash where nobody has - and a
 * chip that finds what one person acknowledged.
 *
 * The table is a recorder, so the column each list builds can be read, and
 * its cells drawn for real. How the column gives way where the list is full
 * is the shared table's (TableFitInTable), and what it reads the rule's
 * (App/Tests/Dashboard/Acknowledger).
 */

const getListMock: MockFunction = getJestMockFunction();
const modelTableMock: MockFunction = getJestMockFunction();
const resourceOwnersMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, opts?: { defaultValue?: string }): string => {
          return opts?.defaultValue ?? key;
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: unknown): ReactElement => {
      modelTableMock(props);
      return <div data-testid="model-table" />;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AppLink/AppLink",
  () => {
    return {
      __esModule: true,
      default: (props: { children: ReactNode }): ReactElement => {
        return React.createElement("a", null, props.children);
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/useResourceOwners",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/useResourceOwners",
    ) as Record<string, unknown>;
    return {
      ...actual,
      __esModule: true,
      default: (options: unknown) => {
        resourceOwnersMock(options);
        return {
          getOwnersForResource: () => {
            return [];
          },
          isLoadingOwners: false,
          onResourcesFetched: () => {},
          filterBar: null,
          mergeFiltersIntoQuery: (query: unknown) => {
            return query;
          },
          facetSaveState: undefined,
          restoreFacetState: () => {},
        };
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/CustomFields/useCustomFieldFacets",
  () => {
    return {
      __esModule: true,
      default: () => {
        return { facets: [], isLoading: false };
      },
    };
  },
);

import AlertsTable from "../../../../App/FeatureSet/Dashboard/src/Components/Alert/AlertsTable";
import AlertEpisodesTable from "../../../../App/FeatureSet/Dashboard/src/Components/AlertEpisode/AlertEpisodesTable";
import { AcknowledgeableRecord } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/Acknowledger";
import IncidentsTable from "../../../../App/FeatureSet/Dashboard/src/Components/Incident/IncidentsTable";
import IncidentEpisodesTable from "../../../../App/FeatureSet/Dashboard/src/Components/IncidentEpisode/IncidentEpisodesTable";
import { ResourceFacet } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/ResourceFacet";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import User from "../../../Models/DatabaseModels/User";
import RecordActorType from "../../../Types/Database/RecordActor";
import OneUptimeDate from "../../../Types/Date";
import Email from "../../../Types/Email";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import ModelColumn from "../../../UI/Components/ModelTable/Column";
import { isEmptyValueElement } from "../../../UI/Components/Table/TableEmptyValue";
import { isRowOpeningClick } from "../../../UI/Components/Table/RowClick";
import ModelListCache from "../../../UI/Utils/ModelListCache";
import Navigation from "../../../UI/Utils/Navigation";

jest.setTimeout(60000);

const PROJECT_ID: string = "22222222-2222-4222-8222-222222222222";
const GRACE: string = "1e5dac3f-7b40-4f2e-8c8b-3d6f9a2b4c71";
const AT: Date = new Date("2026-10-16T03:14:00.000Z");

type Column = ModelColumn<Alert>;

interface ListKind {
  name: string;
  element: () => ReactElement;
  stateField: "currentAlertState" | "currentIncidentState";
  // A record of the list, in its project's Acknowledged or Resolved state.
  make: (state: "acknowledged" | "resolved") => AcknowledgeableRecord;
}

const alertStateOf: (state: "acknowledged" | "resolved") => AlertState = (
  state: "acknowledged" | "resolved",
): AlertState => {
  return Object.assign(new AlertState(), {
    isAcknowledgedState: state === "acknowledged",
    isResolvedState: state === "resolved",
  });
};

const incidentStateOf: (state: "acknowledged" | "resolved") => IncidentState = (
  state: "acknowledged" | "resolved",
): IncidentState => {
  return Object.assign(new IncidentState(), {
    isAcknowledgedState: state === "acknowledged",
    isResolvedState: state === "resolved",
  });
};

const KINDS: Array<ListKind> = [
  {
    name: "alerts list",
    element: (): ReactElement => {
      return <AlertsTable />;
    },
    stateField: "currentAlertState",
    make: (state: "acknowledged" | "resolved"): AcknowledgeableRecord => {
      return Object.assign(new Alert(), {
        currentAlertState: alertStateOf(state),
      });
    },
  },
  {
    name: "incidents list",
    element: (): ReactElement => {
      return <IncidentsTable />;
    },
    stateField: "currentIncidentState",
    make: (state: "acknowledged" | "resolved"): AcknowledgeableRecord => {
      return Object.assign(new Incident(), {
        currentIncidentState: incidentStateOf(state),
      });
    },
  },
  {
    name: "alert episodes list",
    element: (): ReactElement => {
      return <AlertEpisodesTable />;
    },
    stateField: "currentAlertState",
    make: (state: "acknowledged" | "resolved"): AcknowledgeableRecord => {
      return Object.assign(new AlertEpisode(), {
        currentAlertState: alertStateOf(state),
      });
    },
  },
  {
    name: "incident episodes list",
    element: (): ReactElement => {
      return <IncidentEpisodesTable />;
    },
    stateField: "currentIncidentState",
    make: (state: "acknowledged" | "resolved"): AcknowledgeableRecord => {
      return Object.assign(new IncidentEpisode(), {
        currentIncidentState: incidentStateOf(state),
      });
    },
  },
];

async function drawList(kind: ListKind): Promise<Array<Column>> {
  const view: ReturnType<typeof render> = render(kind.element());

  await waitFor((): void => {
    expect(modelTableMock).toHaveBeenCalled();
  });

  await act(async () => {
    for (let index: number = 0; index < 10; index++) {
      await Promise.resolve();
    }
  });

  const calls: Array<Array<unknown>> = modelTableMock.mock.calls;
  const props: { columns: Array<Column> } = calls[calls.length - 1]![0] as {
    columns: Array<Column>;
  };

  view.unmount();

  return props.columns;
}

function columnIn(columns: Array<Column>, title: string): Column {
  const column: Column | undefined = columns.find(
    (candidate: Column): boolean => {
      return candidate.title === title;
    },
  );

  expect(column).toBeDefined();

  return column!;
}

function acknowledge(
  record: AcknowledgeableRecord,
  type: RecordActorType,
): AcknowledgeableRecord {
  record.acknowledgedAt = AT;
  record.acknowledgedByActorType = type;

  if (
    type === RecordActorType.User ||
    type === RecordActorType.McpClient ||
    type === RecordActorType.MasterAdmin
  ) {
    const user: User = new User();
    user._id = GRACE;
    user.name = new Name("Grace Hopper");
    user.email = new Email("grace@acme-commerce.example");
    record.acknowledgedByUserId = new ObjectID(GRACE);
    record.acknowledgedByUser = user;
  }

  return record;
}

// Lets Tippy's deferred work run: a rich tooltip waits 120ms to show.
async function settle(): Promise<void> {
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 300);
    });
  });
}

function visibleTooltip(): HTMLElement | null {
  return document.querySelector<HTMLElement>(
    '.tippy-box[data-state="visible"]',
  );
}

beforeEach((): void => {
  getListMock.mockReset();
  modelTableMock.mockReset();
  resourceOwnersMock.mockReset();
  ModelListCache.invalidateAll();

  getListMock.mockImplementation(async () => {
    return { data: [], count: 0, skip: 0, limit: 0 };
  });

  const path: string = `/dashboard/${PROJECT_ID}/alerts`;

  window.history.pushState({}, "", path);
  Navigation.setLocation({
    pathname: path,
    search: "",
    hash: "",
    state: null,
    key: "test",
  } as Location);
});

afterEach((): void => {
  cleanup();
  jest.restoreAllMocks();
  ModelListCache.invalidateAll();
});

describe.each(KINDS)("the $name", (kind: ListKind) => {
  test("has an Acknowledged By column after the severity, read with the rows themselves", async () => {
    const columns: Array<Column> = await drawList(kind);
    const titles: Array<string> = columns.map((column: Column): string => {
      return column.title;
    });

    expect(titles.indexOf("Acknowledged By")).toBe(
      titles.indexOf("Severity") + 1,
    );
    expect(columnIn(columns, "Acknowledged By").field).toEqual({
      acknowledgedByUser: {
        _id: true,
        name: true,
        email: true,
        profilePictureId: true,
      },
      acknowledgedByUserId: true,
      acknowledgedByActorType: true,
      acknowledgedAt: true,
    });
  });

  test("where the list is full it is the first to go under the state, and leaves the others where they are", async () => {
    const columns: Array<Column> = await drawList(kind);
    const acknowledgedBy: Column = columnIn(columns, "Acknowledged By");

    expect(acknowledgedBy.hideBelowLargeScreen).toBe(true);
    expect(acknowledgedBy.foldInto).toBe(kind.stateField);
    expect(acknowledgedBy.foldsFirst).toBe(true);
    // A phone's card keeps it: who has it is what the list is opened for.
    expect(acknowledgedBy.hideOnMobile).toBeUndefined();

    expect(
      columns
        .filter((column: Column): boolean => {
          return Boolean(column.foldsFirst);
        })
        .map((column: Column): string => {
          return column.title;
        }),
    ).toEqual(["Acknowledged By"]);
  });

  test("under the state it says what the name is, unless the state is Acknowledged itself", async () => {
    const columns: Array<Column> = await drawList(kind);
    const showTitle: Column["showTitleWhenFolded"] = columnIn(
      columns,
      "Acknowledged By",
    ).showTitleWhenFolded;

    expect(typeof showTitle).toBe("function");

    const asks: (item: unknown) => boolean = showTitle as (
      item: unknown,
    ) => boolean;

    expect(asks(kind.make("acknowledged"))).toBe(false);
    expect(asks(kind.make("resolved"))).toBe(true);
    // Which is read with the state's name and colour.
    expect(
      (
        columnIn(columns, "State").field as unknown as Record<
          string,
          Record<string, boolean>
        >
      )[kind.stateField],
    ).toMatchObject({ isAcknowledgedState: true });
  });

  test("draws the person by their picture and their name", async () => {
    const column: Column = columnIn(await drawList(kind), "Acknowledged By");

    render(
      column.getElement!(
        acknowledge(kind.make("acknowledged"), RecordActorType.User) as Alert,
      ),
    );

    const cell: HTMLElement = screen.getByTestId("acknowledged-by");

    // The initials stand in for a picture the person has not given.
    expect(cell).toHaveTextContent("GHGrace Hopper");
    expect(screen.getByTestId("acknowledged-by-name")).toHaveTextContent(
      "Grace Hopper",
    );
    // Under a state as short as "Bestätigt" the name has the picture's room.
    expect(cell.querySelector('[aria-hidden="true"]')).toHaveClass(
      "[@container(max-width:6.99rem)]:hidden",
    );
  });

  test("draws a dash where nobody has, which a phone's card leaves out", async () => {
    const column: Column = columnIn(await drawList(kind), "Acknowledged By");
    const element: ReactElement = column.getElement!(new Alert());

    expect(isEmptyValueElement(element)).toBe(true);
    render(element);
    expect(screen.getByText("Nobody acknowledged it")).toBeInTheDocument();
  });

  test("writes who it was into an export, and nothing where nobody has", async () => {
    const column: Column = columnIn(await drawList(kind), "Acknowledged By");
    const exported: (record: AcknowledgeableRecord) => string = (
      record: AcknowledgeableRecord,
    ): string => {
      return column.getExportValue!(record as Alert);
    };

    expect(
      exported(acknowledge(kind.make("resolved"), RecordActorType.User)),
    ).toBe("Grace Hopper");
    expect(
      exported(acknowledge(kind.make("resolved"), RecordActorType.ApiKey)),
    ).toBe("API key");
    expect(exported(kind.make("resolved"))).toBe("");
  });

  test("offers the Acknowledged By chip above it", async () => {
    await drawList(kind);

    const calls: Array<Array<unknown>> = resourceOwnersMock.mock.calls;
    const options: { extraFacets?: Array<ResourceFacet> } = calls[
      calls.length - 1
    ]![0] as { extraFacets?: Array<ResourceFacet> };
    const chips: Array<ResourceFacet> = (options.extraFacets || []).filter(
      (facet: ResourceFacet): boolean => {
        return facet.key === "acknowledgedByUser";
      },
    );

    expect(chips).toHaveLength(1);
    expect(chips[0]!.label).toBe("Acknowledged By");
    expect(chips[0]!.isMultiSelect).toBe(true);
  });
});

describe("a cell of the column", () => {
  const draw: (record: AcknowledgeableRecord) => Promise<HTMLElement> = async (
    record: AcknowledgeableRecord,
  ): Promise<HTMLElement> => {
    const column: Column = columnIn(
      await drawList(KINDS[0]!),
      "Acknowledged By",
    );

    render(column.getElement!(record as Alert));

    return screen.getByTestId("acknowledged-by");
  };

  test.each([
    [RecordActorType.ApiKey, "API key"],
    [RecordActorType.Workflow, "Workflow"],
    [RecordActorType.System, "OneUptime"],
  ])(
    "%s is no person: an icon and what it is, no initials",
    async (type: RecordActorType, words: string) => {
      const cell: HTMLElement = await draw(acknowledge(new Alert(), type));

      expect(cell).toHaveTextContent(new RegExp(`^${words}$`));
      expect(cell.querySelector("svg")).not.toBeNull();
      expect(cell).toHaveAttribute("data-actor-type", type);
    },
  );

  test("says when it was under the pointer, in the reader's own time", async () => {
    const cell: HTMLElement = await draw(
      acknowledge(new Alert(), RecordActorType.User),
    );

    fireEvent.mouseEnter(cell);
    await settle();

    expect(visibleTooltip()).toHaveTextContent("Grace Hopper");
    expect(visibleTooltip()).toHaveTextContent(
      `Acknowledged ${OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(AT)}`,
    );
  });

  test("a person who did it through an MCP client goes by their name, and the pointer says the rest", async () => {
    const cell: HTMLElement = await draw(
      acknowledge(new Alert(), RecordActorType.McpClient),
    );

    expect(screen.getByTestId("acknowledged-by-name")).toHaveTextContent(
      /^Grace Hopper$/,
    );

    fireEvent.mouseEnter(cell);
    await settle();

    expect(visibleTooltip()).toHaveTextContent(
      "Grace Hopper via an MCP client",
    );
  });

  test("on a touch screen the first tap says it, and does not open the row", async () => {
    const column: Column = columnIn(
      await drawList(KINDS[0]!),
      "Acknowledged By",
    );
    const onOpen: MockFunction = getJestMockFunction();

    render(
      <div
        onClick={(event: React.MouseEvent<HTMLDivElement>) => {
          if (isRowOpeningClick(event, { hasTextSelection: false })) {
            onOpen();
          }
        }}
      >
        {column.getElement!(
          acknowledge(new Alert(), RecordActorType.User) as Alert,
        )}
      </div>,
    );

    const cell: HTMLElement = screen.getByTestId("acknowledged-by");
    const press: MouseEvent = new MouseEvent("pointerdown", {
      bubbles: true,
      cancelable: true,
    });
    Object.defineProperty(press, "pointerType", { value: "touch" });

    act(() => {
      cell.dispatchEvent(press);
    });
    fireEvent.touchStart(cell);
    fireEvent.touchEnd(cell);
    fireEvent.mouseEnter(cell);
    fireEvent.click(cell);
    await settle();

    expect(onOpen).not.toHaveBeenCalled();
    expect(visibleTooltip()).toHaveTextContent("Grace Hopper");
  });
});
