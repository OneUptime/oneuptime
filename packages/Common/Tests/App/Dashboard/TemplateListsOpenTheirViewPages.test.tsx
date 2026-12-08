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
import React, { FunctionComponent, ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import { PROJECT_ID, goTo, routeFor } from "./SideMenuHarness";

/*
 * Incidents > Settings > Templates & Notes > Note Templates (or Postmortem
 * Templates, or Incident Templates) > View opened a blank page (#13271).
 *
 * The side menu opens the lists as tabs of one page, at
 * "settings/templates-and-notes", which hands each tab its own pageRoute.
 * The lists built View from that route, so View went to
 * "settings/templates-and-notes/<id>": no route draws that URL, and the
 * dashboard showed its header and side menu over nothing. Alerts > Settings >
 * Templates & Fields > Note Templates did the same.
 *
 * Each list is drawn here as the reader meets it - a tab of its settings page,
 * and on its own route - and its table's View must open the template's page:
 * `${viewPageRoute}/${id}` is the template's view route. The table is
 * recorded, not drawn; ViewPageRoutesResolveGuard checks every list of the
 * dashboard the same way at the source.
 */

const TEMPLATE_ID: string = "62000000-0000-4000-8000-000000000013";

interface RecordedTable {
  modelType: unknown;
  viewPageRoute?: { toString: () => string } | undefined;
  isViewable?: boolean | undefined;
  [key: string]: unknown;
}

let tables: Array<RecordedTable> = [];

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
      };
    },
  };
});

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: RecordedTable): ReactElement => {
      tables.push(props);
      return React.createElement("div", { "data-testid": "model-table" });
    },
  };
});

import IncidentTemplatesAndNotesSettings from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentTemplatesAndNotesSettings";
import IncidentNoteTemplatesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentNoteTemplates";
import IncidentPostmortemTemplatesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentPostmortemTemplates";
import IncidentTemplatesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentTemplates";
import AlertTemplatesAndFieldsSettings from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertTemplatesAndFieldsSettings";
import AlertNoteTemplatesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertNoteTemplates";
import ScheduledMaintenanceNoteTemplatesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceNoteTemplates";
import ScheduledMaintenanceTemplatesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceTemplates";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap, {
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import AlertNoteTemplate from "../../../Models/DatabaseModels/AlertNoteTemplate";
import IncidentNoteTemplate from "../../../Models/DatabaseModels/IncidentNoteTemplate";
import IncidentPostmortemTemplate from "../../../Models/DatabaseModels/IncidentPostmortemTemplate";
import IncidentTemplate from "../../../Models/DatabaseModels/IncidentTemplate";
import Project from "../../../Models/DatabaseModels/Project";
import ScheduledMaintenanceNoteTemplate from "../../../Models/DatabaseModels/ScheduledMaintenanceNoteTemplate";
import ScheduledMaintenanceTemplate from "../../../Models/DatabaseModels/ScheduledMaintenanceTemplate";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";

type TabbedPage = FunctionComponent<
  PageComponentProps & { initialTabName?: string | undefined }
>;

interface TemplateList {
  // What the reader calls it.
  name: string;
  model: unknown;
  // The list on its own route.
  page: FunctionComponent<PageComponentProps>;
  listPage: PageMap;
  viewPage: PageMap;
  // The settings page of tabs the side menu opens it in, if any.
  tabbedPage?: TabbedPage | undefined;
  tabbedPageRoute?: PageMap | undefined;
  tabName?: string | undefined;
}

const LISTS: Array<TemplateList> = [
  {
    name: "incident note templates",
    model: IncidentNoteTemplate,
    page: IncidentNoteTemplatesPage,
    listPage: PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES,
    viewPage: PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES_VIEW,
    tabbedPage: IncidentTemplatesAndNotesSettings as TabbedPage,
    tabbedPageRoute: PageMap.INCIDENTS_SETTINGS_TEMPLATES_AND_NOTES,
    tabName: "Note Templates",
  },
  {
    name: "incident postmortem templates",
    model: IncidentPostmortemTemplate,
    page: IncidentPostmortemTemplatesPage,
    listPage: PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES,
    viewPage: PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES_VIEW,
    tabbedPage: IncidentTemplatesAndNotesSettings as TabbedPage,
    tabbedPageRoute: PageMap.INCIDENTS_SETTINGS_TEMPLATES_AND_NOTES,
    tabName: "Postmortem Templates",
  },
  {
    name: "incident templates",
    model: IncidentTemplate,
    page: IncidentTemplatesPage,
    listPage: PageMap.INCIDENTS_SETTINGS_TEMPLATES,
    viewPage: PageMap.INCIDENTS_SETTINGS_TEMPLATES_VIEW,
    tabbedPage: IncidentTemplatesAndNotesSettings as TabbedPage,
    tabbedPageRoute: PageMap.INCIDENTS_SETTINGS_TEMPLATES_AND_NOTES,
    tabName: "Incident Templates",
  },
  {
    name: "alert note templates",
    model: AlertNoteTemplate,
    page: AlertNoteTemplatesPage,
    listPage: PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES,
    viewPage: PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES_VIEW,
    tabbedPage: AlertTemplatesAndFieldsSettings as TabbedPage,
    tabbedPageRoute: PageMap.ALERTS_SETTINGS_TEMPLATES_AND_FIELDS,
    tabName: "Note Templates",
  },
  {
    name: "scheduled maintenance note templates",
    model: ScheduledMaintenanceNoteTemplate,
    page: ScheduledMaintenanceNoteTemplatesPage,
    listPage: PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NOTE_TEMPLATES,
    viewPage: PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NOTE_TEMPLATES_VIEW,
  },
  {
    name: "scheduled maintenance templates",
    model: ScheduledMaintenanceTemplate,
    page: ScheduledMaintenanceTemplatesPage,
    listPage: PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_TEMPLATES,
    viewPage: PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_TEMPLATES_VIEW,
  },
];

