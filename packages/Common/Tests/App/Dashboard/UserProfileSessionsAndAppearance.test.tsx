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
  within,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import ActiveSessions from "../../../../App/FeatureSet/Dashboard/src/Pages/Global/UserProfile/ActiveSessions";
import UserProfileOverview from "../../../../App/FeatureSet/Dashboard/src/Pages/Global/UserProfile/Index";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ThemeUtil, { ThemePreference } from "../../../UI/Utils/Theme";
import User from "../../../UI/Utils/User";
import Toast from "../../../UI/Utils/Toast";

const USER_ID: ObjectID = new ObjectID("12003000-0000-4000-8000-000000000010");

function okResponse(data: JSONObject): HTTPResponse<JSONObject> {
  return new HTTPResponse<JSONObject>(200, data, {});
}

describe("User Profile Active Sessions UI & Appearance setting (#12003)", () => {
  beforeEach(() => {
    jest.spyOn(User, "getUserId").mockReturnValue(USER_ID);
    jest.spyOn(Toast, "success").mockImplementation(() => {
      return "";
    });
    jest.spyOn(Toast, "error").mockImplementation(() => {
      return "";
    });
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    ThemeUtil.setPreference(ThemePreference.System);
  });

  test("renders active sessions with 'This device' badge, revokes a single session, and signs out all other sessions", async () => {
    const getSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(API, "get")
      .mockResolvedValueOnce(
        okResponse({
          sessions: [
            {
              id: "sess-current",
              deviceName: "Chrome 130 on macOS",
              deviceType: "desktop",
              deviceOS: "macOS",
              deviceBrowser: "Chrome 130",
              ipAddress: "203.0.113.10",
              lastActiveAt: new Date(Date.now() - 60_000).toISOString(),
              createdAt: new Date(Date.now() - 3_600_000).toISOString(),
              isCurrentSession: true,
            },
            {
              id: "sess-other",
              deviceName: "Safari on iPhone",
              deviceType: "mobile",
              deviceOS: "iOS",
              deviceBrowser: "Safari",
              ipAddress: "198.51.100.77",
              lastActiveAt: new Date(Date.now() - 120_000).toISOString(),
              createdAt: new Date(Date.now() - 7_200_000).toISOString(),
              isCurrentSession: false,
            },
          ],
        }) as never,
      )
      .mockResolvedValueOnce(
        okResponse({
          sessions: [
            {
              id: "sess-current",
              deviceName: "Chrome 130 on macOS",
              deviceType: "desktop",
              deviceOS: "macOS",
              deviceBrowser: "Chrome 130",
              ipAddress: "203.0.113.10",
              lastActiveAt: new Date(Date.now() - 60_000).toISOString(),
              createdAt: new Date(Date.now() - 3_600_000).toISOString(),
              isCurrentSession: true,
            },
          ],
        }) as never,
      );

    const postSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(API, "post")
      .mockResolvedValue(
        okResponse({ revoked: true, revokedCount: 1 }) as never,
      );

    render(
      <MemoryRouter>
        <ActiveSessions
          pageRoute={new Route("/dashboard/user-profile/active-sessions")}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("active-sessions-list")).toBeInTheDocument();
    });

    expect(getSpy).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("active-session-current-pill")).toHaveTextContent(
      "This device",
    );
    expect(screen.getByText("Chrome 130 on macOS")).toBeInTheDocument();
    expect(screen.getByText("Safari on iOS")).toBeInTheDocument();

    // Revoke the other session via confirmation dialog.
    fireEvent.click(screen.getByTestId("active-session-revoke-sess-other"));

    const revokeDialog: HTMLElement = await screen.findByRole("dialog");
    expect(within(revokeDialog).getByText(/Safari on iOS/)).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(
        within(revokeDialog).getByRole("button", { name: "Revoke Session" }),
      );
    });

    await waitFor(() => {
      expect(postSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          url: expect.objectContaining({
            route: expect.objectContaining({
              route: expect.stringContaining("/sessions/sess-other/revoke"),
            }),
          }),
        }),
      );
    });

    await waitFor(() => {
      expect(screen.queryByText("Safari on iOS")).toBeNull();
    });
  });

  test("Sign out all other sessions confirms and calls POST /sessions/revoke-others", async () => {
    jest.spyOn(API, "get").mockResolvedValue(
      okResponse({
        sessions: [
          {
            id: "sess-1",
            deviceName: "Firefox on Linux",
            deviceType: "desktop",
            ipAddress: "203.0.113.1",
            lastActiveAt: new Date().toISOString(),
            createdAt: new Date().toISOString(),
            isCurrentSession: true,
          },
          {
            id: "sess-2",
            deviceName: "Chrome on Windows",
            deviceType: "desktop",
            ipAddress: "203.0.113.2",
            lastActiveAt: new Date().toISOString(),
            createdAt: new Date().toISOString(),
            isCurrentSession: false,
          },
        ],
      }) as never,
    );

    const postSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(API, "post")
      .mockResolvedValue(okResponse({ revokedCount: 1 }) as never);

    render(
      <MemoryRouter>
        <ActiveSessions
          pageRoute={new Route("/dashboard/user-profile/active-sessions")}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: "Sign out all other sessions" }),
      ).toBeInTheDocument();
    });

    fireEvent.click(
      screen.getByRole("button", { name: "Sign out all other sessions" }),
    );
    const dialog: HTMLElement = await screen.findByRole("dialog");

    await act(async () => {
      fireEvent.click(
        within(dialog).getByRole("button", {
          name: "Sign out other sessions",
        }),
      );
    });

    await waitFor(() => {
      expect(postSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          url: expect.objectContaining({
            route: expect.objectContaining({
              route: expect.stringContaining("/sessions/revoke-others"),
            }),
          }),
        }),
      );
    });
  });

  test("Appearance setting in UserProfile/Index renders Light / Dark / System segmented control and switches theme preference", async () => {
    jest.spyOn(ModelAPI, "getItem").mockResolvedValue({
      _id: USER_ID.toString(),
      name: "Ada Lovelace",
      email: "ada@example.com",
    } as never);
    jest.spyOn(API, "get").mockResolvedValue(okResponse({}) as never);

    const setPrefSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      ThemeUtil,
      "setPreference",
    );

    render(
      <MemoryRouter>
        <UserProfileOverview
          pageRoute={new Route("/dashboard/user-profile/overview")}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );

    const appearanceCard: HTMLElement = await screen.findByTestId(
      "user-profile-appearance-card",
    );
    expect(
      within(appearanceCard).getByTestId("user-profile-appearance-light"),
    ).toBeInTheDocument();
    expect(
      within(appearanceCard).getByTestId("user-profile-appearance-dark"),
    ).toBeInTheDocument();
    expect(
      within(appearanceCard).getByTestId("user-profile-appearance-system"),
    ).toBeInTheDocument();

    fireEvent.click(
      within(appearanceCard).getByTestId("user-profile-appearance-dark"),
    );

    expect(setPrefSpy).toHaveBeenCalledWith(ThemePreference.Dark);
    expect(
      within(appearanceCard).getByTestId("user-profile-appearance-dark"),
    ).toHaveAttribute("aria-checked", "true");
  });
});
