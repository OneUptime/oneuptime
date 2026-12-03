/*
 * A PAGE'S CALL SAYS THE PROJECT'S OWN CALL MESSAGE (#12547), FROM THE
 * RECORD THE WORKER READ.
 *
 * The worker reads the project's message with the record a page is about
 * (Project.callMessageTemplate), and fills it with what the record holds:
 * its title, severity, state, number, its description - Markdown made
 * words - and the names of the resources it affects, as its Affected
 * Resources card lists them, for an episode those of its members. What
 * takes a read of its own is read only when the message says it, and a
 * read that fails costs the message its sentence, never the call.
 */
jest.mock("isolated-vm", () => {
  return {};
});

import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertEpisodeMember from "../../../Models/DatabaseModels/AlertEpisodeMember";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeMember from "../../../Models/DatabaseModels/IncidentEpisodeMember";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import Project from "../../../Models/DatabaseModels/Project";
import DatabaseConfig from "../../../Server/DatabaseConfig";
import AlertEpisodeMemberService from "../../../Server/Services/AlertEpisodeMemberService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertService from "../../../Server/Services/AlertService";
import IncidentEpisodeMemberService from "../../../Server/Services/IncidentEpisodeMemberService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentService from "../../../Server/Services/IncidentService";
import UserNotificationRuleService from "../../../Server/Services/UserNotificationRuleService";
import LinkedAffectedResources, {
  LinkedAffectedResource,
  LinkedAffectedResourceType,
} from "../../../Server/Utils/AffectedResources/LinkedAffectedResources";
import logger from "../../../Server/Utils/Logger";
import { getCallTranslator } from "../../../Server/Utils/ServerTranslation";
import Hostname from "../../../Types/API/Hostname";
import Protocol from "../../../Types/API/Protocol";
import CallRequest, {
  CallRequestMessage,
  GatherInput,
  Say,
} from "../../../Types/Call/CallRequest";
import ObjectID from "../../../Types/ObjectID";
import Phone from "../../../Types/Phone";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

const NOTIFICATION: ObjectID = new ObjectID(
  "0fa12547-0000-4000-8000-000000000001",
);
const PROJECT: ObjectID = new ObjectID("0fa12547-0000-4000-8000-000000000002");
const RECORD: ObjectID = new ObjectID("0fa12547-0000-4000-8000-000000000003");
const MEMBER_ONE: ObjectID = new ObjectID(
  "0fa12547-0000-4000-8000-000000000004",
);
const MEMBER_TWO: ObjectID = new ObjectID(
  "0fa12547-0000-4000-8000-000000000005",
);
const TO: Phone = new Phone("+15555550142");

const RESOURCES: Array<LinkedAffectedResource> = [
  {
    type: LinkedAffectedResourceType.Monitor,
    id: "monitor-1",
    name: "Checkout API",
  },
  { type: LinkedAffectedResourceType.Host, id: "host-1", name: "payments-db" },
  // Named once, as the email's Resources Affected row names it.
  {
    type: LinkedAffectedResourceType.Service,
    id: "svc-1",
    name: "payments-db",
  },
];

const MESSAGE: string = "{{severity}} on {{resourcesAffected}}. {{title}}.";

const service: typeof UserNotificationRuleService = UserNotificationRuleService;

let readForIncident: jest.SpyInstance;
let readForAlert: jest.SpyInstance;
let readForIncidents: jest.SpyInstance;
let readForAlerts: jest.SpyInstance;
let alertMembers: jest.SpyInstance;
let incidentMembers: jest.SpyInstance;

