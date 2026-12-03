import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import * as React from "react";
import CloudConnection from "../../../Models/DatabaseModels/CloudConnection";
import { Gray500, Green, Yellow } from "../../../Types/BrandColors";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import {
  CLOUD_STREAM_ACTIVE_WINDOW_MS,
  CLOUD_STREAM_SOURCE_RETENTION_MS,
} from "../../../Types/CloudConnection/CloudStream";
import { JSONObject } from "../../../Types/JSON";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  DASHBOARD_LANGUAGES,
  dashboardTranslator,
  isWordedInDashboardLocale,
  placeholdersOf,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";
import {
  CLOUD_CONNECTED_LOGS_SENTENCES,
  CLOUD_CONNECTED_METRICS_SENTENCE,
  CLOUD_CONNECTED_NOT_NOW,
  CLOUD_CONNECTED_TITLE,
  CLOUD_CONNECTION_NOT_READ,
  CLOUD_LOGS_LABEL,
  CLOUD_LOGS_LATEST,
  CLOUD_LOGS_NONE_LATELY,
  CLOUD_LOGS_NONE_SINCE,
  CLOUD_LOGS_NONE_YET,
  CLOUD_LOGS_NOT_COLLECTED,
  CLOUD_LOGS_RECEIVING,
  CLOUD_LOGS_RECEIVING_WINDOW_MS,
  CLOUD_LOGS_WAITING,
  CLOUD_METRICS_LABEL,
  CLOUD_METRICS_STREAMED,
  CloudLogsState,
  CloudLogsWords,
  SET_UP_CLOUD_LOGS,
  getCloudLogsWords,
  getCloudMetricsWords,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudCollectionWords";
import CloudConnectionCollection, {
  CLOUD_CONNECTION_COLLECTION_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectionCollection";
import {
  drawCloudTemplate,
  getCloudReadIntervalWords,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectionWords";
import { formatCloudStreamTime } from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudStreamWords";

/*
 * WHAT A CONNECTION COLLECTS (#12549): a customer connected an account,
 * saw its resources and metrics, and took for granted that its logs were
 * coming too - but logs only ever come once a stream is set up in the
 * cloud, and the row said "Working" and nothing of them. Each connection
 * now says both, under its status:
 *
 *   - Metrics: how often they are read, or every minute while a stream
 *     brings them (AWS and Azure; a Google Cloud stream carries logs
 *     alone);
 *   - Logs: Not collected, Waiting for first data, None yet, Receiving,
 *     None since a date, or None in the last 7 days - each from what
 *     arrived, the only thing OneUptime knows of a stream - with Set up
 *     logs beside the ones a stream would change;
 *   - Set up logs is locked, with its reason, for a reader who may not
 *     change connections, and not drawn while there is no reason to give;
 *   - every word is the Dashboard's in each of its languages.
 */

const NOW: Date = new Date("2026-12-03T12:00:00.000Z");
const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;
const ACCOUNT: string = "123456789012";

function ago(milliseconds: number): string {
  return new Date(NOW.getTime() - milliseconds).toISOString();
}

/*
 * A stream's summary as the server keeps it: where its metrics and logs
 * came from, and when.
 */
function summary(data: {
  metricsAt?: Array<string>;
  logsAt?: Array<string>;
  lastReadAt?: string;
}): JSONObject {
  return {
    ...(data.lastReadAt ? { lastReadAt: data.lastReadAt } : {}),
    metricSources: (data.metricsAt || []).map(
      (lastAt: string, index: number): JSONObject => {
        return {
          accountId: ACCOUNT,
          region: `us-east-${index + 1}`,
          namespaces: ["AWS/Lambda"],
          lastAt,
        };
      },
    ),
    logSources: (data.logsAt || []).map(
      (lastAt: string, index: number): JSONObject => {
        return {
          accountId: ACCOUNT,
          region: `us-east-${index + 1}`,
          logGroups: ["/aws/lambda/checkout"],
          lastAt,
        };
      },
    ),
  };
}

function logs(
  provider: string | null | undefined,
  streamKeyCreatedAt: Date | string | null | undefined,
  streamSummary?: unknown,
): CloudLogsWords | null {
  return getCloudLogsWords({
    provider,
    streamKeyCreatedAt,
    streamSummary,
    now: NOW,
  });
}

const CLOUDS: Array<CloudProvider> = [
  CloudProvider.AWS,
  CloudProvider.Azure,
  CloudProvider.GCP,
];

describe("what a connection's Logs line says", () => {
  test("a cloud OneUptime takes no stream from has no Logs line", () => {
    for (const provider of ["oracle", "", null, undefined]) {
      expect(
        logs(provider, ago(HOUR), summary({ logsAt: [ago(MINUTE)] })),
      ).toBeNull();
    }
  });

  test("no stream: Not collected, with Set up logs, in every cloud - whatever a stream stopped since left behind", () => {
    for (const provider of CLOUDS) {
      for (const streamSummary of [
        undefined,
        summary({ logsAt: [ago(MINUTE)], metricsAt: [ago(MINUTE)] }),
      ]) {
        expect(logs(provider, null, streamSummary)).toEqual({
          state: CloudLogsState.NotCollected,
          value: { template: CLOUD_LOGS_NOT_COLLECTED, values: {} },
          offersSetUp: true,
        });
        expect(logs(provider, undefined, streamSummary)?.state).toBe(
          CloudLogsState.NotCollected,
        );
      }
    }
    // A provider named in capitals is the same cloud.
    expect(logs("AWS", null)?.state).toBe(CloudLogsState.NotCollected);
  });

  test("a log in the last day: Receiving, green, and when the newest came on hover - nothing to set up", () => {
    for (const provider of CLOUDS) {
      const words: CloudLogsWords | null = logs(
        provider,
        ago(3 * DAY),
        summary({ logsAt: [ago(2 * HOUR), ago(30 * MINUTE), ago(5 * HOUR)] }),
      );

      expect(words).toEqual({
        state: CloudLogsState.Receiving,
        value: { template: CLOUD_LOGS_RECEIVING, values: {} },
        detail: {
          template: CLOUD_LOGS_LATEST,
          values: { time: formatCloudStreamTime(ago(30 * MINUTE)) },
        },
        color: Green,
        offersSetUp: false,
      });
    }
  });

  test("a day is the edge: a log a day ago is still coming; one older says when the last came, in gray", () => {
    expect(CLOUD_LOGS_RECEIVING_WINDOW_MS).toBe(DAY);

    expect(
      logs(CloudProvider.AWS, ago(3 * DAY), summary({ logsAt: [ago(DAY)] }))
        ?.state,
    ).toBe(CloudLogsState.Receiving);

    const stopped: CloudLogsWords | null = logs(
      CloudProvider.AWS,
      ago(3 * DAY),
      summary({ logsAt: [ago(DAY + MINUTE)], metricsAt: [ago(MINUTE)] }),
    );

    expect(stopped).toEqual({
      state: CloudLogsState.Stopped,
      value: {
        template: CLOUD_LOGS_NONE_SINCE,
        values: { time: formatCloudStreamTime(ago(DAY + MINUTE)) },
      },
      color: Gray500,
      offersSetUp: false,
    });
  });

  test("a stream that brings metrics and no log: None yet, with Set up logs - an AWS or Azure stream", () => {
    for (const provider of [CloudProvider.AWS, CloudProvider.Azure]) {
      expect(
        logs(provider, ago(2 * DAY), summary({ metricsAt: [ago(MINUTE)] })),
      ).toEqual({
        state: CloudLogsState.NoneYet,
        value: { template: CLOUD_LOGS_NONE_YET, values: {} },
        offersSetUp: true,
      });
    }
  });

  test("a stream just set up, with nothing yet - or only a read that found nothing: Waiting for first data, in yellow", () => {
    for (const provider of CLOUDS) {
      for (const streamSummary of [
        undefined,
        summary({}),
        summary({ lastReadAt: ago(MINUTE) }),
      ]) {
        expect(logs(provider, ago(10 * MINUTE), streamSummary)).toEqual({
          state: CloudLogsState.Waiting,
          value: { template: CLOUD_LOGS_WAITING, values: {} },
          color: Yellow,
          offersSetUp: false,
        });
      }
    }
  });

  test("Google Cloud streams its logs alone: what else it says arrived is no reason to say None yet", () => {
    expect(
      logs(
        CloudProvider.GCP,
        ago(2 * DAY),
        summary({ metricsAt: [ago(MINUTE)] }),
      )?.state,
    ).toBe(CloudLogsState.Waiting);
  });

  test("a stream older than the week what arrived is kept, with no log kept: None in the last 7 days, with Set up logs", () => {
    expect(CLOUD_STREAM_SOURCE_RETENTION_MS).toBe(7 * DAY);

    for (const provider of CLOUDS) {
      for (const streamSummary of [
        undefined,
        summary({ metricsAt: [ago(MINUTE)] }),
      ]) {
        expect(
          logs(
            provider,
            ago(CLOUD_STREAM_SOURCE_RETENTION_MS + HOUR),
            streamSummary,
          ),
        ).toEqual({
          state: CloudLogsState.NoneLately,
          value: { template: CLOUD_LOGS_NONE_LATELY, values: {} },
          offersSetUp: true,
        });
      }
    }

    // A week to the minute is still a week: it waits.
    expect(
      logs(CloudProvider.GCP, ago(CLOUD_STREAM_SOURCE_RETENTION_MS))?.state,
    ).toBe(CloudLogsState.Waiting);
  });

  test("a key made at a time it cannot read, or a summary it cannot read, is nothing arrived yet", () => {
    expect(logs(CloudProvider.AWS, "not a time")?.state).toBe(
      CloudLogsState.Waiting,
    );

    for (const streamSummary of ["oops", [], null, 42]) {
      expect(logs(CloudProvider.AWS, ago(HOUR), streamSummary)?.state).toBe(
        CloudLogsState.Waiting,
      );
    }

    // A source whose time cannot be read is no log.
    expect(
      logs(CloudProvider.AWS, ago(HOUR), summary({ logsAt: ["yesterday"] }))
        ?.state,
    ).toBe(CloudLogsState.Waiting);
  });

  test("the key's time may be a Date or the string the API answers with", () => {
    expect(
      logs(
        CloudProvider.Azure,
        new Date(NOW.getTime() - 8 * DAY),
        summary({ logsAt: [ago(HOUR)] }),
      )?.state,
    ).toBe(CloudLogsState.Receiving);
    expect(
      logs(CloudProvider.Azure, new Date(NOW.getTime() - 8 * DAY))?.state,
    ).toBe(CloudLogsState.NoneLately);
  });
});

describe("what a connection's Metrics line says", () => {
  /*
   * As an English reader reads it: a template's numbers are drawn in the
   * reader's language.
   */
  function metrics(data: {
    provider: CloudProvider;
    minutes?: number;
    streamKeyCreatedAt?: string | undefined;
    streamSummary?: unknown;
  }): string {
    return drawCloudTemplate(
      dashboardTranslator("en"),
      getCloudMetricsWords({
        provider: data.provider,
        readIntervalInMinutes: data.minutes || 10,
        streamKeyCreatedAt: data.streamKeyCreatedAt,
        streamSummary: data.streamSummary,
        now: NOW,
      }),
    );
  }

  const READ: string = drawCloudTemplate(
    dashboardTranslator("en"),
    getCloudReadIntervalWords(10),
  );

  test("read on the connection's schedule until a stream brings them", () => {
    // A number and its unit are kept on one line (a no-break space).
    expect(READ.replace(/\s+/gu, " ")).toBe("Every 10 minutes");

    for (const provider of CLOUDS) {
      expect(metrics({ provider })).toBe(READ);
      // Metrics a stream stopped since brought are not coming now.
      expect(
        metrics({
          provider,
          streamSummary: summary({ metricsAt: [ago(MINUTE)] }),
        }),
      ).toBe(READ);
    }
    expect(
      metrics({ provider: CloudProvider.AWS, minutes: 60 }).replace(
        /\s+/gu,
        " ",
      ),
    ).toBe("Every hour");
  });

  test("every minute while an AWS or Azure stream's metrics come, within the window that leaves them to it", () => {
    for (const provider of [CloudProvider.AWS, CloudProvider.Azure]) {
      expect(
        getCloudMetricsWords({
          provider,
          readIntervalInMinutes: 10,
          streamKeyCreatedAt: ago(DAY),
          streamSummary: summary({
            metricsAt: [ago(CLOUD_STREAM_ACTIVE_WINDOW_MS)],
          }),
          now: NOW,
        }),
      ).toEqual({ template: CLOUD_METRICS_STREAMED, values: {} });
      expect(
        metrics({
          provider,
          streamKeyCreatedAt: ago(DAY),
          streamSummary: summary({
            metricsAt: [ago(CLOUD_STREAM_ACTIVE_WINDOW_MS + MINUTE)],
          }),
        }),
      ).toBe(READ);
      // Logs alone do not bring metrics.
      expect(
        metrics({
          provider,
          streamKeyCreatedAt: ago(DAY),
          streamSummary: summary({ logsAt: [ago(MINUTE)] }),
        }),
      ).toBe(READ);
    }
  });

  test("a Google Cloud stream carries no metrics: they are read on the schedule", () => {
    expect(
      metrics({
        provider: CloudProvider.GCP,
        streamKeyCreatedAt: ago(DAY),
        streamSummary: summary({ metricsAt: [ago(MINUTE)] }),
      }),
    ).toBe(READ);
  });
});

describe("the words, in every language the Dashboard has", () => {
  const KEYS: Array<string> = [
    CLOUD_METRICS_LABEL,
    CLOUD_LOGS_LABEL,
    CLOUD_METRICS_STREAMED,
    CLOUD_LOGS_NOT_COLLECTED,
    CLOUD_LOGS_WAITING,
    CLOUD_LOGS_NONE_YET,
    CLOUD_LOGS_RECEIVING,
    CLOUD_LOGS_NONE_SINCE,
    CLOUD_LOGS_NONE_LATELY,
    CLOUD_LOGS_LATEST,
    SET_UP_CLOUD_LOGS,
    CLOUD_CONNECTED_TITLE,
    CLOUD_CONNECTED_METRICS_SENTENCE,
    ...Object.values(CLOUD_CONNECTED_LOGS_SENTENCES),
    CLOUD_CONNECTED_NOT_NOW,
    CLOUD_CONNECTION_NOT_READ,
  ];

  test("each is worded in each language, with the English's placeholders", () => {
    const english: Record<string, string> = readDashboardLocale("en");

    expect(DASHBOARD_LANGUAGES.length).toBeGreaterThanOrEqual(17);

    for (const key of KEYS) {
      expect({ key, inEnglish: english[key] }).toEqual({ key, inEnglish: key });

      for (const language of DASHBOARD_LANGUAGES) {
        const value: string | undefined = readDashboardLocale(language)[key];

        expect({
          language,
          key,
          worded: isWordedInDashboardLocale(key, language),
        }).toEqual({ language, key, worded: true });
        expect({
          language,
          key,
          placeholders: placeholdersOf(value || ""),
        }).toEqual({ language, key, placeholders: placeholdersOf(key) });
      }
    }
  });

  test("each cloud's sentence keeps its products' names as written, in every language", () => {
    const names: Record<CloudProvider, Array<string>> = {
      [CloudProvider.AWS]: [
        "CloudFormation",
        "Amazon Data Firehose",
        "OneUptime",
      ],
      [CloudProvider.Azure]: ["Azure Monitor", "OneUptime"],
      [CloudProvider.GCP]: ["Pub/Sub", "OneUptime"],
    };

    for (const provider of CLOUDS) {
      const key: string = CLOUD_CONNECTED_LOGS_SENTENCES[provider];

      for (const language of DASHBOARD_LANGUAGES) {
        const value: string = readDashboardLocale(language)[key] || "";

        for (const name of names[provider]) {
          expect({
            language,
            provider,
            name,
            kept: value.includes(name),
          }).toEqual({ language, provider, name, kept: true });
        }
      }
    }
  });

  test("a Logs line reaches a Persian or an Arabic reader in their own words, its time in it", () => {
    const stopped: CloudLogsWords = logs(
      CloudProvider.AWS,
      ago(3 * DAY),
      summary({ logsAt: [ago(2 * DAY)] }),
    )!;

    for (const language of ["fa", "ar"]) {
      const words: Record<string, string> = readDashboardLocale(language);
      const drawn: string = drawCloudTemplate(
        dashboardTranslator(language),
        stopped.value,
      );

      expect(drawn).not.toBe(
        drawCloudTemplate(dashboardTranslator("en"), stopped.value),
      );
      expect(drawn).toContain(
        words[CLOUD_LOGS_NONE_SINCE]!.split("{{time}}")[0]!.trim(),
      );
    }
  });
});

describe("the list's Metrics and Logs lines", () => {
  afterEach(() => {
    cleanup();
  });

  function connection(fields: Partial<CloudConnection> = {}): CloudConnection {
    const item: CloudConnection = new CloudConnection();
    item._id = "20000000-0000-4000-8000-000000000001";
    item.name = "Production AWS";
    item.provider = CloudProvider.AWS;
    item.isEnabled = true;
    Object.assign(item, fields);
    return item;
  }

  function draw(data: {
    item?: CloudConnection;
    canSetUpLogs?: boolean;
    reason?: string | undefined;
    onSetUpLogs?: MockFunction;
    minutes?: number;
  }): HTMLElement {
    render(
      <CloudConnectionCollection
        connection={data.item || connection()}
        readIntervalInMinutes={data.minutes || 10}
        now={NOW}
        canSetUpLogs={data.canSetUpLogs ?? true}
        setUpLogsDisabledReason={data.reason}
        onSetUpLogs={data.onSetUpLogs || getJestMockFunction()}
      />,
    );

    return screen.getByTestId(CLOUD_CONNECTION_COLLECTION_TEST_ID);
  }

  function logsLine(): HTMLElement {
    return screen.getByTestId("cloud-connection-logs");
  }

  test("a connection that streams nothing: its metrics, how often, and its logs not collected - with Set up logs beside them", async () => {
    const onSetUpLogs: MockFunction = getJestMockFunction();
    const lines: HTMLElement = draw({ onSetUpLogs });

    // A term and its value, a line each.
    expect(
      Array.from(lines.querySelectorAll("dt")).map((term: Element) => {
        return term.textContent;
      }),
    ).toEqual(["Metrics", "Logs"]);
    expect(
      within(lines).getByTestId("cloud-connection-read-interval"),
    ).toHaveTextContent("Every 10 minutes");
    expect(logsLine()).toHaveAttribute("data-state", "not-collected");
    expect(logsLine()).toHaveTextContent("Not collected");
    expect(logsLine()).not.toHaveAttribute("title");

    const setUp: HTMLElement = within(logsLine()).getByTestId(
      "cloud-connection-set-up-logs",
    );

    expect(setUp).toHaveTextContent("Set up logs");
    expect(setUp).toBeEnabled();
    // It opens a dialog, and says so.
    expect(setUp).toHaveAttribute("aria-haspopup", "dialog");

    await act(async () => {
      fireEvent.click(setUp);
    });

    expect(onSetUpLogs).toHaveBeenCalledTimes(1);
  });

  test("logs coming: Receiving, a green dot, when the last came on hover, and nothing to set up", () => {
    draw({
      item: connection({
        streamKeyCreatedAt: new Date(ago(3 * DAY)),
        streamSummary: summary({
          metricsAt: [ago(2 * MINUTE)],
          logsAt: [ago(20 * MINUTE)],
        }),
      }),
    });

    expect(logsLine()).toHaveAttribute("data-state", "receiving");
    expect(logsLine()).toHaveTextContent("Receiving");
    expect(logsLine()).toHaveAttribute(
      "title",
      `The last log came ${formatCloudStreamTime(ago(20 * MINUTE))}.`,
    );
    expect(logsLine().querySelector(".rounded-full")).not.toBeNull();
    expect(
      screen.queryByTestId("cloud-connection-set-up-logs"),
    ).not.toBeInTheDocument();
    // The stream brings the metrics too.
    expect(
      screen.getByTestId("cloud-connection-read-interval"),
    ).toHaveTextContent("Every minute");
  });

  test("logs that stopped say since when, and offer nothing: the stream's own line says what to check", () => {
    draw({
      item: connection({
        streamKeyCreatedAt: new Date(ago(5 * DAY)),
        streamSummary: summary({ logsAt: [ago(2 * DAY)] }),
      }),
    });

    expect(logsLine()).toHaveAttribute("data-state", "stopped");
    expect(logsLine()).toHaveTextContent(
      `None since ${formatCloudStreamTime(ago(2 * DAY))}`,
    );
    expect(
      screen.queryByTestId("cloud-connection-set-up-logs"),
    ).not.toBeInTheDocument();
  });

  test("a stream of metrics alone: its metrics every minute, its logs none yet - with Set up logs", () => {
    draw({
      item: connection({
        streamKeyCreatedAt: new Date(ago(2 * DAY)),
        streamSummary: summary({ metricsAt: [ago(MINUTE)] }),
      }),
    });

    expect(
      screen.getByTestId("cloud-connection-read-interval"),
    ).toHaveTextContent("Every minute");
    expect(logsLine()).toHaveAttribute("data-state", "none-yet");
    expect(logsLine()).toHaveTextContent("None yet");
    expect(
      screen.getByTestId("cloud-connection-set-up-logs"),
    ).toBeInTheDocument();
  });

  test("a stream just set up waits for its first logs, with a yellow dot and nothing to set up again", () => {
    draw({
      item: connection({
        provider: CloudProvider.GCP,
        streamKeyCreatedAt: new Date(ago(5 * MINUTE)),
      }),
    });

    expect(logsLine()).toHaveAttribute("data-state", "waiting");
    expect(logsLine()).toHaveTextContent("Waiting for first data");
    expect(logsLine().querySelector(".rounded-full")).not.toBeNull();
    expect(
      screen.queryByTestId("cloud-connection-set-up-logs"),
    ).not.toBeInTheDocument();
  });

  test("for a reader who may not change connections, Set up logs is locked and says why", async () => {
    const onSetUpLogs: MockFunction = getJestMockFunction();

    draw({
      canSetUpLogs: false,
      reason: "Ask a Project Admin to change cloud connections.",
      onSetUpLogs,
    });

    expect(
      screen.getByTestId("cloud-connection-set-up-logs-disabled-wrapper"),
    ).toBeInTheDocument();

    const setUp: HTMLElement = screen.getByTestId(
      "cloud-connection-set-up-logs",
    );

    expect(setUp).toBeDisabled();

    await act(async () => {
      fireEvent.click(setUp);
    });

    expect(onSetUpLogs).not.toHaveBeenCalled();
  });

  test("while there is no reason to give - the reader's rights still loading - no locked button that cannot say why", () => {
    draw({ canSetUpLogs: false, reason: undefined });

    expect(logsLine()).toHaveTextContent("Not collected");
    expect(
      screen.queryByTestId("cloud-connection-set-up-logs"),
    ).not.toBeInTheDocument();
  });

  test("a connection to a cloud OneUptime takes no stream from says how often it is read, and nothing of logs", () => {
    const lines: HTMLElement = draw({
      item: connection({ provider: "oracle" as unknown as CloudProvider }),
      minutes: 60,
    });

    expect(lines).toHaveTextContent("Every hour");
    expect(
      screen.queryByTestId("cloud-connection-logs"),
    ).not.toBeInTheDocument();
    expect(lines.querySelectorAll("dt")).toHaveLength(1);
  });
});
