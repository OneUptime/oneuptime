import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React from "react";
import ProjectPickerMenuItem from "../../../UI/Components/Header/ProjectPicker/ProjectPickerMenuItem";
import BlockedProject from "../../../UI/Utils/BlockedProject";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import Project from "../../../Models/DatabaseModels/Project";
import IconProp from "../../../Types/Icon/IconProp";
import ObjectID from "../../../Types/ObjectID";
import { getProjectBeforeSsoSignIn } from "../../../Utils/Project/ProjectBeforeSsoSignIn";
import { getJestSpyOn } from "../../Spy";

/*
 * THE DASHBOARD'S PROJECT PICKER, BEFORE AN SSO SIGN-IN A PROJECT REQUIRES
 * (#11653).
 *
 * The project list (ProjectAPI's list-user-projects) tells a session that
 * has not signed in with the SSO a project requires only what the picker
 * draws of it: its id, its name, and whether a master admin blocked it.
 * The picker still lists it by name, marks it when blocked, and switches to
 * it - and the first request in it is refused with the SSO error, which
 * sends the person to the project's SSO page.
 */

const AWAITING_ID: string = "6d000000-0000-4000-8000-0000000000a1";
const OPEN_ID: string = "6d000000-0000-4000-8000-0000000000a2";

// The project as the server read it, before the list trims it.
const asRead: (id: string, name: string, isBlocked: boolean) => Project = (
  id: string,
  name: string,
  isBlocked: boolean,
): Project => {
  const project: Project = new Project();
  project._id = id;
  project.name = name;
  project.isBlocked = isBlocked;
  project.paymentProviderPlanId = "plan_scale_monthly";
  project.trialEndsAt = new Date("2026-12-24T00:00:00.000Z");
  project.enableAi = true;
  project.createdByUserId = new ObjectID(
    "6d000000-0000-4000-8000-0000000000ff",
  );
  return project;
};

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.localStorage.clear();
});

describe("a project the list names alone, before its SSO sign-in", () => {
  test("is listed by its name", () => {
    render(
      <ProjectPickerMenuItem
        id="project-picker-awaiting-sso"
        icon={IconProp.Folder}
        project={getProjectBeforeSsoSignIn(
          asRead(AWAITING_ID, "Payments", false),
        )}
        onProjectSelected={() => {}}
      />,
    );

    expect(screen.getByText("Payments")).toBeInTheDocument();
    expect(screen.queryByTestId("project-picker-blocked")).toBeNull();
  });

  test("is marked when a master admin blocked it, as before", () => {
    render(
      <ProjectPickerMenuItem
        id="project-picker-awaiting-sso-blocked"
        icon={IconProp.Folder}
        project={getProjectBeforeSsoSignIn(
          asRead(AWAITING_ID, "Payments", true),
        )}
        onProjectSelected={() => {}}
      />,
    );

    expect(screen.getByTestId("project-picker-blocked")).toHaveTextContent(
      "Blocked",
    );
  });

  test("is switched to when picked, by its id", () => {
    const picked: Array<Project> = [];
    const navigate: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      Navigation,
      "navigate",
    ).mockImplementation((): void => {
      return undefined;
    });

    render(
      <ProjectPickerMenuItem
        id="project-picker-awaiting-sso-pick"
        icon={IconProp.Folder}
        project={getProjectBeforeSsoSignIn(
          asRead(AWAITING_ID, "Payments", false),
        )}
        onProjectSelected={(project: Project) => {
          picked.push(project);
        }}
      />,
    );

    fireEvent.click(screen.getByText("Payments"));

    expect(picked).toHaveLength(1);
    expect(picked[0]!._id).toBe(AWAITING_ID);
    expect(String(navigate.mock.calls[0]![0])).toBe(
      `/dashboard/${AWAITING_ID}`,
    );
  });

  test("is opened when the person was last in it: the list loads, and the Dashboard selects it by its id", () => {
    ProjectUtil.setLastAccessedProjectId(AWAITING_ID);

    const projects: Array<Project> = [
      asRead(OPEN_ID, "Search", false),
      getProjectBeforeSsoSignIn(asRead(AWAITING_ID, "Payments", false)),
    ];

    expect(
      ProjectUtil.getProjectToSelectOnProjectsLoaded({
        projects,
        selectedProject: null,
      })?._id,
    ).toBe(AWAITING_ID);
  });

  test("its blocked state comes from the list, as for any project", () => {
    const blocked: Project = getProjectBeforeSsoSignIn(
      asRead(AWAITING_ID, "Payments", true),
    );

    expect(
      BlockedProject.isSelectedProjectBlocked({
        selectedProject: blocked,
        projects: [blocked],
        blockedProjectIds: [],
      }),
    ).toBe(true);

    const open: Project = getProjectBeforeSsoSignIn(
      asRead(AWAITING_ID, "Payments", false),
    );

    expect(
      BlockedProject.isSelectedProjectBlocked({
        selectedProject: open,
        projects: [open],
        blockedProjectIds: [],
      }),
    ).toBe(false);
  });

  test("carries nothing else the browser could keep: no plan, trial, AI switch or creator", () => {
    const listed: Project = getProjectBeforeSsoSignIn(
      asRead(AWAITING_ID, "Payments", false),
    );

    expect(listed.paymentProviderPlanId).toBeUndefined();
    expect(listed.trialEndsAt).toBeUndefined();
    expect(listed.enableAi).toBeUndefined();
    expect(listed.createdByUserId).toBeUndefined();
  });
});
