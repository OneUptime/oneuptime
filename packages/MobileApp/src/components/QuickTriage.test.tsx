import React from "react";
import { fireEvent, render, screen } from "@testing-library/react-native";
import IncidentCard from "./IncidentCard";
import AlertCard from "./AlertCard";
import { makeAlert, makeIncident } from "../__tests__/testSupport";

describe("Quick triage acknowledge buttons on cards", () => {
  test("IncidentCard triggers onQuickAcknowledge without opening detail", async () => {
    const onPress: jest.Mock = jest.fn();
    const onQuickAcknowledge: jest.Mock = jest.fn();

    await render(
      <IncidentCard
        incident={makeIncident({ _id: "inc-42", title: "API latency spike" })}
        onPress={onPress}
        onQuickAcknowledge={onQuickAcknowledge}
      />,
    );

    await fireEvent.press(
      screen.getByTestId("quick-acknowledge-incident-inc-42"),
    );
    expect(onQuickAcknowledge).toHaveBeenCalledTimes(1);
    expect(onPress).not.toHaveBeenCalled();
  });

  test("AlertCard triggers onQuickAcknowledge without opening detail", async () => {
    const onPress: jest.Mock = jest.fn();
    const onQuickAcknowledge: jest.Mock = jest.fn();

    await render(
      <AlertCard
        alert={makeAlert({ _id: "alert-77", title: "Disk 95% full" })}
        onPress={onPress}
        onQuickAcknowledge={onQuickAcknowledge}
      />,
    );

    await fireEvent.press(
      screen.getByTestId("quick-acknowledge-alert-alert-77"),
    );
    expect(onQuickAcknowledge).toHaveBeenCalledTimes(1);
    expect(onPress).not.toHaveBeenCalled();
  });
});
