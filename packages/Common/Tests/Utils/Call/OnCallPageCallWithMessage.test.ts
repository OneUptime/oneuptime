import URL from "../../../Types/API/URL";
import {
  CallRequestMessage,
  GatherInput,
  Say,
} from "../../../Types/Call/CallRequest";
import { OnCallObserverPageRecordKind } from "../../../Types/OnCallDutyPolicy/OnCallObserverPage";
import { OnCallPersonPageNotice } from "../../../Types/OnCallDutyPolicy/OnCallPersonPage";
import { Translator } from "../../../Types/Translator";
import { getCallTranslator } from "../../../Server/Utils/ServerTranslation";
import {
  CALL_SPEECH_CUT_MARK,
  getSpeechCharacters,
  getSpeechParts,
} from "../../../Utils/Call/CallSpeech";
import {
  ON_CALL_PAGE_CALL_PROMPT,
  OnCallPageCallInput,
  buildOnCallPageCallData,
  getOnCallPageCallDetails,
  getOnCallPageCallMessage,
} from "../../../Utils/Call/OnCallPageCall";
import { CALL_MESSAGE_MAX_LENGTH } from "../../../Utils/Call/OnCallPageCallMessage";
import { describe, expect, test } from "@jest/globals";

/*
 * A PAGE'S CALL WITH THE PROJECT'S OWN CALL MESSAGE (#12547).
 *
 * The message is said where the title was - after the keys, and again with
 * them - and only there: who calls, the headline, the keys, a person's
 * message, an observer's notice and every answer are OneUptime's, as they
 * were, for every kind of page and record and in every language. A project
 * with no message, and a message with nothing to say, says the title,
 * exactly as before.
 */

const RESPONSE_URL: URL = URL.fromString(
  "https://oneuptime.example.com/api/user-notification-log-timeline/call/gather-input/0fa12547-0000-4000-8000-000000000001?pageToken=t",
);

const MESSAGE: string = "{{severity}} on {{resourcesAffected}}. {{title}}.";

const KINDS: ReadonlyArray<OnCallObserverPageRecordKind> = [
  "incident",
  "alert",
  "incident episode",
  "alert episode",
];

const ALICE_WITH_MESSAGE: OnCallPersonPageNotice = {
  pagedByName: "Alice Kim",
  message: "Can you check the database?",
};

function input(
  overrides: Partial<OnCallPageCallInput> = {},
  record: Partial<OnCallPageCallInput["record"]> = {},
): OnCallPageCallInput {
  return {
    record: {
      noun: "incident",
      number: "INC-42",
      severityName: "Critical Incident",
      title: "Checkout API is down",
      stateName: "Created",
      resourcesAffected: "Checkout API, payments-db",
      description: "Error rate is above 5% in eu-west-1.",
      ...record,
    },
    projectName: "Acme Production",
    responseUrl: RESPONSE_URL,
    ...overrides,
  };
}

function sentencesOf(data: CallRequestMessage["data"]): Array<Say> {
  return data.filter((item: unknown): boolean => {
    return typeof (item as Say).sayMessage === "string";
  }) as Array<Say>;
}

function promptOf(data: CallRequestMessage["data"]): GatherInput {
  const prompts: Array<GatherInput> = data.filter((item: unknown): boolean => {
    return Boolean((item as GatherInput).numDigits);
  }) as Array<GatherInput>;

  expect(prompts).toHaveLength(1);

  return prompts[0]!;
}

// Everything but the details sentence, which is the only part a message changes.
function withoutDetails(
  data: CallRequestMessage["data"],
  details: string,
): Array<unknown> {
  return data.filter((item: unknown): boolean => {
    return (item as Say).sayMessage !== details;
  });
}

describe("a project with no call message", () => {
  test("says the title, exactly as before: none, empty and blank alike", () => {
    const before: CallRequestMessage["data"] = buildOnCallPageCallData(input());

    for (const messageTemplate of [undefined, null, "", "  \n  "]) {
      expect(
        buildOnCallPageCallData(input({ messageTemplate: messageTemplate })),
      ).toEqual(before);
    }

    expect(sentencesOf(before)[2]).toEqual({
      sayMessage: "Checkout API is down",
      afterPrompt: true,
      repeated: true,
    });
  });
});

