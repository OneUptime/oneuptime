import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import CappedListServer from "../../App/Dashboard/CappedListServer";
import InventoryItem from "../../../Models/DatabaseModels/InventoryItem";
import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Includes from "../../../Types/BaseDatabase/Includes";
import BadDataException from "../../../Types/Exception/BadDataException";
import { DropdownValue } from "../../../UI/Components/Dropdown/Dropdown";
import EntityDropdown from "../../../UI/Components/EntityDropdown/EntityDropdown";
import { ENTITY_DROPDOWN_NOT_FOUND_LABEL } from "../../../UI/Components/EntityDropdown/EntityDropdownNotFound";
import EntityFilter from "../../../UI/Components/Filters/EntityFilter";
import Filter from "../../../UI/Components/Filters/Types/Filter";
import FilterData from "../../../UI/Components/Filters/Types/FilterData";
import FieldType from "../../../UI/Components/Types/FieldType";
import ModelAPI, { ListResult } from "../../../UI/Utils/ModelAPI/ModelAPI";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A PICKER HELD BY IDS THAT HOLDS A VALUE THAT IS NO ID (#11272).
 *
 * EntityDropdown reads a value it holds no name for by its id. A value that
 * is no id at all - a list's filter restored from a hand-edited link, a
 * setting saved before its column held ids - was sent to the server as one,
 * and the server refuses a read by ids that holds one whole (a 400 from
 * UUIDColumnFilter): every value read with it kept its raw id instead of
 * its name, and the one that names nothing showed as written instead of
 * "No longer available". Dashboard widgets stopped sending theirs in
 * 4436081377b; EntityDropdown now does it for every picker:
 *
 *   - a value that is no id is never sent: the ids beside it are read
 *     alone, and named; one deleted since says so where the page asks;
 *   - it reads "No longer available" - the page's words where it has
 *     some, the shared ones where it has none - from the first paint, and
 *     stays until the reader takes it out;
 *   - a picker held by another column (an inventory item's entityKey) and
 *     a picker of fixed options hold any text, as they always did.
 *
 * The server is faked whole (CappedListServer), with the one refusal the
 * real one makes of a read by ids: any value Postgres would not read as a
 * uuid fails the read.
 */

const CHECKOUT_ID: string = "0b11c000-0000-4000-8000-000000011272";
const BILLING_ID: string = "0b11c000-0000-4000-8000-000000011273";
// A record's id, deleted since: a read by ids answers nothing for it.
const DELETED_ID: string = "0b11c000-0000-4000-8000-0000000112ff";
// What a hand-edited link may hold where an id was.
const MALFORMED: string = "not-an-id";
const TRUNCATED: string = "0b11c000-0000-4000-8000";

const PRODUCTION_LABEL_ID: string = "1abe1000-0000-4000-8000-000000011272";

// The words the page gives, where it gives some.
const PAGE_WORDS: string = "No longer in this project";

// Text Postgres reads as a uuid, as the server's UUIDColumnFilter reads it.
const UUID_TEXT: RegExp = /^\{?(?:[0-9a-f]{4}-?){7}[0-9a-f]{4}\}?$/i;

type ListOptions = Parameters<typeof ModelAPI.getList<BaseModel>>[0];

let server: CappedListServer;
// Every read the picker sent, refused or answered.
let sent: Array<ListOptions>;
let onChange: MockFunction;

/*
 * The server: a read by ids that holds a value that is no id is refused
 * whole, in the words the API answers it with; every other read is
 * answered from the rows kept.
 */
function installServer(): void {
  sent = [];
  server = new CappedListServer();
  server.add(Monitor, [
    { _id: CHECKOUT_ID, name: "Checkout API" },
    { _id: BILLING_ID, name: "Billing worker" },
  ]);
  server.add(Label, [{ _id: PRODUCTION_LABEL_ID, name: "Production" }]);
  server.add(InventoryItem, [
    {
      _id: CHECKOUT_ID,
      entityKey: "k8s.pod/checkout-7d9f",
      entityType: "Pod",
      displayName: "checkout-7d9f",
    },
  ]);

  jest.spyOn(ModelAPI, "getList").mockImplementation((async (
    options: ListOptions,
  ): Promise<ListResult<BaseModel>> => {
    sent.push(options);

    const byId: unknown = (options.query as Record<string, unknown>)["_id"];

    if (byId instanceof Includes) {
      for (const value of byId.values) {
        if (!UUID_TEXT.test(String(value))) {
          throw new BadDataException(
            `Invalid ID for "_id" in the query: "${String(value)}". An ID is a UUID, such as "550e8400-e29b-41d4-a716-446655440000".`,
          );
        }
      }
    }

    return server.list(options);
  }) as never);
}

// The ids each read by ids asked for, in order.
function idsAskedFor(): Array<Array<string>> {
  return sent
    .map((options: ListOptions): unknown => {
      return (options.query as Record<string, unknown>)["_id"];
    })
    .filter((byId: unknown): boolean => {
      return byId instanceof Includes;
    })
    .map((byId: unknown): Array<string> => {
      return (byId as Includes).values.map((value: unknown): string => {
        return String(value);
      });
    });
}

function chips(container?: HTMLElement): Array<string> {
  return (container ? within(container) : screen)
    .queryAllByTestId("entity-dropdown-chip-label")
    .map((chip: HTMLElement): string => {
      return chip.textContent || "";
    });
}

async function settle(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 10; i++) {
      await Promise.resolve();
    }
  });
}

