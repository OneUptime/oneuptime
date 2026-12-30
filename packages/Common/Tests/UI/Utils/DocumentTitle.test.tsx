// UX rule: Docs/ux/README.md#finding-a-page
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, RenderResult } from "@testing-library/react";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

const captureMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/Analytics", () => {
  return {
    __esModule: true,
    default: {
      capture: (...args: Array<unknown>) => {
        return captureMock(...args);
      },
    },
  };
});

import Page from "../../../UI/Components/Page/Page";
import {
  getDocumentTitleText,
  getTrailDocumentTitle,
  setDocumentTitleProject,
  showDocumentTitle,
} from "../../../UI/Utils/DocumentTitle";
import Route from "../../../Types/API/Route";
import Link from "../../../Types/Link";

/*
 * A BROWSER'S TAB BEGINS WITH WHAT IS OPEN.
 *
 * A row of tabs shows the first word or two of each. Every tab began
 * "OneUptime | Project - ", so six open pages read the same until the
 * pointer was over them.
 */

const HOME: string = "/dashboard/p";
const INCIDENTS: Link = {
  title: "Incidents",
  to: new Route(`${HOME}/incidents`),
};
const PROJECT: Link = { title: "Project", to: new Route(HOME) };

const incident: (id: string, names?: Partial<Link>) => Link = (
  id: string,
  names?: Partial<Link>,
): Link => {
  return {
    title: "View Incident",
    to: new Route(`${HOME}/incidents/${id}`),
    ...names,
  };
};

const crumb: (title: string, names?: Partial<Link>) => Link = (
  title: string,
  names?: Partial<Link>,
): Link => {
  return {
    title: title,
    to: new Route(`${HOME}/${title.toLowerCase().replace(/ /g, "-")}`),
    ...names,
  };
};

const PERSIAN: Record<string, string> = {
  Incidents: "حوادث",
  Owners: "مالکان",
  Settings: "تنظیمات",
  "Custom Fields": "فیلدهای سفارشی",
};

const asWritten: (value: string | undefined) => string | undefined = (
  value: string | undefined,
): string | undefined => {
  return value;
};

const inPersian: (value: string | undefined) => string | undefined = (
  value: string | undefined,
): string | undefined => {
  return PERSIAN[value || ""] || value;
};

const titleOf: (
  trail: Array<Link>,
  options?: {
    projectName?: string | null;
    translateString?: typeof asWritten;
  },
) => string = (
  trail: Array<Link>,
  options?: {
    projectName?: string | null;
    translateString?: typeof asWritten;
  },
): string => {
  return getDocumentTitleText(
    getTrailDocumentTitle(trail, options?.translateString || asWritten),
    options?.projectName === undefined ? "Payments" : options.projectName,
  );
};

// What the invisible signs around a part set apart are, for a readable test.
const apart: (value: string) => string = (value: string): string => {
  return `\u2068${value}\u2069`;
};

const pageOf: (trail: Array<Link>) => ReactElement = (
  trail: Array<Link>,
): ReactElement => {
  return (
    <Page title="Incident" breadcrumbLinks={trail}>
      <div />
    </Page>
  );
};

const NAMED: Partial<Link> = {
  recordNumber: "INC-18",
  recordName: "Checkout is slow",
};

beforeEach(() => {
  document.title = "OneUptime Dashboard";
});

afterEach(() => {
  cleanup();
  setDocumentTitleProject(null);
  captureMock.mockReset();
});

describe("what is open comes first", () => {
  test("a record, by its number and name, then its product, its project and OneUptime", () => {
    expect(titleOf([PROJECT, INCIDENTS, incident("1", NAMED)])).toBe(
      "INC-18 Checkout is slow | Incidents | Payments | OneUptime",
    );
  });

  test("on a page of the record, the record and then the page", () => {
    expect(
      titleOf([PROJECT, INCIDENTS, incident("1", NAMED), crumb("Owners")]),
    ).toBe(
      "INC-18 Checkout is slow | Owners | Incidents | Payments | OneUptime",
    );
  });

  test("without a record, the page and then what holds it, the nearest first", () => {
    expect(
      titleOf([PROJECT, INCIDENTS, crumb("Settings"), crumb("Custom Fields")]),
    ).toBe("Custom Fields | Settings | Incidents | Payments | OneUptime");
  });

  test("a record inside another, the one that is open", () => {
    expect(
      titleOf([
        PROJECT,
        crumb("Status Pages"),
        crumb("View Status Page", { recordName: "Acme Status" }),
        crumb("Announcements"),
        crumb("Planned works on Sunday", { isRecordName: true }),
      ]),
    ).toBe(
      "Planned works on Sunday | Announcements | Acme Status | Status Pages | Payments | OneUptime",
    );
  });

  test("until the record is read, the page's own word", () => {
    expect(titleOf([PROJECT, INCIDENTS, incident("1")])).toBe(
      "View Incident | Incidents | Payments | OneUptime",
    );
  });
});

