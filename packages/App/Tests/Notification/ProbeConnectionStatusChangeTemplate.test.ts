import Handlebars from "handlebars";
import fs from "fs";
import Path from "path";
import Probe, {
  ProbeConnectionStatus,
} from "Common/Models/DatabaseModels/Probe";
import Project from "Common/Models/DatabaseModels/Project";
import User from "Common/Models/DatabaseModels/User";
import DatabaseConfig from "Common/Server/DatabaseConfig";
import ProbeService, {
  ProbeDevicePollsBehind,
} from "Common/Server/Services/ProbeService";
import UserNotificationSettingService from "Common/Server/Services/UserNotificationSettingService";
import URL from "Common/Types/API/URL";
import Dictionary from "Common/Types/Dictionary";
import { EmailEnvelope } from "Common/Types/Email/EmailMessage";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { visibleText } from "Common/Tests/Helpers/HtmlText";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";

/*
 * Registers the product's real helpers on the shared Handlebars instance as
 * a side effect of import, so this suite renders with the helpers
 * MailService renders with. The partials are registered from disk below.
 */
import "../../FeatureSet/Notification/Utils/Handlebars";

/*
 * The probe status email, as its owners read it. A probe's status is
 * Connected, Disconnected or Behind: while it is behind on its network
 * device polls, its devices' monitors keep their last status rather than
 * calling them offline, and its owners are told so once
 * (NetworkDeviceProbeBehindNotice). The vars come from the real builder
 * (ProbeService.notifyOwnersOnStatusChange) and are rendered the way
 * MailService renders them, so a var the template stops reading, or a
 * branch the builder never selects, fails here.
 */

const TEMPLATES_DIR: string = Path.resolve(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Notification",
  "Templates",
);

const DASHBOARD_URL: string = "https://oneuptime.example.com/dashboard";
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const PROBE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const OWNER_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");

// What the email promises on a connection status change, and only then.
const NOTIFIED_ON_CHANGE: string =
  "You will be notified when the status of this probe changes.";

const BEHIND: ProbeDevicePollsBehind = {
  behindSince: new Date("2026-12-03T09:15:00.000Z"),
  behindBy: "21 minutes",
  waitingDeviceCount: 37,
};

let sentEnvelopes: Array<EmailEnvelope> = [];

function render(envelope: EmailEnvelope): string {
  const vars: Dictionary<string | JSONObject> = {
    year: "2026",
    ...envelope.vars,
  };

  return Handlebars.compile(
    fs.readFileSync(
      // The template type names the file, ".hbs" and all.
      Path.resolve(TEMPLATES_DIR, envelope.templateType!),
      { encoding: "utf8" },
    ),
  )(vars).toString();
}

async function emailFor(data: {
  devicePollsBehind?: ProbeDevicePollsBehind | undefined;
}): Promise<string> {
  sentEnvelopes = [];

  await ProbeService.notifyOwnersOnStatusChange({
    probeId: PROBE_ID,
    devicePollsBehind: data.devicePollsBehind,
  });

  expect(sentEnvelopes).toHaveLength(1);

  return render(sentEnvelopes[0]!);
}

beforeAll(() => {
  const partialsDir: string = Path.resolve(TEMPLATES_DIR, "Partials");

  for (const filename of fs.readdirSync(partialsDir)) {
    const matches: RegExpMatchArray | null = filename.match(/^(.*)\.hbs$/);

    if (!matches) {
      continue;
    }

    Handlebars.registerPartial(
      matches[1]!,
      fs.readFileSync(Path.resolve(partialsDir, filename), {
        encoding: "utf8",
      }),
    );
  }
});

beforeEach(() => {
  jest
    .spyOn(DatabaseConfig, "getDashboardUrl")
    .mockImplementation(async (): Promise<URL> => {
      return URL.fromString(DASHBOARD_URL);
    });

  jest
    .spyOn(ProbeService, "findOneById")
    .mockImplementation(async (): Promise<Probe | null> => {
      const project: Project = new Project();
      project.name = "Acme Corp";

      const probe: Probe = new Probe();
      probe.id = PROBE_ID;
      probe.projectId = PROJECT_ID;
      probe.project = project;
      probe.name = "Frankfurt probe";
      probe.connectionStatus = ProbeConnectionStatus.Connected;
      probe.isGlobalProbe = false;
      probe.lastAlive = new Date("2026-12-03T11:59:30.000Z");
      return probe;
    });

  jest
    .spyOn(ProbeService, "getOwners")
    .mockImplementation(async (): Promise<Array<User>> => {
      const owner: User = new User();
      owner.id = OWNER_ID;
      return [owner];
    });

  jest
    .spyOn(UserNotificationSettingService, "sendUserNotification")
    .mockImplementation(
      async (data: { emailEnvelope: EmailEnvelope }): Promise<void> => {
        sentEnvelopes.push(data.emailEnvelope);
      },
    );
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the probe status email of a probe that is Behind", () => {
  test("says it is Behind, and why its devices' monitors keep their status", async () => {
    const text: string = visibleText(
      await emailFor({ devicePollsBehind: BEHIND }),
    );

    expect(text).toContain("Frankfurt probe is Behind");
    expect(text).toContain("Behind");
    expect(text).toContain(
      "37 of its network devices have gone longer than three polling intervals without a poll because the probe is behind by 21 minutes.",
    );
    expect(text).toContain(
      "Their Network Device monitors keep the status of their last poll until the probe polls them, rather than saying the devices are offline",
    );
    expect(text).toContain("The probe's page says what lets it catch up.");
    expect(text).toContain("View Probes");
  });

  // Nobody is told when it catches up, so the email does not promise it.
  test("does not promise a notice when the status changes again", async () => {
    const text: string = visibleText(
      await emailFor({ devicePollsBehind: BEHIND }),
    );

    expect(text).not.toContain(NOTIFIED_ON_CHANGE);
  });
});

describe("the probe status email of a connection status change", () => {
  test("says what it always did: the status, and that a change will be told", async () => {
    const text: string = visibleText(await emailFor({}));

    expect(text).toContain("Frankfurt probe is Connected");
    expect(text).toContain(NOTIFIED_ON_CHANGE);
    expect(text).not.toContain("network devices");
  });
});
