import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import React from "react";
import IconProp from "../../../Types/Icon/IconProp";
import DashboardVariable, {
  DashboardVariableType,
} from "../../../Types/Dashboard/DashboardVariable";
import Project from "../../../Models/DatabaseModels/Project";
import DashboardVariableControl from "../../../UI/Components/Dashboard/DashboardVariableControl";
import HeaderIconDropdownButton from "../../../UI/Components/Header/HeaderIconDropdownButton";
import IconDropdownItem from "../../../UI/Components/Header/IconDropdown/IconDropdownItem";
import IconDropdownMenu from "../../../UI/Components/Header/IconDropdown/IconDropdownMenu";
import ProjectPicker from "../../../UI/Components/Header/ProjectPicker/ProjectPicker";
import { HeaderAlertType } from "../../../UI/Components/HeaderAlert/HeaderAlert";
import NotificationBell from "../../../UI/Components/HeaderAlert/NotificationBell/NotificationBell";
import { NotificationBellSection } from "../../../UI/Components/HeaderAlert/NotificationBell/NotificationItem";
import Modal from "../../../UI/Components/Modal/Modal";
import MoreMenu from "../../../UI/Components/MoreMenu/MoreMenu";
import MoreMenuItem from "../../../UI/Components/MoreMenu/MoreMenuItem";
import { LAYERED_POPOVER_CLASS_NAME } from "../../../UI/Components/Tooltip/LayeredPopover";
import { wasPressConsumedByAnAnchoredPopup } from "../../../UI/Types/LayeredDismissal";

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

function layerOf(element: HTMLElement): HTMLElement {
  const layer: HTMLElement | null = element.closest<HTMLElement>(
    `.${LAYERED_POPOVER_CLASS_NAME}`,
  );

  expect(layer).not.toBeNull();

  return layer!;
}

afterEach(() => {
  cleanup();
});

describe("Shared Common/UI popups migrated onto LayeredPopover", () => {
  test("NotificationBell opens on the tooltip layer outside clipping containers and closes on Escape", () => {
    render(
      <div data-testid="clipped" style={{ overflow: "hidden" }}>
        <NotificationBell
          items={[
            {
              id: "inc",
              icon: IconProp.Alert,
              title: "2 Unacknowledged Incidents",
              count: 2,
              alertType: HeaderAlertType.ERROR,
              section: NotificationBellSection.WaitingForYou,
            },
          ]}
          onItemClick={() => {}}
        />
      </div>,
    );

    const button: HTMLElement = screen.getByRole("button", {
      name: "View notifications",
    });
    fireEvent.click(button);

    const heading: HTMLElement = screen.getByText("Notifications");
    const layer: HTMLElement = layerOf(heading);

    expect(screen.getByTestId("clipped")).not.toContainElement(heading);
    expect(layer.parentElement).toBe(document.body);
    expect(layer).toHaveAttribute("data-popper-placement", "bottom-end");

    fireEvent.keyDown(window, { key: "Escape" });

    expect(screen.queryByText("Notifications")).toBeNull();
    expect(button).toHaveFocus();
  });

  test("DashboardVariableControl multi-select popover opens on the tooltip layer and dismisses cleanly on outside click and Escape", () => {
    const variable: DashboardVariable = {
      id: "var-env",
      name: "env",
      label: "Environment",
      type: DashboardVariableType.CustomList,
      customListValues: "prod, staging, dev",
      isMultiSelect: true,
      selectedValues: [],
    };
    const onChange: Mock = jest.fn();

    render(
      <div data-testid="clipped" style={{ overflow: "hidden" }}>
        <DashboardVariableControl
          variable={variable}
          onVariableValueChange={onChange}
        />
        <button type="button">Outside</button>
      </div>,
    );

    const trigger: HTMLElement = screen.getByRole("button", {
      name: /Environment:/,
    });
    fireEvent.click(trigger);

    const prodCheckbox: HTMLElement = screen.getByLabelText("prod");
    const layer: HTMLElement = layerOf(prodCheckbox);

    expect(screen.getByTestId("clipped")).not.toContainElement(prodCheckbox);
    expect(layer.parentElement).toBe(document.body);

    fireEvent.click(prodCheckbox);
    expect(onChange).toHaveBeenCalledWith("var-env", {
      selectedValues: ["prod"],
    });

    const outsidePress: MouseEvent = new MouseEvent("mousedown", {
      bubbles: true,
      cancelable: true,
    });
    act(() => {
      screen
        .getByRole("button", { name: "Outside" })
        .dispatchEvent(outsidePress);
    });

    expect(wasPressConsumedByAnAnchoredPopup(outsidePress)).toBe(true);
    expect(screen.queryByLabelText("prod")).toBeNull();
  });

  test("HeaderIconDropdownButton + IconDropdownMenu opens on the tooltip layer and does not close an enclosing Modal on Escape", () => {
    const onModalClose: Mock = jest.fn();

    render(
      <Modal title="Header Demo" onClose={onModalClose}>
        <HeaderIconDropdownButton
          icon={IconProp.Help}
          name="Help"
          showDropdown={false}
        >
          <IconDropdownMenu>
            <IconDropdownItem title="Docs" onClick={() => {}} />
          </IconDropdownMenu>
        </HeaderIconDropdownButton>
      </Modal>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Help" }));

    const menu: HTMLElement = screen.getByRole("menu", { name: "Help" });
    expect(layerOf(menu).parentElement).toBe(document.body);

    fireEvent.keyDown(window, { key: "Escape" });

    expect(screen.queryByRole("menu")).toBeNull();
    expect(onModalClose).not.toHaveBeenCalled();
  });

  test("ProjectPicker opens its menu on the tooltip layer outside overflow-hidden containers", () => {
    const prod: Project = new Project();
    prod._id = "b7000000-0000-4000-8000-000000000001";
    prod.name = "Acme Production";

    render(
      <div data-testid="clipped" style={{ overflow: "hidden" }}>
        <ProjectPicker
          projects={[prod]}
          selectedProjectIcon={IconProp.Folder}
          selectedProjectName="Acme Production"
          onCreateProjectButtonClicked={() => {}}
          onProjectSelected={() => {}}
        />
      </div>,
    );

    fireEvent.click(screen.getByRole("button", { name: /Acme Production/ }));

    const menu: HTMLElement = screen.getByTestId("project-picker-menu");
    expect(screen.getByTestId("clipped")).not.toContainElement(menu);
    expect(layerOf(menu).parentElement).toBe(document.body);
  });

  test("MoreMenu default mode opens on the tooltip layer and consumes outside clicks so an enclosing Modal survives", () => {
    const onModalClose: Mock = jest.fn();

    render(
      <Modal title="Actions" onClose={onModalClose}>
        <div data-testid="clipped" style={{ overflow: "hidden" }}>
          <MoreMenu text="Actions">
            <MoreMenuItem text="Inspect" onClick={() => {}} />
            <MoreMenuItem text="Export" onClick={() => {}} />
          </MoreMenu>
        </div>
      </Modal>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Actions" }));

    const menu: HTMLElement = screen.getByRole("menu");
    expect(screen.getByTestId("clipped")).not.toContainElement(menu);
    expect(layerOf(menu).parentElement).toBe(document.body);

    const backdropLayer: HTMLElement =
      screen.getByTestId("modal").parentElement!;
    fireEvent.mouseDown(backdropLayer);
    fireEvent.mouseUp(backdropLayer);
    fireEvent.click(backdropLayer);

    expect(screen.queryByRole("menu")).toBeNull();
    expect(onModalClose).not.toHaveBeenCalled();
  });
});