describe("the project is said by its name", () => {
  test("and left out while it is not known: 'Project' tells no tab from another", () => {
    expect(titleOf([PROJECT, INCIDENTS], { projectName: null })).toBe(
      "Incidents | OneUptime",
    );
  });

  test("once, where it goes by the product's name", () => {
    expect(titleOf([PROJECT, INCIDENTS], { projectName: "OneUptime" })).toBe(
      "Incidents | OneUptime",
    );
  });

  test("the project's own page is the project", () => {
    render(pageOf([PROJECT]));
    setDocumentTitleProject("Payments");
    expect(document.title).toBe("Payments | OneUptime");
  });

  test("a page over all projects names none", () => {
    expect(titleOf([crumb("Home"), crumb("Active Incidents")])).toBe(
      "Active Incidents | Home | OneUptime",
    );
  });

  test("a crumb further down that reads Project is a page's own", () => {
    expect(
      titleOf([crumb("Admin Dashboard"), crumb("Projects"), crumb("Project")]),
    ).toBe("Project | Projects | Admin Dashboard | OneUptime");
  });

  test("the open page's tab follows when the project is read, and renamed", () => {
    render(pageOf([PROJECT, INCIDENTS]));
    expect(document.title).toBe("Incidents | OneUptime");

    setDocumentTitleProject("Payments");
    expect(document.title).toBe("Incidents | Payments | OneUptime");

    setDocumentTitleProject("Payments EU");
    expect(document.title).toBe("Incidents | Payments EU | OneUptime");
  });

  test("told before any page is drawn, it leaves the server's title alone", () => {
    jest.isolateModules(() => {
      const fresh: typeof import("../../../UI/Utils/DocumentTitle") =
        jest.requireActual(
          "../../../UI/Utils/DocumentTitle",
        ) as typeof import("../../../UI/Utils/DocumentTitle");
      fresh.setDocumentTitleProject("Payments");
    });

    expect(document.title).toBe("OneUptime Dashboard");
  });
});

/*
 * A browser reads a title the way its first letter reads, and cuts it at
 * its end. Words that read the other way are set apart (U+2068, U+2069):
 * without it "Payments (EU) | OneUptime" after a Persian word is one piece
 * of English, and what is cut first is the project, not OneUptime.
 */
describe("in a language read from the right", () => {
  test("a Persian page: its words in order, what is Latin set apart", () => {
    expect(
      titleOf([PROJECT, INCIDENTS, crumb("Settings"), crumb("Custom Fields")], {
        projectName: "Payments (EU)",
        translateString: inPersian,
      }),
    ).toBe(
      `فیلدهای سفارشی | تنظیمات | حوادث | ${apart("Payments (EU)")} | ${apart("OneUptime")}`,
    );
  });

  test("an English name on it: read from the left, what is Persian set apart", () => {
    expect(
      titleOf([PROJECT, INCIDENTS, incident("1", NAMED), crumb("Owners")], {
        translateString: inPersian,
      }),
    ).toBe(
      `INC-18 Checkout is slow | ${apart("مالکان")} | ${apart("حوادث")} | Payments | OneUptime`,
    );
  });

  test("a title of one direction has no sign of it", () => {
    expect(
      titleOf([PROJECT, INCIDENTS, incident("1", NAMED), crumb("Owners")]),
    ).toMatch(/^[\x20-\x7e]+$/);
  });
});

describe("a page without a trail", () => {
  test("is titled by its heading, a record's by its name first", () => {
    render(
      <Page title="Welcome">
        <div />
      </Page>,
    );
    expect(document.title).toBe("Welcome | OneUptime");
    cleanup();

    render(
      <Page
        title="Cloud Environment - prod-eu"
        recordTitle={{ title: "Cloud Environment", name: "prod-eu" }}
      >
        <div />
      </Page>,
    );
    expect(document.title).toBe("prod-eu | Cloud Environment | OneUptime");
  });

  test("and without a title, leaves the tab as it is", () => {
    showDocumentTitle({ words: ["Incidents"], isInProject: false });

    render(
      <Page title="" breadcrumbLinks={[]}>
        <div />
      </Page>,
    );
    expect(document.title).toBe("Incidents | OneUptime");
  });
});

describe("a status page's tab begins with the status page", () => {
  test("then says its trail from the top, and never OneUptime's name", () => {
    render(
      <Page
        title="Incidents"
        documentTitleName="Acme Status"
        breadcrumbLinks={[crumb("Overview"), crumb("Incidents")]}
      >
        <div />
      </Page>,
    );
    expect(document.title).toBe("Acme Status | Overview - Incidents");
  });
});

/*
 * The product analytics counted a record's page twice: once as it opened,
 * and again when its name was read, which draws its trail anew.
 */
describe("a page opened is one page view", () => {
  const pageViews: () => Array<unknown> = (): Array<unknown> => {
    return captureMock.mock.calls.map((call: Array<unknown>): unknown => {
      return call[0];
    });
  };
  const VIEW: string = "Page View: Project > Incidents > View Incident";

  test("when the record's name is read, and however often it is drawn", () => {
    const page: RenderResult = render(
      pageOf([PROJECT, INCIDENTS, incident("1")]),
    );
    page.rerender(pageOf([PROJECT, INCIDENTS, incident("1", NAMED)]));
    page.rerender(pageOf([PROJECT, INCIDENTS, incident("1", NAMED)]));

    expect(document.title).toContain("INC-18 Checkout is slow");
    expect(pageViews()).toEqual([VIEW]);
  });

  test("another record's page is another, and so is another page of the record", () => {
    const page: RenderResult = render(
      pageOf([PROJECT, INCIDENTS, incident("1", NAMED)]),
    );
    page.rerender(pageOf([PROJECT, INCIDENTS, incident("2")]));
    page.rerender(pageOf([PROJECT, INCIDENTS, incident("2"), crumb("Owners")]));

    expect(pageViews()).toEqual([VIEW, VIEW, `${VIEW} > Owners`]);
  });
});
