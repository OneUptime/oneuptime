import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render } from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * The form that adds a state to a record's timeline - an incident's, an
 * alert's, an episode's of either - offers the states the record's header
 * offers (issue #13775): a state that is only for some labels when the
 * record has one of them, and every state until that is known. A project
 * whose states are for every label is not asked for a record's labels.
 *
 * The pages are the real ones; the timeline and the table they draw are
 * stubbed to record the form they are given (each is tested on its own).
 */

interface FormFieldLike {
  title?: string;
  dropdownModal?: {
    type: { name: string };
    isOptionOffered?: (option: { value: string; label: string }) => boolean;
  };
}

interface RecordedProps {
  formFields: Array<FormFieldLike>;
}

let timelineProps: RecordedProps | null = null;
let tableProps: RecordedProps | null = null;

jest.mock("../../../UI/Components/StatusTimeline/ModelStatusTimeline", () => {
  return {
    __esModule: true,
    default: (props: RecordedProps): null => {
      timelineProps = props;
      return null;
    },
  };
});

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: RecordedProps): null => {
      tableProps = props;
      return null;
    },
  };
});

const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
      count: async (): Promise<number> => {
        return 0;
      },
    },
  };
});

import AlertEpisodeStateTimelinePage from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/EpisodeView/StateTimeline";
import AlertStateTimelinePage from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/View/StateTimeline";
import IncidentEpisodeStateTimelinePage from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/EpisodeView/StateTimeline";
import IncidentStateTimelinePage from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/View/StateTimeline";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import Project from "../../../Models/DatabaseModels/Project";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import ModelListCache from "../../../UI/Utils/ModelListCache";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import {
  forgetStatusTimelineView,
  showStatusTimelinesAsTable,
} from "../../Helpers/StatusTimelineViewChoice";

const PROJECT_ID: string = "7d000000-0000-4000-8000-0000000000ff";
const RECORD_ID: string = "7d000000-0000-4000-8000-000000000001";
const TLS: string = "7d000000-0000-4000-8000-0000000000a1";
const DISK: string = "7d000000-0000-4000-8000-0000000000a2";

interface PageCase {
  name: string;
  Page: (props: PageComponentProps) => ReactElement;
  recordType: unknown;
  stateType: unknown;
}

const PAGES: Array<PageCase> = [
  {
    name: "an alert's",
    Page: AlertStateTimelinePage as PageCase["Page"],
    recordType: Alert,
    stateType: AlertState,
  },
  {
    name: "an alert episode's",
    Page: AlertEpisodeStateTimelinePage as PageCase["Page"],
    recordType: AlertEpisode,
    stateType: AlertState,
  },
  {
    name: "an incident's",
    Page: IncidentStateTimelinePage as PageCase["Page"],
    recordType: Incident,
    stateType: IncidentState,
  },
  {
    name: "an incident episode's",
    Page: IncidentEpisodeStateTimelinePage as PageCase["Page"],
    recordType: IncidentEpisode,
    stateType: IncidentState,
  },
];

interface StateRow {
  _id: string;
  name: string;
  isCreatedState?: boolean;
  isResolvedState?: boolean;
  onlyForLabels?: Array<{ _id: string }>;
}

const CREATED: StateRow = {
  _id: "7d000000-0000-4000-8000-0000000000c1",
  name: "Created",
  isCreatedState: true,
};
const CSR_SENT: StateRow = {
  _id: "7d000000-0000-4000-8000-0000000000c2",
  name: "CSR sent",
  onlyForLabels: [{ _id: TLS }],
};
const WAITING: StateRow = {
  _id: "7d000000-0000-4000-8000-0000000000c3",
  name: "Waiting for a part",
};
const RESOLVED: StateRow = {
  _id: "7d000000-0000-4000-8000-0000000000c4",
  name: "Resolved",
  isResolvedState: true,
};

let projectStates: Array<StateRow> = [];

async function renderPage(pageCase: PageCase): Promise<void> {
  const project: Project = new Project();
  project._id = PROJECT_ID;

  await act(async (): Promise<void> => {
    render(
      <MemoryRouter>
        <pageCase.Page
          pageRoute={new Route("/dashboard/state-timeline")}
          currentProject={project}
          hasPaymentMethod={false}
        />
      </MemoryRouter>,
    );
  });
}

