import React from "react";
import {
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react-native";
import LoginScreen from "./LoginScreen";
import { LoginResponse } from "../../api/auth";
import { ThemeProvider } from "../../theme";

const mockLogin: jest.Mock = jest.fn();
const mockLoginWithPasskey: jest.Mock = jest.fn();
const mockSetIsAuthenticated: jest.Mock = jest.fn();
const mockCompleteSsoLoginFromUrl: jest.Mock = jest.fn();
const mockNavigate: jest.Mock = jest.fn();
const mockGetServerUrl: jest.Mock = jest.fn();
const mockFetchServerSignInMethods: jest.Mock = jest.fn();
const mockOpenSsoAuthSession: jest.Mock = jest.fn();

jest.mock("../../hooks/useAuth", () => {
  return {
    useAuth: () => {
      return {
        login: mockLogin,
        loginWithPasskey: mockLoginWithPasskey,
        setIsAuthenticated: mockSetIsAuthenticated,
        setNeedsServerUrl: jest.fn(),
      };
    },
  };
});

jest.mock("../../sso/session", () => {
  return {
    completeSsoLoginFromUrl: (url: string) => {
      return mockCompleteSsoLoginFromUrl(url);
    },
  };
});

jest.mock("@react-navigation/native", () => {
  return {
    useNavigation: () => {
      return {
        navigate: mockNavigate,
        addListener: () => {
          return jest.fn();
        },
      };
    },
  };
});

jest.mock("../../storage/serverUrl", () => {
  return {
    DEFAULT_SERVER_URL: "https://oneuptime.com",
    getServerUrl: () => {
      return mockGetServerUrl();
    },
    isDefaultCloudServerUrl: (url: string) => {
      return (
        url.trim().replace(/\/+$/, "").toLowerCase() === "https://oneuptime.com"
      );
    },
    subscribeServerUrlChange: () => {
      return jest.fn();
    },
  };
});

jest.mock("../../api/sso", () => {
  return {
    fetchServerSignInMethods: (serverUrl?: string) => {
      return mockFetchServerSignInMethods(serverUrl);
    },
  };
});

jest.mock("../../sso/authSession", () => {
  return {
    openSsoAuthSession: (url: string) => {
      return mockOpenSsoAuthSession(url);
    },
  };
});

const mockSession: LoginResponse = {
  accessToken: "access",
  refreshToken: "refresh",
  refreshTokenExpiresAt: "2027-01-01",
  user: {
    _id: "user-1",
    email: "oncall@example.com",
    name: "On-Call Responder",
    isMasterAdmin: false,
  },
};

beforeEach(() => {
  jest.clearAllMocks();
  mockGetServerUrl.mockResolvedValue("https://oneuptime.com");
  mockFetchServerSignInMethods.mockResolvedValue({
    isGoogleSignInEnabled: true,
    isMicrosoftSignInEnabled: true,
  });
  mockOpenSsoAuthSession.mockResolvedValue({
    status: "callback",
    url: "oneuptime://sso-callback?code=abc&state=xyz",
  });
  mockCompleteSsoLoginFromUrl.mockResolvedValue({
    status: "signed-in",
    response: mockSession,
  });
});

test("Cloud default hides server card and shows subtle self-hosted switch link", async () => {
  await render(
    <ThemeProvider>
      <LoginScreen />
    </ThemeProvider>,
  );

  const changeServerLink: ReturnType<typeof screen.getByTestId> =
    await screen.findByTestId("self-hosted-change-server");
  expect(screen.queryByTestId("connected-server")).toBeNull();
  expect(screen.getByText(/Using self-hosted\?/i)).toBeTruthy();

  fireEvent.press(changeServerLink);
  expect(mockNavigate).toHaveBeenCalledWith("ServerUrl");
});

test("shows Google and Microsoft OAuth buttons when enabled by the server and completes sign-in", async () => {
  await render(
    <ThemeProvider>
      <LoginScreen />
    </ThemeProvider>,
  );

  const googleButton: ReturnType<typeof screen.getByTestId> =
    await screen.findByTestId("google-sign-in");
  const microsoftButton: ReturnType<typeof screen.getByTestId> =
    await screen.findByTestId("microsoft-sign-in");
  expect(googleButton).toBeTruthy();
  expect(microsoftButton).toBeTruthy();

  fireEvent.press(googleButton);

  await waitFor(() => {
    expect(mockOpenSsoAuthSession).toHaveBeenCalledWith(
      expect.stringContaining(
        "https://oneuptime.com/identity/google/sign-in?mobile=true",
      ),
    );
  });

  await waitFor(() => {
    expect(mockCompleteSsoLoginFromUrl).toHaveBeenCalledWith(
      "oneuptime://sso-callback?code=abc&state=xyz",
    );
    expect(mockSetIsAuthenticated).toHaveBeenCalledWith(true);
  });
});

test("hides Google and Microsoft OAuth buttons when the server does not enable them", async () => {
  mockFetchServerSignInMethods.mockResolvedValue({
    isGoogleSignInEnabled: false,
    isMicrosoftSignInEnabled: false,
  });

  await render(
    <ThemeProvider>
      <LoginScreen />
    </ThemeProvider>,
  );

  await screen.findByTestId("self-hosted-change-server");
  expect(screen.queryByTestId("google-sign-in")).toBeNull();
  expect(screen.queryByTestId("microsoft-sign-in")).toBeNull();
});

test("surfaces server error when OAuth callback fails", async () => {
  mockCompleteSsoLoginFromUrl.mockResolvedValue({
    status: "error",
    message: "Your workspace requires SAML SSO.",
  });

  await render(
    <ThemeProvider>
      <LoginScreen />
    </ThemeProvider>,
  );

  const microsoftButton: ReturnType<typeof screen.getByTestId> =
    await screen.findByTestId("microsoft-sign-in");
  fireEvent.press(microsoftButton);

  expect(
    await screen.findByText("Your workspace requires SAML SSO."),
  ).toBeTruthy();
});
