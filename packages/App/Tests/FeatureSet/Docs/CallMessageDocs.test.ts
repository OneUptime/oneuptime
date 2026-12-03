import { readPage } from "./DocsContentSupport";
import { drawnDashboardLabel } from "./DocsDashboardLabels";
import { toLatinDigits } from "./DocsTranslationChecks";
import { anchorInLanguage, sectionInLanguage } from "./NetworkDocsLabels";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import {
  CALL_MESSAGE_COPY,
  CALL_MESSAGE_TITLE,
} from "../../../FeatureSet/Dashboard/src/Components/NotificationMethods/CallMessageWords";
import Project from "Common/Models/DatabaseModels/Project";
import URL from "Common/Types/API/URL";
import { CallRequestMessage, Say } from "Common/Types/Call/CallRequest";
import Permission from "Common/Types/Permission";
import { TemplateVariable } from "Common/Types/Template/TemplateVariable";
import {
  OnCallPageCallRecord,
  buildOnCallPageCallData,
  getOnCallPageCallDetails,
} from "Common/Utils/Call/OnCallPageCall";
import {
  CALL_MESSAGE_MAX_LENGTH,
  CALL_MESSAGE_TEMPLATE_VARIABLES,
  CALL_MESSAGE_VALUE_MAX_LENGTH,
} from "Common/Utils/Call/OnCallPageCallMessage";
import { describe, expect, it } from "@jest/globals";

/*
 * A PROJECT'S CALL MESSAGE (#12547), AS THE DOCS SAY IT, IN EVERY DOCS
 * LANGUAGE.
 *
 *   - How to Reach Me's "What a phone call says" has a paragraph on it: who
 *     writes it and where, by the names the language's Dashboard draws; the
 *     values it can say, as the call knows them; the Dashboard's own
 *     example, with the words the call above says for it, after the keys
 *     and again with them; that a sentence naming a missing value is
 *     skipped, and the title said when nothing is left; how much of it a
 *     call says; and the API field. Each claim is held to the product.
 *   - Project Settings' Notification Channels item names the card among its
 *     More settings, linking to that section at its anchor.
 */

const ON_CALL_RULES: string = "notifications/on-call-rules";
const PROJECT_SETTINGS: string = "configuration/project-settings";
const CALL_SECTION: string = "### What a phone call says";
const CALL_ANCHOR: string = "what-a-phone-call-says";

const LANGUAGES: Array<string> = [...SUPPORTED_DOCS_LANGUAGE_CODES];

// The page the docs' example call is for, as its lines say it.
const EXAMPLE_RECORD: OnCallPageCallRecord = {
  noun: "incident",
  number: "INC-42",
  severityName: "Critical Incident",
  title: "Checkout API is down for customers in Europe",
  resourcesAffected: "Checkout API, payments-db",
};

const RESPONSE_URL: URL = URL.fromString(
  "https://oneuptime.example.com/notification/call/response",
);

// The call for the docs' example, with this message.
function callFor(
  messageTemplate: string | null,
  record: OnCallPageCallRecord = EXAMPLE_RECORD,
): CallRequestMessage["data"] {
  return buildOnCallPageCallData({
    record,
    projectName: "Acme Production",
    messageTemplate,
    responseUrl: RESPONSE_URL,
  });
}

// What a call says about its record after the keys, and again with them.
function details(data: CallRequestMessage["data"]): Say {
  const said: Array<Say> = data.filter((item: unknown): item is Say => {
    return (
      typeof item === "object" &&
      item !== null &&
      "sayMessage" in item &&
      (item as Say).afterPrompt === true &&
      (item as Say).repeated === true
    );
  });

  expect(said).toHaveLength(1);

  return said[0]!;
}

// The words the docs' example message is said as.
const EXAMPLE_SAID: string = details(
  callFor(CALL_MESSAGE_COPY.placeholder),
).sayMessage;