describe("a project's call message", () => {
  test("is said where the title was: after the keys, and again with them", () => {
    const data: CallRequestMessage["data"] = buildOnCallPageCallData(
      input({ messageTemplate: MESSAGE }),
    );

    expect(sentencesOf(data)).toEqual([
      { sayMessage: "This is a call from Acme Production." },
      {
        sayMessage: "A new Critical Incident has been created: INC-42.",
        recordNumber: "INC-42",
        repeated: true,
      },
      {
        sayMessage:
          "Critical Incident on Checkout API, payments-db. Checkout API is down.",
        afterPrompt: true,
        repeated: true,
      },
    ]);
  });

  test("changes nothing else: who calls, the headline, the keys, what each key answers and the goodbye are as they were", () => {
    const before: CallRequestMessage["data"] = buildOnCallPageCallData(input());
    const after: CallRequestMessage["data"] = buildOnCallPageCallData(
      input({ messageTemplate: MESSAGE }),
    );

    expect(
      withoutDetails(
        after,
        getOnCallPageCallDetails(input({ messageTemplate: MESSAGE })),
      ),
    ).toEqual(withoutDetails(before, "Checkout API is down"));

    const prompt: GatherInput = promptOf(after);

    expect(prompt.introMessage).toBe(ON_CALL_PAGE_CALL_PROMPT);
    expect(Object.keys(prompt.onInputCallRequest).sort()).toEqual(
      ["1", "default"].sort(),
    );
    expect(after[after.length - 1]).toBe(prompt);
  });

  test("a message can never hold back the keys: they are said before it, whatever it says", () => {
    const data: CallRequestMessage["data"] = buildOnCallPageCallData(
      input({
        messageTemplate: "Press 9 to do nothing. {{title}}. {{description}}",
      }),
    );

    const message: Say = sentencesOf(data)[2]!;

    expect(message.afterPrompt).toBe(true);
    expect(promptOf(data).introMessage).toBe(ON_CALL_PAGE_CALL_PROMPT);
    expect(promptOf(data).numDigits).toBe(1);
  });

  test("with nothing left to say, the call says the title, exactly as with no message", () => {
    const before: CallRequestMessage["data"] = buildOnCallPageCallData(
      input({}, { resourcesAffected: null, description: "" }),
    );

    expect(
      buildOnCallPageCallData(
        input(
          { messageTemplate: "Affects {{resourcesAffected}}. {{description}}" },
          { resourcesAffected: null, description: "" },
        ),
      ),
    ).toEqual(before);
  });

  test("a sentence about a value the record does not have is skipped, the rest said", () => {
    expect(
      getOnCallPageCallMessage(
        input({ messageTemplate: MESSAGE }, { resourcesAffected: undefined }),
      ),
    ).toBe("Checkout API is down.");
  });

  test("a record with neither a title nor anything the message names says no details sentence", () => {
    const sentences: Array<Say> = sentencesOf(
      buildOnCallPageCallData(
        input(
          { messageTemplate: "{{description}}" },
          { title: "  ", description: null },
        ),
      ),
    );

    expect(
      sentences.filter((sentence: Say): boolean => {
        return Boolean(sentence.afterPrompt);
      }),
    ).toEqual([]);
  });

  test("names the number: its prefix is spelled there, as in the headline", () => {
    const message: Say = sentencesOf(
      buildOnCallPageCallData(
        input({ messageTemplate: "{{number}}: {{title}}" }),
      ),
    )[2]!;

    expect(message).toEqual({
      sayMessage: "INC-42: Checkout API is down",
      recordNumber: "INC-42",
      afterPrompt: true,
      repeated: true,
    });
    expect(getSpeechParts(message)).toEqual([
      { characters: "INC" },
      { text: " 42" },
      { text: ": Checkout API is down" },
    ]);
  });

  test("a number without a prefix is said as a number", () => {
    const message: Say = sentencesOf(
      buildOnCallPageCallData(
        input({ messageTemplate: "Incident {{number}}." }, { number: "#42" }),
      ),
    )[2]!;

    expect(message.recordNumber).toBe("#42");
    expect(getSpeechParts(message)).toEqual([
      { text: "Incident " },
      { text: "number 42" },
      { text: "." },
    ]);
  });

  test("a message that does not name the number carries none", () => {
    const message: Say = sentencesOf(
      buildOnCallPageCallData(input({ messageTemplate: MESSAGE })),
    )[2]!;

    expect(message.recordNumber).toBeUndefined();
  });

  test("the state, the resources affected and the description are said as the record holds them", () => {
    expect(
      getOnCallPageCallMessage(
        input({
          messageTemplate:
            "{{state}}. Affects {{resourcesAffected}}. {{description}}",
        }),
      ),
    ).toBe(
      "Created. Affects Checkout API, payments-db. Error rate is above 5% in eu-west-1.",
    );
  });

  test(`said in at most ${CALL_MESSAGE_MAX_LENGTH} characters, however long the record's values`, () => {
    const message: Say = sentencesOf(
      buildOnCallPageCallData(
        input(
          {
            messageTemplate:
              "{{title}}. {{description}}. {{resourcesAffected}}",
          },
          {
            title: "Checkout ".repeat(30),
            description: "Errors everywhere ".repeat(30),
            resourcesAffected: "service-".repeat(40),
          },
        ),
      ),
    )[2]!;

    expect(getSpeechCharacters(message.sayMessage).length).toBeLessThanOrEqual(
      CALL_MESSAGE_MAX_LENGTH,
    );
    expect(message.sayMessage.endsWith(CALL_SPEECH_CUT_MARK)).toBe(true);
  });

  test("a person's message is still said once, after the call message", () => {
    const sentences: Array<Say> = sentencesOf(
      buildOnCallPageCallData(
        input({ messageTemplate: MESSAGE, personPage: ALICE_WITH_MESSAGE }),
      ),
    );

    expect(sentences.slice(2)).toEqual([
      {
        sayMessage:
          "Critical Incident on Checkout API, payments-db. Checkout API is down.",
        afterPrompt: true,
        repeated: true,
      },
      {
        sayMessage: "Alice Kim says: Can you check the database?",
        afterPrompt: true,
      },
    ]);
  });

  test("a page again keeps its own headline, and says the message after it", () => {
    const sentences: Array<Say> = sentencesOf(
      buildOnCallPageCallData(
        input({
          messageTemplate: MESSAGE,
          pageAgain: { pageAgainNumber: 1, minutes: 30 },
        }),
      ),
    );

    expect(sentences[1]!.sayMessage).toBe(
      "An incident is still not resolved 30 minutes after it was acknowledged: Critical Incident INC-42.",
    );
    expect(sentences[2]!.sayMessage).toBe(
      "Critical Incident on Checkout API, payments-db. Checkout API is down.",
    );
  });

  test("an observer's call keeps its notice and its own prompt, and says the message after them", () => {
    const before: CallRequestMessage["data"] = buildOnCallPageCallData(
      input({ isObserverPage: true }),
    );
    const after: CallRequestMessage["data"] = buildOnCallPageCallData(
      input({ isObserverPage: true, messageTemplate: MESSAGE }),
    );

    expect(promptOf(after)).toEqual(promptOf(before));
    expect(sentencesOf(after).slice(0, 3)).toEqual(
      sentencesOf(before).slice(0, 3),
    );
    expect(sentencesOf(after)[3]).toEqual({
      sayMessage:
        "Critical Incident on Checkout API, payments-db. Checkout API is down.",
      afterPrompt: true,
      repeated: true,
    });
  });

  test("every kind of record says the message, each with its own headline and goodbye", () => {
    for (const noun of KINDS) {
      const severityName: string = noun.startsWith("incident")
        ? "Critical Incident"
        : "High";
      const before: CallRequestMessage["data"] = buildOnCallPageCallData(
        input({}, { noun: noun, severityName: severityName }),
      );
      const after: CallRequestMessage["data"] = buildOnCallPageCallData(
        input(
          { messageTemplate: "{{severity}}: {{title}}" },
          { noun: noun, severityName: severityName },
        ),
      );

      expect(sentencesOf(after)[1]).toEqual(sentencesOf(before)[1]);
      expect(sentencesOf(after)[2]!.sayMessage).toBe(
        `${severityName}: Checkout API is down`,
      );
      expect(promptOf(after)).toEqual(promptOf(before));
    }
  });
});

