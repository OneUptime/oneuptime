import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import CallService, {
  getCallGatewayMessage,
  getCallVoicemailWords,
} from "../../FeatureSet/Notification/Services/CallService";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import Project from "Common/Models/DatabaseModels/Project";
import DatabaseConfig from "Common/Server/DatabaseConfig";
import EnterpriseEdition from "Common/Server/Enterprise/EnterpriseEdition";
import UserNotificationRuleService from "Common/Server/Services/UserNotificationRuleService";
import LinkedAffectedResources, {
  LinkedAffectedResourceType,
} from "Common/Server/Utils/AffectedResources/LinkedAffectedResources";
import ProductBrandingText from "Common/Server/Utils/ProductBrandingText";
import { getCallTranslator } from "Common/Server/Utils/ServerTranslation";
import Hostname from "Common/Types/API/Hostname";
import Protocol from "Common/Types/API/Protocol";
import CallRequest, { CallRequestMessage } from "Common/Types/Call/CallRequest";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import { MAX_CALL_TWIML_LENGTH } from "Common/Utils/MessageFit";
import {
  DOMParser,
  Element as XmlElement,
  Node as XmlNode,
} from "@xmldom/xmldom";
import type { SpyInstance } from "jest-mock";

/*
 * A PAGE'S CALL WITH THE PROJECT'S OWN CALL MESSAGE, END TO END (#12547).
 *
 * Each call here is written by the worker's real template
 * (UserNotificationRuleService) from a record whose project keeps a call
 * message, and turned into TwiML by the Notification service's real
 * CallService with Twilio's real builder. The TwiML is parsed and read
 * out as a person who picks up hears it: the message where the title was,
 * after the keys and again with them, and nothing else changed. Whatever
 * the message or a value holds is text to the voice - never TwiML, never
 * SSML - and the keys are said, and work, whatever it says.
 */

const NOTIFICATION: ObjectID = new ObjectID(
  "0fa12547-0000-4000-8000-0000000000bb",
);
const TO: Phone = new Phone("+15555550142");

const PROMPT: string = "Press 1 to acknowledge, or 2 to escalate.";

const MESSAGE: string = "{{severity}} on {{resourcesAffected}}. {{title}}.";

function incident(
  messageTemplate: string | null,
  overrides: { title?: string } = {},
): Incident {
  const project: Project = new Project();
  project.name = "Acme Production";

  if (messageTemplate !== null) {
    project.callMessageTemplate = messageTemplate;
  }

  const model: Incident = new Incident();
  model.id = ObjectID.generate();
  model.projectId = ObjectID.generate();
  model.project = project;
  model.title = overrides.title ?? "Checkout API is down";
  model.description = "Error rate is above **5%** in `eu-west-1`.";
  model.incidentNumber = 42;
  model.incidentNumberWithPrefix = "INC-42";
  const severity: IncidentSeverity = new IncidentSeverity();
  severity.name = "Critical Incident";
  model.incidentSeverity = severity;
  const state: IncidentState = new IncidentState();
  state.name = "Created";
  model.currentIncidentState = state;
  return model;
}

function alert(messageTemplate: string): Alert {
  const project: Project = new Project();
  project.name = "Acme Production";
  project.callMessageTemplate = messageTemplate;

  const model: Alert = new Alert();
  model.id = ObjectID.generate();
  model.projectId = ObjectID.generate();
  model.project = project;
  model.title = "CPU above 90% on web-1";
  model.alertNumber = 7;
  model.alertNumberWithPrefix = "ALT-7";
  const severity: AlertSeverity = new AlertSeverity();
  severity.name = "High";
  model.alertSeverity = severity;
  return model;
}

function childrenOf(element: XmlElement): Array<XmlElement> {
  const children: Array<XmlElement> = [];

  for (let index: number = 0; index < element.childNodes.length; index++) {
    const child: XmlNode = element.childNodes[index]!;

    if (child.nodeType === child.ELEMENT_NODE) {
      children.push(child as XmlElement);
    }
  }

  return children;
}

interface Script {
  twiml: string;
  // Every element the TwiML holds, by its tag, in order, at every depth.
  tags: Array<string>;
  // What the call says inside its <Gather>, a pause written "(pause)".
  heard: Array<string>;
  // What it says once nobody pressed a key.
  noInput: Array<string>;
}

