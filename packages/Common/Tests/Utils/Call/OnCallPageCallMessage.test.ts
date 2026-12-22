import { TemplateVariable } from "../../../Types/Template/TemplateVariable";
import { Translator, createTranslator } from "../../../Types/Translator";
import {
  CALL_SPEECH_CUT_MARK,
  CALL_TITLE_MAX_LENGTH,
  getSpeechCharacters,
} from "../../../Utils/Call/CallSpeech";
import {
  CALL_MESSAGE_MAX_LENGTH,
  CALL_MESSAGE_NOT_TEXT,
  CALL_MESSAGE_SAMPLE_VALUES,
  CALL_MESSAGE_TEMPLATE_MAX_LENGTH,
  CALL_MESSAGE_TEMPLATE_VARIABLES,
  CALL_MESSAGE_TEMPLATE_VARIABLE_GROUPS,
  CALL_MESSAGE_TOO_LONG,
  CALL_MESSAGE_UNKNOWN_VARIABLE,
  CALL_MESSAGE_VALUE_MAX_LENGTH,
  CallMessageTemplateProblem,
  CallMessageTemplateProblemKind,
  CallMessageValues,
  CallMessageVariable,
  callMessageUsesVariable,
  describeCallMessageTemplateProblem,
  getCallMessagePlaceholderNames,
  getCallMessageTemplateProblem,
  getUnknownCallMessageVariables,
  isCallMessageVariable,
  renderCallMessage,
  toSpokenCallMessageValue,
  toStoredCallMessageTemplate,
} from "../../../Utils/Call/OnCallPageCallMessage";
import { describe, expect, test } from "@jest/globals";

/*
 * A PROJECT'S OWN WORDS FOR ITS ON-CALL CALLS (#12547).
 *
 * The call message a project writes once, said by every page's call where
 * the title was: which variables it can say, what a project cannot save,
 * and what a call says for it - every sentence whose values the record
 * has, the rest skipped, each value said as a voice can say it, the whole
 * cut to what fits in a call - and nothing when nothing is left, so the
 * call says the title as it always did.
 */

const ALL: CallMessageValues = {
  [CallMessageVariable.Title]: "Checkout API is offline",
  [CallMessageVariable.Severity]: "Critical Incident",
  [CallMessageVariable.ResourcesAffected]: "Checkout API, payments-db",
  [CallMessageVariable.State]: "Created",
  [CallMessageVariable.Number]: "INC-42",
  [CallMessageVariable.Description]: "Error rate is above 5% in eu-west-1.",
};

function without(
  ...names: Array<CallMessageVariable>
): Partial<CallMessageValues> {
  const values: CallMessageValues = { ...ALL };

  for (const name of names) {
    delete values[name];
  }

  return values;
}

function lengthOf(text: string): number {
  return getSpeechCharacters(text).length;
}

