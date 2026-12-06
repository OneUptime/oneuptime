/**
 * @jest-environment-options {"customExportConditions": ["node", "node-addons"]}
 */

import SafeWebhookRequest from "../../../Server/Utils/SafeWebhookRequest";
import OutboundProxyAgents from "../../../Server/Utils/OutboundProxyAgents";
import type { DatabaseTriggerType } from "../../../Server/Types/Database/Hooks";
import type { JSONObject } from "../../../Types/JSON";
import type EmailMessage from "../../../Types/Email/EmailMessage";
import type ObjectIDType from "../../../Types/ObjectID";
import type APIType from "../../../Utils/API";
import type URLType from "../../../Types/API/URL";
import type EmailType from "../../../Types/Email";
import {
  LocalHttpServer,
  PROXY_HOST_NAME,
  approveOnLoopback,
  clearOutboundProxyEnvironmentForEachTest,
} from "../TestingUtils/OutboundProxyFixture";
import { startEachTestOnSelfHostedEgressPolicy } from "./EgressPolicyEnvironment";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import axios, { AxiosRequestConfig } from "axios";
import dns from "dns";

jest.mock("../../../Server/Utils/Logger");

/*
 * BEHIND AN OUTBOUND PROXY, ONEUPTIME'S CALLS TO ITS OWN SERVICES GO
 * DIRECTLY, AND A WEBHOOK STILL GOES THROUGH THE PROXY (#12973).
 *
 * HTTP_PROXY is set and NO_PROXY names nothing, as an operator who sets the
 * proxy and nothing else leaves it. Real requests, to servers on this
 * machine (OutboundProxyFixture), sent by the code that sends them on a
 * server:
 *
 *   - an email a worker hands the app's notification API (MailService), and
 *     a record's workflow event (DatabaseService.onTriggerWorkflow), both to
 *     SERVER_APP_HOSTNAME, a name only this test's DNS knows;
 *   - telemetry handed to the telemetry writer at its Kubernetes Service
 *     name, which no setting names;
 *   - a webhook to a host outside (SafeWebhookRequest), which must still go
 *     through the proxy.
 *
 * The proxy records every request it is sent. Before #12973, the first
 * three reached it - and the cluster key with them - and failed there.
 */

clearOutboundProxyEnvironmentForEachTest();
startEachTestOnSelfHostedEgressPolicy();

// Names only this test's DNS answers, at the servers below.
const APP_HOST_NAME: string = "oneuptime-app.internal.test";
const TELEMETRY_WRITER_HOST_NAME: string =
  "oneuptime-telemetry-writer.monitoring.svc.cluster.local";
const OWN_HOST_NAMES: ReadonlyArray<string> = [
  APP_HOST_NAME,
  TELEMETRY_WRITER_HOST_NAME,
];

const PROJECT_ID: string = "6ba7b810-9dad-41d1-80b4-00c04fd4b200";
const MONITOR_ID: string = "6ba7b810-9dad-41d1-80b4-00c04fd4b201";

const SETTINGS: ReadonlyArray<string> = ["SERVER_APP_HOSTNAME", "APP_PORT"];

// What the sending code is, loaded with this test's SERVER_APP_HOSTNAME.
interface OwnServiceCallers {
  mail: {
    sendMail: (
      mail: EmailMessage,
      options?: { timeoutInMs?: number | undefined },
    ) => Promise<unknown>;
  };
  monitorEvents: {
    onTriggerWorkflow: (
      id: ObjectIDType,
      projectId: ObjectIDType,
      triggerType: DatabaseTriggerType,
      miscData?: JSONObject | undefined,
      options?: {
        isListenedTo: boolean;
        precomputedPrivacy?: { isPrivate: boolean } | undefined;
      },
    ) => Promise<void>;
  };
  api: typeof APIType;
  url: typeof URLType;
  email: typeof EmailType;
  objectId: typeof ObjectIDType;
  agents: typeof OutboundProxyAgents;
}

const app: LocalHttpServer = new LocalHttpServer("127.0.0.1", "app");
const telemetryWriter: LocalHttpServer = new LocalHttpServer(
  "127.0.0.1",
  "telemetry-writer",
);
const proxy: LocalHttpServer = new LocalHttpServer("127.0.0.1", "proxy");

const savedSettings: Record<string, string | undefined> = {};
let callers: OwnServiceCallers;
let browserAdapter: AxiosRequestConfig["adapter"] = undefined;

/*
 * EnvironmentConfig reads SERVER_APP_HOSTNAME and APP_PORT as it loads, so
 * the code that sends is loaded afresh after they are set, with axios's
 * Node adapter, as on a server.
 */
function loadOwnServiceCallers(): OwnServiceCallers {
  let loaded: OwnServiceCallers | undefined = undefined;

  jest.isolateModules(() => {
    /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    const isolatedAxios: typeof axios = require("axios");
    isolatedAxios.defaults.adapter = "http";

    const DatabaseService: new (
      model: unknown,
    ) => OwnServiceCallers["monitorEvents"] =
      require("../../../Server/Services/DatabaseService").default;
    const Monitor: unknown =
      require("../../../Models/DatabaseModels/Monitor").default;

    loaded = {
      mail: require("../../../Server/Services/MailService").default,
      monitorEvents: new DatabaseService(Monitor),
      api: require("../../../Utils/API").default,
      url: require("../../../Types/API/URL").default,
      email: require("../../../Types/Email").default,
      objectId: require("../../../Types/ObjectID").default,
      agents: require("../../../Server/Utils/OutboundProxyAgents").default,
    };
    /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
  });

  if (!loaded) {
    throw new Error("The code that sends did not load");
  }

  return loaded;
}

