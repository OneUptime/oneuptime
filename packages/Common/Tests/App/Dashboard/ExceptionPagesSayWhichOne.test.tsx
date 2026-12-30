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
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import {
  Link,
  MemoryRouter,
  Route as PageRoute,
  Routes,
  useLocation,
} from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * AN EXCEPTION'S PAGES SAY WHICH ONE THEY SHOW (#22183).
 *
 * The browser's tab and the trail said "Exception", whichever one was open:
 * three of them in three tabs could not be told apart. They say its type and
 * its message now, once the page has read it: the production layout around
 * the production pages, over exceptions held by the test. What an exception
 * is called: TelemetryRecordName.test.
 */

const PROJECT_ID: string = "65f00000-0000-4000-8000-00000000aaaa";
const CHECKOUT_ID: string = "65f00000-0000-4000-8000-00000000bbbb";
const PAYMENT_ID: string = "65f00000-0000-4000-8000-00000000cccc";

const getItemMock: MockFunction = getJestMockFunction();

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
      getList: async () => {
        return { data: [], count: 0, skip: 0, limit: 0 };
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return "65f00000-0000-4000-8000-00000000aaaa";
      },
      getCurrentProject: () => {
        return null;
      },
    },
  };
});

// What the pages hold is told apart by name only: the names are the test.
type StubFunction = (says: string) => unknown;

const stub: StubFunction = (says: string): unknown => {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return <p>{says}</p>;
    },
  };
};

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Exceptions/View/SideMenu",
  () => {
    return stub("The menu");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Exceptions/ExceptionSummary",
  () => {
    return stub("The summary");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Exceptions/ExceptionSettings",
  () => {
    return stub("The settings");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AuditLogs/AuditLogsTable",
  () => {
    return stub("The audit logs");
  },
);

import ExceptionDetailSection from "../../../../App/FeatureSet/Dashboard/src/Components/Exceptions/ExceptionDetailSection";
import ExceptionViewPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Exceptions/View/Index";
import ExceptionViewLayout from "../../../../App/FeatureSet/Dashboard/src/Pages/Exceptions/View/Layout";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import Navigation from "../../../UI/Utils/Navigation";

const NAMES: Record<string, string> = {
  [CHECKOUT_ID]: "TypeError: Cannot read properties of undefined",
  [PAYMENT_ID]: "CardDeclinedError: Card ending in 4242 was declined",
};

// The answers held back, by exception, until the test lets them go.
let heldBack: Array<() => void> = [];

function pageOf(id: string, page: string): string {
  return `/dashboard/${PROJECT_ID}/exceptions/${id}/${page}`;
}

// The Dashboard keeps Navigation where the router is (Dashboard/src/Index).
function Address(): ReactElement {
  Navigation.setLocation(useLocation());

  return <></>;
}

function App(): ReactElement {
  const props: PageComponentProps = {} as PageComponentProps;

  return (
    <MemoryRouter initialEntries={[pageOf(CHECKOUT_ID, "settings")]}>
      <Address />
      <Link to={pageOf(CHECKOUT_ID, "audit-logs")}>Its audit logs</Link>
      <Link to={pageOf(PAYMENT_ID, "settings")}>Another exception</Link>
      <Routes>
        <PageRoute
          path="/dashboard/:projectId/exceptions/:id"
          element={<ExceptionViewLayout {...props} />}
        >
          <PageRoute
            path="settings"
            element={
              <ExceptionViewPage
                {...props}
                section={ExceptionDetailSection.Settings}
              />
            }
          />
          <PageRoute
            path="audit-logs"
            element={
              <ExceptionViewPage
                {...props}
                section={ExceptionDetailSection.AuditLogs}
              />
            }
          />
        </PageRoute>
      </Routes>
    </MemoryRouter>
  );
}

async function answer(): Promise<void> {
  await act(async (): Promise<void> => {
    for (const letGo of heldBack) {
      letGo();
    }
    heldBack = [];
  });
}

function trail(): string {
  return Array.from(
    screen
      .getByRole("navigation", { name: "Breadcrumb" })
      .querySelectorAll("li"),
  )
    .map((crumb: Element): string => {
      return crumb.textContent || "";
    })
    .join(" > ");
}

beforeEach(() => {
  getItemMock.mockImplementation((...args: Array<unknown>) => {
    const id: string = (
      args[0] as { id: { toString: () => string } }
    ).id.toString();
    const [exceptionType, message] = NAMES[id]!.split(": ") as [string, string];

    return new Promise((resolve: (exception: TelemetryException) => void) => {
      heldBack.push(() => {
        resolve(
          Object.assign(new TelemetryException(), {
            _id: id,
            exceptionType,
            message: `${message}\n    at checkout.ts:42`,
          }),
        );
      });
    });
  });
});

afterEach(() => {
  cleanup();
  getItemMock.mockReset();
  heldBack = [];
  (Navigation as unknown as { location: unknown }).location = undefined;
});

describe("an exception's pages say which one they show", () => {
  test("by its type and message, from page to page, and never by another's", async () => {
    render(<App />);

    // Nothing is read yet: the page's own word.
    expect(trail()).toBe("Project > Exceptions > Exception > Settings");

    await answer();
    expect(await screen.findByText("The settings")).toBeInTheDocument();
    expect(trail()).toBe(
      `Project > Exceptions > ${NAMES[CHECKOUT_ID]} > Settings`,
    );
    expect(document.title).toBe(
      `OneUptime | Project - Exceptions - ${NAMES[CHECKOUT_ID]} - Settings`,
    );

    // Its next page reads it again, and names it all the while.
    fireEvent.click(screen.getByRole("link", { name: "Its audit logs" }));
    await waitFor(() => {
      expect(screen.queryByText("The settings")).toBeNull();
    });
    expect(trail()).toBe(
      `Project > Exceptions > ${NAMES[CHECKOUT_ID]} > Audit Logs`,
    );
    await answer();
    expect(await screen.findByText("The audit logs")).toBeInTheDocument();

    // Another exception is not called what the last one was.
    fireEvent.click(screen.getByRole("link", { name: "Another exception" }));
    await waitFor(() => {
      expect(screen.queryByText("The audit logs")).toBeNull();
    });
    expect(trail()).toBe("Project > Exceptions > Exception > Settings");

    await answer();
    expect(await screen.findByText("The settings")).toBeInTheDocument();
    expect(trail()).toBe(
      `Project > Exceptions > ${NAMES[PAYMENT_ID]} > Settings`,
    );
  });
});