describe("what a call message can say", () => {
  test("six values of the record, the same for an incident, an alert and their episodes, in the order the editor offers them", () => {
    expect(
      CALL_MESSAGE_TEMPLATE_VARIABLES.map((variable: TemplateVariable) => {
        return variable.name;
      }),
    ).toEqual([
      "title",
      "severity",
      "resourcesAffected",
      "state",
      "number",
      "description",
    ]);

    expect(
      CALL_MESSAGE_TEMPLATE_VARIABLES.map((variable: TemplateVariable) => {
        return variable.name;
      }).sort(),
    ).toEqual((Object.values(CallMessageVariable) as Array<string>).sort());
  });

  test("each is named with the Dashboard's word for it, and shows what it might hold", () => {
    expect(
      CALL_MESSAGE_TEMPLATE_VARIABLES.map((variable: TemplateVariable) => {
        return variable.description;
      }),
    ).toEqual([
      "Title",
      "Severity",
      "Resources Affected",
      "State",
      "Number",
      "Description",
    ]);

    for (const variable of CALL_MESSAGE_TEMPLATE_VARIABLES) {
      expect(variable.example).toBeTruthy();
    }
  });

  test("the preview is filled with exactly the examples the list shows", () => {
    for (const variable of CALL_MESSAGE_TEMPLATE_VARIABLES) {
      expect(
        CALL_MESSAGE_SAMPLE_VALUES[variable.name as CallMessageVariable],
      ).toBe(variable.example);
    }
  });

  test("offered as one group, with no heading of its own", () => {
    expect(CALL_MESSAGE_TEMPLATE_VARIABLE_GROUPS).toHaveLength(1);
    expect(CALL_MESSAGE_TEMPLATE_VARIABLE_GROUPS[0]!.title).toBeUndefined();
    expect(CALL_MESSAGE_TEMPLATE_VARIABLE_GROUPS[0]!.variables).toBe(
      CALL_MESSAGE_TEMPLATE_VARIABLES,
    );
  });

  test("a name is a variable only as the list spells it", () => {
    expect(isCallMessageVariable("title")).toBe(true);
    expect(isCallMessageVariable("resourcesAffected")).toBe(true);
    expect(isCallMessageVariable("Title")).toBe(false);
    expect(isCallMessageVariable("monitorName")).toBe(false);
    expect(isCallMessageVariable("")).toBe(false);
    expect(isCallMessageVariable("constructor")).toBe(false);
    expect(isCallMessageVariable("__proto__")).toBe(false);
  });
});

describe("the placeholders a message holds", () => {
  test("each name once, in order, spaces inside the braces allowed", () => {
    expect(
      getCallMessagePlaceholderNames(
        "{{severity}} on {{ resourcesAffected }}. {{title}}, {{severity}}.",
      ),
    ).toEqual(["severity", "resourcesAffected", "title"]);
  });

  test("a name no call knows is found as written, an empty one too", () => {
    expect(
      getCallMessagePlaceholderNames("{{monitor-name}} {{ }} {{Title}}"),
    ).toEqual(["monitor-name", "", "Title"]);
  });

  test("never across lines, and nothing for no message", () => {
    expect(getCallMessagePlaceholderNames("{{title\n}}")).toEqual([]);
    expect(getCallMessagePlaceholderNames("")).toEqual([]);
    expect(getCallMessagePlaceholderNames(null)).toEqual([]);
    expect(getCallMessagePlaceholderNames(undefined)).toEqual([]);
  });

  test("whether a message says a variable: so a value with a read of its own is read only when it is said", () => {
    expect(
      callMessageUsesVariable(
        "{{severity}} on {{ resourcesAffected }}.",
        CallMessageVariable.ResourcesAffected,
      ),
    ).toBe(true);
    expect(
      callMessageUsesVariable("{{title}}", CallMessageVariable.Description),
    ).toBe(false);
    expect(
      callMessageUsesVariable(null, CallMessageVariable.ResourcesAffected),
    ).toBe(false);
  });

  test("the unknown ones, each once", () => {
    expect(
      getUnknownCallMessageVariables(
        "{{title}} on {{monitorName}}, {{monitorName}} {{Severity}}",
      ),
    ).toEqual(["monitorName", "Severity"]);
    expect(getUnknownCallMessageVariables("{{ title }}")).toEqual([]);
  });

  test("the pattern is fresh each time: the same message reads the same twice", () => {
    const message: string = "{{title}}. {{severity}}.";

    expect(getCallMessagePlaceholderNames(message)).toEqual(
      getCallMessagePlaceholderNames(message),
    );
    expect(renderCallMessage(message, ALL)).toBe(
      renderCallMessage(message, ALL),
    );
  });
});

