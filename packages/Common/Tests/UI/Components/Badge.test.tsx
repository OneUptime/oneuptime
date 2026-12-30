import Badge, { BadgeType } from "../../../UI/Components/Badge/Badge";
import "@testing-library/jest-dom";
import { render, screen } from "@testing-library/react";
import React from "react";
import { describe, expect, test } from "@jest/globals";

describe("Badge", () => {
  test("it should render all props", () => {
    render(<Badge id="badge" badgeCount={2} badgeType={BadgeType.SUCCESS} />);
    const badge: HTMLElement = screen.getByTestId("badge");
    expect(badge).toBeInTheDocument();
  });
  test("it should show badge when badgetype is equal to success", () => {
    render(<Badge id="badge" badgeCount={1} badgeType={BadgeType.SUCCESS} />);
    const badge: HTMLElement = screen.getByTestId("badge");
    expect(badge).toBeInTheDocument();
    const testId: HTMLElement = screen.getByText(1);
    expect(testId).toHaveAttribute("data-tone", "success");
  });
  test("it should show success when badgetype is equal to success", () => {
    render(<Badge badgeCount={1} badgeType={BadgeType.SUCCESS} />);
    const testId: HTMLElement = screen.getByText(1);
    expect(testId).toHaveAttribute("data-tone", "success");
  });
  test("it should show danger when badgetype is equal to danger", () => {
    render(<Badge badgeCount={1} badgeType={BadgeType.DANGER} />);
    const testId: HTMLElement = screen.getByText(1);
    expect(testId).toHaveAttribute("data-tone", "danger");
  });
  test("it should show warning when badgetype is equal to warning", () => {
    render(<Badge badgeCount={1} badgeType={BadgeType.WARNING} />);
    const testId: HTMLElement = screen.getByText(1);
    expect(testId).toHaveAttribute("data-tone", "warning");
  });
  test("it should show danger when badgetype is equal to danger", () => {
    render(<Badge badgeCount={1} badgeType={BadgeType.DANGER} />);
    const testId: HTMLElement = screen.getByText(1);
    expect(testId).toHaveAttribute("data-tone", "danger");
  });
  test("it should badgeCount when badgetype is equal to success", () => {
    render(<Badge badgeCount={2} badgeType={BadgeType.SUCCESS} />);
    const testId: HTMLElement = screen.getByText(2);
    expect(testId).toHaveTextContent("2");
  });
  test("it should badgeCount when badgetype is equal to danger", () => {
    render(<Badge badgeCount={2} badgeType={BadgeType.DANGER} />);
    const testId: HTMLElement = screen.getByText(2);
    expect(testId).toHaveTextContent("2");
  });
  test("it should badgeCount when badgetype is equal to warning", () => {
    render(<Badge badgeCount={2} badgeType={BadgeType.WARNING} />);
    const testId: HTMLElement = screen.getByText(2);
    expect(testId).toHaveTextContent("2");
  });

  /*
   * The digits were drawn for the eye only, and most entries of a menu gave
   * no words for them: a screen reader said "Active Alerts" beside a red 517
   * (#22018).
   */
  test("a screen reader reads the count as it stands", () => {
    render(<Badge id="badge" badgeCount={517} badgeType={BadgeType.DANGER} />);

    expect(screen.getByTestId("badge")).not.toHaveAttribute("aria-hidden");
    expect(screen.getByTestId("badge")).toHaveTextContent("517");
  });

  test("a count with words of its own is said in them, not in its digits", () => {
    render(
      <Badge
        id="badge"
        badgeCount={23}
        badgeType={BadgeType.WARNING}
        label="23 need attention"
      />,
    );

    expect(screen.getByTestId("badge")).toHaveAttribute("aria-hidden", "true");
    expect(screen.getByText("23 need attention")).toHaveClass("sr-only");
  });

  test("a count of nothing says nothing, whatever words it was given", () => {
    render(<Badge badgeCount={0} label="0 need attention" />);

    expect(screen.queryByText("0 need attention")).not.toBeInTheDocument();
  });

  test("should not show a badge when the count is 0", () => {
    render(<Badge badgeCount={0} badgeType={BadgeType.WARNING} />);
    expect(screen.queryByRole("badge")).toBeFalsy();
  });
});