// The names of the project's states the form offers.
function offered(props: RecordedProps | null): Array<string> {
  const stateFields: Array<FormFieldLike> = props!.formFields.filter(
    (field: FormFieldLike): boolean => {
      return Boolean(field.dropdownModal);
    },
  );
  expect(stateFields).toHaveLength(1);

  return projectStates
    .filter((state: StateRow): boolean => {
      return stateFields[0]!.dropdownModal!.isOptionOffered!({
        value: state._id,
        label: state.name,
      });
    })
    .map((state: StateRow): string => {
      return state.name;
    });
}

beforeEach(() => {
  forgetStatusTimelineView();
  ModelListCache.invalidateAll();
  timelineProps = null;
  tableProps = null;
  projectStates = [CREATED, CSR_SENT, WAITING, RESOLVED];

  getListMock.mockReset();
  getListMock.mockImplementation(async (): Promise<unknown> => {
    return {
      data: projectStates,
      count: projectStates.length,
      skip: 0,
      limit: 100,
    };
  });
  getItemMock.mockReset();

  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  jest
    .spyOn(Navigation, "getLastParamAsObjectID")
    .mockReturnValue(new ObjectID(RECORD_ID));
});

afterEach(() => {
  cleanup();
  forgetStatusTimelineView();
  jest.restoreAllMocks();
});

describe.each(PAGES)(
  "$name State Timeline, adding a state",
  (pageCase: PageCase) => {
    test("offers a state for some labels on a record that has one of them", async () => {
      getItemMock.mockResolvedValue({
        labels: [{ _id: DISK }, { _id: TLS }],
      } as never);
      await renderPage(pageCase);

      expect(offered(timelineProps)).toEqual([
        "Created",
        "CSR sent",
        "Waiting for a part",
        "Resolved",
      ]);
      expect(getItemMock).toHaveBeenCalledTimes(1);
      expect(getItemMock.mock.calls[0]![0]).toMatchObject({
        modelType: pageCase.recordType,
        select: { labels: { _id: true } },
      });
      expect(
        String((getItemMock.mock.calls[0]![0] as { id: ObjectID }).id),
      ).toBe(RECORD_ID);
    });

    test("and not on one that has none of them, in the table as on the timeline", async () => {
      for (const labels of [[], [{ _id: DISK }], undefined]) {
        getItemMock.mockResolvedValue({ labels } as never);
        await renderPage(pageCase);
        expect(offered(timelineProps)).toEqual([
          "Created",
          "Waiting for a part",
          "Resolved",
        ]);
        cleanup();

        showStatusTimelinesAsTable();
        await renderPage(pageCase);
        expect(offered(tableProps)).toEqual([
          "Created",
          "Waiting for a part",
          "Resolved",
        ]);
        cleanup();
        forgetStatusTimelineView();
      }
    });

    test("offers every state while the record's labels are not known, and when they cannot be read", async () => {
      const all: Array<string> = projectStates.map(
        (state: StateRow): string => {
          return state.name;
        },
      );

      for (const answer of [
        async (): Promise<unknown> => {
          return new Promise<never>(() => {});
        },
        async (): Promise<unknown> => {
          throw new Error("Network Error");
        },
        async (): Promise<unknown> => {
          return null;
        },
      ]) {
        getItemMock.mockImplementation(answer as never);
        await renderPage(pageCase);
        expect(offered(timelineProps)).toEqual(all);
        cleanup();
      }

      // Nor when the project's states cannot be.
      ModelListCache.invalidateAll();
      getListMock.mockRejectedValue(new Error("Network Error") as never);
      await renderPage(pageCase);
      expect(offered(timelineProps)).toEqual(all);
    });

    test("asks for the states, and never for the record's labels where every state is for all", async () => {
      projectStates = [CREATED, { ...CSR_SENT, onlyForLabels: [] }, RESOLVED];
      await renderPage(pageCase);

      expect(offered(timelineProps)).toEqual([
        "Created",
        "CSR sent",
        "Resolved",
      ]);
      expect(getListMock).toHaveBeenCalled();
      expect(getListMock.mock.calls[0]![0]).toMatchObject({
        modelType: pageCase.stateType,
        select: { onlyForLabels: { _id: true } },
      });
      expect(getItemMock).not.toHaveBeenCalled();
    });
  },
);
