import { afterEach, describe, expect, test } from "@jest/globals";
import "@testing-library/jest-dom";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import * as React from "react";

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AppLink/AppLink",
  () => {
    return {
      __esModule: true,
      default: (props: {
        to: { toString: () => string };
        children: React.ReactNode;
        className?: string;
        dataTestId?: string;
      }): React.ReactElement => {
        return (
          <a
            href={props.to.toString()}
            className={props.className}
            data-testid={props.dataTestId}
          >
            {props.children}
          </a>
        );
      },
    };
  },
);

import GuidedSetupSummaryCard from "../../../../App/FeatureSet/Dashboard/src/Components/GuidedSetup/GuidedSetupSummaryCard";
import Route from "../../../Types/API/Route";

afterEach(() => {
  cleanup();
});

describe("GuidedSetupSummaryCard", () => {
  test("renders the emerald completion header, detail rows, next-step cards, actions, and Back to setup link", () => {
    render(
      <GuidedSetupSummaryCard
        title="acme.example is watched."
        titleDataTestId="guided-setup-summary-title"
        rows={[
          {
            key: "checked",
            label: "Checked",
            value: "Every 5 minutes from 2 locations.",
            dataTestId: "guided-setup-summary-checked",
          },
          {
            key: "who",
            label: "Who is told",
            value: "Primary on-call pages Ada.",
            dataTestId: "guided-setup-summary-who",
          },
        ]}
        extraSection={
          <div data-testid="summary-extra-section">Optional settings</div>
        }
        nextTitle="What next"
        nextLinks={[
          {
            key: "public-page",
            label: "Open the status page",
            href: "https://status.example.com/sp-1",
            dataTestId: "next-external",
          },
          {
            key: "open-monitor",
            label: "Open the monitor",
            to: new Route("/dashboard/p-1/monitors/m-1"),
            dataTestId: "next-internal",
          },
        ]}
        actions={
          <button type="button" data-testid="summary-start-over">
            Monitor another website
          </button>
        }
        backToSetupRoute={new Route("/dashboard/p-1/home")}
      />,
    );

    const heading: HTMLElement = screen.getByTestId(
      "guided-setup-summary-title",
    );
    expect(heading).toHaveTextContent("acme.example is watched.");
    expect(heading.parentElement?.className).toContain("bg-emerald-50/40");

    expect(
      screen.getByTestId("guided-setup-summary-checked"),
    ).toHaveTextContent("CheckedEvery 5 minutes from 2 locations.");
    expect(screen.getByTestId("guided-setup-summary-who")).toHaveTextContent(
      "Who is toldPrimary on-call pages Ada.",
    );
    expect(screen.getByTestId("summary-extra-section")).toBeInTheDocument();

    const externalLink: HTMLElement = screen.getByText("Open the status page");
    expect(externalLink.tagName).toBe("A");
    expect(externalLink).toHaveAttribute(
      "href",
      "https://status.example.com/sp-1",
    );
    expect(externalLink).toHaveAttribute("target", "_blank");
    expect(externalLink).toHaveAttribute("rel", "noopener noreferrer");

    const internalLink: HTMLElement = screen.getByText("Open the monitor");
    expect(internalLink.tagName).toBe("A");
    expect(internalLink).toHaveAttribute("href", "/dashboard/p-1/monitors/m-1");

    expect(screen.getByTestId("summary-start-over")).toBeInTheDocument();

    const backLink: HTMLElement = screen.getByTestId(
      "guided-setup-back-to-setup",
    );
    expect(backLink).toHaveAttribute("href", "/dashboard/p-1/home");
    expect(backLink).toHaveTextContent("Back to setup");
  });

  test("omits optional extra section, next-steps heading, and back link when not provided", () => {
    render(
      <GuidedSetupSummaryCard
        title="All set."
        rows={[
          {
            key: "only",
            label: "Status",
            value: "Ready",
          },
        ]}
        nextTitle="What next"
        nextLinks={[]}
        actions={<button type="button">Start over</button>}
      />,
    );

    expect(screen.queryByText("What next")).toBeNull();
    expect(screen.queryByTestId("guided-setup-back-to-setup")).toBeNull();
  });

  test("renders a warm dismissible completion celebration banner without altering the summary header (#11991)", () => {
    render(
      <GuidedSetupSummaryCard
        title="All set."
        titleDataTestId="guided-setup-summary-title"
        rows={[
          {
            key: "only",
            label: "Status",
            value: "Ready",
          },
        ]}
        nextTitle="What next"
        nextLinks={[]}
        actions={<button type="button">Start over</button>}
      />,
    );

    const celebration: HTMLElement = screen.getByTestId(
      "guided-setup-celebration",
    );
    expect(celebration).toBeInTheDocument();
    expect(celebration.className).toContain("ou-animate-panel-in");
    expect(celebration).toHaveTextContent("Setup complete");

    fireEvent.click(screen.getByTestId("guided-setup-celebration-dismiss"));
    expect(screen.queryByTestId("guided-setup-celebration")).toBeNull();
    expect(screen.getByTestId("guided-setup-summary-title")).toHaveTextContent(
      "All set.",
    );
  });
});