beforeEach(() => {
  jest
    .spyOn(DatabaseConfig, "getHost")
    .mockResolvedValue(new Hostname("oneuptime.example.com"));
  jest
    .spyOn(DatabaseConfig, "getHttpProtocol")
    .mockResolvedValue(Protocol.HTTPS);
  readForIncident = jest
    .spyOn(LinkedAffectedResources, "readForIncident")
    .mockResolvedValue(RESOURCES as never);
  readForAlert = jest
    .spyOn(LinkedAffectedResources, "readForAlert")
    .mockResolvedValue(RESOURCES as never);
  readForIncidents = jest
    .spyOn(LinkedAffectedResources, "readForIncidents")
    .mockResolvedValue(RESOURCES as never);
  readForAlerts = jest
    .spyOn(LinkedAffectedResources, "readForAlerts")
    .mockResolvedValue(RESOURCES as never);
  alertMembers = jest
    .spyOn(AlertEpisodeMemberService, "findBy")
    .mockImplementation((async () => {
      return [MEMBER_ONE, MEMBER_TWO].map((id: ObjectID) => {
        const member: AlertEpisodeMember = new AlertEpisodeMember();
        member.alertId = id;
        return member;
      });
    }) as never);
  incidentMembers = jest
    .spyOn(IncidentEpisodeMemberService, "findBy")
    .mockImplementation((async () => {
      return [MEMBER_ONE, MEMBER_TWO].map((id: ObjectID) => {
        const member: IncidentEpisodeMember = new IncidentEpisodeMember();
        member.incidentId = id;
        return member;
      });
    }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function project(messageTemplate?: string | null): Project {
  const model: Project = new Project();
  model.name = "Acme Production";

  if (messageTemplate !== undefined) {
    model.callMessageTemplate = messageTemplate as string;
  }

  return model;
}

function incident(
  messageTemplate?: string | null,
  overrides: { description?: string } = {},
): Incident {
  const model: Incident = new Incident();
  model.id = RECORD;
  model.projectId = PROJECT;
  model.project = project(messageTemplate);
  model.title = "Checkout API is down";
  model.description =
    overrides.description ??
    "**Error rate** is above [5%](https://grafana.example.com/d/1) in `eu-west-1`.";
  model.incidentNumber = 42;
  model.incidentNumberWithPrefix = "INC-42";
  const severity: IncidentSeverity = new IncidentSeverity();
  severity.name = "Critical Incident";
  model.incidentSeverity = severity;
  const state: IncidentState = new IncidentState();
  state.name = "Investigating";
  model.currentIncidentState = state;
  return model;
}

function alert(messageTemplate?: string | null): Alert {
  const model: Alert = new Alert();
  model.id = RECORD;
  model.projectId = PROJECT;
  model.project = project(messageTemplate);
  model.title = "CPU above 90% on web-1";
  model.description = "CPU has been above 90% for 10 minutes.";
  model.alertNumber = 7;
  model.alertNumberWithPrefix = "ALT-7";
  const severity: AlertSeverity = new AlertSeverity();
  severity.name = "High";
  model.alertSeverity = severity;
  const state: AlertState = new AlertState();
  state.name = "Created";
  model.currentAlertState = state;
  return model;
}

function alertEpisode(messageTemplate?: string | null): AlertEpisode {
  const model: AlertEpisode = new AlertEpisode();
  model.id = RECORD;
  model.projectId = PROJECT;
  model.project = project(messageTemplate);
  model.title = "Disk filling up";
  model.episodeNumber = 4;
  model.episodeNumberWithPrefix = "AE-4";
  const severity: AlertSeverity = new AlertSeverity();
  severity.name = "Low";
  model.alertSeverity = severity;
  const state: AlertState = new AlertState();
  state.name = "Acknowledged";
  model.currentAlertState = state;
  return model;
}

function incidentEpisode(messageTemplate?: string | null): IncidentEpisode {
  const model: IncidentEpisode = new IncidentEpisode();
  model.id = RECORD;
  model.projectId = PROJECT;
  model.project = project(messageTemplate);
  model.title = "Payments degraded";
  model.episodeNumber = 2;
  model.episodeNumberWithPrefix = "IE-2";
  const severity: IncidentSeverity = new IncidentSeverity();
  severity.name = "Major Incident";
  model.incidentSeverity = severity;
  const state: IncidentState = new IncidentState();
  state.name = "Created";
  model.currentIncidentState = state;
  return model;
}

// What the call says about its record after the keys, the first time.
function detailsOf(data: CallRequestMessage["data"]): Say | undefined {
  return (data as Array<Say>).find((item: Say): boolean => {
    return Boolean(item.afterPrompt);
  });
}

function promptOf(data: CallRequestMessage["data"]): GatherInput {
  return data.find((item: unknown): boolean => {
    return Boolean((item as GatherInput).numDigits);
  }) as GatherInput;
}

describe("a project with no call message", () => {
  test("its calls say the title, as before, and read nothing more", async () => {
    for (const messageTemplate of [undefined, null, "", "   "]) {
      const call: CallRequest =
        await service.generateCallTemplateForIncidentCreated(
          TO,
          incident(messageTemplate),
          NOTIFICATION,
        );

      expect(detailsOf(call.data)).toEqual({
        sayMessage: "Checkout API is down",
        afterPrompt: true,
        repeated: true,
      });
    }

    expect(readForIncident).not.toHaveBeenCalled();
  });
});

describe("a project's call message, for each kind of record", () => {
  test("an incident: its severity, the resources it affects and its title", async () => {
    const call: CallRequest =
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident(MESSAGE),
        NOTIFICATION,
      );

    expect(detailsOf(call.data)).toEqual({
      sayMessage:
        "Critical Incident on Checkout API, payments-db. Checkout API is down.",
      afterPrompt: true,
      repeated: true,
    });
    expect(readForIncident).toHaveBeenCalledTimes(1);
    expect(readForIncident.mock.calls[0]![0]).toMatchObject({
      projectId: PROJECT,
      incidentId: RECORD,
    });
  });

  test("an alert: the series it fired for names it ahead of its monitor, as its emails do", async () => {
    const model: Alert = alert(MESSAGE);
    model.seriesLabels = { "k8s.pod.name": "checkout-7d9f" };

    const call: CallRequest = await service.generateCallTemplateForAlertCreated(
      TO,
      model,
      NOTIFICATION,
    );

    const said: string = detailsOf(call.data)!.sayMessage;

    expect(said.startsWith("High on ")).toBe(true);
    expect(said).toContain("checkout-7d9f");
    expect(said).toContain("payments-db");
    expect(said).not.toContain("Checkout API,");
    expect(said.endsWith("CPU above 90% on web-1.")).toBe(true);
    expect(readForAlert.mock.calls[0]![0]).toMatchObject({
      projectId: PROJECT,
      alertId: RECORD,
    });
  });

  test("an alert episode: the resources its alerts affect", async () => {
    const call: CallRequest =
      await service.generateCallTemplateForAlertEpisodeCreated(
        TO,
        alertEpisode("{{state}}: {{title}}, on {{resourcesAffected}}."),
        NOTIFICATION,
      );

    expect(detailsOf(call.data)!.sayMessage).toBe(
      "Acknowledged: Disk filling up, on Checkout API, payments-db.",
    );
    expect(alertMembers.mock.calls[0]![0]).toMatchObject({
      query: { alertEpisodeId: RECORD },
      props: { isRoot: true },
    });
    expect(readForAlerts.mock.calls[0]![0]).toMatchObject({
      projectId: PROJECT,
      alertIds: [MEMBER_ONE, MEMBER_TWO],
    });
  });

  test("an incident episode: the resources its incidents affect", async () => {
    const call: CallRequest =
      await service.generateCallTemplateForIncidentEpisodeCreated(
        TO,
        incidentEpisode("{{severity}} on {{resourcesAffected}}."),
        NOTIFICATION,
      );

    expect(detailsOf(call.data)!.sayMessage).toBe(
      "Major Incident on Checkout API, payments-db.",
    );
    expect(incidentMembers.mock.calls[0]![0]).toMatchObject({
      query: { incidentEpisodeId: RECORD },
      props: { isRoot: true },
    });
    expect(readForIncidents.mock.calls[0]![0]).toMatchObject({
      projectId: PROJECT,
      incidentIds: [MEMBER_ONE, MEMBER_TWO],
    });
  });

  test("an episode with no members skips the sentence that names its resources", async () => {
    alertMembers.mockImplementation((async () => {
      return [];
    }) as never);
    readForAlerts.mockResolvedValue([] as never);

    const call: CallRequest =
      await service.generateCallTemplateForAlertEpisodeCreated(
        TO,
        alertEpisode("Affects {{resourcesAffected}}. {{title}}."),
        NOTIFICATION,
      );

    expect(detailsOf(call.data)!.sayMessage).toBe("Disk filling up.");
  });
});

describe("what takes a read of its own", () => {
  test("the resources are read only for a message that says them", async () => {
    await service.generateCallTemplateForIncidentCreated(
      TO,
      incident("{{title}}. {{state}}."),
      NOTIFICATION,
    );
    await service.generateCallTemplateForAlertCreated(
      TO,
      alert("{{title}}."),
      NOTIFICATION,
    );
    await service.generateCallTemplateForAlertEpisodeCreated(
      TO,
      alertEpisode("{{title}}."),
      NOTIFICATION,
    );
    await service.generateCallTemplateForIncidentEpisodeCreated(
      TO,
      incidentEpisode("{{title}}."),
      NOTIFICATION,
    );

    expect(readForIncident).not.toHaveBeenCalled();
    expect(readForAlert).not.toHaveBeenCalled();
    expect(readForAlerts).not.toHaveBeenCalled();
    expect(readForIncidents).not.toHaveBeenCalled();
    expect(alertMembers).not.toHaveBeenCalled();
    expect(incidentMembers).not.toHaveBeenCalled();
  });

  test("the description is said as words: its Markdown and its links' addresses are not read out", async () => {
    const call: CallRequest =
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident("{{description}}"),
        NOTIFICATION,
      );

    expect(detailsOf(call.data)!.sayMessage).toBe(
      "Error rate is above 5% in eu-west-1.",
    );
  });

  test("a description that is only an address says nothing, and its sentence is skipped", async () => {
    const call: CallRequest =
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident("{{title}}. {{description}}", {
          description: "https://runbooks.example.com/checkout",
        }),
        NOTIFICATION,
      );

    expect(detailsOf(call.data)!.sayMessage).toBe("Checkout API is down.");
  });

  test("a read that fails costs the message its sentence, never the call", async () => {
    readForIncident.mockRejectedValue(new Error("connection reset"));
    const logged: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((() => {}) as never);

    const call: CallRequest =
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident(MESSAGE),
        NOTIFICATION,
      );

    expect(detailsOf(call.data)!.sayMessage).toBe("Checkout API is down.");
    expect(promptOf(call.data).introMessage).toBe(
      "Press 1 to acknowledge, or 2 to escalate.",
    );
    expect(logged).toHaveBeenCalled();
  });
});

