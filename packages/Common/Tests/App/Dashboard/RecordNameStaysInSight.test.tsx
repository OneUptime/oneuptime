// UX rule: Docs/ux/README.md#the-top-bar
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import * as fs from "fs";
import * as path from "path";
import React, { ReactElement } from "react";
import { MemoryRouter, Route as PageRoute, Routes } from "react-router-dom";
import { refuseRequestsTo } from "../../Helpers/RealNetworkRequests";
import standInForScrolledPage, {
  ScrolledPage,
} from "../../Helpers/ScrolledPage";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A RECORD'S NAME STAYS IN SIGHT (#16337).
 *
 * Scrolled down on an on-call schedule or policy, nothing on the screen said
 * which one it was. The top bar says it now, on every record's page, once
 * the page's own title has scrolled away (Navbar/NavBarRecordName; how it
 * says it is held in Tests/UI/Components/NavBarRecordName).
 *
 * The first half draws real pages of the Dashboard, under its real bar, and
 * scrolls them. The second half keeps it so for the next one: a page of one
 * record says whose it is, by ModelPage or in its trail, or is listed here
 * with the reason it has no name to say.
 */

// The bar asks which products the project has on; left unanswered, it shows all.
refuseRequestsTo(["/project-products"]);

const PROJECT_ID: string = "65f00000-0000-4000-8000-00000000aaaa";
const RECORD_ID: string = "65f00000-0000-4000-8000-00000000bbbb";
const OTHER_ID: string = "65f00000-0000-4000-8000-00000000cccc";

const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: unknown): string => {
          if (typeof options === "string") {
            return options;
          }
          return (options as { defaultValue?: string })?.defaultValue ?? key;
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>) => {
        return getItemMock(...args);
      },
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return {
          toString: (): string => {
            return "65f00000-0000-4000-8000-00000000aaaa";
          },
        };
      },
    },
  };
});

jest.mock("../../../UI/Utils/Analytics", () => {
  return { __esModule: true, default: { capture: (): void => {} } };
});

