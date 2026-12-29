// UX rule: Docs/ux/README.md#one-control-for-one-job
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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A PICKER'S LIST SHOWS WHOLE NAMES, AND FINDS THEM BY THEIR WORDS (#14304).
 *
 * "Add responder" listed two on-call schedules as "Alpha Service - Team X..."
 * and "Alpha Service - Team X...": what told them apart, Primary or
 * Secondary, was cut off, and typing "alpha primary" found neither. Every
 * list one picks from cut its names the same way and searched for what was
 * typed as one piece of text.
 *
 * So each shared picker is drawn here over the same two names, and asked the
 * same: are both whole, and do two words of one, in either order, find that
 * one alone? A new shared picker gets a row in PICKERS.
 */

const PRIMARY: string = "Alpha Service - Team X - Primary";
const SECONDARY: string = "Alpha Service - Team X - Secondary";

/*
 * What cuts a name short: an ellipsis, a line that does not break, or fewer
 * lines than a 100-character name takes on a phone.
 */
const CUTS_SHORT: RegExp =
  /(?:^|\s)(?:\S+:)?(?:truncate|text-ellipsis|text-clip|whitespace-nowrap|line-clamp-[123])(?:\s|$)/;

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
        i18n: { language: "en", resolvedLanguage: "en" },
      };
    },
  };
});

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

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AffectedResources/AffectedResourceSearchApi",
  () => {
    return {
      __esModule: true,
      searchAffectedResources: async (query: {
        search: string;
      }): Promise<unknown> => {
        return answerAffectedResources(query.search);
      },
    };
  },
);

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return true;
      },
      getProfilePictureRoute: (): string => {
        return "/picture.png";
      },
    },
  };
});

import AffectedResourcesPicker from "../../../../App/FeatureSet/Dashboard/src/Components/AffectedResources/AffectedResourcesPicker";
import AddLayerUserModal from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/AddLayerUserModal";
import FilterChipDropdown from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdown";
import { FilterChipDropdownOption } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdownTypes";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import OnCallDutyPolicySchedule from "../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import Team from "../../../Models/DatabaseModels/Team";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import {
  AffectedResourceKind,
  AffectedResourceSearchResult,
} from "../../../Types/AffectedResources/AffectedResourceSearch";
import MultiSearch from "../../../Types/BaseDatabase/MultiSearch";
import Search from "../../../Types/BaseDatabase/Search";
import Email from "../../../Types/Email";
import IconProp from "../../../Types/Icon/IconProp";
import Name from "../../../Types/Name";
import Dropdown, {
  DropdownOption,
} from "../../../UI/Components/Dropdown/Dropdown";
import EntityDropdown from "../../../UI/Components/EntityDropdown/EntityDropdown";
import ModelList from "../../../UI/Components/ModelList/ModelList";
import PeoplePicker from "../../../UI/Components/PeoplePicker/PeoplePicker";
import { PeoplePickerKind } from "../../../UI/Components/PeoplePicker/PeoplePickerTypes";
import { holdsSearchWords } from "../../../UI/Utils/SearchWords";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";

const NAMES: Array<{ id: string; name: string }> = [
  { id: "00000000-0000-4000-8000-000000000001", name: PRIMARY },
  { id: "00000000-0000-4000-8000-000000000002", name: SECONDARY },
];

const OPTIONS: Array<DropdownOption & FilterChipDropdownOption> = NAMES.map(
  (row: {
    id: string;
    name: string;
  }): DropdownOption & FilterChipDropdownOption => {
    return { value: row.id, label: row.name, isUserContent: true };
  },
);

interface ListRequest {
  modelType: unknown;
  query: Record<string, unknown>;
}

/*
 * The names a list request finds, as the server finds them: a Search is one
 * piece of text in its column, a MultiSearch one piece in any of its fields,
 * and every condition of the query holds.
 */
