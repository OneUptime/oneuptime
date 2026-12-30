import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";

/*
 * WHO DID SOMETHING TO A RECORD, IN A LIST'S CELL (#22020): a person is
 * their picture and their name, what is no person an icon and words, and the
 * two never look alike. All that is known of them, and when, is under the
 * pointer.
 */

let mockLanguage: string = "en";
const mockWords: Record<string, Record<string, string>> = {
  fa: {
    "API key": "کلید API",
    "{{name}} (API key)": "{{name}} (کلید API)",
    "{{name}} via an MCP client": "{{name}} از طریق یک کلاینت MCP",
  },
};

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (
          key: string,
          options?: { defaultValue?: string } & Record<string, string>,
        ): string => {
          const text: string =
            mockWords[mockLanguage]?.[key] || options?.defaultValue || key;

          return text.replace(
            /\{\{(\w+)\}\}/g,
            (whole: string, name: string): string => {
              return options?.[name] ?? whole;
            },
          );
        },
        i18n: { language: mockLanguage, resolvedLanguage: mockLanguage },
      };
    },
  };
});

import RecordActorType from "../../../../Types/Database/RecordActor";
import { RecordActivityActor } from "../../../../UI/Components/Detail/DetailRecordActivity";
import RecordActorValue from "../../../../UI/Components/RecordActor/RecordActorValue";
import { TABLE_SHRINKABLE_ATTRIBUTE } from "../../../../UI/Components/Table/TableLayout";

const ADA: string = "11111111-1111-4111-8111-111111111111";

const cell: () => HTMLElement = (): HTMLElement => {
  return screen.getByTestId("record-creator");
};

const draw: (
  actor: RecordActivityActor,
  data?: {
    userId?: string;
    hasProfilePicture?: boolean;
    time?: string;
  },
) => void = (
  actor: RecordActivityActor,
  data?: {
    userId?: string;
    hasProfilePicture?: boolean;
    time?: string;
  },
): void => {
  render(
    <RecordActorValue actor={actor} dataTestId="record-creator" {...data} />,
  );
};

// What the pointer is told, once it rests on the cell.
const readPointerWords: () => Promise<HTMLElement> =
  async (): Promise<HTMLElement> => {
    fireEvent.mouseEnter(cell());

    return await waitFor((): HTMLElement => {
      return document.querySelector<HTMLElement>("[role='tooltip']")!
        .firstElementChild as HTMLElement;
    });
  };

afterEach(() => {
  cleanup();
  document.body.innerHTML = "";
  mockLanguage = "en";
});

describe("what a cell says", () => {
  test.each<[string, RecordActivityActor, string]>([
    [
      "a person: their name",
      { type: RecordActorType.User, personName: "Ada Lovelace" },
      "Ada Lovelace",
    ],
    [
      "a person whose account is gone",
      { type: RecordActorType.User },
      "Deleted user",
    ],
    [
      "a member through their assistant: the member",
      { type: RecordActorType.McpClient, personName: "Ada Lovelace" },
      "Ada Lovelace",
    ],
    [
      "an assistant whose member is not known",
      { type: RecordActorType.McpClient },
      "An MCP client",
    ],
    [
      "a server admin: their name",
      { type: RecordActorType.MasterAdmin, personName: "Ada Lovelace" },
      "Ada Lovelace",
    ],
    [
      "a server admin who is not named",
      { type: RecordActorType.MasterAdmin },
      "Master Admin",
    ],
    [
      "an API key by its name",
      { type: RecordActorType.ApiKey, actorName: "Terraform" },
      "Terraform (API key)",
    ],
    [
      "an API key whose name the reader may not read",
      { type: RecordActorType.ApiKey },
      "API key",
    ],
    [
      "a workflow by its name",
      { type: RecordActorType.Workflow, actorName: "Customer onboarding" },
      "Customer onboarding (workflow)",
    ],
    [
      "a workflow whose name the reader may not read",
      { type: RecordActorType.Workflow },
      "Workflow",
    ],
    ["OneUptime itself", { type: RecordActorType.System }, "OneUptime"],
  ])("%s", (_name: string, actor: RecordActivityActor, words: string) => {
    draw(actor);

    expect(screen.getByTestId("record-creator-name")).toHaveTextContent(words);
    expect(cell()).toHaveAttribute("data-actor-type", actor.type);
  });
});