describe("what a project cannot save", () => {
  test("no message, or a blank one, is fine: stored as none", () => {
    expect(getCallMessageTemplateProblem(null)).toBeNull();
    expect(getCallMessageTemplateProblem(undefined)).toBeNull();
    expect(getCallMessageTemplateProblem("")).toBeNull();
    expect(getCallMessageTemplateProblem("  \n ")).toBeNull();
    expect(toStoredCallMessageTemplate("  \n ")).toBeNull();
    expect(toStoredCallMessageTemplate("")).toBeNull();
    expect(toStoredCallMessageTemplate(null)).toBeNull();
    expect(toStoredCallMessageTemplate(42)).toBeNull();
  });

  test("a message is stored trimmed", () => {
    expect(toStoredCallMessageTemplate("  {{title}}.\n")).toBe("{{title}}.");
  });

  test("a message that is not text", () => {
    for (const value of [42, true, { title: "x" }, ["{{title}}"]]) {
      expect(getCallMessageTemplateProblem(value)).toEqual({
        kind: CallMessageTemplateProblemKind.NotText,
      });
    }
  });

  test(`up to ${CALL_MESSAGE_TEMPLATE_MAX_LENGTH} characters as stored, trimmed`, () => {
    const longest: string = "a".repeat(CALL_MESSAGE_TEMPLATE_MAX_LENGTH);

    expect(getCallMessageTemplateProblem(longest)).toBeNull();
    expect(getCallMessageTemplateProblem(`  ${longest}\n`)).toBeNull();
    expect(getCallMessageTemplateProblem(`${longest}b`)).toEqual({
      kind: CallMessageTemplateProblemKind.TooLong,
    });
  });

  test("a variable no call can say, each named", () => {
    expect(
      getCallMessageTemplateProblem("{{title}} on {{monitorName}} {{ }}"),
    ).toEqual({
      kind: CallMessageTemplateProblemKind.UnknownVariable,
      names: ["monitorName", ""],
    });
  });

  test("every variable a call can say, with spaces inside the braces", () => {
    expect(
      getCallMessageTemplateProblem(
        "{{ title }} {{severity}} {{resourcesAffected}} {{state}} {{number}} {{description}}",
      ),
    ).toBeNull();
  });

  test("braces that hold no placeholder are words, said without them, and saved", () => {
    expect(getCallMessageTemplateProblem("{title} {{title")).toBeNull();
    expect(renderCallMessage("Down: {title}", ALL)).toBe("Down: title");
  });
});

describe("the problem in words", () => {
  test("for the API: English, naming every variable a call can say", () => {
    expect(
      describeCallMessageTemplateProblem({
        kind: CallMessageTemplateProblemKind.UnknownVariable,
        names: ["monitorName"],
      }),
    ).toBe(
      "{{monitorName}} is not something a call can say. A call message can say {{title}}, {{severity}}, {{resourcesAffected}}, {{state}}, {{number}}, {{description}}.",
    );
    expect(
      describeCallMessageTemplateProblem({
        kind: CallMessageTemplateProblemKind.TooLong,
      }),
    ).toBe(
      `A call message holds up to ${CALL_MESSAGE_TEMPLATE_MAX_LENGTH} characters. Make it shorter.`,
    );
    expect(
      describeCallMessageTemplateProblem({
        kind: CallMessageTemplateProblemKind.NotText,
      }),
    ).toBe(CALL_MESSAGE_NOT_TEXT);
  });

  test("for the editor: in the reader's language, pointing at the list under the field", () => {
    const words: Record<string, string> = {
      [CALL_MESSAGE_UNKNOWN_VARIABLE]:
        "{{variable}} kann ein Anruf nicht sagen. Wählen Sie eine Variable aus den Vorlagenvariablen, oder entfernen Sie sie.",
      [CALL_MESSAGE_TOO_LONG]:
        "Eine Anrufnachricht hat höchstens {{count}} Zeichen. Kürzen Sie sie.",
    };
    const german: Translator = createTranslator(
      (text: string): string | undefined => {
        return words[text];
      },
      "de",
    );

    expect(
      describeCallMessageTemplateProblem(
        {
          kind: CallMessageTemplateProblemKind.UnknownVariable,
          names: ["monitorName", "other"],
        },
        german,
      ),
    ).toBe(
      "{{monitorName}} kann ein Anruf nicht sagen. Wählen Sie eine Variable aus den Vorlagenvariablen, oder entfernen Sie sie.",
    );
    expect(
      describeCallMessageTemplateProblem(
        { kind: CallMessageTemplateProblemKind.TooLong },
        german,
      ),
    ).toBe("Eine Anrufnachricht hat höchstens 500 Zeichen. Kürzen Sie sie.");
  });

  test("an English reader of the editor is pointed at the list too", () => {
    const problem: CallMessageTemplateProblem | null =
      getCallMessageTemplateProblem("{{monitorName}} is down");

    expect(
      describeCallMessageTemplateProblem(problem!, createTranslator(undefined)),
    ).toBe(
      "{{monitorName}} is not something a call can say. Pick a variable from Template variables, or take it out.",
    );
  });
});