function namesFound(query: Record<string, unknown>): Array<{
  id: string;
  name: string;
}> {
  const relation: unknown = query["user"];
  const texts: Array<string> = Object.values({
    ...query,
    ...(relation as Record<string, unknown> | undefined),
  })
    .map((condition: unknown): string | null => {
      return condition instanceof Search
        ? condition.toString()
        : condition instanceof MultiSearch
          ? condition.value
          : null;
    })
    .filter((text: string | null): text is string => {
      return text !== null;
    });

  return NAMES.filter((row: { name: string }): boolean => {
    return texts.every((text: string): boolean => {
      return row.name.toLowerCase().includes(text.toLowerCase());
    });
  });
}

async function answerList(request: ListRequest): Promise<unknown> {
  const rows: Array<{ id: string; name: string }> = [
    Monitor,
    OnCallDutyPolicySchedule,
    Team,
    TeamMember,
  ].includes(request.modelType as typeof Monitor)
    ? namesFound(request.query)
    : [];

  const data: Array<unknown> = rows.map(
    (row: { id: string; name: string }): unknown => {
      if (request.modelType === TeamMember) {
        const user: User = new User();
        user._id = row.id;
        user.name = new Name(row.name);
        user.email = new Email(`user-${row.id.slice(-1)}@acme.example`);

        const member: TeamMember = new TeamMember();
        member.user = user;
        return member;
      }

      const model: Team = new (request.modelType as { new (): Team })();
      model._id = row.id;
      model.name = row.name;
      return model;
    },
  );

  return { data, count: data.length, skip: 0, limit: 50 };
}

// The route looks for each word (ou-domain-incidents, affected_resources.rs).
function answerAffectedResources(search: string): AffectedResourceSearchResult {
  const matches: Array<{ _id: string; name: string }> = NAMES.filter(
    (row: { name: string }): boolean => {
      return holdsSearchWords([row.name], search);
    },
  ).map((row: { id: string; name: string }): { _id: string; name: string } => {
    return { _id: row.id, name: row.name };
  });

  return {
    kinds: [
      { kind: AffectedResourceKind.Host, count: matches.length, matches },
    ],
    counts: [],
    unreadableKinds: [],
  };
}

interface Picker {
  name: string;
  picker: ReactElement;
  // What opens the list, where drawing the picker does not.
  open?: () => void;
  searchBox: () => HTMLElement;
}

const combobox: () => HTMLElement = (): HTMLElement => {
  return screen.getByRole("combobox");
};

