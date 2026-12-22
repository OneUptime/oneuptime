import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import * as React from "react";

/*
 * Stream metrics and logs, on an AWS connection's row in Cloud > Connect:
 * the dialog that sets Amazon Data Firehose up to deliver the account's
 * CloudWatch metrics and logs, drawn for real - the option picker, the
 * numbered steps, the command, the fold - with the network stubbed:
 *
 *   - one question, what to stream, then three steps: make a stream key,
 *     run one command in AWS CloudShell, wait for the first delivery;
 *   - the command waits for a key and holds it once made - the key is
 *     shown this once - and the list is told to read its rows again;
 *   - a connection that streams already makes a new key to run the
 *     command again, and is told how long the key it replaces works;
 *   - logs: the log groups named, in the Region beside, or every one;
 *     what is wrong with the choices stops the command and says so;
 *   - the Regions, every metric and the values for another way are under
 *     More fields;
 *   - the last step asks every few seconds what arrived: waiting, what
 *     arrived from where, or why a delivery was refused - and stops asking
 *     once the dialog is closed;
 *   - a OneUptime not served over HTTPS cannot stream, and says so.
 *
 * And the words and choices behind it, which are React-free.
 */

jest.mock("../../../UI/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    HOST: "oneuptime.example.com",
    HTTP_PROTOCOL: "https://",
  };
});