describe("the rest of the call is OneUptime's", () => {
  test("who calls, the headline, the keys and the goodbye are as they were", async () => {
    const before: CallRequest =
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident(),
        NOTIFICATION,
      );
    const after: CallRequest =
      await service.generateCallTemplateForIncidentCreated(
        TO,
        incident(MESSAGE),
        NOTIFICATION,
      );

    expect((after.data as Array<Say>).slice(0, 2)).toEqual(
      (before.data as Array<Say>).slice(0, 2),
    );
    expect(promptOf(after.data)).toEqual(promptOf(before.data));
  });

  test("a person who reads another language hears OneUptime's words in it, and the message as the project wrote it", async () => {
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

    expect(call.inLanguage).toBeDefined();
    expect(detailsOf(call.inLanguage!.data)!.sayMessage).toBe(
      "Critical Incident on Checkout API, payments-db. Checkout API is down.",
    );
    expect(promptOf(call.inLanguage!.data).introMessage).not.toBe(
      promptOf(call.data).introMessage,
    );
    // The English call a Notification service without the language says.
    expect(detailsOf(call.data)!.sayMessage).toBe(
      "Critical Incident on Checkout API, payments-db. Checkout API is down.",
    );
    // Read once for the call, however many languages it is written in.
    expect(readForIncident).toHaveBeenCalledTimes(1);
  });
});

