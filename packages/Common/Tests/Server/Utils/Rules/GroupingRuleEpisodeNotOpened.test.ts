import {
  EPISODE_NOT_OPENED_UNEXPLAINED_REASON,
  getEpisodeNotOpenedFeedMarkdown,
  getEpisodeNotOpenedReason,
} from "../../../../Server/Utils/Rules/GroupingRuleEpisodeNotOpened";
import { meetsErrorMessageRule } from "../../../../Types/Exception/ErrorMessageRule";
import BadDataException from "../../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT A RECORD'S FEED SAYS WHEN ITS GROUPING RULE COULD NOT OPEN AN EPISODE
 * (#12125).
 *
 * A rule that failed to open its episode said so only in the log: the
 * record stayed in no episode and nothing anyone could see said why. The
 * record's feed says so now - which rule, that the record is in no episode,
 * what to do, and why, in OneUptime's words when it has some.
 */

describe("why the episode was not opened", () => {
  test("is the message of a OneUptime exception, which is written for people", () => {
    expect(
      getEpisodeNotOpenedReason(
        new BadDataException(
          "The project has no created state for episodes. Add one, then try again.",
        ),
      ),
    ).toBe(
      "The project has no created state for episodes. Add one, then try again.",
    );
    expect(
      getEpisodeNotOpenedReason(
        new NotAuthorizedException("  This rule may not open episodes.  "),
      ),
    ).toBe("This rule may not open episodes.");
  });

  test.each([
    ["a database's error", new Error('relation "AlertEpisode" is locked')],
    ["a network's", new Error("connect ECONNREFUSED 10.0.0.12:5432")],
    ["a type error", new TypeError("Cannot read properties of undefined")],
    ["a string", "Something broke"],
    ["nothing at all", undefined],
    [
      "a OneUptime exception that says only that it failed",
      new BadDataException("Server Error"),
    ],
    ["one with no message", new BadDataException("")],
  ])(
    "says only that the episode could not be saved for %s",
    (_label: string, error: unknown) => {
      expect(getEpisodeNotOpenedReason(error)).toBe(
        EPISODE_NOT_OPENED_UNEXPLAINED_REASON,
      );
    },
  );

  test("says it in a sentence", () => {
    expect(meetsErrorMessageRule(EPISODE_NOT_OPENED_UNEXPLAINED_REASON)).toBe(
      true,
    );
  });
});

describe("the feed entry", () => {
  test.each(["incident", "alert"])(
    "names the rule, says the %s is in no episode and what to do, then why, on a line of its own",
    (noun: string) => {
      expect(
        getEpisodeNotOpenedFeedMarkdown({
          recordNoun: noun,
          ruleName: "Checkout",
          error: new BadDataException("The episode was refused."),
        }),
      ).toBe(
        `⚠️ The **Checkout** grouping rule matched this ${noun} but could not open an episode for it, so the ${noun} is in no episode. You can add it to one from the ${noun}s list.\n\nThe episode was refused.`,
      );
    },
  );

  test.each([
    ["no name", undefined],
    ["an empty name", ""],
    ["a name of spaces", "   "],
  ])(
    "says a grouping rule for a rule with %s",
    (_label: string, name: string | undefined) => {
      expect(
        getEpisodeNotOpenedFeedMarkdown({
          recordNoun: "alert",
          ruleName: name,
          error: undefined,
        }),
      ).toBe(
        `⚠️ A grouping rule matched this alert but could not open an episode for it, so the alert is in no episode. You can add it to one from the alerts list.\n\n${EPISODE_NOT_OPENED_UNEXPLAINED_REASON}`,
      );
    },
  );

  test("puts the rule's name and the reason in as text: neither can become a link, an image or bold", () => {
    const markdown: string = getEpisodeNotOpenedFeedMarkdown({
      recordNoun: "incident",
      ruleName:
        "*Prod* ![x](https://example.com/x.png) [rule](https://example.com)",
      error: new BadDataException("Read **this** [now](https://example.com)."),
    });

    expect(markdown).not.toContain("![x](https://example.com/x.png)");
    expect(markdown).not.toContain("[rule](https://example.com)");
    expect(markdown).not.toContain("[now](https://example.com)");
    expect(markdown).not.toContain("**this**");
    expect(markdown).not.toContain(" *Prod* ");
    expect(markdown).toContain("Prod");
    expect(markdown).toContain("this");
  });
});