function tagsOf(element: XmlElement): Array<string> {
  return [
    element.tagName,
    ...childrenOf(element).flatMap((child: XmlElement): Array<string> => {
      return tagsOf(child);
    }),
  ];
}

// What a call says, as TwiML the Notification service would place it with.
function scriptOf(callRequest: CallRequestMessage): Script {
  const twiml: string = CallService.generateTwimlForCall(
    ProductBrandingText.brandCallRequest(callRequest),
    { userOnCallLogTimelineId: NOTIFICATION },
  );

  const response: XmlElement = new DOMParser().parseFromString(
    twiml,
    "text/xml",
  ).documentElement!;

  const script: Script = {
    twiml: twiml,
    tags: tagsOf(response),
    heard: [],
    noInput: [],
  };

  for (const element of childrenOf(response)) {
    if (element.tagName === "Gather") {
      for (const child of childrenOf(element)) {
        script.heard.push(
          child.tagName === "Pause" ? "(pause)" : child.textContent || "",
        );
      }
    } else if (element.tagName === "Say") {
      script.noInput.push(element.textContent || "");
    }
  }

  return script;
}

const service: typeof UserNotificationRuleService = UserNotificationRuleService;

let readForIncident: SpyInstance<
  typeof LinkedAffectedResources.readForIncident
>;

beforeEach(() => {
  jest.spyOn(EnterpriseEdition, "getProductBranding").mockReturnValue(null);
  jest
    .spyOn(DatabaseConfig, "getHost")
    .mockResolvedValue(new Hostname("oneuptime.example.com"));
  jest
    .spyOn(DatabaseConfig, "getHttpProtocol")
    .mockResolvedValue(Protocol.HTTPS);
  readForIncident = jest
    .spyOn(LinkedAffectedResources, "readForIncident")
    .mockResolvedValue([
      {
        type: LinkedAffectedResourceType.Monitor,
        id: "monitor-1",
        name: "Checkout API",
      },
      {
        type: LinkedAffectedResourceType.Host,
        id: "host-1",
        name: "payments-db",
      },
    ]);
  jest.spyOn(LinkedAffectedResources, "readForAlert").mockResolvedValue([]);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a page's call with the project's call message", () => {
  test("says the message after the keys, and again with them; everything else as before", async () => {
    const script: Script = scriptOf(
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident(MESSAGE),
        NOTIFICATION,
      ),
    );

    expect(script.heard).toEqual([
      "This is a call from Acme Production.",
      "A new Critical Incident has been created: I N C 42.",
      PROMPT,
      "Critical Incident on Checkout API, payments-db. Checkout API is down.",
      "(pause)",
      "A new Critical Incident has been created: I N C 42.",
      "Critical Incident on Checkout API, payments-db. Checkout API is down.",
      PROMPT,
    ]);
    expect(script.noInput).toEqual([
      "You did not press a key, so this incident is not acknowledged. Good bye.",
    ]);
  });

  test("its keys are the same keys: one digit, gathered while every word is said", async () => {
    const before: Script = scriptOf(
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident(null),
        NOTIFICATION,
      ),
    );
    const after: Script = scriptOf(
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident(MESSAGE),
        NOTIFICATION,
      ),
    );

    expect(after.tags).toEqual(before.tags);

    const gatherOf: (twiml: string) => string = (twiml: string): string => {
      return twiml.match(/<Gather[^>]*>/)![0];
    };

    expect(gatherOf(after.twiml)).toBe(gatherOf(before.twiml));
    expect(gatherOf(after.twiml)).toContain('numDigits="1"');
  });

  test("a project with no message hears the title, exactly as before", async () => {
    const script: Script = scriptOf(
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident(null),
        NOTIFICATION,
      ),
    );

    expect(script.heard[3]).toBe("Checkout API is down");
    expect(readForIncident).not.toHaveBeenCalled();
  });

  test("a message with nothing to say for this record says the title", async () => {
    const script: Script = scriptOf(
      await service.generateCallTemplateForAlertCreated(
        TO,
        alert("Affects {{resourcesAffected}}."),
        NOTIFICATION,
      ),
    );

    expect(script.heard).toEqual([
      "This is a call from Acme Production.",
      "A new High alert has been created: A L T 7.",
      PROMPT,
      "CPU above 90% on web-1",
      "(pause)",
      "A new High alert has been created: A L T 7.",
      "CPU above 90% on web-1",
      PROMPT,
    ]);
  });

  test("the number the message names is spelled, as in the headline", async () => {
    const script: Script = scriptOf(
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident("{{number}} is {{state}}: {{title}}."),
        NOTIFICATION,
      ),
    );

    expect(script.heard[3]).toBe("I N C 42 is Created: Checkout API is down.");
  });

  test("the description is said as words", async () => {
    const script: Script = scriptOf(
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident("{{description}}"),
        NOTIFICATION,
      ),
    );

    expect(script.heard[3]).toBe("Error rate is above 5% in eu-west-1.");
  });
});

