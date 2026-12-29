import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../../MockType";

/*
 * Picks shown read-only - a rule's view page, a form's summary step, a
 * monitor's criteria - and the avatar every owners surface draws. A person
 * and a team must never look alike, and the same name must always get the
 * same colour, so a face can be found again at a glance.
 */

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

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
    },
  };
});

import Team from "../../../../Models/DatabaseModels/Team";
import TeamMember from "../../../../Models/DatabaseModels/TeamMember";
import User from "../../../../Models/DatabaseModels/User";
import Email from "../../../../Types/Email";
import IconProp from "../../../../Types/Icon/IconProp";
import Name from "../../../../Types/Name";
import PeopleAvatar, {
  AvatarIcon,
  PeopleAvatarSize,
  getPeopleAvatarPalette,
  getPeopleInitials,
} from "../../../../UI/Components/PeoplePicker/PeopleAvatar";
import {
  PeopleList,
  PeopleListFromIds,
} from "../../../../UI/Components/PeoplePicker/PeopleList";
import {
  PEOPLE_PICKER_KIND_DEFINITIONS,
  PeoplePickerAvatarStyle,
} from "../../../../UI/Components/PeoplePicker/PeoplePickerKinds";
import { PeoplePickerKind } from "../../../../UI/Components/PeoplePicker/PeoplePickerTypes";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const ADA: string = "0000000e-0000-4000-8000-000000000001";
const PLATFORM: string = "0000000b-0000-4000-8000-000000000001";

// Tailwind's classes of a size, such as h-5 and w-5.
const FIXED_HEIGHT: RegExp = /^h-[\d.]+$/;
const WIDTH_OR_HEIGHT: RegExp = /^[hw]-/;

describe("getPeopleInitials", () => {
  test("takes the first and last name's first letters", () => {
    expect(getPeopleInitials("Ada Byron Lovelace")).toBe("AL");
    expect(getPeopleInitials("  platform  ")).toBe("P");
    expect(getPeopleInitials("")).toBe("?");
  });

  /*
   * The case lists' Assign to Someone Else drew a team named "Security
   * Operations Center (EMEA)" as "S(": the first character of the first and
   * the last bit of the name as written. Initials are read from words only,
   * as every avatar's are (Utils/NameInitials).
   */
  test("reads letters only: never a bracket, a dash or an emoji", () => {
    expect(getPeopleInitials("Security Operations Center (EMEA)")).toBe("SC");
    expect(
      getPeopleInitials(
        "Security Operations Center - Tier 2 Escalations (EMEA)",
      ),
    ).toBe("SE");
    expect(getPeopleInitials("(EMEA)")).toBe("E");
    expect(getPeopleInitials("Platform - On Call")).toBe("PC");
    expect(getPeopleInitials("🚀 Rockets")).toBe("R");
    expect(getPeopleInitials("---")).toBe("?");
  });

  test("reads someone known only by their email by the part before its @", () => {
    expect(getPeopleInitials("ada.lovelace@acme-commerce.example")).toBe("AL");
  });
});

describe("getPeopleAvatarPalette", () => {
  test("gives a name the same colour every time", () => {
    expect(getPeopleAvatarPalette(PeoplePickerKind.User, "Ada")).toEqual(
      getPeopleAvatarPalette(PeoplePickerKind.User, "Ada"),
    );
  });

  test("draws people in colour and teams in slate, so they never look alike", () => {
    for (const name of ["Ada", "Bob", "Platform", "Database", "SRE", "x"]) {
      expect(
        getPeopleAvatarPalette(PeoplePickerKind.User, name).bg,
      ).not.toMatch(/slate|gray|stone|zinc|neutral/);
      expect(getPeopleAvatarPalette(PeoplePickerKind.Team, name).bg).toMatch(
        /from-(slate|gray|stone|zinc|neutral)-700/,
      );
    }
  });
});