function renderMonitorPicker(data: {
  value: Array<string> | string;
  isMultiSelect?: boolean | undefined;
  notFoundLabel?: string | undefined;
}): void {
  render(
    <EntityDropdown
      modelType={Monitor}
      labelField="name"
      valueField="_id"
      isMultiSelect={data.isMultiSelect ?? true}
      notFoundLabel={data.notFoundLabel}
      value={data.value}
      placeholder="All monitors"
      dataTestId="monitor-picker"
      onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
        onChange(value);
      }}
    />,
  );
}

beforeEach(() => {
  installServer();
  onChange = getJestMockFunction();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a picker restored with a value that is no id, a deleted record's id and a good id", () => {
  test("reads the ids alone: the good one is named, the deleted one and the value that is no id say they are no longer there", async () => {
    renderMonitorPicker({
      value: [MALFORMED, CHECKOUT_ID, DELETED_ID],
      notFoundLabel: ENTITY_DROPDOWN_NOT_FOUND_LABEL,
    });

    await waitFor(() => {
      expect(chips()).toEqual([
        "No longer available",
        "Checkout API",
        "No longer available",
      ]);
    });

    // One read, of the ids: the value that is no id was never sent.
    expect(idsAskedFor()).toEqual([[CHECKOUT_ID, DELETED_ID]]);

    await settle();
    expect(sent).toHaveLength(1);
    // Drawing the picker changes nothing it holds.
    expect(onChange).not.toHaveBeenCalled();
  });

  test("in the page's own words, where it has some", async () => {
    renderMonitorPicker({
      value: [CHECKOUT_ID, MALFORMED, DELETED_ID],
      notFoundLabel: PAGE_WORDS,
    });

    await waitFor(() => {
      expect(chips()).toEqual(["Checkout API", PAGE_WORDS, PAGE_WORDS]);
    });

    expect(idsAskedFor()).toEqual([[CHECKOUT_ID, DELETED_ID]]);
  });

  test("a picker whose page gives no words of its own still says a value that is no id names nothing; a deleted id keeps its id, as before", async () => {
    renderMonitorPicker({ value: [MALFORMED, CHECKOUT_ID, DELETED_ID] });

    await waitFor(() => {
      expect(chips()).toEqual([
        ENTITY_DROPDOWN_NOT_FOUND_LABEL,
        "Checkout API",
        DELETED_ID,
      ]);
    });

    expect(idsAskedFor()).toEqual([[CHECKOUT_ID, DELETED_ID]]);
  });

  test("says so from the first paint: its raw text is never drawn", () => {
    renderMonitorPicker({
      value: [MALFORMED, TRUNCATED],
      notFoundLabel: ENTITY_DROPDOWN_NOT_FOUND_LABEL,
    });

    // Before any read could answer.
    expect(chips()).toEqual(["No longer available", "No longer available"]);
    expect(screen.queryByText(MALFORMED)).toBeNull();
    expect(screen.queryByText(TRUNCATED)).toBeNull();
  });

  test("drawn as a value no record answers to: muted, and removable like any pick", async () => {
    renderMonitorPicker({
      value: [MALFORMED, CHECKOUT_ID],
      notFoundLabel: ENTITY_DROPDOWN_NOT_FOUND_LABEL,
    });

    await screen.findByRole("button", { name: "Remove Checkout API" });

    const notFound: HTMLElement = screen
      .getAllByTestId("entity-dropdown-chip-label")
      .find((chip: HTMLElement): boolean => {
        return chip.textContent === "No longer available";
      })!;

    expect(notFound.closest('[data-not-found="true"]')).not.toBeNull();

    await act(async () => {
      fireEvent.click(
        screen.getByRole("button", { name: "Remove No longer available" }),
      );
    });

    // Taken out, the good id stays, as the form keeps it.
    expect(onChange).toHaveBeenLastCalledWith([CHECKOUT_ID]);
  });

  test("stays until the reader takes it out: a pick through the search keeps it", async () => {
    renderMonitorPicker({
      value: [MALFORMED, CHECKOUT_ID],
      notFoundLabel: ENTITY_DROPDOWN_NOT_FOUND_LABEL,
    });

    await screen.findByRole("button", { name: "Remove Checkout API" });

    await act(async () => {
      fireEvent.focus(screen.getByRole("combobox"));
    });
    await act(async () => {
      fireEvent.change(screen.getByRole("combobox"), {
        target: { value: "Billing" },
      });
    });

    fireEvent.click(
      await screen.findByRole("option", { name: /Billing worker/ }),
    );

    expect(onChange).toHaveBeenLastCalledWith([
      MALFORMED,
      CHECKOUT_ID,
      BILLING_ID,
    ]);

    // The search asked by name; no read ever held the value that is no id.
    for (const ids of idsAskedFor()) {
      expect(ids).not.toContain(MALFORMED);
    }
  });
});

