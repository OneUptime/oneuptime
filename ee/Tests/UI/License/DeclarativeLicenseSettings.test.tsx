import LicenseSettingsView from "../../../AdminDashboard/License/LicenseSettingsView";
import { LicenseSettingsCopy } from "../../../AdminDashboard/License/LicenseSettingsCopy";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/UI/Utils/API/API";
import "@testing-library/jest-dom";
import { cleanup, render, screen } from "@testing-library/react";
import React from "react";
import { afterEach, beforeEach, describe, expect, it, jest } from "@jest/globals";

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string): string => {
          return key;
        },
      };
    },
  };
});

jest.mock("Common/UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return true;
      },
      isLoggedIn: (): boolean => {
        return true;
      },
    },
  };
});

const INSTANCE_ID: string = "0b6d8f7e-1c2a-4e3b-9d4f-5a6b7c8d9e0f";

describe("LicenseSettingsView declarative GitOps & non-production UI", () => {
  beforeEach(() => {
    jest.clearAllMocks();
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  it("shows declarative file notice, non-production badge, and hides manual activation/replace buttons", async () => {
    const payload: JSONObject = {
      licenseValid: true,
      status: "valid",
      verification: "verified",
      activationMode: "offline",
      tokenSource: "file",
      environment: "non-production",
      companyName: "Sovereign Dev Cluster",
      expiresAt: "2027-06-01T00:00:00.000Z",
      userLimit: 50,
      currentUserCount: 4,
      instanceId: INSTANCE_ID,
      token: null,
      licenseKey: null,
    };

    jest
      .spyOn(API, "fetch")
      .mockResolvedValue(new HTTPResponse<JSONObject>(200, payload, {}) as never);

    render(<LicenseSettingsView />);

    expect(
      await screen.findByTestId("declarative-license-notice"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(LicenseSettingsCopy.managedDeclarativelyNotice),
    ).toBeInTheDocument();
    expect(
      screen.getByText(LicenseSettingsCopy.managedByFile),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("license-non-production-badge"),
    ).toHaveTextContent(LicenseSettingsCopy.nonProduction);
    expect(screen.getByTestId("license-instance-id")).toHaveTextContent(
      INSTANCE_ID,
    );
    expect(
      screen.queryByTestId("change-enterprise-license"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("refresh-enterprise-license"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByPlaceholderText(LicenseSettingsCopy.licenseKeyPlaceholder),
    ).not.toBeInTheDocument();
  });

  it("hides the activation form and preserves Instance ID even when an env-managed token is invalid", async () => {
    const payload: JSONObject = {
      licenseValid: false,
      status: "invalid",
      verification: "invalid",
      activationMode: "offline",
      tokenSource: "env",
      environment: null,
      instanceId: INSTANCE_ID,
      token: null,
      licenseKey: null,
      message: "This license token was issued for a different installation.",
    };

    jest
      .spyOn(API, "fetch")
      .mockResolvedValue(new HTTPResponse<JSONObject>(200, payload, {}) as never);

    render(<LicenseSettingsView />);

    expect(
      await screen.findByTestId("declarative-license-notice"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(LicenseSettingsCopy.managedByEnv),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("license-status-server-message"),
    ).toHaveTextContent(
      "This license token was issued for a different installation.",
    );
    expect(screen.getByTestId("license-instance-id")).toHaveTextContent(
      INSTANCE_ID,
    );
    expect(
      screen.queryByPlaceholderText(LicenseSettingsCopy.licenseKeyPlaceholder),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("license-non-production-badge"),
    ).not.toBeInTheDocument();
  });
});
