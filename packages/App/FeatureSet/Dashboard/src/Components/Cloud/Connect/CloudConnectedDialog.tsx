import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useState,
} from "react";
import {
  CLOUD_CONNECTED_LOGS_SENTENCES,
  CLOUD_CONNECTED_METRICS_SENTENCE,
  CLOUD_CONNECTED_NOT_NOW,
  CLOUD_CONNECTED_TITLE,
  CLOUD_CONNECTION_NOT_READ,
  CLOUD_LOGS_LABEL,
  CLOUD_LOGS_NOT_COLLECTED,
  CLOUD_METRICS_LABEL,
  SET_UP_CLOUD_LOGS,
} from "./CloudCollectionWords";
import {
  drawCloudTemplate,
  getCloudReadIntervalWords,
} from "./CloudConnectionWords";

/*
 * WHAT A NEW CONNECTION COLLECTS, AND THE ONE STEP LEFT (#12549).
 *
 * Connecting an account set up what can be read - its resources and their
 * key metrics, on a schedule - and said so in a banner that went with the
 * next click; its logs were a sentence in it, "choose Stream metrics and
 * logs in its row". People connected an account, found its resources and
 * metrics, and took for granted that its logs were coming too.
 *
 * The form now closes on this dialog, which says what the account
 * collects, signal by signal, and makes the logs the next step:
 *
 *   Production is connected
 *   (check)  Metrics   Every 10 minutes
 *            The first read starts within a minute; resources appear ...
 *   (-)      Logs      Not collected
 *            Logs take one more step in AWS: a CloudFormation stack ...
 *                                              Not now   [Set up logs]
 *
 * Set up logs opens the connection's streaming dialog on its logs
 * (CloudStreamSetupDialog, forLogs) - what the stream makes in the cloud,
 * and that the cloud bills it, said before anyone is asked to run it. Not
 * now leaves it for later: the connections list says "Logs Not collected"
 * with the same Set up logs beside it. Nothing is set up without asking:
 * a stream costs money in the cloud, and needs more than reading does.
 *
 * Someone who may connect accounts but not change them is told why the
 * step is not theirs, and gets no button.
 */

export const CLOUD_CONNECTED_TEST_ID: string = "cloud-connected";

export interface ComponentProps {
  // The connection's name as the form had it: the one typed, else its cloud's.
  name: string;
  provider: CloudProvider;
  readIntervalInMinutes: number;
  // Whether the reader may set logs up (Update on cloud connections), and why not.
  canSetUpLogs: boolean;
  setUpLogsDisabledReason?: string | undefined;
  /*
   * Reads the connection and opens its streaming dialog on its logs;
   * rejects when it could not. Left out when the connection's id is not
   * known: the list's own Set up logs is the way then.
   */
  onSetUpLogs?: (() => Promise<void>) | undefined;
  onClose: () => void;
}

const Row: FunctionComponent<{
  testId: string;
  icon: IconProp;
  iconClassName: string;
  label: string;
  value: string;
  children: ReactNode;
}> = (props: {
  testId: string;
  icon: IconProp;
  iconClassName: string;
  label: string;
  value: string;
  children: ReactNode;
}): ReactElement => {
  return (
    <li className="flex items-start gap-3 p-4" data-testid={props.testId}>
      <Icon
        icon={props.icon}
        className={`mt-0.5 h-5 w-5 flex-shrink-0 ${props.iconClassName}`}
      />
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-0.5">
          <span className="text-sm font-medium text-gray-900">
            {props.label}
          </span>
          <span
            className="text-sm text-gray-700"
            data-testid={`${props.testId}-value`}
          >
            {props.value}
          </span>
        </div>
        {props.children}
      </div>
    </li>
  );
};

const CloudConnectedDialog: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const say: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };
  const [isLoading, setIsLoading] = useState<boolean>(false);
  const [error, setError] = useState<string | undefined>(undefined);

  const canSetUp: boolean = Boolean(props.canSetUpLogs && props.onSetUpLogs);
  const logsSentence: string | undefined =
    CLOUD_CONNECTED_LOGS_SENTENCES[props.provider];

  const setUpLogs: () => Promise<void> = async (): Promise<void> => {
    if (!props.onSetUpLogs) {
      return;
    }

    setError(undefined);
    setIsLoading(true);

    try {
      // Once it is read, the page closes this dialog on the streaming one.
      await props.onSetUpLogs();
    } catch (err) {
      setError(API.getFriendlyErrorMessage(err as Error));
    } finally {
      setIsLoading(false);
    }
  };

  return (
    <Modal
      title={translator.translateTemplate(CLOUD_CONNECTED_TITLE, {
        name: props.name,
      })}
      isTitleTranslated={true}
      modalWidth={ModalWidth.Normal}
      onClose={props.onClose}
      closeButtonText={canSetUp ? CLOUD_CONNECTED_NOT_NOW : "Close"}
      submitButtonText={canSetUp ? SET_UP_CLOUD_LOGS : undefined}
      onSubmit={
        canSetUp
          ? (): void => {
              void setUpLogs();
            }
          : undefined
      }
      isLoading={isLoading}
      error={error}
      errorWhatFailed={say(CLOUD_CONNECTION_NOT_READ)}
    >
      <ul
        className="divide-y divide-gray-200 rounded-lg border border-gray-200"
        data-testid={CLOUD_CONNECTED_TEST_ID}
        data-provider={props.provider}
      >
        <Row
          testId={`${CLOUD_CONNECTED_TEST_ID}-metrics`}
          icon={IconProp.CheckCircle}
          iconClassName="text-emerald-600"
          label={say(CLOUD_METRICS_LABEL)}
          value={drawCloudTemplate(
            translator,
            getCloudReadIntervalWords(props.readIntervalInMinutes),
          )}
        >
          <p className="mt-1 text-sm text-gray-500">
            {say(CLOUD_CONNECTED_METRICS_SENTENCE)}
          </p>
        </Row>
        <Row
          testId={`${CLOUD_CONNECTED_TEST_ID}-logs`}
          icon={IconProp.MinusCircle}
          iconClassName="text-gray-400"
          label={say(CLOUD_LOGS_LABEL)}
          value={say(CLOUD_LOGS_NOT_COLLECTED)}
        >
          {logsSentence ? (
            <p className="mt-1 text-sm text-gray-500">{say(logsSentence)}</p>
          ) : (
            <></>
          )}
          {!props.canSetUpLogs && props.setUpLogsDisabledReason ? (
            <p
              className="mt-2 flex items-start gap-1.5 text-xs text-gray-500"
              data-testid={`${CLOUD_CONNECTED_TEST_ID}-locked`}
            >
              <Icon
                icon={IconProp.Lock}
                className="mt-0.5 h-3 w-3 flex-shrink-0 text-gray-400"
              />
              <span>{props.setUpLogsDisabledReason}</span>
            </p>
          ) : (
            <></>
          )}
        </Row>
      </ul>
    </Modal>
  );
};

export default CloudConnectedDialog;