// The paragraph of a language's "What a phone call says" that names the card.
function callMessageParagraph(language: string): string {
  const label: string = `**${drawnDashboardLabel(language, CALL_MESSAGE_TITLE)}**`;
  const paragraphs: Array<string> = sectionInLanguage(
    language,
    ON_CALL_RULES,
    CALL_SECTION,
  )
    .split("\n")
    .filter((line: string): boolean => {
      return line.includes(label);
    });

  expect({ language, label, paragraphs: paragraphs.length }).toEqual({
    language,
    label,
    paragraphs: 1,
  });

  return paragraphs[0]!;
}

describe("the call the docs' example message is for", () => {
  it("is the Dashboard's own example, saying the severity, the resources and the title", () => {
    expect(CALL_MESSAGE_COPY.placeholder).toBe(
      "{{severity}} on {{resourcesAffected}}. {{title}}.",
    );
    expect(EXAMPLE_SAID).toBe(
      "Critical Incident on Checkout API, payments-db. Checkout API is down for customers in Europe.",
    );
  });

  it("is the docs' example call: the same title, said where the message goes", () => {
    const section: string = sectionInLanguage(
      "en",
      ON_CALL_RULES,
      CALL_SECTION,
    );

    expect(section).toContain(`\n${EXAMPLE_RECORD.title}.\n`);
    // With no message, the call says the title in the message's place.
    expect(details(callFor(null)).sayMessage).toBe(`${EXAMPLE_RECORD.title}`);
  });
});

describe("How to Reach Me: what a phone call says, in English", () => {
  const paragraph: string = callMessageParagraph("en");

  it("says who writes the message and where, as the Dashboard draws it", () => {
    expect(paragraph).toContain(
      "A Project Owner or Project Admin can choose what calls say in place of the title, in **Call Message**, folded under **More settings** on **Project Settings → Notifications → Notification Channels**.",
    );
    expect(CALL_MESSAGE_TITLE).toBe("Call Message");
    expect(
      new Project().getColumnAccessControlFor("callMessageTemplate")?.update,
    ).toEqual([Permission.ProjectOwner, Permission.ProjectAdmin]);
  });

  it("names every value a message can say, as the call knows them, in their order", () => {
    const names: Array<string> = CALL_MESSAGE_TEMPLATE_VARIABLES.map(
      (variable: TemplateVariable): string => {
        return `\`{{${variable.name}}}\``;
      },
    );

    expect(paragraph).toContain(
      `A message can say the incident's or alert's ${names.slice(0, -1).join(", ")} and ${names[names.length - 1]!}:`,
    );
  });

  it("says what the call above says for the example, after the keys and again with them", () => {
    expect(paragraph).toContain(
      `with \`${CALL_MESSAGE_COPY.placeholder}\`, the call above says "${EXAMPLE_SAID}" after the keys, and again with them.`,
    );

    const said: Say = details(callFor(CALL_MESSAGE_COPY.placeholder));

    expect(said.afterPrompt).toBe(true);
    expect(said.repeated).toBe(true);
  });

  it("says the rest of the call stays OneUptime's: the message takes the title's place only", () => {
    expect(paragraph).toContain(
      "The rest of the call, from who it is from to the keys and the goodbye, stays OneUptime's, in the language the call is in; the message is said as you write it.",
    );

    const withMessage: CallRequestMessage["data"] = callFor(
      CALL_MESSAGE_COPY.placeholder,
    );
    const withNone: CallRequestMessage["data"] = callFor(null);

    // Everything but the title's place is the same call.
    expect(withMessage.length).toBe(withNone.length);
    withMessage.forEach((item: unknown, index: number): void => {
      if (item === details(withMessage)) {
        return;
      }

      expect(item).toEqual(withNone[index]);
    });
  });

  it("says a sentence naming a missing value is skipped, and the title is said when nothing is left", () => {
    expect(paragraph).toContain(
      "A sentence that names something the incident or alert does not have, such as a description, is skipped, and with nothing left to say, the call says the title.",
    );

    // The example record has no description.
    expect(
      getOnCallPageCallDetails({
        record: EXAMPLE_RECORD,
        messageTemplate:
          "{{description}}. {{severity}} on {{resourcesAffected}}.",
      }),
    ).toBe("Critical Incident on Checkout API, payments-db.");
    expect(
      getOnCallPageCallDetails({
        record: EXAMPLE_RECORD,
        messageTemplate: "Read this: {{description}}.",
      }),
    ).toBe(EXAMPLE_RECORD.title);
  });

  it("says how much of the message and of a value a call says, and that web addresses are left out", () => {
    expect(paragraph).toContain(
      `A call says up to ${CALL_MESSAGE_MAX_LENGTH} characters of the message and ${CALL_MESSAGE_VALUE_MAX_LENGTH} of any one value, cut after a whole word, and leaves out web addresses.`,
    );

    const long: string =
      "Payments are failing for every card in every region ".repeat(6);
    const said: string = getOnCallPageCallDetails({
      record: { ...EXAMPLE_RECORD, description: long },
      messageTemplate: "{{description}}. {{description}}. {{title}}.",
    });

    expect(said.length).toBeLessThanOrEqual(CALL_MESSAGE_MAX_LENGTH);
    expect(said.endsWith("…")).toBe(true);

    expect(
      getOnCallPageCallDetails({
        record: {
          ...EXAMPLE_RECORD,
          description: "See https://status.example.com/checkout for the fix",
        },
        messageTemplate: "{{description}}.",
      }),
    ).toBe("See for the fix.");
  });

  it("names the card's preview and the API field the message is kept in", () => {
    expect(paragraph).toContain(
      "The card shows the call for an example incident as you type.",
    );
    expect(paragraph).toContain(
      "Through the API, the message is the project's `callMessageTemplate`.",
    );
    expect(
      new Project().getTableColumnMetadata("callMessageTemplate"),
    ).toBeDefined();
  });
});

