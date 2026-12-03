import CloudConnection from "Common/Models/DatabaseModels/CloudConnection";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import {
  CLOUD_LOGS_LABEL,
  CLOUD_METRICS_LABEL,
  CloudLogsWords,
  SET_UP_CLOUD_LOGS,
  getCloudLogsWords,
  getCloudMetricsWords,
} from "./CloudCollectionWords";
import { drawCloudTemplate } from "./CloudConnectionWords";

/*
 * What a connection collects, under its status in the connections list
 * (#12549): its metrics, and how often they come, and its logs - which
 * come only once a stream is set up in the cloud, so a connection that
 * works says plainly when they are not collected, with the way to set them
 * up beside it:
 *
 *   Metrics  Every 10 minutes
 *   Logs     Not collected · Set up logs
 *
 * Set up logs opens the connection's streaming dialog on logs. For a reader
 * who may not change connections it is locked, and says what it takes.
 * Words from CloudCollectionWords.
 */

export const CLOUD_CONNECTION_COLLECTION_TEST_ID: string =
  "cloud-connection-collection";

export interface ComponentProps {
  connection: CloudConnection;
  readIntervalInMinutes: number;
  now: Date;
  // Whether the reader may set logs up (Update on cloud connections), and why not.
  canSetUpLogs: boolean;
  setUpLogsDisabledReason?: string | undefined;
  onSetUpLogs: () => void;
}

const CloudConnectionCollection: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const say: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };
  const logs: CloudLogsWords | null = getCloudLogsWords({
    provider: props.connection.provider,
    streamKeyCreatedAt: props.connection.streamKeyCreatedAt,
    streamSummary: props.connection.streamSummary,
    now: props.now,
  });
  /*
   * Locked with its reason for a reader who may not change connections -
   * and not drawn at all while there is no reason to give (the permissions
   * are still loading): a locked button that cannot say why accuses no one
   * of anything useful.
   */
  const showsSetUp: boolean = Boolean(
    logs?.offersSetUp && (props.canSetUpLogs || props.setUpLogsDisabledReason),
  );

  return (
    <dl
      className="grid grid-cols-[auto_minmax(0,1fr)] items-baseline gap-x-2 gap-y-0.5 text-xs"
      data-testid={CLOUD_CONNECTION_COLLECTION_TEST_ID}
    >
      <dt className="text-gray-500">{say(CLOUD_METRICS_LABEL)}</dt>
      <dd
        className="min-w-0 text-gray-700"
        data-testid="cloud-connection-read-interval"
      >
        {drawCloudTemplate(
          translator,
          getCloudMetricsWords({
            provider: props.connection.provider,
            readIntervalInMinutes: props.readIntervalInMinutes,
            streamKeyCreatedAt: props.connection.streamKeyCreatedAt,
            streamSummary: props.connection.streamSummary,
            now: props.now,
          }),
        )}
      </dd>
      {logs ? (
        <>
          <dt className="text-gray-500">{say(CLOUD_LOGS_LABEL)}</dt>
          <dd
            className="flex min-w-0 flex-wrap items-center gap-x-1.5 text-gray-700"
            data-testid="cloud-connection-logs"
            data-state={logs.state}
            title={
              logs.detail
                ? drawCloudTemplate(translator, logs.detail)
                : undefined
            }
          >
            {logs.color ? (
              <span
                aria-hidden="true"
                className="inline-block h-1.5 w-1.5 flex-shrink-0 rounded-full"
                style={{ backgroundColor: logs.color.toString() }}
              />
            ) : (
              <></>
            )}
            <span>{drawCloudTemplate(translator, logs.value)}</span>
            {showsSetUp ? (
              <>
                <span aria-hidden="true" className="text-gray-500">
                  <InlineSeparator markOnly={true} />
                </span>
                <Button
                  title={SET_UP_CLOUD_LOGS}
                  buttonStyle={ButtonStyleType.LINK}
                  buttonSize={ButtonSize.ExtraSmall}
                  className="font-medium"
                  ariaHaspopup="dialog"
                  disabled={!props.canSetUpLogs}
                  tooltip={
                    props.canSetUpLogs
                      ? undefined
                      : props.setUpLogsDisabledReason
                  }
                  dataTestId="cloud-connection-set-up-logs"
                  onClick={props.onSetUpLogs}
                />
              </>
            ) : (
              <></>
            )}
          </dd>
        </>
      ) : (
        <></>
      )}
    </dl>
  );
};

export default CloudConnectionCollection;