/*
 * The record a page is about is read once for all of its messages
 * (readIncidentOfAPage and the others, #12333), and the project's call
 * message is read with it: a read that left it out would have every call
 * say the title, whatever the project wrote. The database here gives the
 * message only to a read whose select asks for it.
 */
describe("the record a page is about is read with the project's call message", () => {
  type RecordRead = {
    id?: ObjectID | undefined;
    select?: { project?: Record<string, unknown> | undefined } | undefined;
  };

  type PagedRecord = Incident | Alert | AlertEpisode | IncidentEpisode;

  function readAsTheDatabaseDoes(
    record: PagedRecord,
  ): (read: RecordRead) => Promise<PagedRecord> {
    return async (read: RecordRead): Promise<PagedRecord> => {
      if (!read.select?.project?.["callMessageTemplate"]) {
        record.project = project();
      }

      return record;
    };
  }

  function expectReadWithTheMessage(reads: jest.SpyInstance): void {
    expect(reads).toHaveBeenCalledTimes(1);
    expect(reads.mock.calls[0]![0]).toMatchObject({
      id: RECORD,
      props: { isRoot: true },
      select: { project: { name: true, callMessageTemplate: true } },
    });
  }

  test("an incident's page", async () => {
    const reads: jest.SpyInstance = jest
      .spyOn(IncidentService, "findOneById")
      .mockImplementation(readAsTheDatabaseDoes(incident(MESSAGE)) as never);

    const read: Incident | null = await service.readIncidentOfAPage(RECORD);
    const call: CallRequest =
      await service.generateCallTemplateForIncidentCreated(
        TO,
        read!,
        NOTIFICATION,
      );

    expectReadWithTheMessage(reads);
    expect(detailsOf(call.data)!.sayMessage).toBe(
      "Critical Incident on Checkout API, payments-db. Checkout API is down.",
    );
  });

  test("an alert's page", async () => {
    const reads: jest.SpyInstance = jest
      .spyOn(AlertService, "findOneById")
      .mockImplementation(readAsTheDatabaseDoes(alert(MESSAGE)) as never);

    const read: Alert | null = await service.readAlertOfAPage(RECORD);
    const call: CallRequest = await service.generateCallTemplateForAlertCreated(
      TO,
      read!,
      NOTIFICATION,
    );

    expectReadWithTheMessage(reads);
    expect(detailsOf(call.data)!.sayMessage).toBe(
      "High on Checkout API, payments-db. CPU above 90% on web-1.",
    );
  });

  test("an alert episode's page", async () => {
    const reads: jest.SpyInstance = jest
      .spyOn(AlertEpisodeService, "findOneById")
      .mockImplementation(
        readAsTheDatabaseDoes(alertEpisode(MESSAGE)) as never,
      );

    const read: AlertEpisode | null =
      await service.readAlertEpisodeOfAPage(RECORD);
    const call: CallRequest =
      await service.generateCallTemplateForAlertEpisodeCreated(
        TO,
        read!,
        NOTIFICATION,
      );

    expectReadWithTheMessage(reads);
    expect(detailsOf(call.data)!.sayMessage).toBe(
      "Low on Checkout API, payments-db. Disk filling up.",
    );
  });

  test("an incident episode's page", async () => {
    const reads: jest.SpyInstance = jest
      .spyOn(IncidentEpisodeService, "findOneById")
      .mockImplementation(
        readAsTheDatabaseDoes(incidentEpisode(MESSAGE)) as never,
      );

    const read: IncidentEpisode | null =
      await service.readIncidentEpisodeOfAPage(RECORD);
    const call: CallRequest =
      await service.generateCallTemplateForIncidentEpisodeCreated(
        TO,
        read!,
        NOTIFICATION,
      );

    expectReadWithTheMessage(reads);
    expect(detailsOf(call.data)!.sayMessage).toBe(
      "Major Incident on Checkout API, payments-db. Payments degraded.",
    );
  });

  test("a project with no message: the same read, and the call says the title", async () => {
    const reads: jest.SpyInstance = jest
      .spyOn(IncidentService, "findOneById")
      .mockImplementation(readAsTheDatabaseDoes(incident(null)) as never);

    const read: Incident | null = await service.readIncidentOfAPage(RECORD);
    const call: CallRequest =
      await service.generateCallTemplateForIncidentCreated(
        TO,
        read!,
        NOTIFICATION,
      );

    expectReadWithTheMessage(reads);
    expect(detailsOf(call.data)!.sayMessage).toBe("Checkout API is down");
    expect(readForIncident).not.toHaveBeenCalled();
  });
});