describe("a single pick that is no id", () => {
  test("asks the server nothing, and reads as one no longer there in place of the placeholder", async () => {
    renderMonitorPicker({
      value: MALFORMED,
      isMultiSelect: false,
      notFoundLabel: ENTITY_DROPDOWN_NOT_FOUND_LABEL,
    });

    expect(screen.getByText("No longer available")).toBeInTheDocument();
    expect(screen.queryByText("All monitors")).toBeNull();

    await settle();

    expect(sent).toHaveLength(0);
  });

  test("a good single pick is still read by its id and named", async () => {
    renderMonitorPicker({
      value: CHECKOUT_ID,
      isMultiSelect: false,
      notFoundLabel: ENTITY_DROPDOWN_NOT_FOUND_LABEL,
    });

    expect(await screen.findByText("Checkout API")).toBeInTheDocument();
    expect(idsAskedFor()).toEqual([[CHECKOUT_ID]]);
  });
});

describe("pickers that hold any text", () => {
  test("held by another column than the id, a value is read by that column as it is", async () => {
    render(
      <EntityDropdown
        modelType={InventoryItem}
        isMultiSelect={true}
        labelField="displayName"
        valueField="entityKey"
        notFoundLabel={ENTITY_DROPDOWN_NOT_FOUND_LABEL}
        value={["k8s.pod/checkout-7d9f"]}
        onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
          onChange(value);
        }}
      />,
    );

    await waitFor(() => {
      expect(chips()).toEqual(["checkout-7d9f"]);
    });

    const read: Record<string, unknown> = sent[0]!.query as Record<
      string,
      unknown
    >;

    expect((read["entityKey"] as Includes).values).toEqual([
      "k8s.pod/checkout-7d9f",
    ]);
  });

  test("a picker of fixed options holds a value no option has as written, and asks nothing", async () => {
    render(
      <EntityDropdown
        isMultiSelect={true}
        options={[{ value: "pod", label: "Pod" }]}
        value={["pod", "deployment"]}
        onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
          onChange(value);
        }}
      />,
    );

    await settle();

    expect(chips()).toEqual(["Pod", "deployment"]);
    expect(sent).toHaveLength(0);
  });
});

describe("a list's filter restored from a hand-edited link", () => {
  const LABELS_FILTER: Filter<Monitor> = {
    title: "Labels",
    key: "labels",
    type: FieldType.EntityArray,
    filterDropdownOptions: [],
    entitySearch: {
      modelType: Label,
      labelField: "name",
      valueField: "_id",
      query: {},
      notFoundLabel: ENTITY_DROPDOWN_NOT_FOUND_LABEL,
    },
  };

  test("names the label it holds and says the value that is no id is no longer available, without sending it", async () => {
    const onFilterChanged: MockFunction = getJestMockFunction();

    render(
      <EntityFilter<Monitor>
        filter={LABELS_FILTER}
        filterData={
          {
            labels: [PRODUCTION_LABEL_ID, MALFORMED],
          } as unknown as FilterData<Monitor>
        }
        onFilterChanged={(next: FilterData<Monitor>): void => {
          onFilterChanged(next);
        }}
      />,
    );

    const filter: HTMLElement = screen.getByTestId("entity-filter-search");

    await waitFor(() => {
      expect(chips(filter)).toEqual(["Production", "No longer available"]);
    });

    expect(idsAskedFor()).toEqual([[PRODUCTION_LABEL_ID]]);
    expect(onFilterChanged).not.toHaveBeenCalled();

    // Taken out, the filter holds the label alone.
    await act(async () => {
      fireEvent.click(
        screen.getByRole("button", { name: "Remove No longer available" }),
      );
    });

    expect(onFilterChanged).toHaveBeenLastCalledWith({
      labels: [PRODUCTION_LABEL_ID],
    });
  });
});
