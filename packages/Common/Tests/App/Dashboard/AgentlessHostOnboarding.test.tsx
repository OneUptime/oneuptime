import "@testing-library/jest-dom";
import {
  afterEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import AddHostModal from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/AddHostModal";
import {
  getProbeStatusLabel,
  getProbeStatusPillClassName,
} from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/HostProbeCollectionCard";
import HostCollectionStatus from "../../../Types/HostCollection/HostCollectionStatus";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import ObjectID from "../../../Types/ObjectID";

jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  return {
    __esModule: true,
    default: (props: { text: string }): React.ReactElement => {
      return React.createElement("div", {}, props.text);
    },
  };
});

describe("Agentless Host Onboarding UI (#13575)", () => {
  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("AddHostModal switches cleanly between Collector (default) and Agentless modes", async () => {
    jest
      .spyOn(ProjectUtil, "getCurrentProjectId")
      .mockReturnValue(new ObjectID("10000000-0000-4000-8000-000000000001"));
    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [],
      count: 0,
      skip: 0,
      limit: 100,
    });

    render(
      <MemoryRouter>
        <AddHostModal onClose={() => {}} />
      </MemoryRouter>,
    );

    const collectorTab: HTMLElement = screen.getByRole("tab", {
      name: /Install Collector/i,
    });
    const agentlessTab: HTMLElement = screen.getByRole("tab", {
      name: /Monitor Without an Agent/i,
    });

    expect(collectorTab).toHaveAttribute("aria-selected", "true");
    expect(agentlessTab).toHaveAttribute("aria-selected", "false");

    fireEvent.click(agentlessTab);

    expect(agentlessTab).toHaveAttribute("aria-selected", "true");
    expect(screen.getByTestId("add-agentless-host-form")).toBeInTheDocument();
    expect(screen.getByText("Linux / BSD (SSH)")).toBeInTheDocument();
    expect(screen.getByText("Windows (WinRM / WMI)")).toBeInTheDocument();
    expect(screen.getByText("SNMP (v2c / v3)")).toBeInTheDocument();
    expect(screen.getByText("Bare-Metal BMC (Redfish)")).toBeInTheDocument();

    // Switch to Bulk import (CSV / list) and preview pasted hosts.
    const bulkBtn: HTMLElement = screen.getByRole("button", {
      name: /Bulk import/i,
    });
    fireEvent.click(bulkBtn);
    expect(
      screen.getByTestId("bulk-add-agentless-hosts-form"),
    ).toBeInTheDocument();

    const textarea: HTMLElement = screen.getByTestId("bulk-hosts-textarea");
    fireEvent.change(textarea, {
      target: { value: "10.0.1.10\n10.0.1.11\n" },
    });
    expect(screen.getByTestId("bulk-hosts-preview")).toHaveTextContent(
      /Ready to import: 2 hosts/i,
    );
  });

  test("maps probe collection statuses to readable labels and Theme.css-safe pill classes", () => {
    expect(getProbeStatusLabel(HostCollectionStatus.Succeeded)).toBe(
      "Collecting",
    );
    expect(getProbeStatusLabel(HostCollectionStatus.AuthFailed)).toBe(
      "Paused (Auth failed)",
    );
    expect(getProbeStatusLabel(HostCollectionStatus.UntrustedIdentity)).toBe(
      "Paused (Untrusted identity)",
    );
    expect(
      getProbeStatusPillClassName(HostCollectionStatus.Succeeded),
    ).toContain("bg-green-50");
    expect(
      getProbeStatusPillClassName(HostCollectionStatus.AuthFailed),
    ).toContain("bg-red-50");
  });
});