describe("a person and what is no person never look alike", () => {
  // The initials, or the picture, of a person; an icon for the rest.
  const picture: () => HTMLElement = (): HTMLElement => {
    return cell().querySelector<HTMLElement>("[aria-hidden='true']")!;
  };

  test("a person is their initials", () => {
    draw({ type: RecordActorType.User, personName: "Ada Lovelace" });

    expect(picture()).toHaveTextContent("AL");
    expect(picture().querySelector("svg")).toBeNull();
  });

  test("or their picture, once they have one", () => {
    draw(
      { type: RecordActorType.User, personName: "Ada Lovelace" },
      { userId: ADA, hasProfilePicture: true },
    );

    expect(picture().querySelector("img")?.getAttribute("src")).toContain(ADA);
  });

  test.each([
    RecordActorType.ApiKey,
    RecordActorType.Workflow,
    RecordActorType.System,
    // Nobody to draw: the account is gone.
    RecordActorType.User,
  ])("%s without a person is an icon", (type: RecordActorType) => {
    draw({ type: type, actorName: "Terraform" });

    expect(picture().querySelector("svg")).not.toBeNull();
    expect(picture()).toHaveTextContent(/^$/);
  });

  test("a screen reader hears the words alone: the picture says nothing more", () => {
    draw({ type: RecordActorType.ApiKey, actorName: "Terraform" });

    expect(picture()).toHaveAttribute("aria-hidden", "true");
  });
});

describe("what the pointer is told", () => {
  test("all that is known of them, and when", async () => {
    draw(
      { type: RecordActorType.McpClient, personName: "Ada Lovelace" },
      { time: "Created Sep 30 2026, 14:25 BST" },
    );

    const words: HTMLElement = await readPointerWords();

    expect(
      within(words).getByText("Ada Lovelace via an MCP client"),
    ).toBeInTheDocument();
    expect(
      within(words).getByText("Created Sep 30 2026, 14:25 BST"),
    ).toBeInTheDocument();
  });

  test("no time where there is none", async () => {
    draw({ type: RecordActorType.System });

    expect(await readPointerWords()).toHaveTextContent(/^OneUptime$/);
  });

  test("is no title of the browser's besides: two tooltips for one name", () => {
    draw({ type: RecordActorType.User, personName: "Ada Lovelace" });

    expect(cell()).toHaveAttribute("title", "");
  });
});

describe("in a table", () => {
  test("a long name gives way before its neighbours do", () => {
    draw({ type: RecordActorType.User, personName: "Ada Lovelace" });

    expect(cell()).toHaveAttribute(TABLE_SHRINKABLE_ATTRIBUTE, "true");
    expect(screen.getByTestId("record-creator-name")).toHaveClass(
      "line-clamp-2",
    );
  });

  test("a name written from the left reads that way on a Persian page, and the page's own words the page's way", () => {
    mockLanguage = "fa";

    draw({ type: RecordActorType.User, personName: "Ada Lovelace" });
    expect(screen.getByTestId("record-creator-name")).toHaveAttribute(
      "dir",
      "ltr",
    );
    cleanup();

    draw({ type: RecordActorType.ApiKey });
    expect(screen.getByTestId("record-creator-name")).toHaveTextContent(
      "کلید API",
    );
    expect(screen.getByTestId("record-creator-name")).not.toHaveAttribute(
      "dir",
    );
  });

  test("without the room for a picture it is the words it is given, and the pointer is told the same", async () => {
    render(
      <RecordActorValue
        actor={{ type: RecordActorType.McpClient, personName: "Ada Lovelace" }}
        time="Created Sep 30 2026, 14:25 BST"
        dataTestId="record-creator"
      >
        <span>Created by Ada Lovelace</span>
      </RecordActorValue>,
    );

    expect(cell()).toHaveTextContent(/^Created by Ada Lovelace$/);
    expect(cell().querySelector("[aria-hidden]")).toBeNull();
    // No title of the cell's beside what the pointer is told.
    expect(cell()).toHaveAttribute("title", "");
    expect(cell()).toHaveAttribute("data-actor-type", "McpClient");

    const words: HTMLElement = await readPointerWords();

    expect(words).toHaveTextContent("Ada Lovelace via an MCP client");
    expect(words).toHaveTextContent("Created Sep 30 2026, 14:25 BST");
  });
});
