import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import * as React from "react";
import { MemoryRouter, Route as RouterRoute, Routes } from "react-router-dom";

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
        i18n: {
          resolvedLanguage: "en",
          language: "en",
        },
      };
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/AuthenticationSettings",
  () => {
    return {
      __esModule: true,
      default: () => {
        return <div data-testid="tab-panel-access">Access Panel</div>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/PrivateUser",
  () => {
    return {
      __esModule: true,
      default: () => {
        return (
          <div data-testid="tab-panel-private-users">Private Users Panel</div>
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/SingleSignOn",
  () => {
    return {
      __esModule: true,
      default: () => {
        return <div data-testid="tab-panel-sso">Single Sign-On Panel</div>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/SCIM",
  () => {
    return {
      __esModule: true,
      default: () => {
        return <div data-testid="tab-panel-scim">SCIM Panel</div>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/Reports",
  () => {
    return {
      __esModule: true,
      default: () => {
        return <div data-testid="tab-panel-reports">Reports Panel</div>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/EmbeddedStatus",
  () => {
    return {
      __esModule: true,
      default: () => {
        return (
          <div data-testid="tab-panel-embedded">Embedded Status Panel</div>
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/Mcp",
  () => {
    return {
      __esModule: true,
      default: () => {
        return <div data-testid="tab-panel-mcp">MCP Panel</div>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/CustomHtmlCss",
  () => {
    return {
      __esModule: true,
      default: () => {
        return <div data-testid="tab-panel-custom-code">Custom Code Panel</div>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageLivePreview",
  () => {
    return {
      __esModule: true,
      default: () => {
        return <div data-testid="mock-live-preview">Live Preview</div>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageThemeCard",
  () => {
    return {
      __esModule: true,
      default: () => {
        return <div data-testid="mock-theme-card">Theme Card</div>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageVisualThemeCard",
  () => {
    return {
      __esModule: true,
      default: () => {
        return (
          <div data-testid="mock-visual-theme-card">Visual Theme Card</div>
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/SearchEngineIndexingCard",
  () => {
    return {
      __esModule: true,
      default: () => {
        return <div data-testid="mock-seo-card">SEO Card</div>;
      },
    };
  },
);

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: (props: { name: string }) => {
      return <div data-testid="mock-detail-card">{props.name}</div>;
    },
  };
});

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: { name: string }) => {
      return <div data-testid="mock-model-table">{props.name}</div>;
    },
  };
});

import StatusPageAccessAndSecurity, {
  STATUS_PAGE_ACCESS_SECURITY_TABS_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/AccessAndSecurity";
import StatusPageBranding, {
  STATUS_PAGE_APPEARANCE_TABS_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/Branding";
import StatusPageSharingAndReports, {
  STATUS_PAGE_SHARING_REPORTS_TABS_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/SharingAndReports";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const STATUS_PAGE_ID: string = "22222222-2222-4222-8222-222222222222";

const PAGE_PROPS: PageComponentProps = {
  pageRoute: new Route(`/dashboard/${PROJECT_ID}/status-pages`),
  currentProject: null,
  hasPaymentMethod: false,
};

beforeEach(() => {
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  jest
    .spyOn(Navigation, "getLastParamAsObjectID")
    .mockReturnValue(new ObjectID(STATUS_PAGE_ID));
  jest.spyOn(Navigation, "setQueryString").mockImplementation((): void => {});
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("StatusPageAccessAndSecurity tabs", () => {
  test.each([
    ["", "tab-panel-access"],
    ["?tab=private-users", "tab-panel-private-users"],
    ["?tab=sso", "tab-panel-sso"],
    ["?tab=sso&protocol=oidc", "tab-panel-sso"],
    ["?tab=scim", "tab-panel-scim"],
  ])("opens %s directly on %s", (search: string, expectedTestId: string) => {
    render(
      <MemoryRouter
        initialEntries={[
          `/dashboard/${PROJECT_ID}/status-pages/${STATUS_PAGE_ID}/authentication-settings${search}`,
        ]}
      >
        <Routes>
          <RouterRoute
            path="/dashboard/:projectId/status-pages/:id/authentication-settings"
            element={<StatusPageAccessAndSecurity {...PAGE_PROPS} />}
          />
        </Routes>
      </MemoryRouter>,
    );

    expect(
      screen.getByTestId(STATUS_PAGE_ACCESS_SECURITY_TABS_TEST_ID),
    ).toBeInTheDocument();
    expect(screen.getByTestId(expectedTestId)).toBeInTheDocument();
  });

  test("switches cleanly across Access, Private Users, Single Sign-On and SCIM tabs", () => {
    render(
      <MemoryRouter
        initialEntries={[
          `/dashboard/${PROJECT_ID}/status-pages/${STATUS_PAGE_ID}/authentication-settings`,
        ]}
      >
        <Routes>
          <RouterRoute
            path="/dashboard/:projectId/status-pages/:id/authentication-settings"
            element={<StatusPageAccessAndSecurity {...PAGE_PROPS} />}
          />
        </Routes>
      </MemoryRouter>,
    );

    expect(screen.getByTestId("tab-panel-access")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("tab", { name: "Private Users" }));
    expect(screen.getByTestId("tab-panel-private-users")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("tab", { name: "Single Sign-On" }));
    expect(screen.getByTestId("tab-panel-sso")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("tab", { name: "SCIM" }));
    expect(screen.getByTestId("tab-panel-scim")).toBeInTheDocument();
  });
});

describe("StatusPageSharingAndReports tabs", () => {
  test.each([
    ["", "tab-panel-reports"],
    ["?tab=embedded", "tab-panel-embedded"],
    ["?tab=mcp", "tab-panel-mcp"],
  ])("opens %s directly on %s", (search: string, expectedTestId: string) => {
    render(
      <MemoryRouter
        initialEntries={[
          `/dashboard/${PROJECT_ID}/status-pages/${STATUS_PAGE_ID}/reports${search}`,
        ]}
      >
        <Routes>
          <RouterRoute
            path="/dashboard/:projectId/status-pages/:id/reports"
            element={<StatusPageSharingAndReports {...PAGE_PROPS} />}
          />
        </Routes>
      </MemoryRouter>,
    );

    expect(
      screen.getByTestId(STATUS_PAGE_SHARING_REPORTS_TABS_TEST_ID),
    ).toBeInTheDocument();
    expect(screen.getByTestId(expectedTestId)).toBeInTheDocument();
  });
});

describe("StatusPageBranding unified Appearance page", () => {
  test("renders Visual Branding + HTML, CSS & JavaScript tabs alongside live preview and honors ?tab=custom-code", () => {
    render(
      <MemoryRouter
        initialEntries={[
          `/dashboard/${PROJECT_ID}/status-pages/${STATUS_PAGE_ID}/branding?tab=custom-code`,
        ]}
      >
        <Routes>
          <RouterRoute
            path="/dashboard/:projectId/status-pages/:id/branding"
            element={<StatusPageBranding {...PAGE_PROPS} />}
          />
        </Routes>
      </MemoryRouter>,
    );

    expect(
      screen.getByTestId(STATUS_PAGE_APPEARANCE_TABS_TEST_ID),
    ).toBeInTheDocument();
    expect(screen.getByTestId("mock-live-preview")).toBeInTheDocument();
    expect(screen.getByTestId("tab-panel-custom-code")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("tab", { name: "Visual Branding" }));
    expect(screen.getByTestId("mock-theme-card")).toBeInTheDocument();
  });
});
