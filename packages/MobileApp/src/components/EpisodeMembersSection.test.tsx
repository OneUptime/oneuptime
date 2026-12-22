import React from "react";
import { fireEvent, render, screen } from "@testing-library/react-native";
import { describe, expect, jest, test } from "@jest/globals";
import EpisodeMembersSection from "./EpisodeMembersSection";
import type { EpisodeMemberSummary } from "../api/incidentCommander";

const MEMBERS: EpisodeMemberSummary[] = [
  {
    _id: "mem-1",
    recordId: "inc-1",
    title: "Checkout API returning 502",
    number: "INC-42",
    stateName: "Acknowledged",
    stateColor: { r: 245, g: 158, b: 11 },
    severityName: "Critical",
    severityColor: { r: 239, g: 68, b: 68 },
  },
  {
    _id: "mem-2",
    recordId: "inc-2",
    title: "Payment webhook timeouts",
    number: "INC-43",
    stateName: "Created",
    stateColor: { r: 239, g: 68, b: 68 },
  },
];

describe("EpisodeMembersSection", () => {
  test("returns null when there are no member records", async () => {
    await render(
      <EpisodeMembersSection
        title="Member Incidents"
        members={[]}
        onPressMember={jest.fn()}
      />,
    );
    expect(screen.queryByTestId("episode-members-section")).toBeNull();
  });

  test("renders each member record with metadata and fires onPressMember on tap", async () => {
    const onPressMember: jest.Mock = jest.fn();
    await render(
      <EpisodeMembersSection
        title="Member Incidents"
        members={MEMBERS}
        onPressMember={onPressMember}
      />,
    );

    expect(screen.getByText("Member Incidents")).toBeTruthy();
    expect(screen.getByText("Checkout API returning 502")).toBeTruthy();
    expect(screen.getByText("INC-42")).toBeTruthy();
    expect(screen.getByText("Critical")).toBeTruthy();
    expect(screen.getByText("Payment webhook timeouts")).toBeTruthy();

    await fireEvent.press(screen.getByTestId("episode-member-inc-1"));
    expect(onPressMember).toHaveBeenCalledWith("inc-1");
  });
});
