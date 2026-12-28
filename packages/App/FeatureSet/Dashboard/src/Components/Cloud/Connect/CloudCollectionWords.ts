import { Gray500, Green, Yellow } from "Common/Types/BrandColors";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import {
  CLOUD_STREAM_ACTIVE_WINDOW_MS,
  CLOUD_STREAM_SOURCE_RETENTION_MS,
  CloudStreamSummary,
  canCloudStream,
  doesCloudStreamCarryMetrics,
  readCloudStreamSummary,
} from "Common/Types/CloudConnection/CloudStream";
import Color from "Common/Types/Color";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import {
  CloudTemplate,
  getCloudReadIntervalWords,
} from "./CloudConnectionWords";
import { formatCloudStreamTime } from "./CloudStreamWords";

/*
 * WHAT A CONNECTION COLLECTS, SIGNAL BY SIGNAL (#12549).
 *
 * A connection reads its resources and their key metrics on a schedule from
 * the moment it is connected: nothing is installed. Logs are another
 * matter. No cloud lets them be read the way metrics are, so they come only
 * once a stream is set up in the cloud: a CloudFormation stack in AWS, event
 * hubs in Azure, a log sink and a Pub/Sub topic in Google Cloud. A
 * connection that read without a problem said "Working" and nothing about
 * its logs, so it looked as if everything was collected until someone went
 * looking for them; a stream of metrics alone said "Streaming", in green.
 *
 * The connections list, and the dialog that opens once an account is
 * connected, now say both, each in its own words:
 *
 *   Metrics  Every 10 minutes          read on the connection's schedule
 *            Every minute              while a stream brings them
 *   Logs     Not collected             no stream: Set up logs
 *            Waiting for first data    a stream was just set up, nothing came
 *            None yet                  it brings metrics and no log: Set up logs
 *            Receiving                 a log came in the last day
 *            None since 3 Dec, 10:15   logs came, then stopped
 *            None in the last 7 days   nothing for a week: Set up logs
 *
 * Only what arrived is known: what a stream was set up to carry is the
 * cloud's. So a stream that brings metrics and no log says "None yet", and
 * offers to set logs up, which keeps the metrics it carries
 * (getCloudStreamStartWhat). What arrived is kept a week
 * (CLOUD_STREAM_SOURCE_RETENTION_MS): of a stream older than that which
 * kept no log, all that is known is that none came in the last week.
 *
 * React-free (App's tests read it). Every string is an English translation
 * key, or a template with its values, which the components translate when
 * they draw them (drawCloudTemplate).
 */

export const CLOUD_METRICS_LABEL: string = translationKey("Metrics");
export const CLOUD_LOGS_LABEL: string = translationKey("Logs");

// What the Metrics line says while a stream brings them.
export const CLOUD_METRICS_STREAMED: string = translationKey("Every minute");

export const CLOUD_LOGS_NOT_COLLECTED: string = translationKey("Not collected");
export const CLOUD_LOGS_WAITING: string = translationKey(
  "Waiting for first data",
);
export const CLOUD_LOGS_NONE_YET: string = translationKey("None yet");
export const CLOUD_LOGS_RECEIVING: string = translationKey("Receiving");
export const CLOUD_LOGS_NONE_SINCE: string = translationKey(
  "None since {{time}}",
);
export const CLOUD_LOGS_NONE_LATELY: string = translationKey(
  "None in the last 7 days",
);
// The Receiving line's tooltip.
export const CLOUD_LOGS_LATEST: string = translationKey(
  "The last log came {{time}}.",
);

// The way to set logs up: in the list, in the dialog after Connect, on a resource's Logs tab, on an App Service app.
export const SET_UP_CLOUD_LOGS: string = translationKey("Set up logs");

/*
 * How long logs count as received after the latest: a day. Logs come with
 * what the resources do, so a quiet night is not a stream that stopped (an
 * App Platforms app's Logs row waits as long).
 */
export const CLOUD_LOGS_RECEIVING_WINDOW_MS: number = 24 * 60 * 60 * 1000;

export enum CloudLogsState {
  // No stream: nothing brings them.
  NotCollected = "not-collected",
  // A stream was set up in the last week, and nothing came from it.
  Waiting = "waiting",
  // The stream brings metrics, and brought no log.
  NoneYet = "none-yet",
  // A log came in the last day.
  Receiving = "receiving",
  // Logs came, and none in the last day.
  Stopped = "stopped",
  // A stream older than a week, and no log in the last one.
  NoneLately = "none-lately",
}

export interface CloudLogsWords {
  state: CloudLogsState;
  // What follows "Logs".
  value: CloudTemplate;
  // A sentence that says more, for the line's tooltip.
  detail?: CloudTemplate | undefined;
  // A dot before the value: green while logs come, yellow while the first is awaited, gray once they stopped.
  color?: Color | undefined;
  // Whether the line offers Set up logs.
  offersSetUp: boolean;
}

// The newest of the sources' latest deliveries, or null when none says one.
function getNewestDelivery(
  sources: ReadonlyArray<{ lastAt: string }>,
): number | null {
  let newest: number | null = null;

  for (const source of sources) {
    const time: number = Date.parse(source.lastAt);

    if (Number.isFinite(time) && (newest === null || time > newest)) {
      newest = time;
    }
  }

  return newest;
}

function words(
  template: string,
  values: Record<string, string> = {},
): CloudTemplate {
  return { template, values };
}

/*
 * What a connection's logs line says, or null for a cloud OneUptime takes
 * no stream from.
 */