describe("a value, as a voice can say it", () => {
  test("on one line, trimmed", () => {
    expect(toSpokenCallMessageValue("  Checkout\n  API\tis down ")).toBe(
      "Checkout API is down",
    );
  });

  test("an address is no words: left out", () => {
    expect(
      toSpokenCallMessageValue(
        "Runbook at https://wiki.example.com/runbooks/db?x=1 and www.example.com/status now",
      ),
    ).toBe("Runbook at and now");
    expect(toSpokenCallMessageValue("https://wiki.example.com/x")).toBe("");
  });

  test("braces are never read, so a value can never be a placeholder", () => {
    expect(toSpokenCallMessageValue("Use {{description}} now")).toBe(
      "Use description now",
    );
  });

  test(`cut after a whole word to ${CALL_MESSAGE_VALUE_MAX_LENGTH} characters, as a title always was`, () => {
    expect(CALL_MESSAGE_VALUE_MAX_LENGTH).toBe(CALL_TITLE_MAX_LENGTH);

    const spoken: string = toSpokenCallMessageValue(
      "The checkout service returns errors to every customer in Europe ".repeat(
        5,
      ),
    );

    expect(lengthOf(spoken)).toBeLessThanOrEqual(CALL_MESSAGE_VALUE_MAX_LENGTH);
    expect(spoken.endsWith(CALL_SPEECH_CUT_MARK)).toBe(true);
    expect(spoken).not.toMatch(/\s…$/);
  });

  test("nothing for what is not text, or holds no word", () => {
    expect(toSpokenCallMessageValue(undefined)).toBe("");
    expect(toSpokenCallMessageValue(null)).toBe("");
    expect(toSpokenCallMessageValue(42)).toBe("");
    expect(toSpokenCallMessageValue("  - ")).toBe("");
    expect(toSpokenCallMessageValue("{{}}")).toBe("");
  });
});