const PICKERS: Array<Picker> = [
  {
    name: "Dropdown",
    picker: <Dropdown options={OPTIONS} ariaLabel="Pick" />,
    open: (): void => {
      fireEvent.keyDown(combobox(), { key: "ArrowDown", code: "ArrowDown" });
    },
    searchBox: combobox,
  },
  {
    name: "EntityDropdown, over options it is given",
    picker: <EntityDropdown options={OPTIONS} ariaLabel="Pick" />,
    open: (): void => {
      fireEvent.focus(combobox());
    },
    searchBox: combobox,
  },
  {
    name: "EntityDropdown, searching the server",
    picker: (
      <EntityDropdown
        modelType={Monitor}
        labelField="name"
        valueField="_id"
        ariaLabel="Pick"
      />
    ),
    open: (): void => {
      fireEvent.focus(combobox());
    },
    searchBox: combobox,
  },
  ...[
    PeoplePickerKind.User,
    PeoplePickerKind.Team,
    PeoplePickerKind.OnCallSchedule,
    PeoplePickerKind.OnCallScheduleNextInRotation,
  ].map((kind: PeoplePickerKind): Picker => {
    return {
      name: `PeoplePicker, of ${kind}`,
      picker: (
        <PeoplePicker kinds={[kind]} value={{}} onChange={(): void => {}} />
      ),
      open: (): void => {
        fireEvent.click(screen.getByRole("button", { name: "Add" }));
      },
      searchBox: combobox,
    };
  }),
  {
    name: "ModelList, searched among its rows",
    picker: (
      <ModelList<Team>
        id="teams"
        modelType={Team}
        titleField="name"
        select={{ name: true }}
        noItemsMessage="No teams."
        isSearchEnabled={true}
      />
    ),
    searchBox: (): HTMLElement => {
      return screen.getByPlaceholderText("Search...");
    },
  },
  ...[true, false].map((isAsync: boolean): Picker => {
    return {
      name: `FilterChipDropdown, ${
        isAsync ? "reading its options" : "over options it is given"
      }`,
      picker: (
        <FilterChipDropdown
          label="Schedule"
          emptyIcon={IconProp.Calendar}
          {...(isAsync
            ? {
                // A loader looks for one text, as the server's Search does.
                loadOptions: async (
                  text: string,
                ): Promise<Array<FilterChipDropdownOption>> => {
                  return OPTIONS.filter(
                    (option: FilterChipDropdownOption): boolean => {
                      return option.label
                        .toLowerCase()
                        .includes(text.toLowerCase());
                    },
                  );
                },
              }
            : { options: OPTIONS })}
          isMultiSelect={true}
          value={[]}
          searchPlaceholder="Search schedules..."
          onChange={(): void => {}}
        />
      ),
      open: (): void => {
        fireEvent.click(screen.getByRole("button", { name: /^Schedule/ }));
      },
      searchBox: (): HTMLElement => {
        return screen.getByPlaceholderText("Search schedules...");
      },
    };
  }),
  {
    name: "AffectedResourcesPicker",
    picker: (
      <AffectedResourcesPicker
        resourceTypes={["Host"]}
        onChange={(): void => {}}
      />
    ),
    open: (): void => {
      fireEvent.focus(combobox());
    },
    searchBox: combobox,
  },
  {
    name: "AddLayerUserModal",
    picker: (
      <AddLayerUserModal onClose={(): void => {}} onAdd={(): void => {}} />
    ),
    searchBox: (): HTMLElement => {
      return screen.getByPlaceholderText("Search by name or email…");
    },
  },
];

// What cuts the name short: the element's own classes, or a box it is in.
function whatCuts(name: string): Array<string> {
  const cuts: Array<string> = [];

  for (
    let element: Element | null = screen.getByText(name);
    element && element !== document.body;
    element = element.parentElement
  ) {
    const classes: string = element.getAttribute("class") || "";

    if (CUTS_SHORT.test(classes)) {
      cuts.push(classes);
    }

    // As far as the row: what is outside it holds every name alike.
    if (["option", "button"].includes(element.getAttribute("role") || "")) {
      break;
    }
  }

  return cuts;
}

beforeEach(() => {
  window.history.replaceState({}, "", `/dashboard/${PROJECT_ID}/`);
  getListMock.mockImplementation(answerList);
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
});

describe("the names a guard of names can miss", () => {
  test.each([
    "min-w-0 flex-1 truncate",
    "truncate",
    "sm:truncate text-sm",
    "overflow-hidden whitespace-nowrap",
    "line-clamp-2 break-words",
  ])("'%s' cuts a name short", (classes: string) => {
    expect(CUTS_SHORT.test(classes)).toBe(true);
  });

  test.each(["min-w-0 whitespace-normal line-clamp-4", "flex-1 truncated"])(
    "'%s' does not",
    (classes: string) => {
      expect(CUTS_SHORT.test(classes)).toBe(false);
    },
  );
});

describe.each(PICKERS)("$name", (picker: Picker) => {
  beforeEach(async () => {
    render(picker.picker);
    picker.open?.();
    await screen.findByText(PRIMARY);
  });

  test("shows names that differ in their last word whole", () => {
    expect({
      [PRIMARY]: whatCuts(PRIMARY),
      [SECONDARY]: whatCuts(SECONDARY),
    }).toEqual({ [PRIMARY]: [], [SECONDARY]: [] });
  });

  test.each(["alpha primary", "Primary - ALPHA"])(
    "finds one of them by '%s'",
    async (typed: string) => {
      fireEvent.change(picker.searchBox(), { target: { value: typed } });

      await waitFor(() => {
        expect(screen.queryByText(SECONDARY)).toBeNull();
      });
      expect(await screen.findByText(PRIMARY)).toBeInTheDocument();
    },
  );
});