export function getCloudLogsWords(data: {
  provider: string | null | undefined;
  streamKeyCreatedAt: Date | string | null | undefined;
  streamSummary: unknown;
  now: Date;
}): CloudLogsWords | null {
  if (!canCloudStream(data.provider)) {
    return null;
  }

  // For Azure, "a key" is reading turned on.
  if (!data.streamKeyCreatedAt) {
    return {
      state: CloudLogsState.NotCollected,
      value: words(CLOUD_LOGS_NOT_COLLECTED),
      offersSetUp: true,
    };
  }

  const now: number = data.now.getTime();
  const summary: CloudStreamSummary = readCloudStreamSummary(
    data.streamSummary,
  );
  const latestLog: number | null = getNewestDelivery(summary.logSources);

  if (latestLog !== null) {
    const time: string = formatCloudStreamTime(
      new Date(latestLog).toISOString(),
    );

    if (now - latestLog <= CLOUD_LOGS_RECEIVING_WINDOW_MS) {
      return {
        state: CloudLogsState.Receiving,
        value: words(CLOUD_LOGS_RECEIVING),
        detail: words(CLOUD_LOGS_LATEST, { time }),
        color: Green,
        offersSetUp: false,
      };
    }

    return {
      state: CloudLogsState.Stopped,
      value: words(CLOUD_LOGS_NONE_SINCE, { time }),
      color: Gray500,
      offersSetUp: false,
    };
  }

  /*
   * No log kept, of a stream set up more than a week ago: none came in the
   * last week - whether it was set up for metrics alone, or its logs
   * stopped long ago - and setting logs up again is the way to them.
   */
  const keyMadeAt: number = new Date(data.streamKeyCreatedAt).getTime();

  if (
    Number.isFinite(keyMadeAt) &&
    now - keyMadeAt > CLOUD_STREAM_SOURCE_RETENTION_MS
  ) {
    return {
      state: CloudLogsState.NoneLately,
      value: words(CLOUD_LOGS_NONE_LATELY),
      offersSetUp: true,
    };
  }

  /*
   * Metrics and no log: a stream set up for metrics alone - the streaming
   * dialog's first choice - or one whose logs have not come yet. Setting
   * logs up keeps the metrics (getCloudStreamStartWhat).
   */
  if (
    doesCloudStreamCarryMetrics(data.provider) &&
    summary.metricSources.length > 0
  ) {
    return {
      state: CloudLogsState.NoneYet,
      value: words(CLOUD_LOGS_NONE_YET),
      offersSetUp: true,
    };
  }

  /*
   * Nothing yet, or only a check (CloudWatch Logs asks whether a new
   * subscription's destination is there): the stream was just set up.
   */
  return {
    state: CloudLogsState.Waiting,
    value: words(CLOUD_LOGS_WAITING),
    color: Yellow,
    offersSetUp: false,
  };
}

/*
 * What a connection's metrics line says: how often they are read - or
 * "Every minute" while a stream brings them, which it does once a metric
 * came within the window the connection's reads leave a stream's metrics to
 * it (CLOUD_STREAM_ACTIVE_WINDOW_MS, CloudStreamedMetrics).
 */
export function getCloudMetricsWords(data: {
  provider: string | null | undefined;
  readIntervalInMinutes: number;
  streamKeyCreatedAt: Date | string | null | undefined;
  streamSummary: unknown;
  now: Date;
}): CloudTemplate {
  if (data.streamKeyCreatedAt && doesCloudStreamCarryMetrics(data.provider)) {
    const latestMetric: number | null = getNewestDelivery(
      readCloudStreamSummary(data.streamSummary).metricSources,
    );

    if (
      latestMetric !== null &&
      data.now.getTime() - latestMetric <= CLOUD_STREAM_ACTIVE_WINDOW_MS
    ) {
      return words(CLOUD_METRICS_STREAMED);
    }
  }

  return getCloudReadIntervalWords(data.readIntervalInMinutes);
}

/*
 * The dialog that opens once an account is connected (CloudConnectedDialog):
 * under its metrics, when they start; under its logs, what the one more
 * step makes in the cloud and that the cloud bills it - before anyone is
 * asked to run it.
 */
export const CLOUD_CONNECTED_TITLE: string = translationKey(
  "{{name}} is connected",
);
export const CLOUD_CONNECTED_METRICS_SENTENCE: string = translationKey(
  "The first read starts within a minute; resources appear under All Resources as it finds them.",
);

export const CLOUD_CONNECTED_LOGS_SENTENCES: Record<CloudProvider, string> = {
  [CloudProvider.AWS]: translationKey(
    "Logs take one more step in AWS: a CloudFormation stack in each Region that sends CloudWatch Logs to OneUptime through Amazon Data Firehose. AWS bills what Firehose delivers.",
  ),
  [CloudProvider.Azure]: translationKey(
    "Logs take one more step in Azure: event hubs that Azure Monitor sends resource logs to, for OneUptime to read. Azure bills the event hubs.",
  ),
  [CloudProvider.GCP]: translationKey(
    "Logs take one more step in Google Cloud: a log sink that sends logs to a Pub/Sub topic, which pushes them to OneUptime. Google bills Pub/Sub for the logs it delivers.",
  ),
};

// The way out of that dialog that leaves logs for later.
export const CLOUD_CONNECTED_NOT_NOW: string = translationKey("Not now");

// What a dialog says when the connection it needs could not be read.
export const CLOUD_CONNECTION_NOT_READ: string = translationKey(
  "The connection could not be read.",
);