describe("whatever a message or a value holds is text to the voice", () => {
  const HOSTILE_TITLE: string =
    '</Say><Dial>+19005550100</Dial><Say>R&D <break time="10s"/> ]]> &amp;';

  test("a title with markup, said through the message, is escaped: no element is added, the keys stay", async () => {
    const before: Script = scriptOf(
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident(null),
        NOTIFICATION,
      ),
    );
    const script: Script = scriptOf(
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident("Hear this: {{title}}", { title: HOSTILE_TITLE }),
        NOTIFICATION,
      ),
    );

    expect(script.tags).toEqual(before.tags);
    expect(script.tags).not.toContain("Dial");
    expect(script.tags).not.toContain("break");
    expect(script.twiml).not.toContain("<Dial>");
    expect(script.heard[2]).toBe(PROMPT);
    expect(script.heard[3]).toContain("<Dial>+19005550100</Dial>");
    expect(script.heard[3]).toContain('R&D <break time="10s"/> ]]> &amp;');
    expect(script.heard[script.heard.length - 1]).toBe(PROMPT);
  });

  test("the longest message, all of it characters TwiML escapes, still makes a call Twilio takes, keys and all", async () => {
    const script: Script = scriptOf(
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident(`${"<&> ".repeat(60)}{{title}}`, {
          title: `${'"<&>" '.repeat(20)}`,
        }),
        NOTIFICATION,
      ),
    );

    expect(script.twiml.length).toBeLessThanOrEqual(MAX_CALL_TWIML_LENGTH);
    expect(script.heard[2]).toBe(PROMPT);
    expect(script.heard[script.heard.length - 1]).toBe(PROMPT);
    expect(script.noInput).toEqual([
      "You did not press a key, so this incident is not acknowledged. Good bye.",
    ]);
  });

  test("markup the project wrote into its message is said as written, as text", async () => {
    const script: Script = scriptOf(
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident(
          '<speak><prosody rate="x-slow">{{title}}</prosody></speak> & go',
        ),
        NOTIFICATION,
      ),
    );

    expect(script.tags).not.toContain("speak");
    expect(script.tags).not.toContain("prosody");
    expect(script.heard[3]).toBe(
      '<speak><prosody rate="x-slow">Checkout API is down</prosody></speak> & go',
    );
  });
});

describe("what else the call says carries the message", () => {
  test("the message left on voicemail repeats it, its number spelled", async () => {
    const call: CallRequest =
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident("{{number}}: {{title}}"),
        NOTIFICATION,
      );

    expect(getCallVoicemailWords(call)).toBe(
      "This is a call from Acme Production. A new Critical Incident has been created: I N C 42. I N C 42: Checkout API is down.",
    );
  });

  test("a call and SMS gateway is handed the message as words", async () => {
    const call: CallRequest =
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident(MESSAGE),
        NOTIFICATION,
      );

    expect(getCallGatewayMessage(call)).toBe(
      "This is a call from Acme Production. A new Critical Incident has been created: INC-42. Critical Incident on Checkout API, payments-db. Checkout API is down.",
    );
  });

  test("a call in the person's language says OneUptime's words in it, and the message as written", async () => {
    const call: CallRequest =
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident(MESSAGE),
        NOTIFICATION,
        undefined,
        undefined,
        undefined,
        getCallTranslator("de"),
      );

    const german: Script = scriptOf({
      data: call.inLanguage!.data,
    } as CallRequestMessage);

    expect(german.heard[0]).not.toBe("This is a call from Acme Production.");
    expect(german.heard).toContain(
      "Critical Incident on Checkout API, payments-db. Checkout API is down.",
    );
    expect(
      german.heard.indexOf(
        "Critical Incident on Checkout API, payments-db. Checkout API is down.",
      ),
    ).toBeGreaterThan(
      german.heard.findIndex((said: string): boolean => {
        return said.includes("1") && said.includes("2");
      }),
    );
  });
});