describe.each(LANGUAGES)("%s", (language: string) => {
  it("How to Reach Me names the card where English does, with every value, the example and the API field as written", () => {
    const paragraph: string = callMessageParagraph(language);
    const english: string = callMessageParagraph("en");

    // On the English paragraph's line: the translations lie line for line.
    expect(
      readPage(language, ON_CALL_RULES).split("\n").indexOf(paragraph),
    ).toBe(readPage("en", ON_CALL_RULES).split("\n").indexOf(english));

    for (const variable of CALL_MESSAGE_TEMPLATE_VARIABLES) {
      expect(paragraph).toContain(`\`{{${variable.name}}}\``);
    }

    expect(paragraph).toContain(`\`${CALL_MESSAGE_COPY.placeholder}\``);
    // The message is said as written: the example's words stay English.
    expect(paragraph).toContain(EXAMPLE_SAID);
    expect(paragraph).toContain("`callMessageTemplate`");
    expect(paragraph).toContain(
      `**${drawnDashboardLabel(language, "More settings")}**`,
    );

    const numbers: Array<string> = toLatinDigits(paragraph).match(/\d+/g) || [];

    expect(numbers).toContain(String(CALL_MESSAGE_MAX_LENGTH));
    expect(numbers).toContain(String(CALL_MESSAGE_VALUE_MAX_LENGTH));
  });

  it("Project Settings names the card among Notification Channels' More settings, linking to the section at its anchor", () => {
    const settings: string = readPage(language, PROJECT_SETTINGS);
    const anchor: string | null = anchorInLanguage(
      language,
      ON_CALL_RULES,
      CALL_ANCHOR,
    );
    const link: string = `(/docs/notifications/on-call-rules#${anchor})`;
    // The list item that leads with the page's name.
    const item: string =
      settings.split("\n").find((line: string): boolean => {
        return line.startsWith(
          `- **${drawnDashboardLabel(language, "Notification Channels")}**`,
        );
      }) || "";

    expect(anchor).not.toBeNull();
    expect(item).toContain(
      `**${drawnDashboardLabel(language, CALL_MESSAGE_TITLE)}**`,
    );
    expect({ language, link, linked: item.includes(link) }).toEqual({
      language,
      link,
      linked: true,
    });
  });
});
