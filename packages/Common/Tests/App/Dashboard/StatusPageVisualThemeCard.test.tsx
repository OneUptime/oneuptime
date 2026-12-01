import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

const getItemMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      updateById: (...args: Array<unknown>): unknown => {
        return updateByIdMock(...args);
      },
    },
  };
});

import StatusPageVisualThemeCard from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageVisualThemeCard";
import {
  STATUS_PAGE_VISUAL_THEME_CHOICES,
  STATUS_PAGE_VISUAL_THEME_ERROR_TEST_ID,
  getStatusPageVisualThemeChoiceTestId,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageVisualThemeCopy";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import ObjectID from "../../../Types/ObjectID";
import StatusPageVisualTheme, {
  STATUS_PAGE_VISUAL_THEME_COLUMN,
} from "../../../Types/StatusPage/StatusPageVisualTheme";
import PermissionGate, {
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";

const STATUS_PAGE_ID: string = "5a5a5a5a-0000-4000-8000-0000000000dd";

function makePage(visualTheme?: StatusPageVisualTheme | null): StatusPage {
  const page: StatusPage = new StatusPage(new ObjectID(STATUS_PAGE_ID));

  if (visualTheme) {
    page.visualTheme = visualTheme;
  }

  return page;
}

beforeEach(() => {
  getItemMock.mockReset();
  updateByIdMock.mockReset();

  const allowed: PermissionGateResult = {
    isAllowed: true,
  };

  getJestSpyOn(PermissionGate, "checkColumnUpdate").mockReturnValue(allowed);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("StatusPageVisualThemeCard", () => {
  test("loads the current visual theme and saves immediately on selection", async () => {
    getItemMock.mockResolvedValue(makePage(StatusPageVisualTheme.Modern));
    updateByIdMock.mockResolvedValue(undefined);
    const onSaved: Mock<(visualTheme: StatusPageVisualTheme) => void> =
      jest.fn<(visualTheme: StatusPageVisualTheme) => void>();

    render(
      <StatusPageVisualThemeCard
        statusPageId={new ObjectID(STATUS_PAGE_ID)}
        onVisualThemeSaved={onSaved}
      />,
    );

    const modernRadio: HTMLElement = await screen.findByTestId(
      getStatusPageVisualThemeChoiceTestId(StatusPageVisualTheme.Modern),
    );
    expect(modernRadio).toBeChecked();

    for (const choice of STATUS_PAGE_VISUAL_THEME_CHOICES) {
      expect(
        screen.getByTestId(getStatusPageVisualThemeChoiceTestId(choice.value)),
      ).toBeInTheDocument();
    }

    const boldRadio: HTMLElement = screen.getByTestId(
      getStatusPageVisualThemeChoiceTestId(StatusPageVisualTheme.Bold),
    );

    await act(async () => {
      fireEvent.click(boldRadio);
    });

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledWith({
        modelType: StatusPage,
        id: new ObjectID(STATUS_PAGE_ID),
        data: {
          [STATUS_PAGE_VISUAL_THEME_COLUMN]: StatusPageVisualTheme.Bold,
        },
      });
    });

    expect(boldRadio).toBeChecked();
    expect(onSaved).toHaveBeenCalledWith(StatusPageVisualTheme.Bold);
  });

  test("reverts and surfaces the error when the server refuses a visual theme update", async () => {
    getItemMock.mockResolvedValue(makePage(StatusPageVisualTheme.Minimal));
    updateByIdMock.mockRejectedValue(new Error("Write failed"));

    render(
      <StatusPageVisualThemeCard statusPageId={new ObjectID(STATUS_PAGE_ID)} />,
    );

    const minimalRadio: HTMLElement = await screen.findByTestId(
      getStatusPageVisualThemeChoiceTestId(StatusPageVisualTheme.Minimal),
    );
    expect(minimalRadio).toBeChecked();

    const compactRadio: HTMLElement = screen.getByTestId(
      getStatusPageVisualThemeChoiceTestId(StatusPageVisualTheme.Compact),
    );

    await act(async () => {
      fireEvent.click(compactRadio);
    });

    await waitFor(() => {
      expect(
        screen.getByTestId(STATUS_PAGE_VISUAL_THEME_ERROR_TEST_ID),
      ).toBeInTheDocument();
    });

    expect(minimalRadio).toBeChecked();
  });
});
