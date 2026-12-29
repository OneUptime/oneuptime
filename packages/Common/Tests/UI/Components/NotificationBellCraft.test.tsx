import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React from "react";
import IconProp from "../../../Types/Icon/IconProp";
import { HeaderAlertType } from "../../../UI/Components/HeaderAlert/HeaderAlert";
import NotificationBell from "../../../UI/Components/HeaderAlert/NotificationBell/NotificationBell";
import {
  NotificationBellSection,
  NotificationItem,
} from "../../../UI/Components/HeaderAlert/NotificationBell/NotificationItem";

afterEach(() => {
  cleanup();
});

function makeItem(
  id: string,
  alertType: HeaderAlertType,
  section: NotificationBellSection,
): NotificationItem {
  return {
    id: id,
    icon: IconProp.Alert,
    title: `${id} item`,
    count: 1,
    alertType: alertType,
    section: section,
  };
}

const INCIDENTS: NotificationItem = makeItem(
  "incidents",
  HeaderAlertType.ERROR,
  NotificationBellSection.WaitingForYou,
);

describe("NotificationBell popover craft (#11990)", () => {
  test("badge uses RTL-safe -end-1 positioning instead of physical -right-1", () => {
    render(<NotificationBell items={[INCIDENTS]} onItemClick={() => {}} />);

    const badge: HTMLElement = screen.getByText("1");
    expect(badge.className).toContain("-end-1");
    expect(badge.className).not.toContain("-right-1");
  });

  test("calming empty state with icon and subtitle renders when there are no notifications", () => {
    render(<NotificationBell items={[]} onItemClick={() => {}} />);

    fireEvent.click(screen.getByRole("button", { name: "View notifications" }));

    const empty: HTMLElement = screen.getByTestId("notification-bell-empty");
    expect(empty).toHaveTextContent("You're all caught up");
    expect(empty).toHaveTextContent(
      "No incident or alert is waiting to be acknowledged.",
    );
    expect(empty.querySelector("svg")).not.toBeNull();
  });

  test("sticky Notification settings footer link renders when callback is provided and closes popover on click", () => {
    const onSettingsClick: Mock = jest.fn();

    render(
      <NotificationBell
        items={[]}
        onItemClick={() => {}}
        onNotificationSettingsClick={onSettingsClick}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "View notifications" }));

    const settingsBtn: HTMLElement = screen.getByTestId(
      "notification-bell-settings",
    );
    expect(settingsBtn).toHaveTextContent("Notification settings");

    fireEvent.click(settingsBtn);
    expect(onSettingsClick).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("notification-bell-dropdown")).toBeNull();
  });

  test("actionable non-dismissible items render a subtle trailing chevron", () => {
    render(<NotificationBell items={[INCIDENTS]} onItemClick={() => {}} />);

    fireEvent.click(screen.getByRole("button", { name: "View notifications" }));

    const row: HTMLElement = screen.getByTestId(
      "notification-bell-item-incidents",
    );
    // Primary icon + trailing chevron SVG
    expect(row.querySelectorAll("svg").length).toBeGreaterThanOrEqual(2);
  });

  test("roving ArrowDown, ArrowUp, Home and End keys navigate notification items and settings footer", () => {
    const onSettingsClick: Mock = jest.fn();

    render(
      <NotificationBell
        items={[
          INCIDENTS,
          makeItem(
            "exceptions",
            HeaderAlertType.WARNING,
            NotificationBellSection.InThisProject,
          ),
          makeItem(
            "invitations",
            HeaderAlertType.INFO,
            NotificationBellSection.Information,
          ),
        ]}
        onItemClick={() => {}}
        onNotificationSettingsClick={onSettingsClick}
      />,
    );

    const bell: HTMLElement = screen.getByRole("button", {
      name: "View notifications",
    });

    // ArrowDown on bell button opens dropdown and focuses the first item
    fireEvent.keyDown(bell, { key: "ArrowDown" });
    const first: HTMLElement = screen.getByTestId(
      "notification-bell-item-incidents",
    );
    const second: HTMLElement = screen.getByTestId(
      "notification-bell-item-exceptions",
    );
    const third: HTMLElement = screen.getByTestId(
      "notification-bell-item-invitations",
    );
    const settings: HTMLElement = screen.getByTestId(
      "notification-bell-settings",
    );

    expect(first).toHaveFocus();

    fireEvent.keyDown(first, { key: "ArrowDown" });
    expect(second).toHaveFocus();

    fireEvent.keyDown(second, { key: "End" });
    expect(settings).toHaveFocus();

    // Wraps from last back to first
    fireEvent.keyDown(settings, { key: "ArrowDown" });
    expect(first).toHaveFocus();

    // Wraps backward from first to last
    fireEvent.keyDown(first, { key: "ArrowUp" });
    expect(settings).toHaveFocus();

    fireEvent.keyDown(settings, { key: "ArrowUp" });
    expect(third).toHaveFocus();

    fireEvent.keyDown(third, { key: "Home" });
    expect(first).toHaveFocus();
  });
});
