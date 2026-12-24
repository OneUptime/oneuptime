import LinkedConnectionNotice, {
  LinkedConnectionState,
} from "../../Connections/LinkedConnection";
import CloudConnection from "Common/Models/DatabaseModels/CloudConnection";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { Red } from "Common/Types/BrandColors";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import {
  CloudConnectionDefinition,
  getCloudConnectionDefinition,
  getCloudConnectionReadIntervalInMinutes,
  READ_INTERVAL_FIELD_KEY,
} from "Common/Types/CloudConnection/CloudConnectionCatalog";
import {
  CloudConnectionReadSummary,
  readCloudConnectionReadSummary,
} from "Common/Types/CloudConnection/CloudConnectionTest";
import { getAwsCloudStreamDeleteCommand } from "Common/Types/CloudConnection/CloudStreamTemplate";
import { getAwsOrganizationManagementAccountId } from "Common/Types/CloudConnection/CloudOrganizationAgents";
import { getAwsCloudStreamOrganizationDeleteCommand } from "Common/Types/CloudConnection/CloudStreamOrganization";
import OneUptimeDate from "Common/Types/Date";
import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import {
  ActionButtonPlacement,
  RowActionConfirmation,
} from "Common/UI/Components/ActionButton/ActionButtonSchema";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import CodeBlock from "Common/UI/Components/CodeBlock/CodeBlock";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import Icon from "Common/UI/Components/Icon/Icon";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import OtherSystemDetails from "Common/UI/Components/ErrorMessage/OtherSystemDetails";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import Pill from "Common/UI/Components/Pill/Pill";
import FieldType from "Common/UI/Components/Types/FieldType";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { PermissionGateResult } from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import {
  Translator,
  composedValue,
  formatList,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import React, {
  Fragment,
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import AppLink from "../../AppLink/AppLink";
import {
  READ_NOW_GIVE_UP_MS,
  READ_NOW_POLL_MS,
  cloudConnectionDocsUrl,
  getLastReadKey,
  hasCloudConnectionReadEnded,
  readCloudConnectionNow,
  readCloudStreamHostSubscription,
  stopCloudStreaming,
} from "./CloudConnectApi";
import CloudConnectionCollection from "./CloudConnectionCollection";
import CloudConnectionLogo from "./CloudConnectionLogo";
import CloudConnectionTestDialog from "./CloudConnectionTestDialog";
import { getAzureStreamStopCommand } from "./CloudStreamAzureSetup";
import { CLOUD_STREAM_COMMAND_MAX_HEIGHT } from "./CloudStreamParts";
import { getGcpStreamStopCommand } from "./CloudStreamGcpSetup";
import CloudStreamSetupDialog from "./CloudStreamSetupDialog";
import {
  AZURE_STREAM_LOST_LABEL,
  CloudStreamStatusWords,
  CloudStreamUpdateWords,
  STREAM_OLDER_STACKS_SENTENCE,
  STREAM_UPDATE_LABEL,
  getCloudStreamStackRegions,
  getCloudStreamStatusWords,
  getCloudStreamUpdateWords,
} from "./CloudStreamWords";
import {
  CloudConnectionHealth,
  CloudWords,
  LAST_READ_AT,
  MORE_COUNT,
  NOT_READ_YET,
  READING_NOW,
  doesNameSayCloud,
  drawCloudFailureDetails,
  drawCloudTemplate,
  getAccountsNotInName,
  getChangesRecordedWords,
  getCloudConnectionHealth,
  getCloudReadWarnings,
  getCloudReadFailureWords,
  getCloudRegionNames,
  getReadWarningsWords,
  getResourceCountWords,
  READ_WARNINGS_DESCRIPTION,
  READ_WARNINGS_TITLE,
} from "./CloudConnectionWords";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import { drawsItsOwnLines } from "Common/UI/Components/Table/ColumnLineText";
import IsolatedLine from "Common/UI/Components/IsolatedText/IsolatedLine";

/*
 * The project's cloud connections, a row each, in three columns: the
 * account (its cloud and what it reads); how it is doing, when it was last
 * read, and what it collects - its metrics, and how often, and its logs,
 * which come only once a stream is set up, with the way to set them up
 * while they are not collected (CloudConnectionCollection, #12549); and
 * what its last read found - how many resources, a way to them, and where.
 * Kept to what fits beside the side menu at 1280px in every language: what
 * a read found by service is the test's to say, and All Resources lists
 * the resources themselves.
 *
 * What can be done with a connection: read it now (the row then says it
 * is reading, and the list catches up by itself when the read ends), test
 * it, see why it failed, stream its metrics and logs - an AWS account's
 * through Firehose, an Azure subscription's through event hubs OneUptime
 * reads, a Google Cloud project's logs through Pub/Sub - and stop, turn it
 * off or on, edit or remove it. A
 * connection waiting for its first read is watched the same way, quietly:
 * its row shows what the read found once it ends. Create and
 * edit go through CloudConnectionFormModal (opened by the page): its
 * fields depend on the cloud and its secrets are write-only, which
 * ModelTable's own form cannot express.
 */

export interface ComponentProps {
  refreshToggle: string;
  updateGate: PermissionGateResult;
  /*
   * The connection a link names, for a reader who may only see connections
   * (#11553): the list shows it alone, named, until they show them all.
   */
  linkedConnection?: LinkedConnectionState | undefined;
  // Where the resources are listed: Cloud > All Resources.
  resourcesRoute: Route;
  onEdit: (connection: CloudConnection) => void;
  // Each time the list loads: how many connections it found.
  onConnectionsLoaded: (totalCount: number) => void;
}

// A read started from the list: when the connection was last read before it.
interface ReadInProgress {
  before: string;
  startedAt: number;
  /*
   * A first read the list watches on its own: the row says nothing more
   * than "Waiting for the first read" until it ends. A read someone started
   * (Read now) says "Reading now..." and locks Read now.
   */
  isQuiet: boolean;
}

const CloudConnectionsTable: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [testItem, setTestItem] = useState<CloudConnection | null>(null);
  const [testRun, setTestRun] = useState<number>(0);
  const [errorItem, setErrorItem] = useState<CloudConnection | null>(null);
  // The connection whose last read's warnings are open.
  const [warningsItem, setWarningsItem] = useState<CloudConnection | null>(
    null,
  );
  /*
   * The connection whose streaming dialog is open, of whichever cloud - on
   * logs when its Logs line's Set up logs opened it.
   */
  const [streamTarget, setStreamTarget] = useState<{
    connection: CloudConnection;
    forLogs: boolean;
  } | null>(null);
  const [notice, setNotice] = useState<
    { type: AlertType; text: string } | undefined
  >(undefined);
  const [refreshCounter, setRefreshCounter] = useState<number>(0);
  // The reads watched that have not ended yet, by connection id.
  const [reading, setReading] = useState<Record<string, ReadInProgress>>({});
  // Connections whose first read was watched: once is enough, ended or not.
  const firstReadsWatched: MutableRefObject<Set<string>> = useRef<Set<string>>(
    new Set<string>(),
  );

  const refresh: () => void = (): void => {
    setRefreshCounter((value: number): number => {
      return value + 1;
    });
  };

  /*
   * The reads watched as the list last drew them, and null once it has
   * gone: a look that answers after they changed - a read started, or one
   * ended - or after the list went away is dropped, and the next look asks
   * again.
   */
  const watchedReads: MutableRefObject<Record<string, ReadInProgress> | null> =
    useRef<Record<string, ReadInProgress> | null>(reading);

  useEffect(() => {
    watchedReads.current = reading;

    return () => {
      watchedReads.current = null;
    };
  }, [reading]);

  /*
   * While a read started here runs, ask now and then whether it has ended,
   * and load the list again once one has: the row then says how it went.
   * Asked of the one connection, so the list itself does not flicker.
   *
   * Every READ_NOW_POLL_MS while a read is watched, paused while the tab is
   * hidden (#12692): none while it is hidden, one on coming back, and none
   * while the last look is still running. A read is given up on
   * READ_NOW_GIVE_UP_MS after it started by the clock, so one that ran out
   * while the tab was hidden is let go on the look on coming back.
   */
  useVisibilityAwareInterval(
    async (): Promise<void> => {
      const watched: Record<string, ReadInProgress> = reading;
      const ended: Array<string> = [];

      for (const id of Object.keys(watched)) {
        const read: ReadInProgress | undefined = watched[id];

        if (!read || Date.now() - read.startedAt > READ_NOW_GIVE_UP_MS) {
          ended.push(id);
          continue;
        }

        try {
          if (
            await hasCloudConnectionReadEnded({
              connectionId: new ObjectID(id),
              before: read.before,
            })
          ) {
            ended.push(id);
          }
        } catch {
          // Asked again at the next look.
        }
      }

      if (watchedReads.current !== watched || ended.length === 0) {
        return;
      }

      setReading(
        (
          current: Record<string, ReadInProgress>,
        ): Record<string, ReadInProgress> => {
          const next: Record<string, ReadInProgress> = { ...current };

          for (const id of ended) {
            delete next[id];
          }

          return next;
        },
      );
      refresh();
    },
    Object.keys(reading).length > 0 ? READ_NOW_POLL_MS : null,
  );

  // A read someone started from the list, not yet ended.
  const isReading: (item: CloudConnection) => boolean = (
    item: CloudConnection,
  ): boolean => {
    const read: ReadInProgress | undefined = item.id
      ? reading[item.id.toString()]
      : undefined;

    return Boolean(read && !read.isQuiet);
  };

  /*
   * Each load: a connection waiting for its first read - one just
   * connected - is watched quietly, once, so its row shows the read as soon
   * as it ends.
   */
  const watchFirstReads: (connections: Array<CloudConnection>) => void = (
    connections: Array<CloudConnection>,
  ): void => {
    const waiting: Array<CloudConnection> = connections.filter(
      (item: CloudConnection): boolean => {
        return (
          Boolean(item.id) &&
          !firstReadsWatched.current.has(item.id!.toString()) &&
          getCloudConnectionHealth(item).key === "waiting"
        );
      },
    );

    if (waiting.length === 0) {
      return;
    }

    for (const item of waiting) {
      firstReadsWatched.current.add(item.id!.toString());
    }

    setReading(
      (
        current: Record<string, ReadInProgress>,
      ): Record<string, ReadInProgress> => {
        const next: Record<string, ReadInProgress> = { ...current };

        for (const item of waiting) {
          const id: string = item.id!.toString();

          if (!next[id]) {
            next[id] = {
              before: getLastReadKey(item.lastPulledAt),
              startedAt: Date.now(),
              isQuiet: true,
            };
          }
        }

        return next;
      },
    );
  };

  const setEnabled: (
    item: CloudConnection,
    isEnabled: boolean,
    onCompleteAction: VoidFunction,
  ) => Promise<void> = async (
    item: CloudConnection,
    isEnabled: boolean,
    onCompleteAction: VoidFunction,
  ): Promise<void> => {
    try {
      await ModelAPI.updateById<CloudConnection>({
        modelType: CloudConnection,
        id: item.id!,
        data: { isEnabled },
      });
      setNotice(undefined);
      refresh();
    } catch (err) {
      setNotice({
        type: AlertType.DANGER,
        text: API.getFriendlyErrorMessage(err as Error),
      });
    }
    onCompleteAction();
  };

  /*
   * Why a read failed, in the words a test uses for the same failure - what
   * went wrong and what to do - with the cloud's own answer folded under
   * them (OtherSystemDetails), and the cloud's step-by-step guide.
   */
  const renderLastError: (item: CloudConnection) => ReactElement = (
    item: CloudConnection,
  ): ReactElement => {
    const definition: CloudConnectionDefinition | undefined =
      getCloudConnectionDefinition(item.provider);
    const words: CloudWords | undefined = getCloudReadFailureWords(item);

    return (
      <div className="space-y-4">
        {words ? (
          <div data-testid="cloud-connection-error-words">
            <div className="flex items-start gap-2 text-sm font-medium text-red-800">
              <Icon
                icon={IconProp.Alert}
                className="mt-0.5 h-4 w-4 flex-shrink-0"
              />
              <span>{translator.translateText(words.headline)}</span>
            </div>
            {words.advice ? (
              <div className="mt-1 pl-6 text-sm text-gray-700">
                {translator.translateText(words.advice)}
              </div>
            ) : (
              <></>
            )}
          </div>
        ) : (
          <></>
        )}

        {/*
         * The cloud's own answer, folded under Details with its copy
         * button (#7268): open when no words of OneUptime's say what it
         * means, as it is then all there is to read.
         */}
        <OtherSystemDetails
          details={drawCloudFailureDetails(translator, item.lastError || "")}
          isOpenByDefault={!words}
          className=""
          dataTestId="cloud-connection-error-details"
        />

        {definition ? (
          <a
            href={cloudConnectionDocsUrl(definition.docsPath).toString()}
            target="_blank"
            rel="noopener noreferrer"
            className="inline-flex items-center gap-1 text-sm font-medium text-indigo-600 hover:text-indigo-700"
          >
            <Icon icon={IconProp.Book} className="h-4 w-4" />
            <span>{translator.translateText("Step-by-step guide")}</span>
          </a>
        ) : (
          <></>
        )}
      </div>
    );
  };

  // The streaming dialog closes: what it saw arrive, in the row too.
  const closeStreamDialog: () => void = (): void => {
    setStreamTarget(null);
    refresh();
  };

  /*
   * Stop streaming asks first, in its cloud's words: what stops at once,
   * what stays in the cloud - and is billed - until it is deleted, and the
   * command, for the cloud's own shell, that deletes it.
   */
  const getStopStreamingConfirmation: (
    item: CloudConnection,
  ) => RowActionConfirmation = (
    item: CloudConnection,
  ): RowActionConfirmation => {
    const connectionId: string = item.id?.toString() || "";
    const name: string = item.name || "";
    let description: string;
    let stays: string | undefined;
    let command: string;
    /*
     * A connection that reads an AWS Organization may stream every account
     * of it: its command, for the management account, deletes that
     * account's stacks and, when there is one, the StackSet's.
     */
    let isOrganization: boolean = false;

    if (item.provider === CloudProvider.Azure) {
      description = translator.translateTemplate(
        "OneUptime stops reading the event hubs of {{name}} at once, and the connection reads all its metrics on its schedule again. What was read stays.",
        { name },
      );
      stays = translator.translateText(
        translationKey(
          "The event hubs and the diagnostic settings stay in Azure, and Azure bills them, until they are deleted. To delete them, run this in Azure Cloud Shell:",
        ),
      );
      // The subscription its event hubs are read in, then the ones it reads.
      command = getAzureStreamStopCommand({
        connectionId,
        hostSubscriptionId: readCloudStreamHostSubscription(item.streamState),
        config: item.config,
        lastPullResult: item.lastPullResult,
      });
    } else if (item.provider === CloudProvider.GCP) {
      description = translator.translateTemplate(
        "Every stream key of {{name}} stops working at once, and what Pub/Sub pushes is refused from now on. What was delivered stays.",
        { name },
      );
      stays = translator.translateText(
        translationKey(
          "The log sinks, the topic and its push subscription stay in Google Cloud, and Pub/Sub keeps pushing, until they are deleted. To delete them, run this in Google Cloud Shell:",
        ),
      );
      command = getGcpStreamStopCommand({
        connectionId,
        config: item.config,
        lastPullResult: item.lastPullResult,
      });
    } else {
      // Where its streams delivered from, then where the read found resources.
      const regions: Array<string> = getCloudStreamStackRegions({
        streamSummary: item.streamSummary,
        lastPullResult: item.lastPullResult,
      });
      const managementAccountId: string | null =
        getAwsOrganizationManagementAccountId(item.config);

      isOrganization = Boolean(managementAccountId);
      description = translator.translateTemplate(
        "Every stream key of {{name}} stops working at once, and the connection reads all its metrics on its schedule again. What was delivered stays.",
        { name },
      );
      // One paragraph that ends at the command: for an organization, where to run it.
      stays = managementAccountId
        ? translator.translateTemplate(
            "The streams stay in AWS, and AWS bills them, until their stacks are deleted. To delete them, the member accounts' too, run this in AWS CloudShell in the management account {{account}}:",
            { account: managementAccountId },
            { setsValuesApart: true },
          )
        : translator.translateText(
            translationKey(
              "The streams stay in AWS, and AWS bills them, until their stacks are deleted. To delete them, run this in AWS CloudShell:",
            ),
          );
      command = managementAccountId
        ? getAwsCloudStreamOrganizationDeleteCommand({ connectionId, regions })
        : getAwsCloudStreamDeleteCommand({ connectionId, regions });
    }

    return {
      title: "Stop streaming",
      description,
      submitButtonText: "Stop streaming",
      submitButtonType: ButtonStyleType.DANGER,
      details: (
        <div
          className="space-y-2"
          data-testid="cloud-connection-stop-streaming"
        >
          <p
            className="text-sm text-gray-700"
            data-testid={
              isOrganization
                ? "cloud-connection-stop-streaming-organization"
                : undefined
            }
          >
            {stays}
          </p>
          {/*
           * As tall as the streaming dialog's command at most: Azure's runs
           * to twenty lines, and the question and its buttons stay in view
           * with it. Its copy button takes it all.
           */}
          <CodeBlock
            code={command}
            language="bash"
            wrapLongLines={true}
            maxHeight={CLOUD_STREAM_COMMAND_MAX_HEIGHT}
          />
        </div>
      ),
    };
  };

  return (
    <Fragment>
      <div className="space-y-6">
        {notice ? (
          <Alert
            type={notice.type}
            title={notice.text}
            dataTestId="cloud-connections-notice"
            onClose={() => {
              setNotice(undefined);
            }}
          />
        ) : (
          <></>
        )}

        <ModelTable<CloudConnection>
          modelType={CloudConnection}
          refreshToggle={`${props.refreshToggle}-${refreshCounter}`}
          id="cloud-connections-table"
          name="Cloud > Connect > Connected accounts"
          userPreferencesKey="cloud-connections-table"
          query={{
            projectId: ProjectUtil.getCurrentProjectId()!,
            ...(props.linkedConnection?.filterId
              ? { _id: props.linkedConnection.filterId }
              : {}),
          }}
          topContent={
            props.linkedConnection?.connection ? (
              <LinkedConnectionNotice
                connection={props.linkedConnection.connection}
                onShowAll={props.linkedConnection.showAll}
                dataTestId="cloud-connections-linked-connection"
              />
            ) : undefined
          }
          selectMoreFields={{
            provider: true,
            config: true,
            isEnabled: true,
            lastPulledAt: true,
            lastSuccessfulPullAt: true,
            lastPullResult: true,
            lastError: true,
            streamKeyCreatedAt: true,
            streamSummary: true,
            streamState: true,
          }}
          onFetchSuccess={(
            data: Array<CloudConnection>,
            totalCount: number,
          ) => {
            props.onConnectionsLoaded(totalCount);
            watchFirstReads(data);
          }}
          isDeleteable={true}
          isEditable={false}
          isCreateable={false}
          isViewable={false}
          sortBy="name"
          sortOrder={SortOrder.Ascending}
          showRefreshButton={true}
          cardProps={{
            title: "Connected accounts",
            description:
              "Each is read on a schedule: its resources appear under All Resources, with their key metrics.",
          }}
          noItemsMessage="No cloud account connected yet. Pick one above."
          filters={[
            {
              field: { name: true },
              type: FieldType.Text,
              title: "Name",
            },
          ]}
          actionButtons={[
            /*
             * The row's button: View error while it is not working, else
             * Read now - kept there, locked, while a read it started runs,
             * rather than handing its place to the next action.
             */
            {
              title: "View error",
              buttonStyleType: ButtonStyleType.OUTLINE,
              icon: IconProp.Error,
              placement: ActionButtonPlacement.Primary,
              isVisible: (item: CloudConnection): boolean => {
                return getCloudConnectionHealth(item).key === "failing";
              },
              onClick: (
                item: CloudConnection,
                onCompleteAction: VoidFunction,
              ): void => {
                setErrorItem(item);
                onCompleteAction();
              },
            },
            {
              title: "Read now",
              icon: IconProp.Refresh,
              buttonStyleType: ButtonStyleType.OUTLINE,
              placement: ActionButtonPlacement.Primary,
              isVisible: (item: CloudConnection): boolean => {
                return item.isEnabled !== false;
              },
              /*
               * Not again while the row says it is reading - locked where it
               * is, so the next button does not slide under the finger.
               */
              getDisabledReason: (
                item: CloudConnection,
              ): string | undefined => {
                return isReading(item) ? READING_NOW : undefined;
              },
              disabled: !props.updateGate.isAllowed,
              tooltip: props.updateGate.isAllowed
                ? "Read it now instead of at its next scheduled read."
                : props.updateGate.disabledReason,
              onClick: async (
                item: CloudConnection,
                onCompleteAction: VoidFunction,
              ): Promise<void> => {
                try {
                  await readCloudConnectionNow(item.id!);
                  setNotice(undefined);
                  // The row says it is reading until the read ends.
                  setReading(
                    (
                      current: Record<string, ReadInProgress>,
                    ): Record<string, ReadInProgress> => {
                      return {
                        ...current,
                        [item.id!.toString()]: {
                          before: getLastReadKey(item.lastPulledAt),
                          startedAt: Date.now(),
                          isQuiet: false,
                        },
                      };
                    },
                  );
                } catch (err) {
                  setNotice({
                    type: AlertType.DANGER,
                    text: API.getFriendlyErrorMessage(err as Error),
                  });
                }
                onCompleteAction();
              },
            },
            /*
             * Before Test: the first action a row shows is its button, and a
             * connection that is off is turned on before anything else.
             */
            {
              title: "Turn on",
              icon: IconProp.Play,
              buttonStyleType: ButtonStyleType.OUTLINE,
              isVisible: (item: CloudConnection): boolean => {
                return item.isEnabled === false;
              },
              disabled: !props.updateGate.isAllowed,
              tooltip: props.updateGate.isAllowed
                ? "Read it again"
                : props.updateGate.disabledReason,
              onClick: (
                item: CloudConnection,
                onCompleteAction: VoidFunction,
              ): Promise<void> => {
                return setEnabled(item, true, onCompleteAction);
              },
            },
            {
              title: "Test",
              icon: IconProp.Play,
              buttonStyleType: ButtonStyleType.OUTLINE,
              disabled: !props.updateGate.isAllowed,
              tooltip: props.updateGate.isAllowed
                ? "Check its saved settings with a small read. Nothing is imported."
                : props.updateGate.disabledReason,
              onClick: (
                item: CloudConnection,
                onCompleteAction: VoidFunction,
              ): void => {
                setTestRun((value: number): number => {
                  return value + 1;
                });
                setTestItem(item);
                onCompleteAction();
              },
            },
            /*
             * An AWS account's CloudWatch metrics and logs, delivered by
             * Amazon Data Firehose within minutes of CloudWatch having them
             * (CloudStreamDialog); an Azure subscription's, sent to event
             * hubs OneUptime reads every minute (CloudStreamAzureDialog);
             * a Google Cloud project's logs, pushed through Pub/Sub as they
             * are written (CloudStreamGcpDialog) - and the way to stop.
             */
            {
              title: "Stream metrics and logs",
              icon: IconProp.Signal,
              buttonStyleType: ButtonStyleType.OUTLINE,
              isVisible: (item: CloudConnection): boolean => {
                return (
                  item.provider === CloudProvider.AWS ||
                  item.provider === CloudProvider.Azure
                );
              },
              disabled: !props.updateGate.isAllowed,
              tooltip: props.updateGate.isAllowed
                ? "Have the cloud send its metrics and logs within minutes, between reads."
                : props.updateGate.disabledReason,
              onClick: (
                item: CloudConnection,
                onCompleteAction: VoidFunction,
              ): void => {
                setStreamTarget({ connection: item, forLogs: false });
                onCompleteAction();
              },
            },
            {
              title: "Stream logs",
              icon: IconProp.Signal,
              buttonStyleType: ButtonStyleType.OUTLINE,
              isVisible: (item: CloudConnection): boolean => {
                return item.provider === CloudProvider.GCP;
              },
              disabled: !props.updateGate.isAllowed,
              tooltip: props.updateGate.isAllowed
                ? "Have Cloud Logging push its logs through Pub/Sub as they are written."
                : props.updateGate.disabledReason,
              onClick: (
                item: CloudConnection,
                onCompleteAction: VoidFunction,
              ): void => {
                setStreamTarget({ connection: item, forLogs: false });
                onCompleteAction();
              },
            },
            {
              title: "Stop streaming",
              icon: IconProp.SignalSlash,
              buttonStyleType: ButtonStyleType.OUTLINE,
              isVisible: (item: CloudConnection): boolean => {
                return (
                  (item.provider === CloudProvider.AWS ||
                    item.provider === CloudProvider.Azure ||
                    item.provider === CloudProvider.GCP) &&
                  Boolean(item.streamKeyCreatedAt)
                );
              },
              disabled: !props.updateGate.isAllowed,
              tooltip: props.updateGate.isAllowed
                ? "Stop taking what its streams send from now on."
                : props.updateGate.disabledReason,
              getConfirmation: (item: CloudConnection) => {
                return getStopStreamingConfirmation(item);
              },
              onClick: async (
                item: CloudConnection,
                onCompleteAction: VoidFunction,
                onError: ErrorFunction,
              ): Promise<void> => {
                try {
                  await stopCloudStreaming(item.id!);
                  setNotice(undefined);
                  onCompleteAction();
                  refresh();
                } catch (err) {
                  onCompleteAction();
                  onError(err as Error);
                }
              },
            },
            {
              title: "Turn off",
              icon: IconProp.Stop,
              buttonStyleType: ButtonStyleType.OUTLINE,
              isVisible: (item: CloudConnection): boolean => {
                return item.isEnabled !== false;
              },
              disabled: !props.updateGate.isAllowed,
              tooltip: props.updateGate.isAllowed
                ? "Stop reading it. What it brought in stays."
                : props.updateGate.disabledReason,
              onClick: (
                item: CloudConnection,
                onCompleteAction: VoidFunction,
              ): Promise<void> => {
                return setEnabled(item, false, onCompleteAction);
              },
            },
            {
              title: "Edit",
              icon: IconProp.Edit,
              buttonStyleType: ButtonStyleType.OUTLINE,
              disabled: !props.updateGate.isAllowed,
              tooltip: props.updateGate.isAllowed
                ? "Change its settings. Credentials stay unless you enter new ones."
                : props.updateGate.disabledReason,
              onClick: (
                item: CloudConnection,
                onCompleteAction: VoidFunction,
              ): void => {
                props.onEdit(item);
                onCompleteAction();
              },
            },
          ]}
          columns={[
            {
              field: { name: true },
              title: "Account",
              type: FieldType.Element,
              // A mark beside the name: the name reads its own way, the cell the page's.
              getLineText: drawsItsOwnLines,
              getElement: (item: CloudConnection): ReactElement => {
                const definition: CloudConnectionDefinition | undefined =
                  getCloudConnectionDefinition(item.provider);
                const summary: CloudConnectionReadSummary | undefined =
                  readCloudConnectionReadSummary(item.lastPullResult);
                /*
                 * Under the name, one quiet line: its cloud, then what it
                 * reads - each only when the name does not say it already
                 * ("Microsoft Azure", "AWS 123456789012").
                 */
                const accounts: Array<string> = getAccountsNotInName({
                  name: item.name,
                  accounts: summary?.accounts || [],
                });
                const cloudTitle: string = definition
                  ? translator.translateText(definition.title) ||
                    definition.title
                  : item.provider || "";
                const cloud: string | undefined =
                  definition &&
                  doesNameSayCloud({
                    name: item.name,
                    cloudTitle: definition.title,
                  })
                    ? undefined
                    : cloudTitle;
                const subtitle: string = [cloud, accounts.join(", ")]
                  .filter((part: string | undefined): boolean => {
                    return Boolean(part);
                  })
                  .join(" · ");

                return (
                  <div className="flex items-center gap-3">
                    <CloudConnectionLogo provider={item.provider} size="md" />
                    {/* A long name or account list is cut, not the table widened. */}
                    <div className="min-w-0 max-w-[15rem]">
                      <IsolatedLine
                        text={item.name || ""}
                        className="truncate text-sm font-medium text-gray-900"
                        title={item.name || ""}
                      />
                      {subtitle ? (
                        <div
                          className="truncate text-xs text-gray-500"
                          title={subtitle}
                          data-testid="cloud-connection-subtitle"
                        >
                          {cloud || ""}
                          {accounts.length > 0 ? (
                            <span data-testid="cloud-connection-accounts">
                              {cloud ? <InlineSeparator /> : null}
                              {accounts.join(", ")}
                            </span>
                          ) : (
                            <></>
                          )}
                        </div>
                      ) : (
                        <></>
                      )}
                    </div>
                  </div>
                );
              },
            },
            /*
             * How it is doing, then when it was last read and what it
             * collects - its metrics and how often, its logs - and how its
             * stream is doing: one column, so the row fits beside the side
             * menu.
             */
            {
              field: { lastError: true },
              title: "Status",
              type: FieldType.Element,
              getElement: (item: CloudConnection): ReactElement => {
                const health: CloudConnectionHealth =
                  getCloudConnectionHealth(item);
                const definition: CloudConnectionDefinition | undefined =
                  getCloudConnectionDefinition(item.provider);
                // How its streams are doing: nothing while it streams nothing.
                const stream: CloudStreamStatusWords | null =
                  item.provider === CloudProvider.AWS ||
                  item.provider === CloudProvider.Azure ||
                  item.provider === CloudProvider.GCP
                    ? getCloudStreamStatusWords({
                        provider: item.provider,
                        streamKeyCreatedAt: item.streamKeyCreatedAt,
                        streamSummary: item.streamSummary,
                        now: new Date(),
                      })
                    : null;

                let lastRead: ReactElement = <></>;

                if (isReading(item)) {
                  lastRead = (
                    <div
                      className="flex items-center gap-1.5 text-xs text-gray-700"
                      data-testid="cloud-connection-reading"
                    >
                      <Icon
                        icon={IconProp.Spinner}
                        className="h-3 w-3 flex-shrink-0 animate-spin text-gray-400"
                      />
                      <span>{translator.translateText(READING_NOW)}</span>
                    </div>
                  );
                } else if (item.lastSuccessfulPullAt) {
                  lastRead = (
                    <div
                      className="text-xs text-gray-500"
                      data-testid="cloud-connection-last-read"
                      title={OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                        item.lastSuccessfulPullAt,
                      )}
                    >
                      {translator.translateTemplate(LAST_READ_AT, {
                        time: OneUptimeDate.getDateAsLocalShortDateTimeString(
                          item.lastSuccessfulPullAt,
                        ),
                      })}
                    </div>
                  );
                } else if (health.key !== "waiting") {
                  // Waiting says it already.
                  lastRead = (
                    <div
                      className="text-xs text-gray-500"
                      data-testid="cloud-connection-last-read"
                    >
                      {translator.translateText(NOT_READ_YET)}
                    </div>
                  );
                }

                // What its last read could not read, though it worked.
                const warnings: Array<string> = getCloudReadWarnings(item);
                /*
                 * A stream from stacks made before OneUptime streamed every
                 * key metric: the dialog's command updates them.
                 */
                const stacksToUpdate: CloudStreamUpdateWords | null =
                  stream && stream.state === "receiving"
                    ? getCloudStreamUpdateWords({
                        provider: item.provider,
                        streamKeyCreatedAt: item.streamKeyCreatedAt,
                        streamSummary: item.streamSummary,
                        now: new Date(),
                      })
                    : null;

                return (
                  <div className="min-w-0 space-y-1">
                    <Pill
                      color={health.color}
                      text={health.label}
                      tooltip={
                        health.tooltipIsError
                          ? drawCloudFailureDetails(translator, health.tooltip)
                          : translator.translateText(health.tooltip)
                      }
                      isTooltipUserContent={true}
                    />
                    {lastRead}
                    {warnings.length > 0 ? (
                      <button
                        type="button"
                        aria-haspopup="dialog"
                        data-testid="cloud-connection-warnings"
                        className="flex items-center gap-1 text-start text-xs font-medium text-amber-700 hover:underline"
                        onClick={(): void => {
                          setWarningsItem(item);
                        }}
                      >
                        <Icon
                          icon={IconProp.Alert}
                          className="h-3 w-3 flex-shrink-0"
                        />
                        <span>
                          {drawCloudTemplate(
                            translator,
                            getReadWarningsWords(warnings.length),
                          )}
                        </span>
                      </button>
                    ) : (
                      <></>
                    )}
                    {/*
                     * What it collects: its metrics and how often, and its
                     * logs - not while it is turned off, which the pill
                     * says.
                     */}
                    {definition && item.isEnabled !== false ? (
                      <CloudConnectionCollection
                        connection={item}
                        readIntervalInMinutes={getCloudConnectionReadIntervalInMinutes(
                          definition,
                          item.config?.[READ_INTERVAL_FIELD_KEY],
                        )}
                        now={new Date()}
                        canSetUpLogs={props.updateGate.isAllowed}
                        setUpLogsDisabledReason={
                          props.updateGate.disabledReason
                        }
                        onSetUpLogs={(): void => {
                          setStreamTarget({ connection: item, forLogs: true });
                        }}
                      />
                    ) : (
                      <></>
                    )}
                    {stream ? (
                      <div
                        className="flex items-center gap-1.5 text-xs text-gray-500"
                        data-testid="cloud-connection-stream"
                        data-state={stream.state}
                        title={drawCloudTemplate(translator, stream.sentence)}
                      >
                        <span
                          aria-hidden="true"
                          className="inline-block h-1.5 w-1.5 flex-shrink-0 rounded-full"
                          style={{ backgroundColor: stream.color.toString() }}
                        />
                        <span>{translator.translateText(stream.label)}</span>
                      </div>
                    ) : (
                      <></>
                    )}
                    {stream?.lost ? (
                      <div
                        className="flex items-center gap-1.5 text-xs text-gray-500"
                        data-testid="cloud-connection-stream-lost"
                        title={drawCloudTemplate(translator, stream.lost)}
                      >
                        <span
                          aria-hidden="true"
                          className="inline-block h-1.5 w-1.5 flex-shrink-0 rounded-full"
                          style={{ backgroundColor: Red.toString() }}
                        />
                        <span>
                          {translator.translateText(AZURE_STREAM_LOST_LABEL)}
                        </span>
                      </div>
                    ) : (
                      <></>
                    )}
                    {stacksToUpdate ? (
                      <button
                        type="button"
                        aria-haspopup="dialog"
                        data-testid="cloud-connection-stream-update"
                        className="flex items-center gap-1 text-start text-xs font-medium text-amber-700 hover:underline"
                        title={translator.translateTemplate(
                          STREAM_OLDER_STACKS_SENTENCE,
                          {
                            regions: composedValue(
                              (sentence: Translator): string => {
                                return formatList(
                                  stacksToUpdate.regions,
                                  sentence,
                                );
                              },
                            ),
                          },
                        )}
                        onClick={(): void => {
                          setStreamTarget({ connection: item, forLogs: false });
                        }}
                      >
                        <Icon
                          icon={IconProp.Refresh}
                          className="h-3 w-3 flex-shrink-0"
                        />
                        <span>
                          {translator.translateText(STREAM_UPDATE_LABEL)}
                        </span>
                      </button>
                    ) : (
                      <></>
                    )}
                  </div>
                );
              },
            },
            {
              field: { lastPullResult: true },
              title: "Resources",
              type: FieldType.Element,
              // Two short lines: a phone's card has room for them too.
              getElement: (item: CloudConnection): ReactElement => {
                const summary: CloudConnectionReadSummary | undefined =
                  readCloudConnectionReadSummary(item.lastPullResult);

                if (!summary || summary.resourceCount === 0) {
                  return (
                    <span className="text-sm text-gray-500">
                      {translator.translateText("None yet")}
                    </span>
                  );
                }

                const regions: { names: Array<string>; more: number } =
                  getCloudRegionNames(summary.regions);

                // How many, as the way to them; where, under it.
                return (
                  <div className="min-w-0">
                    <AppLink
                      to={props.resourcesRoute}
                      className="text-sm font-medium text-indigo-600 hover:text-indigo-700"
                    >
                      <span data-testid="cloud-connection-resource-count">
                        {drawCloudTemplate(
                          translator,
                          getResourceCountWords(summary.resourceCount),
                        )}
                      </span>
                    </AppLink>
                    {regions.names.length > 0 ? (
                      <div
                        className="text-xs text-gray-500"
                        data-testid="cloud-connection-regions"
                      >
                        {regions.names.join(", ")}
                        {regions.more > 0
                          ? ` ${translator.translatePlural(MORE_COUNT, regions.more)}`
                          : ""}
                      </div>
                    ) : (
                      <></>
                    )}
                    {summary.changesRecorded > 0 ? (
                      <div
                        className="text-xs text-gray-500"
                        data-testid="cloud-connection-changes"
                      >
                        {drawCloudTemplate(
                          translator,
                          getChangesRecordedWords(summary.changesRecorded),
                        )}
                      </div>
                    ) : (
                      <></>
                    )}
                  </div>
                );
              },
            },
          ]}
        />
      </div>

      {streamTarget ? (
        <CloudStreamSetupDialog
          connection={streamTarget.connection}
          forLogs={streamTarget.forLogs}
          onClose={closeStreamDialog}
          onChanged={refresh}
        />
      ) : (
        <></>
      )}

      {testItem && (
        <CloudConnectionTestDialog
          key={`${testItem.id?.toString()}-${testRun}`}
          connection={testItem}
          onClose={(): void => {
            setTestItem(null);
          }}
        />
      )}

      {errorItem && (
        <Modal
          title="Last error"
          description={translator.translateTemplate(
            "Why the last read of {{name}} failed. Credentials are removed from it.",
            { name: errorItem.name || "" },
          )}
          modalWidth={ModalWidth.Medium}
          closeButtonText="Close"
          onClose={(): void => {
            setErrorItem(null);
          }}
          leftFooterElement={
            <CopyTextButton
              textToBeCopied={errorItem.lastError || ""}
              label="Copy error"
              size="md"
              variant="soft"
            />
          }
        >
          {renderLastError(errorItem)}
        </Modal>
      )}

      {warningsItem && (
        <Modal
          title={READ_WARNINGS_TITLE}
          description={translator.translateTemplate(READ_WARNINGS_DESCRIPTION, {
            name: warningsItem.name || "",
          })}
          modalWidth={ModalWidth.Medium}
          closeButtonText="Close"
          onClose={(): void => {
            setWarningsItem(null);
          }}
        >
          {/*
           * The cloud's and the read's own words, in English: each starts
           * where an English sentence does, on a page laid out right to
           * left too.
           */}
          <ul
            data-testid="cloud-connection-warning-list"
            className="divide-y divide-gray-100 rounded-md border border-gray-200"
          >
            {getCloudReadWarnings(warningsItem).map(
              (warning: string, index: number): ReactElement => {
                return (
                  <li
                    key={`warning-${index}`}
                    dir="auto"
                    data-testid="cloud-connection-warning"
                    className="break-words px-4 py-3 text-sm text-gray-700"
                  >
                    {warning}
                  </li>
                );
              },
            )}
          </ul>
        </Modal>
      )}
    </Fragment>
  );
};

export default CloudConnectionsTable;