import * as UIConfig from "../../../UI/Config";
import CloudStreamDialog, {
  CLOUD_STREAM_DIALOG_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudStreamDialog";
import {
  CLOUD_STREAM_POLL_MS,
  readCloudStreamKeyMade,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectApi";
import {
  CLOUD_STREAM_FALLBACK_REGION,
  CloudStreamChoices,
  CloudStreamSetup,
  CloudStreamWhat,
  NOT_HTTPS_PROBLEM,
  getCloudStreamSetup,
  getDefaultCloudStreamChoices,
  streamsLogs,
  streamsMetrics,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudStreamSetup";
import {
  CLOUD_STREAM_REFUSAL_WORDS,
  CloudStreamStatusWords,
  STREAM_QUIET_SENTENCE,
  STREAM_RECEIVING_SENTENCE,
  STREAM_OLDER_STACKS_SENTENCE,
  STREAM_REFUSED_SENTENCE,
  STREAM_WAITING_SENTENCE,
  getCloudStreamDefaultRegions,
  getCloudStreamSourceWords,
  getCloudStreamStackRegions,
  getCloudStreamStatusWords,
  getCloudStreamUpdateWords,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudStreamWords";
import { CloudTemplate } from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectionWords";
import CloudConnection from "../../../Models/DatabaseModels/CloudConnection";
import Protocol from "../../../Types/API/Protocol";
import { Gray500, Green, Red, Yellow } from "../../../Types/BrandColors";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import { CloudStreamRefusalReason } from "../../../Types/CloudConnection/CloudStream";
import {
  CloudStreamLogsMode,
  CloudStreamMetricsMode,
  STREAM_NOT_A_REGION,
  STREAM_NO_LOG_GROUP,
  STREAM_TEMPLATE_TOO_LARGE,
  getAwsCloudStreamTemplate,
  getAwsCloudStreamUpdateCommand,
} from "../../../Types/CloudConnection/CloudStreamTemplate";
import {
  CLOUD_STREAM_METRICS_ATTRIBUTE,
  CLOUD_STREAM_TEMPLATE_ATTRIBUTE,
} from "../../../Types/CloudConnection/CloudStreamStack";
import { AWS_STREAM_TEMPLATE_VERSION } from "../../../Types/Cloud/CloudKeyMetrics";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import HTTPResponse from "../../../Types/API/HTTPResponse";

const CONNECTION_ID: string = "6f1c3a2e-9b8d-4c7e-a1f0-2d3c4b5a6e7f";
const STREAM_KEY: string = `oucs_${CONNECTION_ID}_${"ab".repeat(32)}`;
const ONEUPTIME: string = "https://oneuptime.example.com";
const METRICS_URL: string = `${ONEUPTIME}/telemetry/aws-firehose/v1/metrics`;
const LOGS_URL: string = `${ONEUPTIME}/telemetry/aws-firehose/v1/logs`;
const NOW: Date = new Date("2026-11-04T10:00:00.000Z");

let postSpy: jest.Spied<typeof API.post>;
let getItemSpy: jest.Spied<typeof ModelAPI.getItem>;

function connection(fields: Partial<CloudConnection> = {}): CloudConnection {
  const item: CloudConnection = new CloudConnection();
  item._id = CONNECTION_ID;
  item.name = "Production AWS";
  item.provider = CloudProvider.AWS;
  item.isEnabled = true;
  item.lastPullResult = {
    status: "success",
    regions: [
      { region: "us-east-1", count: 12 },
      { region: "eu-west-1", count: 3 },
    ],
  };
  Object.assign(item, fields);
  return item;
}

function minutesAgo(minutes: number, from: Date = new Date()): string {
  return new Date(from.getTime() - minutes * 60 * 1000).toISOString();
}

function setProtocol(protocol: Protocol): void {
  (UIConfig as unknown as { HTTP_PROTOCOL: Protocol }).HTTP_PROTOCOL = protocol;
}

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/cloud/connect`);
  setProtocol(Protocol.HTTPS);
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
  postSpy = jest.spyOn(API, "post").mockResolvedValue(
    new HTTPResponse<JSONObject>(
      200,
      {
        streamKey: STREAM_KEY,
        createdAt: NOW.toISOString(),
        previousKeyWorksUntil: null,
      },
      {},
    ),
  );
  getItemSpy = jest.spyOn(ModelAPI, "getItem").mockResolvedValue(null);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

function openDialog(
  item: CloudConnection = connection(),
  onChanged: MockFunction = getJestMockFunction(),
  onClose: MockFunction = getJestMockFunction(),
): void {
  render(
    <CloudStreamDialog
      connection={item}
      onClose={onClose}
      onChanged={onChanged}
    />,
  );
}

function part(name: string): HTMLElement {
  return screen.getByTestId(`${CLOUD_STREAM_DIALOG_TEST_ID}-${name}`);
}

function queryPart(name: string): HTMLElement | null {
  return screen.queryByTestId(`${CLOUD_STREAM_DIALOG_TEST_ID}-${name}`);
}

// The command as the code block shows it.
function command(): string {
  return part("command").querySelector("pre code")?.textContent || "";
}

async function makeKey(): Promise<void> {
  await act(async () => {
    fireEvent.click(part("make-key"));
  });
}

async function choose(what: CloudStreamWhat): Promise<void> {
  await act(async () => {
    fireEvent.click(screen.getByTestId(`setup-guide-option-${what}`));
  });
}

async function type(name: string, value: string): Promise<void> {
  await act(async () => {
    fireEvent.change(part(name), { target: { value } });
  });
}

async function openMoreFields(): Promise<void> {
  await act(async () => {
    fireEvent.click(
      within(part("more-fields")).getByTestId("folded-section-header"),
    );
  });
}

describe("how streaming is said to be doing", () => {
  test("nothing while the connection has no key, whatever arrived before", () => {
    expect(
      getCloudStreamStatusWords({
        streamKeyCreatedAt: null,
        streamSummary: { lastDeliveryAt: minutesAgo(1, NOW) },
        now: NOW,
      }),
    ).toBeNull();
  });

  test("waiting for the first delivery, then receiving, then quiet", () => {
    const waiting: CloudStreamStatusWords = getCloudStreamStatusWords({
      streamKeyCreatedAt: NOW,
      streamSummary: null,
      now: NOW,
    })!;

    expect(waiting).toEqual({
      state: "waiting",
      label: "Stream waiting",
      color: Yellow,
      sentence: { template: STREAM_WAITING_SENTENCE, values: {} },
    });

    const lastDeliveryAt: string = minutesAgo(2, NOW);
    const receiving: CloudStreamStatusWords = getCloudStreamStatusWords({
      streamKeyCreatedAt: NOW,
      streamSummary: { lastDeliveryAt },
      now: NOW,
    })!;

    expect(receiving.state).toBe("receiving");
    expect(receiving.label).toBe("Streaming");
    expect(receiving.color).toBe(Green);
    expect(receiving.sentence).toEqual({
      template: STREAM_RECEIVING_SENTENCE,
      values: {
        time: OneUptimeDate.getDateAsLocalShortDateTimeString(
          new Date(lastDeliveryAt),
        ),
      },
    });

    const quiet: CloudStreamStatusWords = getCloudStreamStatusWords({
      streamKeyCreatedAt: NOW,
      streamSummary: { lastDeliveryAt: minutesAgo(20, NOW) },
      now: NOW,
    })!;

    expect(quiet.state).toBe("quiet");
    expect(quiet.label).toBe("Stream quiet");
    expect(quiet.color).toBe(Gray500);
    expect(quiet.sentence.template).toBe(STREAM_QUIET_SENTENCE);
  });

  test("refused, with why and what to do, while the refusal is the newest word", () => {
    const refused: CloudStreamStatusWords = getCloudStreamStatusWords({
      streamKeyCreatedAt: NOW,
      streamSummary: {
        lastDeliveryAt: minutesAgo(10, NOW),
        lastRefusal: {
          reason: CloudStreamRefusalReason.WrongKey,
          at: minutesAgo(1, NOW),
        },
      },
      now: NOW,
    })!;

    expect(refused.state).toBe("refused");
    expect(refused.label).toBe("Stream refused");
    expect(refused.color).toBe(Red);
    expect(refused.sentence.template).toBe(STREAM_REFUSED_SENTENCE);
    expect(JSON.stringify(refused.sentence.values)).toContain(
      CLOUD_STREAM_REFUSAL_WORDS[CloudStreamRefusalReason.WrongKey]!.reason,
    );
    expect(JSON.stringify(refused.sentence.values)).toContain(
      CLOUD_STREAM_REFUSAL_WORDS[CloudStreamRefusalReason.WrongKey]!.advice,
    );

    // A delivery taken after it: receiving again.
    expect(
      getCloudStreamStatusWords({
        streamKeyCreatedAt: NOW,
        streamSummary: {
          lastDeliveryAt: minutesAgo(0.5, NOW),
          lastRefusal: {
            reason: CloudStreamRefusalReason.WrongKey,
            at: minutesAgo(1, NOW),
          },
        },
        now: NOW,
      })!.state,
    ).toBe("receiving");
  });

  test("every reason a Firehose delivery is refused for says what happened and what to do", () => {
    for (const reason of [
      CloudStreamRefusalReason.WrongKey,
      CloudStreamRefusalReason.TurnedOff,
      CloudStreamRefusalReason.NotAllowed,
      CloudStreamRefusalReason.TooLarge,
      CloudStreamRefusalReason.Malformed,
      CloudStreamRefusalReason.Throttled,
    ]) {
      expect(CLOUD_STREAM_REFUSAL_WORDS[reason]!.reason.length).toBeGreaterThan(
        10,
      );
      expect(CLOUD_STREAM_REFUSAL_WORDS[reason]!.advice.length).toBeGreaterThan(
        10,
      );
    }
  });
});

describe("what arrived, from where", () => {
  test("a line a Region and kind, counted, and the account once there are several", () => {
    const one: Array<CloudTemplate> = getCloudStreamSourceWords({
      metricSources: [
        {
          accountId: "123456789012",
          region: "us-east-1",
          namespaces: ["AWS/EC2", "AWS/RDS", "AWS/Lambda"],
          lastAt: minutesAgo(1, NOW),
        },
      ],
      logSources: [
        {
          accountId: "123456789012",
          region: "eu-west-1",
          logGroups: ["/aws/lambda/checkout"],
          lastAt: minutesAgo(1, NOW),
        },
      ],
    });

    expect(one).toEqual([
      {
        template: "Metrics of {{count}} namespaces from {{region}}",
        values: { region: "us-east-1" },
        plural: {
          one: "Metrics of {{count}} namespace from {{region}}",
          count: 3,
        },
      },
      {
        template: "Logs of {{count}} log groups from {{region}}",
        values: { region: "eu-west-1" },
        plural: {
          one: "Logs of {{count}} log group from {{region}}",
          count: 1,
        },
      },
    ]);

    const two: Array<CloudTemplate> = getCloudStreamSourceWords({
      metricSources: [
        {
          accountId: "123456789012",
          region: "us-east-1",
          namespaces: ["AWS/EC2"],
          lastAt: minutesAgo(1, NOW),
        },
        {
          accountId: "210987654321",
          region: "us-east-1",
          namespaces: ["AWS/EC2"],
          lastAt: minutesAgo(1, NOW),
        },
      ],
      logSources: [],
    });

    expect(
      two.map((line: CloudTemplate) => {
        return line.values["region"];
      }),
    ).toEqual(["us-east-1 (123456789012)", "us-east-1 (210987654321)"]);
    expect(getCloudStreamSourceWords(null)).toEqual([]);
  });

  test("the Regions a connection's last read found resources in, each once, as AWS writes them", () => {
    expect(
      getCloudStreamDefaultRegions({
        regions: [
          { region: "us-east-1", count: 5 },
          { region: " EU-WEST-1 ", count: 2 },
          { region: "us-east-1", count: 1 },
          { count: 3 },
          "us-west-2",
          null,
        ],
      }),
    ).toEqual(["us-east-1", "eu-west-1"]);

    for (const value of [undefined, null, "x", { regions: "us-east-1" }]) {
      expect(getCloudStreamDefaultRegions(value)).toEqual([]);
    }
  });

  test("the Regions a connection's stacks are in: where its streams delivered from, then where its read found resources", () => {
    const at: string = new Date(NOW.getTime() - 60 * 1000).toISOString();

    expect(
      getCloudStreamStackRegions({
        streamSummary: {
          lastDeliveryAt: at,
          metricSources: [
            {
              accountId: "123456789012",
              region: "ap-southeast-2",
              namespaces: ["AWS/EC2"],
              lastAt: at,
            },
          ],
          logSources: [
            {
              accountId: "123456789012",
              region: "EU-WEST-1",
              logGroups: ["/aws/lambda/checkout"],
              lastAt: at,
            },
            {
              accountId: "123456789012",
              region: "not a region",
              logGroups: ["/aws/lambda/refunds"],
              lastAt: at,
            },
          ],
        },
        lastPullResult: {
          regions: [
            { region: "us-east-1", count: 5 },
            { region: "eu-west-1", count: 2 },
          ],
        },
      }),
    ).toEqual(["ap-southeast-2", "eu-west-1", "us-east-1"]);

    // Nothing delivered yet: the read's Regions, as the command's were.
    expect(
      getCloudStreamStackRegions({
        streamSummary: null,
        lastPullResult: { regions: [{ region: "us-east-1", count: 5 }] },
      }),
    ).toEqual(["us-east-1"]);
    expect(
      getCloudStreamStackRegions({ streamSummary: null, lastPullResult: null }),
    ).toEqual([]);
  });
});

describe("what the choices make", () => {
  function setup(changes: Partial<CloudStreamChoices> = {}): CloudStreamSetup {
    return getCloudStreamSetup({
      choices: {
        ...getDefaultCloudStreamChoices(["us-east-1", "eu-west-1"]),
        ...changes,
      },
      connectionId: CONNECTION_ID,
      oneuptimeUrl: `${ONEUPTIME}/`,
    });
  }

  test("by default: every key metric, from the Regions the connection found resources in", () => {
    expect(getDefaultCloudStreamChoices(["us-east-1", "eu-west-1"])).toEqual({
      what: CloudStreamWhat.Metrics,
      logGroupsText: "",
      logGroupsRegion: "us-east-1",
      everyLogGroup: false,
      everyMetric: false,
      regionsText: "us-east-1, eu-west-1",
    });
    expect(getDefaultCloudStreamChoices([]).logGroupsRegion).toBe(
      CLOUD_STREAM_FALLBACK_REGION,
    );

    const made: CloudStreamSetup = setup();

    expect(made.problem).toBeNull();
    expect(made.regions).toEqual(["us-east-1", "eu-west-1"]);
    expect(made.metricsUrl).toBe(METRICS_URL);
    expect(made.logsUrl).toBe(LOGS_URL);
    expect(made.options).toEqual({
      connectionId: CONNECTION_ID,
      metricsUrl: METRICS_URL,
      logsUrl: LOGS_URL,
      metrics: CloudStreamMetricsMode.Key,
      logs: CloudStreamLogsMode.Off,
      logGroups: [],
    });
  });

  test("what to stream picks the metric and log modes", () => {
    expect(streamsMetrics(CloudStreamWhat.Metrics)).toBe(true);
    expect(streamsLogs(CloudStreamWhat.Metrics)).toBe(false);
    expect(streamsMetrics(CloudStreamWhat.Logs)).toBe(false);
    expect(streamsLogs(CloudStreamWhat.Logs)).toBe(true);

    expect(setup({ everyMetric: true }).options.metrics).toBe(
      CloudStreamMetricsMode.All,
    );

    const logsOnly: CloudStreamSetup = setup({
      what: CloudStreamWhat.Logs,
      everyLogGroup: true,
      // Not offered for logs alone: every metric is left out with metrics.
      everyMetric: true,
    });

    expect(logsOnly.options.metrics).toBe(CloudStreamMetricsMode.Off);
    expect(logsOnly.options.logs).toBe(CloudStreamLogsMode.All);
    expect(logsOnly.options.logGroups).toEqual([]);
  });

  test("named log groups: a name in the Region beside, an ARN in its own, Regions written as AWS writes them", () => {
    const made: CloudStreamSetup = setup({
      what: CloudStreamWhat.MetricsAndLogs,
      logGroupsText:
        "/aws/lambda/checkout\narn:aws:logs:ap-south-1:123456789012:log-group:/aws/rds/instance/orders/error:*",
      logGroupsRegion: "eu-west-1",
      regionsText: "US-EAST-1",
    });

    expect(made.problem).toBeNull();
    expect(made.regions).toEqual(["us-east-1"]);
    expect(made.options.logs).toBe(CloudStreamLogsMode.Groups);
    expect(made.logGroups).toEqual([
      { name: "/aws/lambda/checkout", region: "eu-west-1" },
      { name: "/aws/rds/instance/orders/error", region: "ap-south-1" },
    ]);
  });

  test("what stops a command being written, as words of the dialog with their values", () => {
    expect(setup({ what: CloudStreamWhat.MetricsAndLogs }).problem).toEqual({
      text: STREAM_NO_LOG_GROUP,
      values: {},
    });
    expect(setup({ regionsText: "us-east-1, moon-1" }).problem).toEqual({
      text: STREAM_NOT_A_REGION,
      values: {},
    });

    // Firehose delivers to https:// only.
    expect(
      getCloudStreamSetup({
        choices: getDefaultCloudStreamChoices(["us-east-1"]),
        connectionId: CONNECTION_ID,
        oneuptimeUrl: "http://oneuptime.local",
      }).problem,
    ).toEqual({ text: NOT_HTTPS_PROBLEM, values: {} });
  });

  /*
   * 50 log groups of the longest names AWS allows, beside every key
   * metric's filter, make a template larger than CloudFormation takes from
   * a command: the dialog says so before any command, as it says any
   * other problem with the choices.
   */
  test("log groups whose names make the template too large stop the command", () => {
    const longest: string = Array.from({ length: 50 })
      .map((_value: unknown, index: number): string => {
        return `/${String(index).padStart(2, "0")}${"x".repeat(509)}`;
      })
      .join("\n");

    expect(
      setup({ what: CloudStreamWhat.MetricsAndLogs, logGroupsText: longest })
        .problem,
    ).toEqual({ text: STREAM_TEMPLATE_TOO_LARGE, values: {} });
    // Every metric's template has no filters, and fits them.
    expect(
      setup({
        what: CloudStreamWhat.MetricsAndLogs,
        logGroupsText: longest,
        everyMetric: true,
      }).problem,
    ).toBeNull();
    // A few long names fit beside every key metric.
    expect(
      setup({
        what: CloudStreamWhat.MetricsAndLogs,
        logGroupsText: longest.split("\n").slice(0, 5).join("\n"),
      }).problem,
    ).toBeNull();
  });
});

/*
 * A stack made before OneUptime streamed every key metric streams only the
 * first ones, and the connection reads the rest from CloudWatch until the
 * command is run again (CloudStreamStack): the list offers the update, and
 * the dialog says which stacks and why.
 */
describe("the stacks to update", () => {
  function summaryOf(
    sources: Array<Record<string, unknown>>,
    now: Date = NOW,
  ): JSONObject {
    return {
      lastDeliveryAt: minutesAgo(1, now),
      metricSources: sources.map((source: Record<string, unknown>) => {
        return {
          accountId: "123456789012",
          region: "us-east-1",
          namespaces: ["AWS/EC2"],
          lastAt: minutesAgo(1, now),
          ...source,
        };
      }),
      logSources: [],
    } as unknown as JSONObject;
  }

  test("are the Regions streaming lately from a stack of an older template, each once", () => {
    expect(
      getCloudStreamUpdateWords({
        streamKeyCreatedAt: NOW,
        streamSummary: summaryOf([
          { region: "us-east-1" },
          {
            region: "eu-west-1",
            templateVersion: AWS_STREAM_TEMPLATE_VERSION,
            everyMetric: false,
          },
          { region: "ap-south-1", templateVersion: 1 },
          { region: "us-west-2", templateVersion: 1, everyMetric: true },
          { accountId: "210987654321", region: "us-east-1" },
          // Template 2 is older since Glue's and Athena's key metrics (template 3).
          { region: "ca-central-1", templateVersion: 2, everyMetric: false },
        ]),
        now: NOW,
      }),
    ).toEqual({ regions: ["us-east-1", "ap-south-1", "ca-central-1"] });
  });

  test("are none once every stack is of the current template, without a key, or for another cloud", () => {
    const current: JSONObject = summaryOf([
      { templateVersion: AWS_STREAM_TEMPLATE_VERSION, everyMetric: false },
    ]);
    const older: JSONObject = summaryOf([{}]);

    expect(
      getCloudStreamUpdateWords({
        streamKeyCreatedAt: NOW,
        streamSummary: current,
        now: NOW,
      }),
    ).toBeNull();
    expect(
      getCloudStreamUpdateWords({
        streamKeyCreatedAt: null,
        streamSummary: older,
        now: NOW,
      }),
    ).toBeNull();
    expect(
      getCloudStreamUpdateWords({
        provider: CloudProvider.Azure,
        streamKeyCreatedAt: NOW,
        streamSummary: older,
        now: NOW,
      }),
    ).toBeNull();
    // A stream gone quiet: nothing to say until it delivers again.
    expect(
      getCloudStreamUpdateWords({
        streamKeyCreatedAt: NOW,
        streamSummary: summaryOf([{ lastAt: minutesAgo(30, NOW) }]),
        now: NOW,
      }),
    ).toBeNull();
  });

  /*
   * #9693: the update keeps what each stack streams of its logs, and its
   * key - its own template read back and given today's filters - so the
   * dialog shows that command, not the one that rewrites every stack from
   * today's choices with a new key.
   */
  test("the dialog says which stacks, and shows the command that updates each in place with its key", () => {
    openDialog(
      connection({
        streamKeyCreatedAt: new Date(),
        streamSummary: summaryOf(
          [{ region: "us-east-1" }, { region: "eu-west-1" }],
          new Date(),
        ),
      }),
    );

    expect(part("update-why")).toHaveTextContent(
      "The stacks in us-east-1, eu-west-1 were made before OneUptime streamed every key metric, so it reads the newer ones from CloudWatch, which bills each read. Update them to stream those every minute too.",
    );
    expect(part("update-how")).toHaveTextContent(
      "Run this in AWS CloudShell: it updates each stack in place, so each keeps its log groups and its key.",
    );

    const update: string =
      part("update-command").querySelector("pre code")?.textContent || "";

    expect(update).toBe(
      getAwsCloudStreamUpdateCommand({
        connectionId: CONNECTION_ID,
        regions: ["us-east-1", "eu-west-1"],
      }),
    );
    // No key to make first, and none in it.
    expect(update).not.toContain("StreamKey");
    expect(update).not.toContain("<YOUR_STREAM_KEY>");
  });

  test("the dialog says nothing of it once the stacks are of the current template", () => {
    openDialog(
      connection({
        streamKeyCreatedAt: new Date(),
        streamSummary: summaryOf(
          [
            {
              templateVersion: AWS_STREAM_TEMPLATE_VERSION,
              everyMetric: false,
            },
          ],
          new Date(),
        ),
      }),
    );

    expect(queryPart("update")).not.toBeInTheDocument();
    expect(queryPart("update-command")).not.toBeInTheDocument();
    expect(STREAM_OLDER_STACKS_SENTENCE).toContain("{{regions}}");
  });
});

describe("the key the server answers", () => {
  test("is read as the key it is, with its times", () => {
    expect(
      readCloudStreamKeyMade({
        streamKey: STREAM_KEY,
        createdAt: NOW.toISOString(),
        previousKeyWorksUntil: "2026-11-05T10:00:00.000Z",
      }),
    ).toEqual({
      streamKey: STREAM_KEY,
      createdAt: NOW,
      previousKeyWorksUntil: new Date("2026-11-05T10:00:00.000Z"),
      // An AWS key is signed off against no service account.
      pushServiceAccount: null,
    });

    const made: { previousKeyWorksUntil: Date | null } = readCloudStreamKeyMade(
      {
        streamKey: STREAM_KEY,
        createdAt: "never",
        previousKeyWorksUntil: "never",
      },
    );

    expect(made.previousKeyWorksUntil).toBeNull();
  });

  test("an answer without a key is a failure, never an empty key", () => {
    for (const data of [undefined, {}, { streamKey: "" }, { streamKey: 5 }]) {
      expect(() => {
        readCloudStreamKeyMade(data as JSONObject | undefined);
      }).toThrow("The server did not return a stream key. Try again.");
    }
  });
});

describe("the dialog", () => {
  test("asks what to stream, then three steps, and the command waits for a key", () => {
    openDialog();

    expect(screen.getByRole("dialog")).toHaveTextContent(
      "Stream metrics and logs",
    );

    const question: HTMLElement = part("question");

    expect(question).toHaveTextContent("What should it stream?");
    expect(
      within(question)
        .getAllByRole("radio")
        .map((option: HTMLElement) => {
          return [
            option.getAttribute("data-testid"),
            option.getAttribute("aria-checked"),
          ];
        }),
    ).toEqual([
      ["setup-guide-option-metrics", "true"],
      ["setup-guide-option-metrics-and-logs", "false"],
      ["setup-guide-option-logs", "false"],
    ]);
    // Logs are a choice away.
    expect(queryPart("logs")).not.toBeInTheDocument();

    const steps: Array<HTMLElement> = [1, 2, 3].map((index: number) => {
      return screen.getByTestId(`setup-guide-step-${index}`);
    });

    expect(steps[0]).toHaveTextContent("Make a stream key");
    expect(steps[1]).toHaveTextContent("Run this in AWS CloudShell");
    expect(steps[1]).toHaveTextContent(
      "Run it as someone who may create CloudFormation stacks and IAM roles in this account.",
    );
    expect(steps[2]).toHaveTextContent("Wait for the first delivery");

    // The command: the template, then a stack in each Region the read found.
    expect(command()).toContain("cat > oneuptime-stream.json <<'TEMPLATE'");
    expect(command()).toContain("for REGION in us-east-1 eu-west-1; do");
    expect(command()).toContain("STREAM_KEY='<YOUR_STREAM_KEY>'");
    expect(command()).toContain(METRICS_URL);
    expect(command()).toContain("AWS::CloudWatch::MetricStream");
    expect(command()).toContain("IncludeFilters");
    expect(command()).not.toContain("AWS::Logs::SubscriptionFilter");
    expect(part("needs-key")).toHaveTextContent(
      "Make a key in the first step: the command holds it in place of <YOUR_STREAM_KEY>.",
    );
    expect(part("open-shell")).toHaveAttribute(
      "href",
      "https://console.aws.amazon.com/cloudshell/home",
    );
    expect(part("what-it-makes")).toHaveTextContent("OneUptimeStream-6f1c3a2e");
    expect(part("live")).toHaveAttribute("data-state", "no-key");
    // Nothing asked of the server until a key is wanted.
    expect(postSpy).not.toHaveBeenCalled();
    // The step's own button starts where its words start, not a footer's margin in.
    expect(part("make-key").className).not.toMatch(/(^|\s)(md:)?!?m[ls]-/u);
  });

  test("making a key puts it in the command, shows it this once, and tells the list", async () => {
    const onChanged: MockFunction = getJestMockFunction();
    openDialog(connection(), onChanged);

    await makeKey();

    expect(postSpy).toHaveBeenCalledTimes(1);
    expect(postSpy.mock.calls[0]![0].url.toString()).toMatch(
      new RegExp(`/cloud-connection/${CONNECTION_ID}/stream-key$`),
    );
    expect(command()).toContain(`STREAM_KEY='${STREAM_KEY}'`);
    expect(command()).not.toContain("<YOUR_STREAM_KEY>");
    expect(part("key-made")).toHaveTextContent(
      "Key made. The command below holds it, and it is shown only here: run the command before you close this dialog.",
    );
    // A first key replaces none.
    expect(queryPart("previous-key")).not.toBeInTheDocument();
    expect(queryPart("needs-key")).not.toBeInTheDocument();
    expect(queryPart("make-key")).not.toBeInTheDocument();
    expect(onChanged).toHaveBeenCalledTimes(1);
    // The connection now has a key: the last step waits for a delivery.
    expect(part("live")).toHaveAttribute("data-state", "waiting");

    // For another way: the endpoints, and the key.
    await openMoreFields();

    expect(part("metrics-url")).toHaveTextContent(METRICS_URL);
    expect(part("logs-url")).toHaveTextContent(LOGS_URL);
    expect(part("access-key")).toHaveTextContent(STREAM_KEY);
  });

  /*
   * #9693: a stream set up another way says its template as the stack's
   * does, with the metrics Firehose stream's common attributes
   * (CloudStreamStack) - the values the template's own stream sends.
   */
  test("for another way, the common attributes the template's metrics stream sends, by what it streams", async () => {
    openDialog();
    await openMoreFields();

    expect(part("common-attributes")).toHaveTextContent(
      "Only if its metric stream's filters are the template's, give the metrics Firehose stream these common attributes too, so OneUptime stops reading what it carries.",
    );
    expect(part("template-attribute")).toHaveTextContent(
      `${CLOUD_STREAM_TEMPLATE_ATTRIBUTE}${AWS_STREAM_TEMPLATE_VERSION}`,
    );
    expect(part("metrics-attribute")).toHaveTextContent(
      `${CLOUD_STREAM_METRICS_ATTRIBUTE}key`,
    );

    // Every metric: the stream says so.
    await act(async () => {
      fireEvent.click(part("every-metric"));
    });

    expect(part("metrics-attribute")).toHaveTextContent(
      `${CLOUD_STREAM_METRICS_ATTRIBUTE}all`,
    );

    // As the template's own metrics stream says it.
    const template: JSONObject = getAwsCloudStreamTemplate({
      connectionId: CONNECTION_ID,
      metricsUrl: METRICS_URL,
      logsUrl: LOGS_URL,
      metrics: CloudStreamMetricsMode.All,
      logs: CloudStreamLogsMode.Off,
    });

    expect(
      (
        (
          (
            (template["Resources"] as JSONObject)[
              "MetricsDeliveryStream"
            ] as JSONObject
          )["Properties"] as JSONObject
        )["HttpEndpointDestinationConfiguration"] as JSONObject
      )["RequestConfiguration"],
    ).toMatchObject({
      CommonAttributes: [
        {
          AttributeName: CLOUD_STREAM_TEMPLATE_ATTRIBUTE,
          AttributeValue: String(AWS_STREAM_TEMPLATE_VERSION),
        },
        {
          AttributeName: CLOUD_STREAM_METRICS_ATTRIBUTE,
          AttributeValue: "all",
        },
      ],
    });
  });

  test("a connection that streams already makes a new key, and hears how long the old one works", async () => {
    const madeAt: Date = new Date("2026-11-01T09:00:00.000Z");
    const worksUntil: string = "2026-11-05T10:00:00.000Z";
    postSpy.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          streamKey: STREAM_KEY,
          createdAt: NOW.toISOString(),
          previousKeyWorksUntil: worksUntil,
        },
        {},
      ),
    );
    openDialog(connection({ streamKeyCreatedAt: madeAt }));

    expect(part("key")).toHaveTextContent(
      `This connection has a stream key, made ${OneUptimeDate.getDateAsLocalShortDateTimeString(madeAt)}. It cannot be shown again: to run the command again, make a new key.`,
    );
    expect(part("make-key")).toHaveTextContent("Make a new key");
    // Its key cannot be shown: the command still waits for one.
    expect(command()).toContain("<YOUR_STREAM_KEY>");
    expect(part("live")).toHaveAttribute("data-state", "waiting");

    await makeKey();

    expect(part("previous-key")).toHaveTextContent(
      `The key it replaces keeps working until ${OneUptimeDate.getDateAsLocalShortDateTimeString(new Date(worksUntil))}.`,
    );
    expect(command()).toContain(STREAM_KEY);
  });

  test("a key the server would not make says why, and the command keeps waiting", async () => {
    postSpy.mockRejectedValue(
      new Error("Project Owners and Project Admins can connect."),
    );
    const onChanged: MockFunction = getJestMockFunction();
    openDialog(connection(), onChanged);

    await makeKey();

    expect(part("key-error")).toHaveTextContent(
      "Project Owners and Project Admins can connect.",
    );
    expect(part("key-error")).toHaveAttribute("role", "alert");
    expect(command()).toContain("<YOUR_STREAM_KEY>");
    expect(onChanged).not.toHaveBeenCalled();
    // It can be tried again.
    expect(part("make-key")).toBeEnabled();
  });

  test("metrics and logs: the log groups named go in the template, in the Region beside", async () => {
    openDialog();

    await choose(CloudStreamWhat.MetricsAndLogs);

    expect(part("logs")).toBeInTheDocument();
    expect(part("log-groups-region")).toHaveValue("us-east-1");
    // Said before the command runs: what it checks first, and AWS's limit.
    expect(part("logs")).toHaveTextContent(
      "The command checks each group first and sets nothing up if one is not there or already has two subscription filters, the most AWS allows.",
    );
    // None named yet: no command, and why.
    expect(queryPart("command")).not.toBeInTheDocument();
    expect(queryPart("download")).not.toBeInTheDocument();
    expect(part("problem")).toHaveTextContent("Name at least one log group.");

    await type("log-groups", "/aws/lambda/checkout");

    expect(queryPart("problem")).not.toBeInTheDocument();
    expect(command()).toContain("/aws/lambda/checkout");
    expect(command()).toContain("AWS::Logs::SubscriptionFilter");
    // The command reads the group's subscription filters before it deploys.
    expect(command()).toContain(
      "for GROUP_IN in 'us-east-1 /aws/lambda/checkout'; do",
    );
    expect(command()).toContain("aws logs describe-subscription-filters");
    expect(command()).toContain("AWS::CloudWatch::MetricStream");
    expect(command()).toContain(LOGS_URL);

    await type("log-groups", "not a log group!");

    expect(part("problem")).toHaveTextContent(
      "A log group's name has letters, digits and _ - / . # only.",
    );
  });

  test("every log group of the account needs no list, and logs alone leave metrics to the reads", async () => {
    openDialog();

    await choose(CloudStreamWhat.Logs);
    await act(async () => {
      fireEvent.click(part("every-log-group"));
    });

    expect(queryPart("log-groups")).not.toBeInTheDocument();
    expect(command()).toContain("AWS::Logs::AccountPolicy");
    expect(command()).toContain("SUBSCRIPTION_FILTER_POLICY");
    expect(command()).not.toContain("AWS::CloudWatch::MetricStream");
    // Said before the command runs: the one account-wide subscription a SIEM may hold.
    expect(part("logs")).toHaveTextContent(
      "AWS allows one account-wide log subscription per Region: if another tool, such as a SIEM, already holds it, the command says so and sets nothing up.",
    );
    // The named groups' check goes with their list.
    expect(part("logs")).not.toHaveTextContent(
      "The command checks each group first",
    );
    expect(command()).toContain("aws logs describe-account-policies");

    // Every metric is a metrics choice: not offered for logs alone.
    await openMoreFields();
    expect(queryPart("every-metric")).not.toBeInTheDocument();
  });

  test("More fields holds every metric and the Regions; a Region AWS does not have stops the command", async () => {
    openDialog();

    const fold: HTMLElement = part("more-fields");

    // Folded, it says what it holds and what of it is in force.
    expect(fold).toHaveTextContent("More fields");
    expect(fold).toHaveTextContent("Every metric");
    expect(fold).toHaveTextContent("Regions: 2");
    expect(fold).toHaveTextContent("Set it up another way");

    await openMoreFields();

    expect(part("regions")).toHaveValue("us-east-1, eu-west-1");

    await type("regions", "us-east-1, moon-1");

    expect(part("problem")).toHaveTextContent(
      "List Regions by their codes, such as us-east-1 or eu-central-1.",
    );
    expect(queryPart("command")).not.toBeInTheDocument();

    await type("regions", "ap-south-1");

    expect(command()).toContain("for REGION in ap-south-1; do");

    // Every metric: the stream is not limited to the key ones.
    await act(async () => {
      fireEvent.click(part("every-metric"));
    });

    expect(command()).toContain("AWS::CloudWatch::MetricStream");
    expect(command()).not.toContain("IncludeFilters");

    // No Region at all: AWS CloudShell's own.
    await type("regions", "");

    expect(command()).toContain('"${AWS_REGION:-us-east-1}"');

    // Folded again, its line says every metric is on, and no Region is set.
    await openMoreFields();

    const items: Array<string> = within(fold)
      .getAllByTestId("folded-section-item")
      .map((item: HTMLElement): string => {
        return item.textContent || "";
      });

    expect(items).toContain("Every metric: On");
    expect(items).not.toContain("Regions: 0");
  });

  test("the template downloads as the file the command writes", async () => {
    const created: Array<Blob> = [];
    const urlApi: {
      createObjectURL?: ((blob: Blob) => string) | undefined;
      revokeObjectURL?: ((url: string) => void) | undefined;
    } = window.URL as unknown as {
      createObjectURL?: ((blob: Blob) => string) | undefined;
      revokeObjectURL?: ((url: string) => void) | undefined;
    };
    const originalCreate: ((blob: Blob) => string) | undefined =
      urlApi.createObjectURL;
    const originalRevoke: ((url: string) => void) | undefined =
      urlApi.revokeObjectURL;
    urlApi.createObjectURL = (blob: Blob): string => {
      created.push(blob);
      return "blob:template";
    };
    urlApi.revokeObjectURL = (): void => {
      // nothing to free in a test
    };
    let downloadName: string = "";
    const clickSpy: jest.Spied<typeof HTMLAnchorElement.prototype.click> = jest
      .spyOn(HTMLAnchorElement.prototype, "click")
      .mockImplementation(function (this: HTMLAnchorElement): void {
        downloadName = this.download;
      });

    try {
      openDialog();

      await act(async () => {
        fireEvent.click(part("download"));
      });

      expect(clickSpy).toHaveBeenCalledTimes(1);
      expect(downloadName).toBe("oneuptime-stream.json");
      expect(created).toHaveLength(1);

      const text: string = await new Promise<string>(
        (resolve: (value: string) => void) => {
          const reader: FileReader = new FileReader();
          reader.onload = (): void => {
            resolve(String(reader.result));
          };
          reader.readAsText(created[0]!);
        },
      );
      const template: JSONObject = JSON.parse(text) as JSONObject;

      expect(Object.keys(template)).toEqual(
        expect.arrayContaining(["Resources", "Parameters"]),
      );
      expect(text).toContain(METRICS_URL);
    } finally {
      urlApi.createObjectURL = originalCreate;
      urlApi.revokeObjectURL = originalRevoke;
    }
  });

  test("the last step asks every few seconds what arrived, and says it, with where it came from", async () => {
    jest.useFakeTimers();
    const lastDeliveryAt: string = minutesAgo(1);
    getItemSpy.mockResolvedValue(
      connection({
        streamKeyCreatedAt: new Date(minutesAgo(30)),
        streamSummary: {
          lastDeliveryAt,
          metricSources: [
            {
              accountId: "123456789012",
              region: "us-east-1",
              namespaces: ["AWS/EC2", "AWS/RDS", "AWS/Lambda"],
              lastAt: lastDeliveryAt,
            },
          ],
          logSources: [],
        },
      }),
    );
    openDialog(connection({ streamKeyCreatedAt: new Date(minutesAgo(30)) }));

    expect(part("live")).toHaveAttribute("data-state", "waiting");
    expect(part("live")).toHaveTextContent(
      "Waiting for the first delivery. Firehose delivers within a few minutes of the command finishing.",
    );
    expect(getItemSpy).not.toHaveBeenCalled();

    await act(async () => {
      jest.advanceTimersByTime(CLOUD_STREAM_POLL_MS);
    });
    await act(async () => {
      await Promise.resolve();
    });

    /*
     * What is asked: when the key was made, what arrived and - for an Azure
     * connection - whose event hubs are read; nothing else.
     */
    expect(getItemSpy).toHaveBeenCalledTimes(1);
    expect(getItemSpy.mock.calls[0]![0]).toMatchObject({
      modelType: CloudConnection,
      select: { streamKeyCreatedAt: true, streamSummary: true },
    });
    expect(
      Object.keys(getItemSpy.mock.calls[0]![0].select as JSONObject).sort(),
    ).toEqual(["streamKeyCreatedAt", "streamState", "streamSummary"]);
    expect(getItemSpy.mock.calls[0]![0].id.toString()).toBe(CONNECTION_ID);

    expect(part("live")).toHaveAttribute("data-state", "receiving");
    expect(part("live")).toHaveTextContent(
      `Receiving. The last delivery came ${OneUptimeDate.getDateAsLocalShortDateTimeString(new Date(lastDeliveryAt))}.`,
    );
    expect(part("sources")).toHaveTextContent(
      "Metrics of 3 namespaces from us-east-1",
    );
    // It has done its job.
    expect(screen.getByRole("button", { name: "Done" })).toBeInTheDocument();
  });

  test("a refused delivery says why, and what to do", () => {
    openDialog(
      connection({
        streamKeyCreatedAt: new Date(minutesAgo(30)),
        streamSummary: {
          lastRefusal: {
            reason: CloudStreamRefusalReason.TooLarge,
            at: minutesAgo(2),
          },
        },
      }),
    );

    expect(part("live")).toHaveAttribute("data-state", "refused");
    expect(part("live")).toHaveTextContent(
      CLOUD_STREAM_REFUSAL_WORDS[CloudStreamRefusalReason.TooLarge]!.reason,
    );
    expect(part("live")).toHaveTextContent(
      CLOUD_STREAM_REFUSAL_WORDS[CloudStreamRefusalReason.TooLarge]!.advice,
    );
    // Not done yet: the footer still says Close.
    expect(
      screen.queryByRole("button", { name: "Done" }),
    ).not.toBeInTheDocument();
  });

  test("a stream gone quiet says since when", () => {
    const lastDeliveryAt: string = minutesAgo(45);
    openDialog(
      connection({
        streamKeyCreatedAt: new Date(minutesAgo(600)),
        streamSummary: { lastDeliveryAt },
      }),
    );

    expect(part("live")).toHaveAttribute("data-state", "quiet");
    expect(part("live")).toHaveTextContent(
      `No delivery since ${OneUptimeDate.getDateAsLocalShortDateTimeString(new Date(lastDeliveryAt))}`,
    );
  });

  test("closed, it stops asking", async () => {
    jest.useFakeTimers();
    openDialog(connection({ streamKeyCreatedAt: new Date(minutesAgo(5)) }));

    cleanup();

    await act(async () => {
      jest.advanceTimersByTime(CLOUD_STREAM_POLL_MS * 4);
    });

    expect(getItemSpy).not.toHaveBeenCalled();
  });

  test("a connection that is turned off says its deliveries are refused", () => {
    openDialog(connection({ isEnabled: false }));

    expect(part("turned-off")).toHaveTextContent(
      "This connection is turned off, so its streams' deliveries are refused. Turn it on to take them.",
    );
  });

  test("a OneUptime not served over HTTPS cannot stream, and says so", () => {
    setProtocol(Protocol.HTTP);
    openDialog();

    expect(part("problem")).toHaveTextContent(
      "Firehose delivers to https:// addresses only, and this OneUptime is not served over HTTPS.",
    );
    expect(queryPart("command")).not.toBeInTheDocument();
    expect(queryPart("download")).not.toBeInTheDocument();
    // The key can still be made: the problem is the address, not the key.
    expect(part("make-key")).toBeInTheDocument();
  });

  test("the step-by-step guide is the streaming docs page", async () => {
    openDialog();
    await openMoreFields();

    expect(part("guide").getAttribute("href")).toMatch(
      /\/telemetry\/cloud-streaming$/,
    );
  });
});

/*
 * WHERE THE DIALOG STARTS (#12549). Opened by a connection's Set up logs -
 * in the list, after connecting, or from a link - it starts on logs; on a
 * stream, with the metrics it may carry, since running the command again
 * replaces the stacks. Opened from the row, it starts on what the stream
 * brings, so looking at a stream and running its command again stops
 * nothing - else on metrics.
 */
describe("where the dialog starts (#12549)", () => {
  function streamed(data: {
    metrics?: boolean;
    logs?: boolean;
  }): Partial<CloudConnection> {
    return {
      streamKeyCreatedAt: new Date(minutesAgo(24 * 60)),
      streamSummary: {
        metricSources: data.metrics
          ? [
              {
                accountId: "123456789012",
                region: "us-east-1",
                namespaces: ["AWS/Lambda"],
                lastAt: minutesAgo(2),
              },
            ]
          : [],
        logSources: data.logs
          ? [
              {
                accountId: "123456789012",
                region: "us-east-1",
                logGroups: ["/aws/lambda/checkout"],
                lastAt: minutesAgo(2),
              },
            ]
          : [],
      },
    };
  }

  function open(item: CloudConnection, forLogs?: boolean): void {
    render(
      <CloudStreamDialog
        connection={item}
        forLogs={forLogs}
        onClose={getJestMockFunction()}
        onChanged={getJestMockFunction()}
      />,
    );
  }

  function chosen(): string {
    return within(part("question"))
      .getAllByRole("radio")
      .filter((option: HTMLElement): boolean => {
        return option.getAttribute("aria-checked") === "true";
      })
      .map((option: HTMLElement): string => {
        return option.getAttribute("data-testid") || "";
      })
      .join(", ");
  }

  test("Set up logs opens it on logs, and asks for the log groups at once", () => {
    open(connection(), true);

    expect(chosen()).toBe("setup-guide-option-logs");
    expect(queryPart("logs")).toBeInTheDocument();
  });

  test("Set up logs on a stream keeps the metrics it may carry: logs alone only for a stream of logs alone", () => {
    for (const [fields, expected] of [
      [streamed({}), "setup-guide-option-metrics-and-logs"],
      [streamed({ metrics: true }), "setup-guide-option-metrics-and-logs"],
      [
        streamed({ metrics: true, logs: true }),
        "setup-guide-option-metrics-and-logs",
      ],
      [streamed({ logs: true }), "setup-guide-option-logs"],
    ] as Array<[Partial<CloudConnection>, string]>) {
      open(connection(fields), true);

      expect(chosen()).toBe(expected);
      cleanup();
    }
  });

  test("from the row it starts on what the stream brings - so running its command again stops nothing - else on metrics", () => {
    for (const [fields, expected] of [
      [{}, "setup-guide-option-metrics"],
      [streamed({ metrics: true }), "setup-guide-option-metrics"],
      [streamed({ logs: true }), "setup-guide-option-logs"],
      [
        streamed({ metrics: true, logs: true }),
        "setup-guide-option-metrics-and-logs",
      ],
    ] as Array<[Partial<CloudConnection>, string]>) {
      open(connection(fields));

      expect(chosen()).toBe(expected);
      cleanup();
    }
  });

  test("a connection not read yet, handed the Regions its test found, makes its stacks there - and its log groups' Region is the first", () => {
    const tested: CloudConnection = connection({
      lastPullResult: {
        accounts: ["123456789012"],
        regions: [
          { region: "ap-south-1", count: 4 },
          { region: "eu-central-1", count: 1 },
        ],
      },
    });

    open(tested);

    expect(command()).toContain("for REGION in ap-south-1 eu-central-1; do");

    cleanup();
    open(tested, true);

    expect(part("log-groups-region")).toHaveValue("ap-south-1");
  });
});