// The side menus read counts of their own.
function sideMenuStub(): { __esModule: true; default: () => ReactElement } {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return <nav aria-label="Side menu" />;
    },
  };
}

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedule/SideMenu",
  () => {
    return sideMenuStub();
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutyPolicy/SideMenu",
  () => {
    return sideMenuStub();
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/View/SideMenu",
  () => {
    return sideMenuStub();
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Users/View/SideMenu",
  () => {
    return sideMenuStub();
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Exceptions/View/SideMenu",
  () => {
    return sideMenuStub();
  },
);

import DashboardNavbar from "../../../../App/FeatureSet/Dashboard/src/Components/NavBar/NavBar";
import ExceptionLayout from "../../../../App/FeatureSet/Dashboard/src/Pages/Exceptions/View/Layout";
import IncidentLayout from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/View/Layout";
import PolicyLayout from "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutyPolicy/Layout";
import ScheduleLayout from "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedule/Layout";
import ProfileLayout from "../../../../App/FeatureSet/Dashboard/src/Pages/Profiles/View/Layout";
import TraceLayout from "../../../../App/FeatureSet/Dashboard/src/Pages/Traces/View/Layout";
import UserLayout from "../../../../App/FeatureSet/Dashboard/src/Pages/Users/View/Layout";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import { useNameRecordInLayout } from "../../../../App/FeatureSet/Dashboard/src/Utils/RecordNamedByItsPage";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../Models/DatabaseModels/Incident";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicySchedule from "../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import Route from "../../../Types/API/Route";
import Email from "../../../Types/Email";
import { JSONObject } from "../../../Types/JSON";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import MasterPage from "../../../UI/Components/MasterPage/MasterPage";
import { NAV_BAR_RECORD_NAME_TEST_ID } from "../../../UI/Components/Navbar/NavBarRecordName";
import Navigation from "../../../UI/Utils/Navigation";

let scrolled: ScrolledPage;
const ORIGINAL_INNER_WIDTH: number = window.innerWidth;

beforeEach(() => {
  scrolled = standInForScrolledPage();
  getItemMock.mockReset();
  getListMock.mockReset();
  window.innerWidth = 1280;
});

afterEach(() => {
  cleanup();
  scrolled.restore();
  window.innerWidth = ORIGINAL_INNER_WIDTH;
});

function answerItem(
  modelType: { new (): BaseModel },
  values: JSONObject,
): void {
  const record: BaseModel = new modelType();
  record.id = new ObjectID(RECORD_ID);
  Object.assign(record, { labels: [] }, values);
  getItemMock.mockImplementation(async (): Promise<BaseModel> => {
    return record;
  });
}

function answerPerson(person: { name?: string; email: string }): void {
  const user: User = new User();
  user.email = new Email(person.email);

  if (person.name) {
    user.name = new Name(person.name);
  }

  const member: TeamMember = new TeamMember();
  member.user = user;

  getListMock.mockImplementation(
    async (options: unknown): Promise<JSONObject> => {
      const isMembers: boolean =
        (options as { modelType: unknown }).modelType === TeamMember;
      return { data: isMembers ? [member] : [] } as unknown as JSONObject;
    },
  );
}

async function openPage(
  page: PageMap,
  Layout: React.FunctionComponent<any>,
  held: ReactElement = <p>What the page holds</p>,
): Promise<void> {
  const pattern: string = (RouteMap[page] as Route).toString();
  const address: string = pattern
    .replace(":projectId", PROJECT_ID)
    .replace(":id", RECORD_ID);

  Navigation.setLocation({
    pathname: address,
    search: "",
    hash: "",
    state: null,
    key: "record-name",
  });
  window.history.replaceState(null, "", address);

  await act(async () => {
    render(
      <MemoryRouter initialEntries={[address]}>
        <MasterPage
          navBar={<DashboardNavbar show={true} />}
          isLoading={false}
          error=""
        >
          <Routes>
            <PageRoute path={pattern} element={<Layout />}>
              <PageRoute index element={held} />
            </PageRoute>
          </Routes>
        </MasterPage>
      </MemoryRouter>,
    );
  });
  scrollTo(0);
}

// A page that read a record, and says what it is called.
function PageOf(props: { recordId: string; name: string }): ReactElement {
  useNameRecordInLayout({ recordId: props.recordId, recordName: props.name });

  return <p>What the page holds</p>;
}

function scrollTo(offsetInPx: number): void {
  act(() => {
    scrolled.scrollTo(offsetInPx);
  });
}

function nameInBar(): string | null {
  const name: HTMLElement | null = within(
    screen.getByRole("banner"),
  ).queryByTestId(NAV_BAR_RECORD_NAME_TEST_ID);

  return name ? (name.textContent || "").replace(/\s+/g, " ").trim() : null;
}

function expectNamedOnceScrolled(name: string): void {
  expect(nameInBar()).toBeNull();
  scrollTo(700);
  expect(nameInBar()).toBe(name);
  scrollTo(0);
  expect(nameInBar()).toBeNull();
}

describe("scrolled down, the top bar says whose page it is", () => {
  test("an on-call schedule's", async () => {
    answerItem(OnCallDutyPolicySchedule, {
      name: "Alpha Service - Team X - Business Hours - Primary",
    });
    await openPage(PageMap.ON_CALL_DUTY_SCHEDULE_VIEW, ScheduleLayout);

    expectNamedOnceScrolled(
      "On-Call Schedule Alpha Service - Team X - Business Hours - Primary",
    );
  });

  test("an on-call policy's", async () => {
    answerItem(OnCallDutyPolicy, { name: "Checkout, around the clock" });
    await openPage(PageMap.ON_CALL_DUTY_POLICY_VIEW, PolicyLayout);

    expectNamedOnceScrolled("On-Call Policy Checkout, around the clock");
  });

  test("an incident's, by its number first", async () => {
    answerItem(Incident, {
      title: "Checkout API p95 latency above 2 seconds",
      incidentNumber: 18,
      incidentNumberWithPrefix: "INC-18",
    });
    await openPage(PageMap.INCIDENT_VIEW, IncidentLayout);

    expectNamedOnceScrolled("INC-18 Checkout API p95 latency above 2 seconds");
  });

  test("a person's, whose trail names them too", async () => {
    answerPerson({ name: "Priya Raman", email: "priya@acme.example" });
    await openPage(PageMap.USER_VIEW, UserLayout);

    expectNamedOnceScrolled("Priya Raman");
    expect(
      within(screen.getByRole("navigation", { name: "Breadcrumb" })).getByText(
        "Priya Raman",
      ),
    ).toBeInTheDocument();
    expect(document.title).toBe("Priya Raman | Users | OneUptime");
  });

  test("a person's by their email, before they gave a name", async () => {
    answerPerson({ email: "priya@acme.example" });
    await openPage(PageMap.USER_VIEW, UserLayout);

    expectNamedOnceScrolled("priya@acme.example");
  });

  /*
   * An exception, a trace and a profile have no name of their own: their
   * page says what they are called once it has read them, and the layout
   * names them (#22183). What each is called: TelemetryRecordName.test.
   */
  test.each([
    [
      "an exception's",
      PageMap.EXCEPTIONS_VIEW,
      ExceptionLayout,
      "Exception",
      "TypeError: Cannot read properties of undefined (reading 'id')",
    ],
    [
      "a trace's",
      PageMap.TRACE_VIEW,
      TraceLayout,
      "Trace Details",
      "GET /orders · checkout-api · Dec 30, 2:31:07 PM",
    ],
    [
      "a profile's",
      PageMap.PROFILE_VIEW,
      ProfileLayout,
      "Profile",
      "CPU time · checkout-api · Dec 30, 2:31:07 PM",
    ],
  ])(
    "%s, by what its page calls it, in its trail and its tab too",
    async (
      _whose: string,
      page: PageMap,
      Layout: React.FunctionComponent<any>,
      word: string,
      name: string,
    ) => {
      // Until it is read, and when what was read is another record.
      await openPage(page, Layout, <PageOf recordId={OTHER_ID} name={name} />);
      scrollTo(700);
      expect(nameInBar()).toBeNull();
      expect(document.title.startsWith(`${word} | `)).toBe(true);
      cleanup();

      await openPage(page, Layout, <PageOf recordId={RECORD_ID} name={name} />);

      expectNamedOnceScrolled(name);
      expect(
        within(
          screen.getByRole("navigation", { name: "Breadcrumb" }),
        ).getByText(name),
      ).toBeInTheDocument();
      expect(document.title.startsWith(`${name} | `)).toBe(true);
      // The heading is the page's own word: what is under it says the rest.
      expect(
        screen.getByRole("heading", { level: 1, name: word }),
      ).toBeInTheDocument();
    },
  );
});

const PACKAGES_ROOT: string = path.resolve(__dirname, "../../../..");

const PAGES_ROOTS: Array<string> = [
  "App/FeatureSet/Dashboard/src/Pages",
  "App/FeatureSet/AdminDashboard/src/Pages",
];

/*
 * A page of one record by where its file is: "Incidents/View/Layout.tsx",
 * "SecurityEvents/CaseView/Layout.tsx", "SecurityEvents/PlaybookView.tsx".
 */
const RECORD_PAGE_PATTERN: RegExp = /View(\/Layout)?\.tsx$/;

// The page's frame drawn by hand, without ModelPage, which names the record.
const OWN_FRAME_PATTERN: RegExp = /<Page[\s>]/;

// What gives such a frame the record's name, for the bar to say.
const NAMES_ITS_RECORD_PATTERN: RegExp =
  /\bnameRecordInTrail\(|\brecordTitle=|\brecordHeading=/;

// Pages with no name of one record to say, each with why.
const NO_NAME_TO_SAY: Record<string, string> = {
  "App/FeatureSet/Dashboard/src/Pages/Metrics/View/Layout.tsx":
    "The explorer draws whichever metrics are asked for.",
};

function filesUnder(folder: string): Array<string> {
  return fs
    .readdirSync(path.join(PACKAGES_ROOT, folder), { withFileTypes: true })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const location: string = `${folder}/${entry.name}`;
      return entry.isDirectory() ? filesUnder(location) : [location];
    });
}

function leavesItsRecordUnnamed(source: string): boolean {
  return (
    OWN_FRAME_PATTERN.test(source) && !NAMES_ITS_RECORD_PATTERN.test(source)
  );
}

describe("a page of one record says whose it is", () => {
  const recordPages: Array<string> = PAGES_ROOTS.flatMap(filesUnder).filter(
    (file: string): boolean => {
      return RECORD_PAGE_PATTERN.test(file);
    },
  );
  const unnamed: Array<string> = recordPages.filter((file: string): boolean => {
    return leavesItsRecordUnnamed(
      fs.readFileSync(path.join(PACKAGES_ROOT, file), "utf8"),
    );
  });

  test("the scan sees the pages, and tells one that names its record from one that does not", () => {
    // A broken filter must not pass by finding nothing to check.
    expect(recordPages.length).toBeGreaterThan(60);
    expect(recordPages).toContain(
      "App/FeatureSet/Dashboard/src/Pages/Users/View/Layout.tsx",
    );

    expect(leavesItsRecordUnnamed(`<Page title={user.name}>`)).toBe(true);
    expect(leavesItsRecordUnnamed(`<Page\n title="Hunt"\n>`)).toBe(true);
    expect(
      leavesItsRecordUnnamed(
        `<Page breadcrumbLinks={nameRecordInTrail({ links, recordId, recordName })}>`,
      ),
    ).toBe(false);
    expect(leavesItsRecordUnnamed(`<ModelPage title="Monitor">`)).toBe(false);
    expect(leavesItsRecordUnnamed(`<PageSkeleton />`)).toBe(false);
  });

  test("with ModelPage, or in the trail it hands to its Page", () => {
    // Name the record: nameRecordInTrail({ links, recordId, recordName }).
    expect(
      unnamed.filter((file: string): boolean => {
        return !(file in NO_NAME_TO_SAY);
      }),
    ).toEqual([]);
  });

  test("each page listed as having no name to say is still one", () => {
    expect(Object.keys(NO_NAME_TO_SAY).sort()).toEqual(
      unnamed
        .filter((file: string): boolean => {
          return file in NO_NAME_TO_SAY;
        })
        .sort(),
    );
  });
});