describe("what a call says for a message", () => {
  test("each placeholder filled from the record", () => {
    expect(
      renderCallMessage(
        "{{severity}} on {{resourcesAffected}}. {{title}}.",
        ALL,
      ),
    ).toBe(
      "Critical Incident on Checkout API, payments-db. Checkout API is offline.",
    );
  });

  test("every variable, spaces inside the braces allowed", () => {
    expect(
      renderCallMessage(
        "{{ number }} is {{state}}: {{title}}. {{description}}",
        ALL,
      ),
    ).toBe(
      "INC-42 is Created: Checkout API is offline. Error rate is above 5% in eu-west-1.",
    );
  });

  test("words of its own, with no placeholder, are said as written", () => {
    expect(renderCallMessage("Wake up, production is on fire.", ALL)).toBe(
      "Wake up, production is on fire.",
    );
  });

  test("a sentence that names a value the record does not have is skipped, not said with a hole in it", () => {
    expect(
      renderCallMessage(
        "{{title}}. Affects {{resourcesAffected}}. State: {{state}}.",
        without(CallMessageVariable.ResourcesAffected),
      ),
    ).toBe("Checkout API is offline. State: Created.");

    expect(
      renderCallMessage(
        "Affects {{resourcesAffected}}. {{title}}",
        without(CallMessageVariable.ResourcesAffected),
      ),
    ).toBe("Checkout API is offline");
  });

  test("an empty or blank value is a missing one", () => {
    expect(
      renderCallMessage("{{title}}. {{description}}.", {
        ...ALL,
        [CallMessageVariable.Description]: "   ",
      }),
    ).toBe("Checkout API is offline.");
    expect(
      renderCallMessage("{{title}}. {{description}}.", {
        ...ALL,
        [CallMessageVariable.Description]: null,
      }),
    ).toBe("Checkout API is offline.");
  });

  test("a sentence with a variable no call knows - saved by another release - is skipped, never read out", () => {
    const said: string = renderCallMessage(
      "{{monitorName}} is down. {{title}}.",
      ALL,
    );

    expect(said).toBe("Checkout API is offline.");
    expect(said).not.toContain("monitor");
    expect(said).not.toContain("{");
  });

  test("nothing, when nothing is left to say: the call then says the title", () => {
    expect(
      renderCallMessage(
        "Affects {{resourcesAffected}}. {{description}}",
        without(
          CallMessageVariable.ResourcesAffected,
          CallMessageVariable.Description,
        ),
      ),
    ).toBe("");
    expect(renderCallMessage("{{ }}", ALL)).toBe("");
  });

  test("nothing for no message", () => {
    expect(renderCallMessage(null, ALL)).toBe("");
    expect(renderCallMessage(undefined, ALL)).toBe("");
    expect(renderCallMessage("", ALL)).toBe("");
    expect(renderCallMessage(" \n ", ALL)).toBe("");
    expect(renderCallMessage(42, ALL)).toBe("");
  });

  test("each line is a sentence of its own: ended, said or skipped as a whole", () => {
    expect(renderCallMessage("{{severity}}\n{{title}}", ALL)).toBe(
      "Critical Incident. Checkout API is offline",
    );
    expect(
      renderCallMessage(
        "{{severity}} on {{resourcesAffected}}\r\n{{description}}\r\n{{title}}",
        without(CallMessageVariable.Description),
      ),
    ).toBe(
      "Critical Incident on Checkout API, payments-db. Checkout API is offline",
    );
    expect(renderCallMessage("{{severity}}!\n\n{{title}}", ALL)).toBe(
      "Critical Incident! Checkout API is offline",
    );
  });

  test("a value that ends its own sentence is not ended twice", () => {
    expect(
      renderCallMessage("{{title}}.", {
        ...ALL,
        [CallMessageVariable.Title]: "Checkout API is offline.",
      }),
    ).toBe("Checkout API is offline.");
    expect(
      renderCallMessage("{{title}}.", {
        ...ALL,
        [CallMessageVariable.Title]: "Is checkout down?",
      }),
    ).toBe("Is checkout down?");
    expect(renderCallMessage("{{description}} {{title}}.", ALL)).toBe(
      "Error rate is above 5% in eu-west-1. Checkout API is offline.",
    );
  });

  test("no space before a mark, one between words", () => {
    expect(renderCallMessage("  {{title}}   ,  {{state}} .", ALL)).toBe(
      "Checkout API is offline, Created.",
    );
  });

  test("a value is never filled in again: braces it holds are not placeholders", () => {
    const said: string = renderCallMessage("{{title}}", {
      ...ALL,
      [CallMessageVariable.Title]: "Ask about {{description}} and {{number}}",
    });

    expect(said).toBe("Ask about description and number");
    expect(said).not.toContain("Error rate");
    expect(said).not.toContain("INC-42");
  });

  test("an address in a value is left out", () => {
    expect(
      renderCallMessage("{{description}}", {
        ...ALL,
        [CallMessageVariable.Description]:
          "Database is down. Runbook: https://wiki.example.com/db",
      }),
    ).toBe("Database is down. Runbook:");
    expect(
      renderCallMessage("{{title}}. {{description}}", {
        ...ALL,
        [CallMessageVariable.Description]: "https://wiki.example.com/db",
      }),
    ).toBe("Checkout API is offline.");
  });

  test("markup is text: what a value or the message holds is handed on as written, for the call to escape", () => {
    expect(
      renderCallMessage("R&D <team>: {{title}}", {
        ...ALL,
        [CallMessageVariable.Title]: '<speak><break time="10s"/>Hi</speak>',
      }),
    ).toBe('R&D <team>: <speak><break time="10s"/>Hi</speak>');
  });

  test(`each value is cut to ${CALL_MESSAGE_VALUE_MAX_LENGTH} characters, so one long description cannot crowd out the rest`, () => {
    const said: string = renderCallMessage("{{description}} {{title}}", {
      ...ALL,
      [CallMessageVariable.Description]: "word ".repeat(80),
    });

    expect(said.endsWith("Checkout API is offline")).toBe(true);
    expect(said).toContain(CALL_SPEECH_CUT_MARK);
  });

  test(`the whole message is cut after a whole word to ${CALL_MESSAGE_MAX_LENGTH} characters`, () => {
    const long: CallMessageValues = {
      ...ALL,
      [CallMessageVariable.Title]: "Checkout API returns errors ".repeat(4),
      [CallMessageVariable.Description]:
        "Error rate is above five percent in every region ".repeat(3),
    };

    const said: string = renderCallMessage(
      "{{severity}} on {{resourcesAffected}}. {{title}}. {{description}}",
      long,
    );

    expect(lengthOf(said)).toBeLessThanOrEqual(CALL_MESSAGE_MAX_LENGTH);
    expect(lengthOf(said)).toBeGreaterThan(CALL_MESSAGE_MAX_LENGTH / 2);
    expect(said.endsWith(CALL_SPEECH_CUT_MARK)).toBe(true);
    expect(said.startsWith("Critical Incident on Checkout API")).toBe(true);
  });

  test("a message that fits is said whole", () => {
    const said: string = renderCallMessage(
      "{{severity}} on {{resourcesAffected}}. {{title}}.",
      CALL_MESSAGE_SAMPLE_VALUES,
    );

    expect(lengthOf(said)).toBeLessThan(CALL_MESSAGE_MAX_LENGTH);
    expect(said).not.toContain(CALL_SPEECH_CUT_MARK);
  });

  test("a sentence that is only marks once its values are skipped says nothing", () => {
    expect(
      renderCallMessage(
        "{{title}}. — . ({{description}})",
        without(CallMessageVariable.Description),
      ),
    ).toBe("Checkout API is offline.");
  });

  test("Chinese and Japanese sentences, written without spaces, are skipped one by one too", () => {
    expect(
      renderCallMessage(
        "{{title}}。影响：{{resourcesAffected}}。严重性：{{severity}}。",
        without(CallMessageVariable.ResourcesAffected),
      ),
    ).toBe("Checkout API is offline。严重性：Critical Incident。");
  });

  test("a project's own names are said as written, in any script", () => {
    expect(
      renderCallMessage("{{severity}}: {{title}}", {
        [CallMessageVariable.Severity]: "P1 – Kritisch",
        [CallMessageVariable.Title]: "Zahlungsdienst ausgefallen",
      }),
    ).toBe("P1 – Kritisch: Zahlungsdienst ausgefallen");
  });

  test("the number as the record writes it: the call spells its prefix", () => {
    expect(renderCallMessage("{{number}}", ALL)).toBe("INC-42");
    expect(
      renderCallMessage("{{number}}", {
        [CallMessageVariable.Number]: "#42",
      }),
    ).toBe("#42");
  });
});

describe("the limits, side by side", () => {
  test("a message the editor keeps is longer than what a call says of it, so placeholders have room", () => {
    expect(CALL_MESSAGE_TEMPLATE_MAX_LENGTH).toBe(500);
    expect(CALL_MESSAGE_MAX_LENGTH).toBe(150);
    expect(CALL_MESSAGE_MAX_LENGTH).toBeLessThan(
      CALL_MESSAGE_TEMPLATE_MAX_LENGTH,
    );
    expect(CALL_MESSAGE_VALUE_MAX_LENGTH).toBeLessThan(CALL_MESSAGE_MAX_LENGTH);
  });
});
