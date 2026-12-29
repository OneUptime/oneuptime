import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, waitFor } from "@testing-library/react";
import React, { ReactElement, ReactNode } from "react";
import { Location } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

const getListMock: MockFunction = getJestMockFunction();
const modelTableMock: MockFunction = getJestMockFunction();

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

/*
 * The arrow wrappers are load bearing: jest.mock is hoisted above the compiled
 * requires, so the mock consts above are still unassigned when the factory
 * runs. Dereferencing them lazily, at call time, is what makes this work.
 */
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

// The table itself reads its rows; this suite is about the list's own reads.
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
      default: () => {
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
import IncidentsTable from "../../../../App/FeatureSet/Dashboard/src/Components/Incident/IncidentsTable";
import IncidentEpisodesTable from "../../../../App/FeatureSet/Dashboard/src/Components/IncidentEpisode/IncidentEpisodesTable";
import AlertStateUtil from "../../../../App/FeatureSet/Dashboard/src/Utils/AlertState";
import IncidentStateUtil from "../../../../App/FeatureSet/Dashboard/src/Utils/IncidentState";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import ObjectID from "../../../Types/ObjectID";
import ModelListCache from "../../../UI/Utils/ModelListCache";
import Navigation from "../../../UI/Utils/Navigation";

/*
 * #12706: THE INCIDENT, ALERT AND EPISODE LISTS READ THE PROJECT'S STATES
 * THROUGH THE CACHE.
 *
 * Each list read the project's states as it mounted - name, colour, place,
 * archived and the three flags, `limit: 99`, uncached - so going from a list
 * to an incident and back read them each time. Now each reads them through
 * IncidentStateUtil.getIncidentStatesToDraw / AlertStateUtil
 * .getAlertStatesToDraw, the one entry an incident's or an alert's page
 * reads too (#12443):
 *
 *   - a list shown again within the minute reads none;
 *   - a list shown after its record's page reads none;
 *   - a change on the States settings page (which drops the entry) is read
 *     at the next mount.
 *
 * The table itself (ModelTable) is a recorder: its rows, filters and their
 * typed searches are not this suite's.
 */

const PROJECT_ID: string = "22222222-2222-4222-8222-222222222222";

interface ListKind {
  name: string;
  stateModel: typeof IncidentState | typeof AlertState;
  element: () => ReactElement;
  // What the record's page reads, through the same entry.
  readAsThePageDoes: () => Promise<unknown>;
}

const KINDS: Array<ListKind> = [
  {
    name: "incidents list",
    stateModel: IncidentState,
    element: (): ReactElement => {
      return <IncidentsTable />;
    },
    readAsThePageDoes: (): Promise<unknown> => {
      return IncidentStateUtil.getIncidentStatesToDraw(
        new ObjectID(PROJECT_ID),
      );
    },
  },
  {
    name: "alerts list",
    stateModel: AlertState,
    element: (): ReactElement => {
      return <AlertsTable />;
    },
    readAsThePageDoes: (): Promise<unknown> => {
      return AlertStateUtil.getAlertStatesToDraw(new ObjectID(PROJECT_ID));
    },
  },
  {
    name: "incident episodes list",
    stateModel: IncidentState,
    element: (): ReactElement => {
      return <IncidentEpisodesTable />;
    },
    readAsThePageDoes: (): Promise<unknown> => {
      return IncidentStateUtil.getIncidentStatesToDraw(
        new ObjectID(PROJECT_ID),
      );
    },
  },
  {
    name: "alert episodes list",
    stateModel: AlertState,
    element: (): ReactElement => {
      return <AlertEpisodesTable />;
    },
    readAsThePageDoes: (): Promise<unknown> => {
      return AlertStateUtil.getAlertStatesToDraw(new ObjectID(PROJECT_ID));
    },
  },
];

// The reads of the project's states as the list mounts: the whole list, not a chip's search.
function stateListReads(stateModel: unknown): Array<Record<string, any>> {
  return getListMock.mock.calls
    .map((call: Array<unknown>): Record<string, any> => {
      return call[0] as Record<string, any>;
    })
    .filter((request: Record<string, any>): boolean => {
      return (
        request["modelType"] === stateModel &&
        request["select"]?.["isCreatedState"] === true
      );
    });
}

async function mount(kind: ListKind): Promise<void> {
  render(kind.element());

  await waitFor((): void => {
    expect(modelTableMock).toHaveBeenCalled();
  });

  await act(async () => {
    for (let index: number = 0; index < 10; index++) {
      await Promise.resolve();
    }
  });
}

beforeEach((): void => {
  getListMock.mockReset();
  modelTableMock.mockReset();
  ModelListCache.invalidateAll();

  // A state of whatever is asked for; every other list is empty.
  getListMock.mockImplementation(async (...args: Array<unknown>) => {
    const request: { modelType: { new (): BaseModel } } = args[0] as {
      modelType: { new (): BaseModel };
    };

    if (
      request.modelType === IncidentState ||
      request.modelType === AlertState
    ) {
      const state: BaseModel = new request.modelType();
      state._id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
      (state as unknown as Record<string, unknown>)["name"] = "Created";
      (state as unknown as Record<string, unknown>)["isCreatedState"] = true;
      return { data: [state], count: 1, skip: 0, limit: 1 };
    }

    return { data: [], count: 0, skip: 0, limit: 0 };
  });

  const path: string = `/dashboard/${PROJECT_ID}/incidents`;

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
  test("reads the project's states as it mounts, as the record's page draws them", async () => {
    await mount(kind);

    const reads: Array<Record<string, any>> = stateListReads(kind.stateModel);

    expect(reads).toHaveLength(1);
    expect(reads[0]!["query"]).toEqual({ projectId: new ObjectID(PROJECT_ID) });
    expect(reads[0]!["select"]).toEqual({
      _id: true,
      name: true,
      color: true,
      order: true,
      isCreatedState: true,
      isAcknowledgedState: true,
      isResolvedState: true,
      isArchived: true,
      // The labels a state is only for: what a row may move into (#13775).
      onlyForLabels: { _id: true },
    });
  });

  /*
   * Whether its Labels column is shown or hidden: a hidden column is not
   * read, and a row whose labels nobody read is offered every state.
   */
  test("reads the ids of each row's labels, whatever columns are shown", async () => {
    await mount(kind);

    const calls: Array<Array<unknown>> = modelTableMock.mock.calls as Array<
      Array<unknown>
    >;
    const table: Record<string, any> = calls[calls.length - 1]![0] as Record<
      string,
      any
    >;

    expect(table["selectMoreFields"]?.["labels"]).toEqual({ _id: true });
  });

  test("shown again within the minute, reads none", async () => {
    await mount(kind);
    cleanup();

    await mount(kind);

    expect(stateListReads(kind.stateModel)).toHaveLength(1);
  });

  test("shown after its record's page, reads none: they share one entry", async () => {
    await kind.readAsThePageDoes();
    expect(stateListReads(kind.stateModel)).toHaveLength(1);

    await mount(kind);

    expect(stateListReads(kind.stateModel)).toHaveLength(1);
  });

  test("a change on the States settings page, which drops the entry, is read at the next mount", async () => {
    await mount(kind);
    cleanup();

    ModelListCache.invalidate(kind.stateModel);

    await mount(kind);

    expect(stateListReads(kind.stateModel)).toHaveLength(2);
  });
});
