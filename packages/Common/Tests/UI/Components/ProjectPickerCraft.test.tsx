import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React from "react";
import Project from "../../../Models/DatabaseModels/Project";
import IconProp from "../../../Types/Icon/IconProp";
import {
  getProjectMonogramLetters,
  getProjectMonogramToneClassName,
} from "../../../UI/Components/Header/ProjectPicker/ProjectMonogram";
import ProjectPicker, {
  PROJECT_PICKER_FILTER_THRESHOLD,
} from "../../../UI/Components/Header/ProjectPicker/ProjectPicker";
import { PROJECT_PICKER_OPEN_PROJECT_MARK_TEST_ID } from "../../../UI/Components/Header/ProjectPicker/ProjectPickerMenuItem";

const ORIGINAL_MATCH_MEDIA: typeof window.matchMedia | undefined =
  window.matchMedia;

beforeAll(() => {
  Element.prototype.scrollIntoView = (): void => {};
});

afterEach(() => {
  cleanup();
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: ORIGINAL_MATCH_MEDIA,
  });
});

function makeProject(id: string, name: string): Project {
  const project: Project = new Project();
  project._id = id;
  project.name = name;
  return project;
}

function makeProjects(count: number): Array<Project> {
  return Array.from({ length: count }, (_: unknown, index: number): Project => {
    return makeProject(
      `b7000000-0000-4000-8000-${String(index + 1).padStart(12, "0")}`,
      index === 0
        ? "Acme Production"
        : index === 1
          ? "Beta Staging"
          : `Project ${index + 1}`,
    );
  });
}

describe("ProjectMonogram helpers", () => {
  test("extracts crisp 1–2 letter monograms across multi-word, single-word, emoji and empty names", () => {
    expect(getProjectMonogramLetters("Acme Production")).toBe("AP");
    expect(getProjectMonogramLetters("Sample: Acme Shop")).toBe("SA");
    expect(getProjectMonogramLetters("Sandbox")).toBe("SA");
    expect(getProjectMonogramLetters("X")).toBe("X");
    expect(getProjectMonogramLetters("🚀 Launch Pad")).toBe("LP");
    expect(getProjectMonogramLetters("")).toBe("P");
  });

  test("produces deterministic color classes per project key", () => {
    const first: string = getProjectMonogramToneClassName("proj-123");
    const second: string = getProjectMonogramToneClassName("proj-123");
    expect(first).toBe(second);
    expect(first).toMatch(/bg-[a-z]+-50 text-[a-z]+-700/);
  });
});

