import EntityFilter from "../../../UI/Components/Filters/EntityFilter";
import FieldType from "../../../UI/Components/Types/FieldType";
import Filter from "../../../UI/Components/Filters/Types/Filter";
import FilterData from "../../../UI/Components/Filters/Types/FilterData";
import FilterOperator from "../../../UI/Components/Filters/Types/FilterOperator";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import IncludesNoneOrNull from "../../../Types/BaseDatabase/IncludesNoneOrNull";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import NotNull from "../../../Types/BaseDatabase/NotNull";
import GenericObject from "../../../Types/GenericObject";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React, { ReactElement, useState } from "react";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * `EntityFilter` encodes a single-entity "is not" as a one-item IncludesNone,
 * because there is no dedicated NotEqual-for-entities operator. Reading that
 * encoding back is what makes the operator survive a remount — which is every
 * Back-navigation and every shared link.
 *
 * The read side used to only understand IsNull, NotNull and a bare string, so
 * "is not" silently reverted to "is" (with its value dropped) the moment the
 * component re-mounted: the URL still carried the right filter, but the UI
 * disagreed with it.
 */

type Resource = GenericObject & { ownerId?: string };

const FILTER: Filter<Resource> = {
  key: "ownerId",
  title: "Owner",
  type: FieldType.Entity,
  filterDropdownOptions: [
    { label: "Alex", value: "user-1" },
    { label: "Sam", value: "user-2" },
  ],
} as unknown as Filter<Resource>;

type RenderWithFunction = (filterData: FilterData<Resource>) => void;

const renderWith: RenderWithFunction = (
  filterData: FilterData<Resource>,
): void => {
  render(
    <EntityFilter<Resource>
      filter={FILTER}
      filterData={filterData}
      onFilterChanged={jest.fn()}
    />,
  );
};

describe("EntityFilter operator round trip", () => {
  afterEach(() => {
    cleanup();
  });

  test("a bare id reads back as 'is'", () => {
    renderWith({ ownerId: "user-1" } as unknown as FilterData<Resource>);

    expect(screen.getByText("is")).toBeTruthy();
  });

  /*
   * What "is not" writes since #10581: the records pointing at none kept.
   * The plain IncludesNone below is how a link or a saved view made before
   * then wrote it, and still reads back the same.
   */
  test("a one-item IncludesNoneOrNull reads back as 'is not', with its entity", () => {
    renderWith({
      ownerId: new IncludesNoneOrNull(["user-1"]),
    } as unknown as FilterData<Resource>);

    expect(screen.getByText("is not")).toBeTruthy();
    expect(screen.getByText("Alex")).toBeTruthy();
  });

  test("a one-item IncludesNone reads back as 'is not', not 'is'", () => {
    renderWith({
      ownerId: new IncludesNone(["user-1"]),
    } as unknown as FilterData<Resource>);

    expect(screen.getByText("is not")).toBeTruthy();
  });

  test("the selected entity survives alongside the 'is not' operator", () => {
    renderWith({
      ownerId: new IncludesNone(["user-1"]),
    } as unknown as FilterData<Resource>);

    expect(screen.getByText("Alex")).toBeTruthy();
  });

  test("IsNull reads back as 'is empty'", () => {
    renderWith({ ownerId: new IsNull() } as unknown as FilterData<Resource>);

    expect(screen.getByText("is empty")).toBeTruthy();
  });

  test("NotNull reads back as 'is not empty'", () => {
    renderWith({ ownerId: new NotNull() } as unknown as FilterData<Resource>);

    expect(screen.getByText("is not empty")).toBeTruthy();
  });

  test("no value at all falls back to 'is'", () => {
    renderWith({} as unknown as FilterData<Resource>);

    expect(screen.getByText("is")).toBeTruthy();
  });

  test("an empty IncludesNone still selects the 'is not' operator", () => {
    renderWith({
      ownerId: new IncludesNone([]),
    } as unknown as FilterData<Resource>);

    expect(screen.getByText("is not")).toBeTruthy();
  });
});

