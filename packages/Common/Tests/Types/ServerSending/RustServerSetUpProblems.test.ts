import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ServerSetUpProblem, {
  SERVER_EMAIL_PROVIDER_NAMES,
  SERVER_EMAIL_SETTING_NAMES,
  SERVER_SET_UP_PROBLEMS,
  ServerSetUpProblemWords,
} from "../../../Types/ServerSending/ServerSetUpProblem";

/*
 * WHAT THE RUST SERVER SAYS THAT A CHANNEL'S SETTINGS LACK (#17976).
 *
 * rust/crates/ou-auth/tests/fixtures/set_up_problems.json holds its
 * sentences, kept by its own test (set_up_problems.rs). The pages say each
 * in the reader's language only when it is one of theirs, word for word.
 */

interface RustProblems {
  sentences: Array<string>;
  emailSettingNotSet: string;
  emailProviders: Array<string>;
  emailSettings: Array<string>;
  examples: Array<{ problem: string; words: ServerSetUpProblemWords }>;
}

const RUST: RustProblems = JSON.parse(
  fs.readFileSync(
    path.resolve(
      __dirname,
      "../../../../..",
      "rust/crates/ou-auth/tests/fixtures/set_up_problems.json",
    ),
    "utf8",
  ),
) as RustProblems;

describe("what the Rust server says that a channel's settings lack", () => {
  test("its sentences, providers and settings are the pages' own", () => {
    expect([...RUST.sentences, RUST.emailSettingNotSet].sort()).toEqual(
      Object.values(SERVER_SET_UP_PROBLEMS).sort(),
    );
    expect(RUST.emailSettingNotSet).toBe(
      SERVER_SET_UP_PROBLEMS.emailSettingNotSet,
    );
    expect(RUST.emailProviders).toEqual(SERVER_EMAIL_PROVIDER_NAMES);
    expect(RUST.emailSettings).toEqual(
      Object.values(SERVER_EMAIL_SETTING_NAMES),
    );
  });

  test("a page reads its words, and they say the sentence sent beside them", () => {
    expect(RUST.examples).toHaveLength(5);

    for (const example of RUST.examples) {
      const words: ServerSetUpProblemWords | null = ServerSetUpProblem.parse(
        example.words,
      );

      expect(words).toEqual(example.words);
      expect(ServerSetUpProblem.toEnglish(words!)).toBe(example.problem);
    }
  });
});