describe("PeopleAvatar", () => {
  afterEach(() => {
    cleanup();
  });

  test("draws a person without a picture as their initials", () => {
    const { container } = render(
      <PeopleAvatar
        item={{ kind: PeoplePickerKind.User, name: "Ada Lovelace" }}
      />,
    );

    expect(container).toHaveTextContent("AL");
    expect(container.querySelector("img")).toBeNull();
  });

  test("draws a person's profile picture when they have one", () => {
    render(
      <PeopleAvatar
        item={{
          kind: PeoplePickerKind.User,
          name: "Ada Lovelace",
          userId: ADA,
          hasProfilePicture: true,
        }}
      />,
    );

    const image: HTMLElement = screen.getByAltText("Ada Lovelace");

    expect(image.getAttribute("src")).toContain(ADA);
  });

  test("draws a team whose name ends in brackets by the letters of its name", () => {
    const { container } = render(
      <PeopleAvatar
        item={{
          kind: PeoplePickerKind.Team,
          name: "Security Operations Center (EMEA)",
        }}
      />,
    );

    expect(container).toHaveTextContent("SC");
    expect(container).not.toHaveTextContent("(");
  });

  test("draws a team with a people badge, which a screen reader skips", () => {
    const { container } = render(
      <PeopleAvatar item={{ kind: PeoplePickerKind.Team, name: "Platform" }} />,
    );

    expect(container).toHaveTextContent("P");
    expect(
      container.querySelectorAll('[aria-hidden="true"]').length,
    ).toBeGreaterThanOrEqual(2);
  });

  test("can leave a team's badge out", () => {
    const { container } = render(
      <PeopleAvatar
        item={{ kind: PeoplePickerKind.Team, name: "Platform" }}
        showGroupBadge={false}
      />,
    );

    expect(container.querySelectorAll('[aria-hidden="true"]')).toHaveLength(1);
  });

  test("draws a kind that is not a person or a group as its icon", () => {
    const original: PeoplePickerAvatarStyle =
      PEOPLE_PICKER_KIND_DEFINITIONS[PeoplePickerKind.Team].avatar;

    // A kind like an on-call schedule would be defined this way.
    PEOPLE_PICKER_KIND_DEFINITIONS[PeoplePickerKind.Team].avatar = {
      type: "icon",
      icon: IconProp.Calendar,
    };

    try {
      const { container } = render(
        <PeopleAvatar
          item={{ kind: PeoplePickerKind.Team, name: "Primary" }}
        />,
      );

      expect(container).not.toHaveTextContent("P");
      expect(container.querySelector("svg")).not.toBeNull();
    } finally {
      PEOPLE_PICKER_KIND_DEFINITIONS[PeoplePickerKind.Team].avatar = original;
    }
  });

  /*
   * Icon draws its svg in a box of its own. Half of a box as wide as the
   * circle put a schedule's icon at the circle's left edge (#14304), so the
   * icon has a size of its own and its box is no wider.
   */
  test.each([
    ["lg", "h-14", "h-7", "w-7"],
    ["md", "h-11", "h-5", "w-5"],
    ["sm", "h-8", "h-4", "w-4"],
    ["xs", "h-7", "h-3.5", "w-3.5"],
    ["chip", "h-6", "h-3.5", "w-3.5"],
    ["mini", "h-4", "h-2.5", "w-2.5"],
  ] as Array<[PeopleAvatarSize, string, string, string]>)(
    "a schedule's icon at size %s stands in the middle of its circle",
    (size: PeopleAvatarSize, circle: string, height: string, width: string) => {
      const { container } = render(
        <PeopleAvatar
          item={{
            kind: PeoplePickerKind.OnCallSchedule,
            name: "Primary",
          }}
          size={size}
        />,
      );
      const tile: HTMLElement = container.firstElementChild as HTMLElement;

      expect(tile).toHaveClass("items-center", "justify-center", circle);
      expect(tile.querySelector("svg")).toHaveClass(height, width);
    },
  );

  /*
   * What is no person and no team, where one stands among them: a schedule
   * that is paged, an API key that acknowledged an alert (#21627). The icon
   * was given half the tile's size in percent, which the box around every
   * icon does not have: it hung at the top left of its tile. So it has a
   * size of its own, in every size of tile.
   */
  describe("the icon tile of what is no person", () => {
    const SIZES: Array<PeopleAvatarSize> = [
      "lg",
      "md",
      "sm",
      "xs",
      "chip",
      "mini",
    ];

    test.each(SIZES)(
      "%s: an icon of a size of its own in the middle",
      (size: PeopleAvatarSize) => {
        const { container } = render(
          <AvatarIcon icon={IconProp.Key} size={size} />,
        );
        const tile: HTMLElement = container.firstElementChild as HTMLElement;
        const icon: SVGElement = container.querySelector("svg") as SVGElement;

        expect(tile).toHaveClass("items-center", "justify-center");
        // The words beside it say what it is.
        expect(tile).toHaveAttribute("aria-hidden", "true");
        expect(container.innerHTML).not.toContain("h-1/2");
        expect(
          Array.from(icon.classList).some((className: string): boolean => {
            return FIXED_HEIGHT.test(className);
          }),
        ).toBe(true);
      },
    );

    test("is as large as the picture of a person beside it", () => {
      const sizeOf: (container: HTMLElement) => Array<string> = (
        container: HTMLElement,
      ): Array<string> => {
        return Array.from(
          container.querySelector(".rounded-full")!.classList,
        ).filter((className: string): boolean => {
          return WIDTH_OR_HEIGHT.test(className);
        });
      };

      for (const size of SIZES) {
        const person: HTMLElement = render(
          <PeopleAvatar
            item={{ kind: PeoplePickerKind.User, name: "Ada Lovelace" }}
            size={size}
          />,
        ).container;
        const key: HTMLElement = render(
          <AvatarIcon icon={IconProp.Key} size={size} />,
        ).container;

        expect(sizeOf(key)).toEqual(sizeOf(person));
      }
    });
  });

  /*
   * "mini": the 16px avatar in a filter chip's one line of small text
   * ("Owner · SRE"). The same colour as the person's or team's avatar
   * everywhere else, without the white ring and the team badge, which at
   * that size were all you saw.
   */
  describe("the mini size, in a filter chip", () => {
    const tileOf: (container: HTMLElement) => HTMLElement = (
      container: HTMLElement,
    ): HTMLElement => {
      return container.querySelector("div") as HTMLElement;
    };

    test("a person: 16px, their colour, no ring", () => {
      const { container } = render(
        <PeopleAvatar
          item={{ kind: PeoplePickerKind.User, name: "Ada Lovelace" }}
          size="mini"
        />,
      );
      const tile: HTMLElement = tileOf(container);

      expect(container).toHaveTextContent("AL");
      expect(tile).toHaveClass("h-4", "w-4");
      for (const className of getPeopleAvatarPalette(
        PeoplePickerKind.User,
        "Ada Lovelace",
      ).bg.split(" ")) {
        expect(tile).toHaveClass(className);
      }
      expect(tile.className).not.toContain("ring-2");
    });

    test("a team: the team's dark tile, with no badge", () => {
      const { container } = render(
        <PeopleAvatar
          item={{ kind: PeoplePickerKind.Team, name: "SRE" }}
          size="mini"
        />,
      );

      expect(container).toHaveTextContent("S");
      expect(container.querySelectorAll('[aria-hidden="true"]')).toHaveLength(
        1,
      );
      expect(container.querySelector("svg")).toBeNull();
      for (const className of getPeopleAvatarPalette(
        PeoplePickerKind.Team,
        "SRE",
      ).bg.split(" ")) {
        expect(tileOf(container)).toHaveClass(className);
      }
    });

    test("a person's profile picture, 16px and without a ring", () => {
      render(
        <PeopleAvatar
          item={{
            kind: PeoplePickerKind.User,
            name: "Ada Lovelace",
            userId: ADA,
            hasProfilePicture: true,
          }}
          size="mini"
        />,
      );

      const image: HTMLElement = screen.getByAltText("Ada Lovelace");

      expect(image).toHaveClass("h-4", "w-4");
      expect(image.className).not.toContain("ring-2");
    });

    test("every other size keeps its ring and a team its badge", () => {
      const { container } = render(
        <PeopleAvatar
          item={{ kind: PeoplePickerKind.Team, name: "SRE" }}
          size="chip"
        />,
      );

      expect(container.querySelector(".ring-2")).not.toBeNull();
      expect(
        container.querySelectorAll('[aria-hidden="true"]').length,
      ).toBeGreaterThanOrEqual(2);
    });
  });
});

