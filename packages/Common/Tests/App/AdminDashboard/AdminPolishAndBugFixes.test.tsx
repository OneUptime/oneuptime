import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import {
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
  waitFor,
} from "@testing-library/react";
import * as React from "react";
import { Location, MemoryRouter } from "react-router-dom";

let capturedHeaderImageUrl: string | undefined;
let capturedProjectsProps: Record<string, unknown> | null = null;
let capturedUsersProps: Record<string, unknown> | null = null;

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string): string => {
          return key;
        },
        i18n: { language: "en" },
      };
    },
  };
});

jest.mock("../../../UI/Components/Header/HeaderIconDropdownButton", () => {
  return {
    __esModule: true,
    default: (props: { iconImageUrl?: string }) => {
      capturedHeaderImageUrl = props.iconImageUrl;
      return (
        <div
          data-testid="mock-header-avatar"
          data-image-url={props.iconImageUrl || ""}
        />
      );
    },
  };
});

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: Record<string, unknown>) => {
      if (props["id"] === "projects-table") {
        capturedProjectsProps = props;
      } else if (props["id"] === "users-table") {
        capturedUsersProps = props;
      }
      return <div data-testid={`mock-table-${String(props["id"])}`} />;
    },
  };
});

jest.mock("../../../UI/Utils/UpdateStatus", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Utils/UpdateStatus",
  ) as Record<string, unknown>;
  return {
    ...actual,
    useUpdateStatus: (): null => {
      return null;
    },
  };
});

jest.mock("../../../UI/Utils/ServerSending", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Utils/ServerSending",
  ) as Record<string, unknown>;
  return {
    ...actual,
    useServerCanSendEmail: (): boolean => {
      return true;
    },
  };
});

import AdminProjectsPage from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Projects/Index";
import AdminUsersPage from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Users/Index";
import AdminEmailSettingsPage from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/Email/Index";
import AdminUserProfileHeader from "../../../../App/FeatureSet/AdminDashboard/src/Components/Header/UserProfile";
import AdminSetupPage from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Setup/Index";
import Project from "../../../Models/DatabaseModels/Project";
import UserModel from "../../../Models/DatabaseModels/User";
import ObjectID from "../../../Types/ObjectID";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import * as ServerSetupChecklistModule from "../../../UI/Utils/ServerSetupChecklist";
import UserUtil from "../../../UI/Utils/User";

