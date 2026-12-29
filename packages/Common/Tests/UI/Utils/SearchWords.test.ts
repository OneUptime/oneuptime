import { describe, expect, jest, test } from "@jest/globals";
import {
  getTypedWords,
  holdsSearchWords,
  searchForEveryWord,
} from "../../../UI/Utils/SearchWords";

/*
 * WHAT TYPING IN A PICKER FINDS (#14304).
 *
 * Schedules named "Alpha Service - Team X - Primary" and "... - Secondary"
 * could be told apart only by their last word, and "alpha primary" found
 * neither: what was typed was looked for as one piece of text. Each word is
 * now looked for by itself.
 */

const PRIMARY: string = "Alpha Service - Team X - Primary";
const SECONDARY: string = "Alpha Service - Team X - Secondary";

describe("getTypedWords", () => {
  test.each([
    ["one word", "primary", ["primary"]],
    ["two words", "alpha primary", ["alpha", "primary"]],
    [
      "room around and between them",
      "  alpha \t primary ",
      ["alpha", "primary"],
    ],
    ["nothing", "", []],
    ["only room", "   ", []],
    // Once, whatever its case: it narrows nothing the second time.
    ["a word typed twice", "Alpha alpha ALPHA", ["Alpha"]],
    // The dash of the name being copied by hand is not a word of it.
    ["the dash between two parts", "alpha - primary", ["alpha", "primary"]],
    [
      "a long dash and a slash",
      "alpha – team / primary",
      ["alpha", "team", "primary"],
    ],
    [
      "brackets and dots standing alone",
      "alpha ( primary ) · eu",
      ["alpha", "primary", "eu"],
    ],
    // Part of a word, they stay with it.
    ["a dash within a word", "wan-rtr-01", ["wan-rtr-01"]],
    ["an address and a version", "10.0.0.1 v2.3", ["10.0.0.1", "v2.3"]],
    // Signs that mean something are words.
    ["a percent sign", "cpu %", ["cpu", "%"]],
    ["a number sign", "# 12", ["#", "12"]],
    // With nothing else typed, the dash is what is looked for.
    ["a dash alone", "-", ["-"]],
    ["two languages", "Störung 障害", ["Störung", "障害"]],
  ])(
    "reads %s",
    (_what: string, typed: string, expected: Array<string>): void => {
      expect(getTypedWords(typed)).toEqual(expected);
    },
  );
});

describe("holdsSearchWords", () => {
  test("finds a name by its words in any order, whatever their case", () => {
    for (const typed of [
      "alpha primary",
      "primary alpha",
      "PRIMARY team",
      "alpha - primary",
      "prim alph",
      PRIMARY,
    ]) {
      expect(holdsSearchWords([PRIMARY], typed)).toBe(true);
      expect(holdsSearchWords([SECONDARY], typed)).toBe(false);
    }
  });

  test("one missing word is enough to leave a name out", () => {
    expect(holdsSearchWords([PRIMARY], "alpha primary beta")).toBe(false);
  });

  test("nothing typed finds everything", () => {
    expect(holdsSearchWords([PRIMARY], "")).toBe(true);
    expect(holdsSearchWords([PRIMARY], "  ")).toBe(true);
    expect(holdsSearchWords([undefined], "")).toBe(true);
  });

  test("the words can be spread over what is searched: a name and an email", () => {
    const person: Array<string | undefined> = ["Dana Kim", "dk@acme.example"];

    expect(holdsSearchWords(person, "dana acme")).toBe(true);
    expect(holdsSearchWords(person, "acme kim")).toBe(true);
    expect(holdsSearchWords(person, "dana globex")).toBe(false);
  });

  test("somebody without a name is found by their email", () => {
    expect(holdsSearchWords([undefined, "dk@acme.example"], "acme")).toBe(true);
    expect(holdsSearchWords([undefined, undefined], "acme")).toBe(false);
  });
});