function pageRouteOf(page: PageMap): Route {
  return RouteMap[page] as Route;
}

// What the router hands a page: only its route matters here.
function propsOn(pageRoute: Route): PageComponentProps {
  return { pageRoute } as unknown as PageComponentProps;
}

// The URL View opens for a row: what ModelTable builds from viewPageRoute.
function viewUrlOf(table: RecordedTable): string {
  expect(table.viewPageRoute).toBeDefined();

  return new Route(table.viewPageRoute!.toString())
    .addRoute(`/${TEMPLATE_ID}`)
    .toString();
}

// The template's own page, as the app routes it.
function templatePageOf(list: TemplateList): string {
  return RouteUtil.populateRouteParams(RouteMap[list.viewPage] as Route, {
    modelId: new ObjectID(TEMPLATE_ID),
  }).toString();
}

function tableOf(list: TemplateList): RecordedTable {
  const ofModel: Array<RecordedTable> = tables.filter(
    (table: RecordedTable): boolean => {
      return table.modelType === list.model;
    },
  );

  expect({ list: list.name, drawn: ofModel.length > 0 }).toEqual({
    list: list.name,
    drawn: true,
  });

  return ofModel[ofModel.length - 1]!;
}

async function draw(element: ReactElement): Promise<void> {
  await act(async () => {
    render(<MemoryRouter>{element}</MemoryRouter>);
  });
}

beforeEach(() => {
  tables = [];
  window.localStorage.clear();

  const project: Project = new Project();
  project.id = new ObjectID(PROJECT_ID);

  jest.spyOn(ProjectUtil, "getCurrentProject").mockReturnValue(project);
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  jest.spyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 10,
  } as never);
  jest.spyOn(ModelAPI, "getItem").mockResolvedValue(null as never);
  jest.spyOn(ModelAPI, "count").mockResolvedValue(0 as never);
  jest.spyOn(API, "get").mockResolvedValue({ data: {} } as never);
  jest.spyOn(API, "post").mockResolvedValue({ data: {} } as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a template list's View opens the template's page", () => {
  test("every template's page is a route of its own, one segment below its list", () => {
    for (const list of LISTS) {
      expect(templatePageOf(list)).toBe(
        `${routeFor(list.listPage)}/${TEMPLATE_ID}`,
      );
    }
  });

  describe.each(
    LISTS.filter((list: TemplateList): boolean => {
      return Boolean(list.tabbedPage);
    }),
  )("$name, as a tab of its settings page", (list: TemplateList) => {
    test("View opens the template, not '<settings page>/<id>'", async () => {
      const tabbedRoute: Route = pageRouteOf(list.tabbedPageRoute!);
      goTo(RouteUtil.populateRouteParams(tabbedRoute).toString());

      const TabbedPage: TabbedPage = list.tabbedPage!;

      await draw(
        <TabbedPage
          {...propsOn(tabbedRoute)}
          initialTabName={list.tabName}
        />,
      );

      const table: RecordedTable = tableOf(list);

      expect(table.isViewable).toBe(true);
      expect(viewUrlOf(table)).toBe(templatePageOf(list));
      expect(viewUrlOf(table)).not.toContain(
        `${routeFor(list.tabbedPageRoute!)}/`,
      );
    });

    test("View opens the template when the tab is handed the settings page's route directly", async () => {
      const tabbedRoute: Route = pageRouteOf(list.tabbedPageRoute!);
      goTo(RouteUtil.populateRouteParams(tabbedRoute).toString());

      const Page: FunctionComponent<PageComponentProps> = list.page;

      await draw(<Page {...propsOn(tabbedRoute)} />);

      expect(viewUrlOf(tableOf(list))).toBe(templatePageOf(list));
    });
  });

  describe.each(LISTS)("$name, on its own route", (list: TemplateList) => {
    test("View opens the template", async () => {
      const listRoute: Route = pageRouteOf(list.listPage);
      goTo(routeFor(list.listPage));

      const Page: FunctionComponent<PageComponentProps> = list.page;

      await draw(<Page {...propsOn(listRoute)} />);

      const table: RecordedTable = tableOf(list);

      expect(table.isViewable).toBe(true);
      expect(viewUrlOf(table)).toBe(templatePageOf(list));
    });
  });
});