describe("PeopleList", () => {
  afterEach(() => {
    cleanup();
  });

  test("shows each pick as a chip with its name, a team tagged as one, and nothing to remove", () => {
    render(
      <PeopleList
        options={[
          { kind: PeoplePickerKind.User, id: ADA, name: "Ada Lovelace" },
          { kind: PeoplePickerKind.Team, id: PLATFORM, name: "Platform" },
        ]}
      />,
    );

    const chips: Array<HTMLElement> = screen.getAllByTestId("people-chip");

    expect(chips).toHaveLength(2);
    expect(chips[0]).toHaveTextContent("Ada Lovelace");
    expect(chips[0]).toHaveAttribute("data-kind", PeoplePickerKind.User);
    expect(chips[1]).toHaveTextContent("Platform");
    expect(chips[1]).toHaveTextContent("Team");
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  test("says None when there are none, or what it is told to say", () => {
    const { rerender } = render(<PeopleList options={[]} />);

    expect(screen.getByTestId("people-list")).toHaveTextContent("None");

    rerender(<PeopleList options={[]} noneText="No owners assigned" />);

    expect(screen.getByTestId("people-list")).toHaveTextContent(
      "No owners assigned",
    );
  });

  test("names a pick that is gone for what it was", () => {
    render(
      <PeopleList
        options={[
          {
            kind: PeoplePickerKind.Team,
            id: PLATFORM,
            name: "Deleted team",
            isUnknown: true,
          },
        ]}
      />,
    );

    expect(screen.getByTestId("people-chip")).toHaveTextContent("Deleted team");
  });
});

describe("PeopleListFromIds", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    window.history.replaceState({}, "", `/dashboard/${PROJECT_ID}/incidents`);

    getListMock.mockImplementation(async (request: any): Promise<any> => {
      if (request.modelType === TeamMember) {
        const user: User = new User();
        user._id = ADA;
        user.name = new Name("Ada Lovelace");
        user.email = new Email("ada@example.com");

        const member: TeamMember = new TeamMember();
        member.user = user;

        return { data: [member], count: 1, skip: 0, limit: 1 };
      }

      const team: Team = new Team();
      team._id = PLATFORM;
      team.name = "Platform";

      return { data: [team], count: 1, skip: 0, limit: 1 };
    });
  });

  afterEach(() => {
    cleanup();
  });

  test("looks picks known only by id up, and lists them in the kinds' order", async () => {
    render(
      <PeopleListFromIds
        kinds={[PeoplePickerKind.User, PeoplePickerKind.Team]}
        value={{
          [PeoplePickerKind.Team]: [PLATFORM],
          [PeoplePickerKind.User]: [ADA],
        }}
      />,
    );

    // Each pick has its place at once, and its name once it is looked up.
    expect(
      screen.getAllByTestId("people-chip").map((chip: HTMLElement) => {
        return chip.getAttribute("data-id");
      }),
    ).toEqual([ADA, PLATFORM]);
    expect(screen.getAllByTestId("people-chip")[0]).toHaveTextContent(
      "Loading...",
    );

    await waitFor(() => {
      expect(screen.getAllByTestId("people-chip")[0]).toHaveTextContent(
        "Ada Lovelace",
      );
    });

    expect(screen.getAllByTestId("people-chip")[1]).toHaveTextContent(
      "Platform",
    );
    expect(getListMock).toHaveBeenCalledTimes(2);
  });

  test("asks nothing and says None for no picks", () => {
    render(
      <PeopleListFromIds
        kinds={[PeoplePickerKind.User, PeoplePickerKind.Team]}
        value={{}}
      />,
    );

    expect(screen.getByTestId("people-list")).toHaveTextContent("None");
    expect(getListMock).not.toHaveBeenCalled();
  });
});