/*
 * This machine's DNS, with OneUptime's own names answered at the servers
 * here: the address a request sent directly connects to. Every other name -
 * the proxy's own, "localhost" - is looked up as ever.
 */
function answerOwnNamesHere(): void {
  const lookup: typeof dns.lookup = dns.lookup;

  jest.spyOn(dns, "lookup").mockImplementation(((
    hostname: string,
    options: unknown,
    callback?: unknown,
  ): void => {
    if (!OWN_HOST_NAMES.includes(hostname)) {
      (lookup as unknown as (...args: Array<unknown>) => void).call(
        dns,
        hostname,
        options,
        callback,
      );
      return;
    }

    const done: (...args: Array<unknown>) => void = (
      typeof options === "function" ? options : callback
    ) as (...args: Array<unknown>) => void;
    const all: boolean =
      typeof options === "object" &&
      options !== null &&
      (options as { all?: boolean }).all === true;

    process.nextTick(() => {
      if (all) {
        done(null, [{ address: "127.0.0.1", family: 4 }]);
      } else {
        done(null, "127.0.0.1", 4);
      }
    });
  }) as never);
}

// Waits until `server` was sent `count` requests, or a few seconds pass.
async function untilSent(
  server: LocalHttpServer,
  count: number = 1,
): Promise<void> {
  const deadline: number = Date.now() + 5000;

  while (server.requests.length < count && Date.now() < deadline) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 20);
    });
  }
}

beforeAll(async () => {
  browserAdapter = axios.defaults.adapter;
  axios.defaults.adapter = "http";

  await app.listen();
  await telemetryWriter.listen();
  await proxy.listen();

  for (const name of SETTINGS) {
    savedSettings[name] = process.env[name];
  }

  process.env["SERVER_APP_HOSTNAME"] = APP_HOST_NAME;
  process.env["APP_PORT"] = String(app.port);

  callers = loadOwnServiceCallers();
});

afterAll(async () => {
  for (const name of SETTINGS) {
    if (savedSettings[name] === undefined) {
      delete process.env[name];
    } else {
      process.env[name] = savedSettings[name];
    }
  }

  await app.stop();
  await telemetryWriter.stop();
  await proxy.stop();

  if (browserAdapter === undefined) {
    delete axios.defaults.adapter;
  } else {
    axios.defaults.adapter = browserAdapter;
  }
});

beforeEach(() => {
  for (const server of [app, telemetryWriter, proxy]) {
    server.requests = [];
    server.connects = [];
    server.requestCredentials = [];
    server.connectCredentials = [];
  }

  process.env["HTTP_PROXY"] = `http://${PROXY_HOST_NAME}:${proxy.port}`;
  process.env["HTTPS_PROXY"] = `http://${PROXY_HOST_NAME}:${proxy.port}`;

  answerOwnNamesHere();
});

afterEach(() => {
  callers.agents.destroySharedAgents();
  OutboundProxyAgents.destroySharedAgents();
  SafeWebhookRequest.destroyPooledAgents();
  jest.restoreAllMocks();
});

describe("behind an outbound proxy, with NO_PROXY empty", () => {
  test("an email a worker hands the app's notification API reaches the app directly", async () => {
    await callers.mail.sendMail(
      {
        toEmail: new callers.email("oncall@example.test"),
        subject: "Incident created",
        vars: {},
        body: "An incident was created.",
      },
      { timeoutInMs: 5000 },
    );

    expect(app.requests).toHaveLength(1);
    expect(app.requests[0]!.method).toBe("POST");
    expect(app.requests[0]!.url).toBe("/api/notification/email/send");
    expect(app.requests[0]!.host).toBe(`${APP_HOST_NAME}:${app.port}`);
    expect(app.requests[0]!.body).toContain("oncall@example.test");
    expect(proxy.isUntouched).toBe(true);
  });

  test("a record's workflow event reaches the app directly", async () => {
    await callers.monitorEvents.onTriggerWorkflow(
      new callers.objectId(MONITOR_ID),
      new callers.objectId(PROJECT_ID),
      "on-create",
      undefined,
      { isListenedTo: true, precomputedPrivacy: { isPrivate: false } },
    );

    await untilSent(app);

    expect(app.requests).toHaveLength(1);
    expect(app.requests[0]!.method).toBe("POST");
    expect(app.requests[0]!.url).toContain(
      `/workflow/model/${PROJECT_ID}/monitor/on-create`,
    );
    expect(app.requests[0]!.body).toContain(MONITOR_ID);
    expect(proxy.isUntouched).toBe(true);
  });

  test("the telemetry writer, by its Kubernetes Service name, is reached directly", async () => {
    await callers.api.post({
      url: callers.url.fromString(
        `http://${TELEMETRY_WRITER_HOST_NAME}:${telemetryWriter.port}/logs`,
      ),
      data: { rows: [] },
    });

    expect(telemetryWriter.requests).toHaveLength(1);
    expect(telemetryWriter.requests[0]!.url).toBe("/logs");
    expect(proxy.isUntouched).toBe(true);
  });

  test("a webhook to a host outside still goes through the proxy", async () => {
    approveOnLoopback({ "hooks.example.test": ["93.184.216.34"] });

    await SafeWebhookRequest.post("http://hooks.example.test/incident", {
      incident: "created",
    });

    expect(
      proxy.requests.map((seen: { url: string }) => {
        return seen.url;
      }),
    ).toEqual(["http://hooks.example.test/incident"]);
    expect(app.requests).toEqual([]);
  });
});
