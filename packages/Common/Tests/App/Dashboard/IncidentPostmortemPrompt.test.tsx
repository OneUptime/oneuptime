import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import React from "react";
import { I18nextProvider } from "react-i18next";
import IncidentPostmortemPromptCard from "../../../../App/FeatureSet/Dashboard/src/Components/Incident/IncidentPostmortemPromptCard";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import Color from "../../../Types/Color";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";

let instance: i18n;

const INCIDENT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

beforeAll(async () => {
  instance = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: {} } },
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/incidents/${INCIDENT_ID.toString()}`);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("IncidentPostmortemPromptCard", () => {
  test("prompts to write a postmortem when none exists yet and navigates to the postmortem page", () => {
    const navigateSpy: SpyInstance<typeof Navigation.navigate> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((): void => {});

    render(
      <I18nextProvider i18n={instance}>
        <IncidentPostmortemPromptCard
          incidentId={INCIDENT_ID}
          hasPostmortemNote={false}
        />
      </I18nextProvider>,
    );

    expect(
      screen.getByTestId("incident-postmortem-prompt"),
    ).toBeInTheDocument();
    expect(screen.getByText("Write a postmortem")).toBeInTheDocument();

    const button: HTMLElement = screen.getByRole("button", {
      name: "Write Postmortem",
    });

    fireEvent.click(button);

    expect(navigateSpy).toHaveBeenCalledTimes(1);
    expect(navigateSpy.mock.calls[0]![0].toString()).toBe(
      `/dashboard/${PROJECT_ID}/incidents/${INCIDENT_ID.toString()}/postmortem`,
    );
  });

  test("mentions automatic draft waiting for a call transcript when applicable", () => {
    render(
      <I18nextProvider i18n={instance}>
        <IncidentPostmortemPromptCard
          incidentId={INCIDENT_ID}
          hasPostmortemNote={false}
          isDraftWaitingForCallTranscript={true}
        />
      </I18nextProvider>,
    );

    expect(
      screen.getByText(
        "This incident is resolved. An automatic postmortem draft is waiting for the call transcript, or you can open the postmortem now.",
      ),
    ).toBeInTheDocument();
  });

  test("shows Open Postmortem and status pill when a postmortem note already exists", () => {
    const navigateSpy: SpyInstance<typeof Navigation.navigate> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((): void => {});

    render(
      <I18nextProvider i18n={instance}>
        <IncidentPostmortemPromptCard
          incidentId={INCIDENT_ID}
          hasPostmortemNote={true}
          postmortemStatusName="Draft"
          postmortemStatusColor={new Color("#6366f1")}
        />
      </I18nextProvider>,
    );

    expect(screen.getByText("Postmortem")).toBeInTheDocument();
    expect(
      screen.getByTestId("incident-postmortem-prompt-status"),
    ).toHaveTextContent("Draft");

    fireEvent.click(screen.getByRole("button", { name: "Open Postmortem" }));

    expect(navigateSpy).toHaveBeenCalledTimes(1);
    expect(navigateSpy.mock.calls[0]![0].toString()).toBe(
      `/dashboard/${PROJECT_ID}/incidents/${INCIDENT_ID.toString()}/postmortem`,
    );
  });
});