describe("searchForEveryWord", () => {
  interface Person {
    id: string;
    name: string;
    email: string;
  }

  interface Search {
    text: string;
    isOneWordOfSeveral: boolean;
  }

  const person: (id: string, name: string, email?: string) => Person = (
    id: string,
    name: string,
    email?: string,
  ): Person => {
    return { id, name, email: email || `${id}@acme.example` };
  };

  // A server that looks for one text at a time, as a name or an email.
  const makeServer: (people: Array<Person>) => {
    searches: Array<Search>;
    find: (searchText: string) => Promise<Array<string>>;
  } = (
    people: Array<Person>,
  ): {
    searches: Array<Search>;
    find: (searchText: string) => Promise<Array<string>>;
  } => {
    const searches: Array<Search> = [];

    return {
      searches,
      find: async (searchText: string): Promise<Array<string>> => {
        const found: Array<Person> = await searchForEveryWord<Person>({
          searchText,
          search: async (
            text: string,
            isOneWordOfSeveral: boolean,
          ): Promise<Array<Person>> => {
            searches.push({ text, isOneWordOfSeveral });

            return people.filter((candidate: Person): boolean => {
              return [candidate.name, candidate.email].some(
                (value: string): boolean => {
                  return value.toLowerCase().includes(text.toLowerCase());
                },
              );
            });
          },
          getTexts: (candidate: Person): Array<string> => {
            return [candidate.name, candidate.email];
          },
          getKey: (candidate: Person): string => {
            return candidate.id;
          },
        });

        return found.map((candidate: Person): string => {
          return candidate.name;
        });
      },
    };
  };

  test("one word is one search, sent as it is typed", async () => {
    const { searches, find } = makeServer([
      person("1", "Dana Kim"),
      person("2", "Ari Kimura"),
    ]);

    expect(await find(" kim ")).toEqual(["Dana Kim", "Ari Kimura"]);
    expect(searches).toEqual([{ text: "kim", isOneWordOfSeveral: false }]);
  });

  test("nothing typed is one search for everybody", async () => {
    const { searches, find } = makeServer([person("1", "Dana Kim")]);

    expect(await find("  ")).toEqual(["Dana Kim"]);
    expect(searches).toEqual([{ text: "", isOneWordOfSeveral: false }]);
  });

  test("of several words the longest is searched for, and what it finds is kept when it holds the others", async () => {
    const { searches, find } = makeServer([
      person("1", "Kim, Dana"),
      person("2", "Dana Alvarez"),
      person("3", "Ari Kimura"),
    ]);

    expect(await find("dana kim")).toEqual(["Kim, Dana"]);
    expect(searches).toEqual([
      { text: "dana", isOneWordOfSeveral: true },
      { text: "dana kim", isOneWordOfSeveral: false },
    ]);
  });

  test("a word can be in the name and another in the email", async () => {
    const { find } = makeServer([
      person("1", "Dana Kim", "dana@globex.example"),
      person("2", "Dana Reyes", "dana@acme.example"),
    ]);

    expect(await find("globex dana")).toEqual(["Dana Kim"]);
  });

  test("who the words find and who the typed text finds is listed once, the words first", async () => {
    const { find } = makeServer([
      person("1", "Li, Maria"),
      person("2", "Maria Li"),
    ]);

    expect(await find("Maria Li")).toEqual(["Li, Maria", "Maria Li"]);
  });

  test("in a project full of Marias, 'Maria Li' is still found by the text as it is typed", async () => {
    const page: number = 25;
    const marias: Array<Person> = Array.from(
      { length: page },
      (_: unknown, index: number): Person => {
        return person(`m${index}`, `Maria ${index}`);
      },
    );
    const everybody: Array<Person> = [...marias, person("li", "Maria Li")];

    const found: Array<Person> = await searchForEveryWord<Person>({
      searchText: "Maria Li",
      // A page of what holds the text, and no more.
      search: async (text: string): Promise<Array<Person>> => {
        return everybody
          .filter((candidate: Person): boolean => {
            return candidate.name.toLowerCase().includes(text.toLowerCase());
          })
          .slice(0, page);
      },
      getTexts: (candidate: Person): Array<string> => {
        return [candidate.name];
      },
      getKey: (candidate: Person): string => {
        return candidate.id;
      },
    });

    expect(
      found.map((candidate: Person): string => {
        return candidate.name;
      }),
    ).toEqual(["Maria Li"]);
  });

  test("a search that fails is told to whoever asked", async () => {
    const search: jest.Mock<(text: string) => Promise<Array<Person>>> = jest
      .fn<(text: string) => Promise<Array<Person>>>()
      .mockRejectedValue(new Error("The server is away"));

    await expect(
      searchForEveryWord<Person>({
        searchText: "dana kim",
        search,
        getTexts: (candidate: Person): Array<string> => {
          return [candidate.name];
        },
        getKey: (candidate: Person): string => {
          return candidate.id;
        },
      }),
    ).rejects.toThrow("The server is away");
  });
});