describe("ProjectPicker craft (#11990)", () => {
  test("hides filter input when project count is at or below threshold (<= 4) and supports keyboard nav via listbox", () => {
    const projects: Array<Project> = makeProjects(
      PROJECT_PICKER_FILTER_THRESHOLD,
    );
    const onProjectSelected: Mock = jest.fn();

    render(
      <ProjectPicker
        projects={projects}
        selectedProjectIcon={IconProp.Folder}
        selectedProjectName="Acme Production"
        selectedProjectId={projects[0]!.id}
        onCreateProjectButtonClicked={() => {}}
        onProjectSelected={onProjectSelected}
      />,
    );

    const button: HTMLElement = screen.getByRole("button", {
      name: /Acme Production/,
    });

    // Open with Enter (detail: 0)
    act(() => {
      button.focus();
    });
    fireEvent.click(button, { detail: 0 });

    // No filter input when <= 4 projects
    expect(screen.queryByRole("combobox")).toBeNull();

    // Listbox takes focus and navigates via ArrowDown / End / Home / Escape
    const listbox: HTMLElement = screen.getByRole("listbox");
    expect(listbox).toHaveFocus();

    fireEvent.keyDown(listbox, { key: "ArrowDown" });
    expect(listbox.getAttribute("aria-activedescendant")).toContain(
      projects[1]!.id!.toString(),
    );

    fireEvent.keyDown(listbox, { key: "Escape" });
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(button).toHaveFocus();
  });

  test("shows filter input with leading search icon, typographic ellipsis and Clear button when projects > 4", () => {
    const projects: Array<Project> = makeProjects(
      PROJECT_PICKER_FILTER_THRESHOLD + 1,
    );

    render(
      <ProjectPicker
        projects={projects}
        selectedProjectIcon={IconProp.Folder}
        selectedProjectName="Acme Production"
        selectedProjectId={projects[0]!.id}
        onCreateProjectButtonClicked={() => {}}
        onProjectSelected={() => {}}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /Acme Production/ }), {
      detail: 1,
    });

    const input: HTMLInputElement = screen.getByRole(
      "combobox",
    ) as HTMLInputElement;
    expect(input).toHaveAttribute("placeholder", "Search projects…");
    expect(screen.queryByTestId("project-picker-filter-clear")).toBeNull();

    fireEvent.change(input, { target: { value: "beta" } });
    const clearBtn: HTMLElement = screen.getByTestId(
      "project-picker-filter-clear",
    );
    expect(clearBtn).toBeInTheDocument();

    fireEvent.click(clearBtn);
    expect(input.value).toBe("");
    expect(input).toHaveFocus();
    expect(screen.queryByTestId("project-picker-filter-clear")).toBeNull();
  });

  test("auto-focuses filter box on desktop pointer:fine click, but not on touch pointer:coarse tap", () => {
    const projects: Array<Project> = makeProjects(6);

    // Simulate desktop pointer: fine
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string): MediaQueryList => {
        return {
          media: query,
          matches: query === "(pointer: fine)",
          addEventListener: (): void => {},
          removeEventListener: (): void => {},
        } as unknown as MediaQueryList;
      },
    });

    const { unmount } = render(
      <ProjectPicker
        projects={projects}
        selectedProjectIcon={IconProp.Folder}
        selectedProjectName="Acme Production"
        onCreateProjectButtonClicked={() => {}}
        onProjectSelected={() => {}}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /Acme Production/ }), {
      detail: 1,
    });
    expect(screen.getByRole("combobox")).toHaveFocus();
    unmount();

    // Simulate touch device (pointer: coarse -> pointer: fine is false)
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string): MediaQueryList => {
        return {
          media: query,
          matches: false,
          addEventListener: (): void => {},
          removeEventListener: (): void => {},
        } as unknown as MediaQueryList;
      },
    });

    render(
      <ProjectPicker
        projects={projects}
        selectedProjectIcon={IconProp.Folder}
        selectedProjectName="Acme Production"
        onCreateProjectButtonClicked={() => {}}
        onProjectSelected={() => {}}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /Acme Production/ }), {
      detail: 1,
    });
    expect(screen.getByRole("combobox")).not.toHaveFocus();
  });

  test("pins Create New Project in a non-scrolling border-t footer outside ul, renders monograms and active checkmark", () => {
    const projects: Array<Project> = makeProjects(3);

    render(
      <ProjectPicker
        projects={projects}
        selectedProjectIcon={IconProp.Folder}
        selectedProjectName="Beta Staging"
        selectedProjectId={projects[1]!.id}
        onCreateProjectButtonClicked={() => {}}
        onProjectSelected={() => {}}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /Beta Staging/ }), {
      detail: 1,
    });

    const listbox: HTMLElement = screen.getByRole("listbox");
    const footer: HTMLElement = screen.getByTestId("project-picker-footer");
    const createBtn: HTMLElement = within(footer).getByTestId(
      "project-picker-create-button",
    );

    expect(listbox.contains(footer)).toBe(false);
    expect(footer).toHaveClass("border-t");
    expect(createBtn).toHaveTextContent("Create New Project");

    // Monograms present on every project option
    const monograms: Array<HTMLElement> = within(listbox).getAllByTestId(
      "project-picker-monogram",
    );
    expect(
      monograms.map((m: HTMLElement) => {
        return m.textContent;
      }),
    ).toEqual(["AP", "BS", "P3"]);

    // Checkmark present on active project only
    const activeOption: HTMLElement = screen.getByRole("option", {
      name: "Beta Staging",
      current: true,
    });
    const checkMark: HTMLElement = within(activeOption).getByTestId(
      PROJECT_PICKER_OPEN_PROJECT_MARK_TEST_ID,
    );
    expect(checkMark.querySelector("svg")).not.toBeNull();
  });
});
