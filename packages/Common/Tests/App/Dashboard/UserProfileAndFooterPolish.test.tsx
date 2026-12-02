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
  within,
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import Route from "../../../Types/API/Route";
import Email from "../../../Types/Email";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import DashboardFooter from "../../../../App/FeatureSet/Dashboard/src/Components/Footer/Footer";
import DashboardUserProfile from "../../../../App/FeatureSet/Dashboard/src/Components/Header/UserProfile";
import { ICON_DROPDOWN_ROW_SEPARATED_CLASS_NAME } from "../../../UI/Components/Header/IconDropdown/IconDropdownRow";

const isMasterAdminMock: MockFunction = getJestMockFunction();
const getNameMock: MockFunction = getJestMockFunction();
const getEmailMock: MockFunction = getJestMockFunction();
const changeLanguageMock: MockFunction = getJestMockFunction();
const loadLanguagesMock: MockFunction = getJestMockFunction();
const saveUserLanguageMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    initReactI18next: {
      type: "3rdParty",
      init: (): void => {},
    },
    useTranslation: () => {
      return {
        t: (key: string, defaultValue?: string): string => {
          const map: Record<string, string> = {
            "userProfile.label": "User Profile",
            "userProfile.profile": "User Profile",
            "userProfile.userSettings": "My Notifications & On-Call",
            "userProfile.adminDashboard": "Admin Dashboard",
            "userProfile.signOut": "Sign Out",
            "language.label": "Language",
            "language.switchLanguage": "Switch language",
            "footer.helpSupport": "Help & Support",
            "footer.legal": "Legal",
            "footer.version": "Version",
            "footer.copyright": "OneUptime",
          };
          return map[key] ?? defaultValue ?? key;
        },
        i18n: {
          language: "en",
          resolvedLanguage: "en",
          on: (): void => {},
          off: (): void => {},
          loadLanguages: (...args: Array<unknown>) => {
            return loadLanguagesMock(...args);
          },
          changeLanguage: (...args: Array<unknown>) => {
            return changeLanguageMock(...args);
          },
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      getProfilePicId: () => {
        return null;
      },
      getUserId: () => {
        return new ObjectID("b7000000-0000-4000-8000-000000000001");
      },
      getProfilePictureRoute: () => {
        return new Route("/api/user/profile-picture/1");
      },
      getName: () => {
        return getNameMock();
      },
      getEmail: () => {
        return getEmailMock();
      },
      isMasterAdmin: () => {
        return isMasterAdminMock();
      },
    },
  };
});

jest.mock("../../../UI/Utils/UserLanguage", () => {
  return {
    __esModule: true,
    default: {
      saveSignedInUserLanguage: (...args: Array<unknown>) => {
        return saveUserLanguageMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new ObjectID("b7000000-0000-4000-8000-000000000002");
      },
    },
  };
});

beforeEach(() => {
  isMasterAdminMock.mockReturnValue(false);
  getNameMock.mockReturnValue(new Name("Jane Doe"));
  getEmailMock.mockReturnValue(new Email("jane@acme.example"));
  loadLanguagesMock.mockReset();
  loadLanguagesMock.mockResolvedValue(undefined as never);
  changeLanguageMock.mockReset();
  changeLanguageMock.mockResolvedValue(undefined as never);
  saveUserLanguageMock.mockReset();
  saveUserLanguageMock.mockResolvedValue(undefined as never);
});

afterEach(() => {
  cleanup();
});

describe("UserProfile identity header, inline language switcher and Sign Out divider (#11990)", () => {
  test("renders compact identity header with name, email, Master Admin pill when applicable, and hairline divider above Sign Out", () => {
    isMasterAdminMock.mockReturnValue(true);

    render(<DashboardUserProfile onClickUserProfile={() => {}} />);

    fireEvent.click(screen.getByRole("button", { name: "User Profile" }));

    const header: HTMLElement = screen.getByTestId(
      "user-profile-identity-header",
    );
    expect(header).toHaveTextContent("Jane Doe");
    expect(header).toHaveTextContent("jane@acme.example");
    expect(
      within(header).getByTestId("user-profile-master-admin-pill"),
    ).toHaveTextContent("Master Admin");
    expect(header.querySelector("img")).toHaveAttribute("alt", "");

    // Sign Out sits inside a separated IconDropdownRow hairline divider
    const signOut: HTMLElement = screen.getByRole("menuitem", {
      name: "Sign Out",
    });
    expect(signOut.parentElement?.className).toBe(
      ICON_DROPDOWN_ROW_SEPARATED_CLASS_NAME,
    );
  });

  test("omits Master Admin pill for standard users", () => {
    isMasterAdminMock.mockReturnValue(false);

    render(<DashboardUserProfile onClickUserProfile={() => {}} />);
    fireEvent.click(screen.getByRole("button", { name: "User Profile" }));

    expect(
      screen.getByTestId("user-profile-identity-header"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("user-profile-master-admin-pill")).toBeNull();
  });

  test("expands inline Language switcher beneath Theme and switches language + persists preference", async () => {
    render(<DashboardUserProfile onClickUserProfile={() => {}} />);

    fireEvent.click(screen.getByRole("button", { name: "User Profile" }));

    const toggle: HTMLElement = screen.getByTestId(
      "user-profile-language-toggle",
    );
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).toHaveTextContent("Language");
    expect(toggle).toHaveTextContent("English");

    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");

    const list: HTMLElement = screen.getByTestId("user-profile-language-list");
    expect(
      within(list).getByTestId("user-profile-language-option-en"),
    ).toHaveAttribute("aria-checked", "true");

    await act(async () => {
      fireEvent.click(
        within(list).getByTestId("user-profile-language-option-fr"),
      );
      await Promise.resolve();
    });

    expect(changeLanguageMock).toHaveBeenCalledWith("fr");
    expect(saveUserLanguageMock).toHaveBeenCalledWith("fr");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).toHaveTextContent("Français");
  });
});

describe("Dashboard Footer hover polish (#11990)", () => {
  test("Footer links use hover:text-gray-900 transition-colors instead of dead hover:text-gray-500", () => {
    render(<DashboardFooter />);

    for (const label of ["Help & Support", "Legal", "Version"]) {
      const linkText: HTMLElement = screen.getByText(label);
      expect(linkText.className).toContain("hover:text-gray-900");
      expect(linkText.className).toContain("transition-colors");
      expect(linkText.className).not.toContain("hover:text-gray-500");
    }
  });
});