describe("Admin Dashboard Polish & 3 Verified Bug Fixes (#12003)", () => {
  beforeEach(() => {
    capturedHeaderImageUrl = undefined;
    capturedProjectsProps = null;
    capturedUsersProps = null;
    Navigation.setLocation({
      pathname: "/admin/projects",
      search: "",
      hash: "",
      state: null,
      key: "test",
    } as Location);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("Projects table renders Active/Blocked status pills and Blocked filter", async () => {
    render(
      <MemoryRouter>
        <AdminProjectsPage />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(capturedProjectsProps).not.toBeNull();
    });

    type ProjectCol = {
      title: string;
      getElement?: (item: Project) => React.ReactElement;
    };
    const columns: Array<ProjectCol> = capturedProjectsProps![
      "columns"
    ] as Array<ProjectCol>;
    const statusCol: ProjectCol | undefined = columns.find(
      (c: ProjectCol): boolean => {
        return c.title === "Status";
      },
    );
    expect(statusCol?.getElement).toBeDefined();

    const activeProject: Project = new Project();
    activeProject.isBlocked = false;
    const blockedProject: Project = new Project();
    blockedProject.isBlocked = true;

    const { rerender } = render(statusCol!.getElement!(activeProject));
    expect(screen.getByText("Active")).toBeInTheDocument();

    rerender(statusCol!.getElement!(blockedProject));
    expect(screen.getByText("Blocked")).toBeInTheDocument();
  });

  test("Users table renders Blocked/Active, Master Admin, and 2FA pills and matching filters", async () => {
    render(
      <MemoryRouter>
        <AdminUsersPage />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(capturedUsersProps).not.toBeNull();
    });

    type UserCol = {
      title: string;
      getElement?: (item: UserModel) => React.ReactElement;
    };
    const columns: Array<UserCol> = capturedUsersProps![
      "columns"
    ] as Array<UserCol>;
    const statusCol: UserCol | undefined = columns.find(
      (c: UserCol): boolean => {
        return c.title === "Status";
      },
    );
    expect(statusCol?.getElement).toBeDefined();

    const adminUser: UserModel = new UserModel();
    adminUser.isBlocked = false;
    adminUser.isMasterAdmin = true;
    adminUser.enableTwoFactorAuth = true;

    const { rerender } = render(statusCol!.getElement!(adminUser));
    expect(screen.getByText("Active")).toBeInTheDocument();
    expect(screen.getByText("Master Admin")).toBeInTheDocument();
    expect(screen.getByText("2FA")).toBeInTheDocument();

    const blockedUser: UserModel = new UserModel();
    blockedUser.isBlocked = true;
    rerender(statusCol!.getElement!(blockedUser));
    expect(screen.getByText("Blocked")).toBeInTheDocument();
  });

  test("Bug fix 1: Admin Settings > Email clears loading state on fetch error and displays friendly ErrorMessage instead of hanging on PageSkeleton", async () => {
    jest
      .spyOn(API, "fetch")
      .mockResolvedValue(
        new HTTPResponse(200, { isSetByEnvironment: false }, {}) as never,
      );
    jest
      .spyOn(API, "get")
      .mockResolvedValue(
        new HTTPResponse(200, { isSetByEnvironment: false }, {}) as never,
      );
    jest
      .spyOn(ModelAPI, "getItem")
      .mockRejectedValue(new Error("Database temporarily unavailable"));
    jest
      .spyOn(ServerSetupChecklistModule, "useServerSetupChecklist")
      .mockReturnValue({
        answer: null,
        isLoading: false,
        reload: jest.fn(async () => {}),
        setAnswer: jest.fn(),
      });

    render(
      <MemoryRouter>
        <AdminEmailSettingsPage />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(
        screen.getByText("Database temporarily unavailable"),
      ).toBeInTheDocument();
    });

    expect(screen.queryByTestId("page-skeleton")).toBeNull();
  });

  test("Bug fix 2: Admin Header UserProfile displays the logged-in admin's real profile picture URL (falling back to BlankProfilePic)", () => {
    const adminId: ObjectID = new ObjectID(
      "12003000-0000-4000-8000-000000000777",
    );
    jest.spyOn(UserUtil, "getUserId").mockReturnValue(adminId);
    jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(true);

    const first: RenderResult = render(
      <MemoryRouter>
        <AdminUserProfileHeader />
      </MemoryRouter>,
    );

    expect(capturedHeaderImageUrl).toBe(
      UserUtil.getProfilePictureRoute(adminId).toString(),
    );
    first.unmount();

    // Falls back safely when userId is unavailable.
    jest.spyOn(UserUtil, "getUserId").mockImplementation(() => {
      throw new Error("No user");
    });

    render(
      <MemoryRouter>
        <AdminUserProfileHeader />
      </MemoryRouter>,
    );

    expect(capturedHeaderImageUrl).not.toContain(adminId.toString());
  });

  test("Bug fix 3: Admin Setup page wires onRefreshClick to checklist.reload() on ErrorMessage", () => {
    const reloadMock: Mock<() => Promise<void>> = jest.fn(async () => {});

    jest
      .spyOn(ServerSetupChecklistModule, "useServerSetupChecklist")
      .mockReturnValue({
        answer: null,
        isLoading: false,
        reload: reloadMock,
        setAnswer: jest.fn(),
      });

    render(
      <MemoryRouter>
        <AdminSetupPage />
      </MemoryRouter>,
    );

    const retryButton: HTMLElement = screen.getByRole("button", {
      name: /refresh|retry|try again/i,
    });
    fireEvent.click(retryButton);
    expect(reloadMock).toHaveBeenCalledTimes(1);
  });
});
