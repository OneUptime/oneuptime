import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import "@testing-library/jest-dom";
import { fireEvent, render, screen } from "@testing-library/react";
import React from "react";
import ObjectID from "../../../Types/ObjectID";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A list one searches among the rows it has read finds them by the words of
 * their title and description, in any order (#14304): "alpha primary" for
 * "Alpha Service - Team X - Primary". It looked for what was typed as one
 * piece, so nothing was found unless it stood in the name exactly so.
 */

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: () => {
        return true;
      },
    },
  };
});

import Team from "../../../Models/DatabaseModels/Team";
import ModelList from "../../../UI/Components/ModelList/ModelList";

const PRIMARY: string = "Alpha Service - Team X - Primary";
const SECONDARY: string = "Alpha Service - Team X - Secondary";
const BETA: string = "Beta Service - Team Y";

const TEAMS: Array<{ name: string; description?: string }> = [
  { name: PRIMARY, description: "Paged first, in Frankfurt" },
  { name: SECONDARY, description: "Paged when nobody answers" },
  { name: BETA },
];

beforeEach(async () => {
  getListMock.mockReset();
  getListMock.mockImplementation(async (): Promise<unknown> => {
    return {
      data: TEAMS.map(
        (row: { name: string; description?: string }, index: number): Team => {
          const team: Team = new Team();
          team.id = new ObjectID(`0000000${index}-0000-4000-8000-000000000000`);
          team.name = row.name;

          if (row.description) {
            team.description = row.description;
          }

          return team;
        },
      ),
      count: TEAMS.length,
      skip: 0,
      limit: 50,
    };
  });

  render(
    <ModelList<Team>
      id="teams"
      modelType={Team}
      titleField="name"
      descriptionField="description"
      select={{ name: true, description: true }}
      noItemsMessage="No teams."
      isSearchEnabled={true}
    />,
  );
  await screen.findByText(PRIMARY);
});

function found(): Array<string> {
  return [PRIMARY, SECONDARY, BETA].filter((name: string): boolean => {
    return screen.queryByText(name) !== null;
  });
}

describe("a list searched among the rows it has read", () => {
  test.each([
    ["alpha primary", [PRIMARY]],
    ["primary  ALPHA", [PRIMARY]],
    ["Team X", [PRIMARY, SECONDARY]],
    // A word of the title, and one of the description.
    ["frankfurt alpha", [PRIMARY]],
    ["alpha beta", []],
    ["   ", [PRIMARY, SECONDARY, BETA]],
  ])("finds by '%s'", (typed: string, rows: Array<string>) => {
    fireEvent.change(screen.getByPlaceholderText("Search..."), {
      target: { value: typed },
    });

    expect(found()).toEqual(rows);
    // Nothing is asked of the server: the rows are here.
    expect(getListMock).toHaveBeenCalledTimes(1);
  });

  test("a search cleared shows every row again", () => {
    const box: HTMLElement = screen.getByPlaceholderText("Search...");

    fireEvent.change(box, { target: { value: "alpha secondary" } });
    expect(found()).toEqual([SECONDARY]);

    fireEvent.change(box, { target: { value: "" } });
    expect(found()).toEqual([PRIMARY, SECONDARY, BETA]);
  });
});