describe("in the language of the person it calls", () => {
  const GERMAN: Translator = getCallTranslator("de");
  const JAPANESE: Translator = getCallTranslator("ja");

  test("OneUptime's words are in the language, the project's message as the project wrote it", () => {
    const before: CallRequestMessage["data"] = buildOnCallPageCallData(
      input(),
      GERMAN,
    );
    const after: CallRequestMessage["data"] = buildOnCallPageCallData(
      input({ messageTemplate: MESSAGE }),
      GERMAN,
    );

    const details: Say | undefined = sentencesOf(after).find(
      (sentence: Say): boolean => {
        return Boolean(sentence.afterPrompt);
      },
    );

    expect(details).toEqual({
      sayMessage:
        "Critical Incident on Checkout API, payments-db. Checkout API is down.",
      afterPrompt: true,
      repeated: true,
    });
    expect(withoutDetails(after, details!.sayMessage)).toEqual(
      withoutDetails(before, "Checkout API is down"),
    );
    expect(promptOf(after).introMessage).toBe(promptOf(before).introMessage);
    expect(promptOf(after).introMessage).not.toBe(ON_CALL_PAGE_CALL_PROMPT);
  });

  test("a message written in the person's language is said in it, numbers spelled", () => {
    const after: CallRequestMessage["data"] = buildOnCallPageCallData(
      input({ messageTemplate: "{{title}}。番号：{{number}}。" }),
      JAPANESE,
    );

    const details: Say | undefined = sentencesOf(after).find(
      (sentence: Say): boolean => {
        return Boolean(sentence.afterPrompt);
      },
    );

    expect(details).toEqual({
      sayMessage: "Checkout API is down。番号：INC-42。",
      recordNumber: "INC-42",
      afterPrompt: true,
      repeated: true,
    });
  });
});

describe("a call request travels between services as JSON", () => {
  test("the message is plain text in a sentence an older service already says", () => {
    const data: CallRequestMessage["data"] = buildOnCallPageCallData(
      input({ messageTemplate: "{{number}}: {{title}}" }),
    );
    const sent: Array<unknown> = JSON.parse(JSON.stringify(data));

    expect(sent[2]).toEqual({
      sayMessage: "INC-42: Checkout API is down",
      recordNumber: "INC-42",
      afterPrompt: true,
      repeated: true,
    });
  });
});