/*
 * A filter that takes several values of a column that holds one
 * (Filter.isMultiSelect, #22020): "is" is any of them, "is not" none of
 * them - and it offers only the operators it is given.
 */
describe("EntityFilter with several values of a column that holds one", () => {
  const SEVERAL: Filter<Resource> = {
    ...FILTER,
    isMultiSelect: true,
    operators: [FilterOperator.Is, FilterOperator.IsNot],
  };

  type OnFilterChanged = (filterData: FilterData<Resource>) => void;

  const renderSeveral: (ownerId: unknown) => {
    changes: Array<unknown>;
  } = (ownerId: unknown): { changes: Array<unknown> } => {
    const changes: Array<unknown> = [];

    // Holds what it is handed, as the Filter dialog does.
    const Holder: () => ReactElement = (): ReactElement => {
      const [filterData, setFilterData] = useState<FilterData<Resource>>(
        (ownerId === undefined
          ? {}
          : { ownerId: ownerId }) as unknown as FilterData<Resource>,
      );
      const onFilterChanged: OnFilterChanged = (
        next: FilterData<Resource>,
      ): void => {
        changes.push((next as Record<string, unknown>)["ownerId"]);
        setFilterData(next);
      };

      return (
        <EntityFilter<Resource>
          filter={SEVERAL}
          filterData={filterData}
          onFilterChanged={onFilterChanged}
        />
      );
    };

    render(<Holder />);

    return { changes: changes };
  };

  const pick: (name: string) => void = (name: string): void => {
    fireEvent.keyDown(screen.getByRole("combobox"), { key: "ArrowDown" });
    fireEvent.click(screen.getByRole("option", { name: name }));
  };

  // The button that says how the values match opens the others.
  const chooseOperator: (from: string, to: string) => void = (
    from: string,
    to: string,
  ): void => {
    fireEvent.click(screen.getByRole("button", { name: from }));
    fireEvent.click(screen.getByRole("option", { name: to }));
  };

  afterEach(() => {
    cleanup();
  });

  test.each<[string, unknown, string]>([
    ["a list", ["user-1", "user-2"], "is"],
    [
      "Includes, as an address holds it",
      new Includes(["user-1", "user-2"]),
      "is",
    ],
    [
      "IncludesNoneOrNull",
      new IncludesNoneOrNull(["user-1", "user-2"]),
      "is not",
    ],
  ])(
    "%s reads back with every value it holds",
    (_name: string, held: unknown, operator: string) => {
      renderSeveral(held);

      expect(screen.getByText(operator)).toBeTruthy();
      expect(screen.getByText("Alex")).toBeTruthy();
      expect(screen.getByText("Sam")).toBeTruthy();
    },
  );

  test("one value alone, from a link of a filter that took one, is held as it was", () => {
    renderSeveral("user-2");

    expect(screen.getByText("is")).toBeTruthy();
    expect(screen.getByText("Sam")).toBeTruthy();
  });

  test("a second pick joins the first, and 'is not' keeps them both", () => {
    const { changes } = renderSeveral(undefined);

    pick("Alex");
    pick("Sam");
    expect(changes).toEqual([["user-1"], ["user-1", "user-2"]]);

    chooseOperator("is", "is not");
    expect(changes[2]).toEqual(new IncludesNoneOrNull(["user-1", "user-2"]));

    chooseOperator("is not", "is");
    expect(changes[3]).toEqual(["user-1", "user-2"]);
  });

  test("offers no 'is empty' where the filter does not", () => {
    renderSeveral(undefined);
    fireEvent.click(screen.getByRole("button", { name: "is" }));

    expect(
      screen.getAllByRole("option").map((item: HTMLElement): string => {
        return (item.textContent || "").trim();
      }),
    ).toEqual(["is", "is not"]);
  });
});
