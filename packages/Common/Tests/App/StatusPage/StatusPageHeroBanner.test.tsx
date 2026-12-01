import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React from "react";
import Color from "../../../Types/Color";
import StatusHeroBanner, {
  StatusHeroBannerKind,
  getRelativeLuminance,
  getStatusBadgeInk,
} from "../../../../App/FeatureSet/StatusPage/src/Components/StatusHeroBanner/StatusHeroBanner";

afterEach(() => {
  cleanup();
});

describe("StatusHeroBanner contrast helpers", () => {
  test("computes relative luminance for 3-digit and 6-digit hex colors", () => {
    expect(getRelativeLuminance("#000000")).toBeCloseTo(0, 4);
    expect(getRelativeLuminance("#ffffff")).toBeCloseTo(1, 4);
    expect(getRelativeLuminance("#fff")).toBeCloseTo(1, 4);
    expect(getRelativeLuminance("not-a-color")).toBeNull();
  });

  test("picks dark ink for bright amber/yellow status badges and light ink for emerald/red/gray", () => {
    expect(getStatusBadgeInk("#f59e0b")).toBe("dark");
    expect(getStatusBadgeInk("#facc15")).toBe("dark");
    expect(getStatusBadgeInk("#fde047")).toBe("dark");
    expect(getStatusBadgeInk("#10b981")).toBe("light");
    expect(getStatusBadgeInk("#ef4444")).toBe("light");
    expect(getStatusBadgeInk("#6b7280")).toBe("light");
  });
});

describe("StatusHeroBanner component", () => {
  test("renders headline, operational kind, and tabular-nums uptime pill", () => {
    render(
      <StatusHeroBanner
        id="overview-alert"
        title="All Resources are Operational"
        uptimeLabel="99.988% uptime"
        color={new Color("#10b981")}
        kind={StatusHeroBannerKind.Operational}
      />,
    );

    const banner: HTMLElement = document.getElementById("overview-alert")!;
    expect(banner).toBeInTheDocument();
    expect(banner).toHaveAttribute("data-status-kind", "operational");
    expect(banner).toHaveAttribute("data-badge-ink", "light");
    expect(banner).toHaveTextContent("All Resources are Operational");

    const uptime: HTMLElement = screen.getByTestId("status-hero-uptime");
    expect(uptime).toHaveTextContent("99.988% uptime");
    expect(uptime).toHaveClass("tabular-nums");
  });

  test("uses dark badge ink on bright amber degraded status and omits uptime badge when absent", () => {
    render(
      <StatusHeroBanner
        id="overview-alert"
        title="Some Resources are Degraded"
        color={new Color("#f59e0b")}
        kind={StatusHeroBannerKind.Degraded}
      />,
    );

    const banner: HTMLElement = document.getElementById("overview-alert")!;
    expect(banner).toHaveAttribute("data-status-kind", "degraded");
    expect(banner).toHaveAttribute("data-badge-ink", "dark");
    expect(banner).toHaveTextContent("Some Resources are Degraded");
    expect(screen.queryByTestId("status-hero-uptime")).toBeNull();
  });

  test("supports custom dataTestId for not-monitored state", () => {
    render(
      <StatusHeroBanner
        id="overview-alert"
        dataTestId="overview-not-monitored-alert"
        title="No resources are monitored"
        color={new Color("#6b7280")}
        kind={StatusHeroBannerKind.NotMonitored}
      />,
    );

    const banner: HTMLElement = screen.getByTestId(
      "overview-not-monitored-alert",
    );
    expect(banner).toHaveAttribute("id", "overview-alert");
    expect(banner).toHaveAttribute("data-status-kind", "not-monitored");
    expect(banner).toHaveTextContent("No resources are monitored");
  });

  test("renders contextual subtitle, uptime caption, and outage callout badge cleanly", () => {
    const { rerender } = render(
      <StatusHeroBanner
        id="overview-alert"
        title="All Resources are Operational"
        subtitle="All 10 services operating normally"
        uptimeLabel="99.988% uptime"
        uptimeCaption="Last 90 days"
        color={new Color("#10b981")}
        kind={StatusHeroBannerKind.Operational}
      />,
    );

    expect(screen.getByTestId("status-hero-subtitle")).toHaveTextContent(
      "All 10 services operating normally",
    );
    expect(screen.getByText("Last 90 days")).toBeInTheDocument();
    expect(screen.queryByTestId("status-hero-badge")).toBeNull();

    rerender(
      <StatusHeroBanner
        id="overview-alert"
        title="Some Resources are Degraded"
        subtitle="2 of 10 services impacted"
        badgeText="1 active incident"
        color={new Color("#f59e0b")}
        kind={StatusHeroBannerKind.Degraded}
      />,
    );

    expect(screen.getByTestId("status-hero-subtitle")).toHaveTextContent(
      "2 of 10 services impacted",
    );
    expect(screen.getByTestId("status-hero-badge")).toHaveTextContent(
      "1 active incident",
    );
    expect(screen.queryByTestId("status-hero-uptime")).toBeNull();
  });
});
