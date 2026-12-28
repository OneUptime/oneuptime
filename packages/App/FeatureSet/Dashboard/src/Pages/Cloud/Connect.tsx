import PageComponentProps from "../PageComponentProps";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  cloudConnectionDocsUrl,
  getCloudConnectionAwsRoleSetup,
  readCloudConnectionForStream,
} from "../../Components/Cloud/Connect/CloudConnectApi";
import { CLOUD_CONNECTION_NOT_READ } from "../../Components/Cloud/Connect/CloudCollectionWords";
import CloudConnectedDialog from "../../Components/Cloud/Connect/CloudConnectedDialog";
import CloudConnectionFormModal, {
  CloudConnectionSaved,
} from "../../Components/Cloud/Connect/CloudConnectionFormModal";
import {
  CLOUD_CONNECT_CLOUD_QUERY_PARAM,
  CLOUD_CONNECT_CONNECTION_QUERY_PARAM,
  CLOUD_CONNECT_LOGS_QUERY_PARAM,
  isCloudConnectionIdInLink,
} from "../../Components/Cloud/Connect/CloudConnectRoutes";
import CloudConnectionTiles from "../../Components/Cloud/Connect/CloudConnectionTiles";
import CloudConnectionsTable from "../../Components/Cloud/Connect/CloudConnectionsTable";
import CloudStreamSetupDialog from "../../Components/Cloud/Connect/CloudStreamSetupDialog";
import {
  CloudConnectionReach,
  getCloudStreamReach,
} from "../../Components/Cloud/Connect/CloudStreamWords";
import {
  LinkedConnection,
  LinkedConnectionState,
  useLinkedConnection,
} from "../../Components/Connections/LinkedConnection";
import CloudConnection from "Common/Models/DatabaseModels/CloudConnection";
import Route from "Common/Types/API/Route";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import { isCloudConnectionProvider } from "Common/Types/CloudConnection/CloudConnectionCatalog";
import { CloudConnectionAwsRoleSetup } from "Common/Types/CloudConnection/CloudConnectionSetupCommands";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Card from "Common/UI/Components/Card/Card";
import ResellerPlanNotice from "../../Components/Billing/ResellerPlanNotice";
import Icon from "Common/UI/Components/Icon/Icon";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  Fragment,
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * Cloud > Connect: AWS, Azure and Google Cloud, a tile each. Picking one
 * opens its guided form - run one command in the cloud's own browser
 * terminal, paste what it printed, test, connect - and OneUptime then reads
 * the account on a schedule: its resources appear under All Resources, by
 * service and region, with their key metrics. Nothing to install.
 *
 * Connected accounts are listed under the tiles with how each is doing and
 * what it holds; a row can also stream - an AWS account's CloudWatch metrics
 * and logs through Amazon Data Firehose, an Azure subscription's metrics and
 * resource logs through event hubs OneUptime reads, a Google Cloud project's
 * logs through Pub/Sub - within minutes, between reads. A link with
 * ?cloud=aws (azure, gcp) opens that cloud's
 * form at once, so the empty All Resources page can send people straight
 * to it. A link with ?connection=<id> opens that connection's form to edit
 * it, for someone who may: a security case's step links there to turn
 * Security case checks on for the AWS connection it means (#11039). For
 * someone who may only see connections, it opens the list on that one
 * connection, named, until they show them all (#11553). A link with
 * ?logs=<id> opens that connection's streaming dialog on its logs - an App
 * Service app's Logs row and a cloud resource's empty Logs tab link there -
 * or, for someone who may only see connections, the list on it (#12549).
 *
 * Connecting an account ends on what it collects: its metrics, read from
 * then on, and its logs, which take one more step - a stream in the cloud,
 * which costs money there - offered then and there (CloudConnectedDialog).
 */

export const CLOUD_QUERY_PARAM: string = CLOUD_CONNECT_CLOUD_QUERY_PARAM;

// The project's connections, for the tiles' counts; undefined when the read fails.
async function readCloudConnections(
  projectId: ObjectID,
): Promise<Array<CloudConnection> | undefined> {
  try {
    const result: ListResult<CloudConnection> =
      await ModelAPI.getList<CloudConnection>({
        modelType: CloudConnection,
        query: { projectId },
        select: { _id: true, provider: true },
        limit: 100,
        skip: 0,
        sort: {},
      });

    return result.data;
  } catch {
    return undefined;
  }
}

/*
 * The connection a link names, as its form edits it - its name, its cloud
 * and its settings, never its credentials - or null: gone, not a cloud's,
 * or not readable.
 */
async function readLinkedConnection(
  connectionId: string,
): Promise<CloudConnection | null> {
  try {
    const connection: CloudConnection | null =
      await ModelAPI.getItem<CloudConnection>({
        modelType: CloudConnection,
        id: new ObjectID(connectionId),
        select: { _id: true, name: true, provider: true, config: true },
      });

    return connection && isCloudConnectionProvider(connection.provider)
      ? connection
      : null;
  } catch {
    return null;
  }
}

/*
 * The connection a link names, for a reader who may only see connections
 * (#11553): its name, for the list to open on it - or null: gone, not a
 * cloud's, or not readable.
 */
async function readLinkedConnectionName(
  connectionId: string,
): Promise<LinkedConnection | null> {
  try {
    const connection: CloudConnection | null =
      await ModelAPI.getItem<CloudConnection>({
        modelType: CloudConnection,
        id: new ObjectID(connectionId),
        select: { _id: true, name: true, provider: true },
      });

    return connection?.id && isCloudConnectionProvider(connection.provider)
      ? { id: connection.id.toString(), name: connection.name || "" }
      : null;
  } catch {
    return null;
  }
}

/*
 * A new connection, as the dialog that follows the form says it: its name,
 * its cloud, how often it is read, its id and what its test found.
 */
interface ConnectedAccount extends CloudConnectionSaved {
  provider: CloudProvider;
}

// The connection whose streaming dialog is open, on its logs when that is what it was opened for.
interface StreamTarget {
  connection: CloudConnection;
  forLogs: boolean;
}

/*
 * A connection as its streaming dialog reads it, from where it starts: its
 * last read, or - not read yet - what its test found as it was connected
 * (getCloudStreamReach). Throws when it could not be read.
 */
async function readConnectionToStream(data: {
  connectionId: string;
  tested?: CloudConnectionReach | undefined;
}): Promise<CloudConnection> {
  const connection: CloudConnection | null = await readCloudConnectionForStream(
    new ObjectID(data.connectionId),
  );

  if (!connection) {
    throw new Error(CLOUD_CONNECTION_NOT_READ);
  }

  const reach: JSONObject | undefined = getCloudStreamReach({
    lastPullResult: connection.lastPullResult,
    tested: data.tested,
  });

  if (reach) {
    connection.lastPullResult = reach;
  }

  return connection;
}

const CloudConnectPage: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [formState, setFormState] = useState<
    { provider: CloudProvider; connection?: CloudConnection } | undefined
  >(() => {
    const fromAddress: string | null =
      Navigation.getQueryStringByName(CLOUD_QUERY_PARAM);

    return isCloudConnectionProvider(fromAddress)
      ? { provider: fromAddress }
      : undefined;
  });
  const [refreshCounter, setRefreshCounter] = useState<number>(0);
  const [known, setKnown] = useState<Array<CloudConnection> | undefined>(
    undefined,
  );
  /*
   * Bumped when the list loads again after a change made there - a
   * connection deleted - so the tiles count it at once.
   */
  const [knownVersion, setKnownVersion] = useState<number>(0);
  const listHasLoaded: MutableRefObject<boolean> = useRef<boolean>(false);
  const [listHasRows, setListHasRows] = useState<boolean>(false);
  const [awsRoleSetup, setAwsRoleSetup] = useState<
    CloudConnectionAwsRoleSetup | undefined
  >(undefined);
  const [notice, setNotice] = useState<string | undefined>(undefined);
  // A connection just made: what it collects, and its logs' next step.
  const [connected, setConnected] = useState<ConnectedAccount | null>(null);
  const [streamTarget, setStreamTarget] = useState<StreamTarget | null>(null);

  const disableTelemetryForThisProject: boolean =
    props.currentProject?.reseller?.enableTelemetryFeatures === false;

  /*
   * Every write here goes through ModelAPI directly, which ModelTable's own
   * gating never sees, so the affordances are gated up front.
   */
  const createGate: PermissionGateResult = PermissionGate.check(
    new CloudConnection(),
    ModelAction.Create,
  );
  const updateGate: PermissionGateResult = PermissionGate.check(
    new CloudConnection(),
    ModelAction.Update,
  );
  /*
   * A link naming a connection, for a reader who may only see connections:
   * the list opens on it, named, until they show them all (#11553).
   */
  const linkedConnection: LinkedConnectionState = useLinkedConnection({
    queryParam: CLOUD_CONNECT_CONNECTION_QUERY_PARAM,
    isIdInLink: isCloudConnectionIdInLink,
    isOn: !disableTelemetryForThisProject && !updateGate.isAllowed,
    read: readLinkedConnectionName,
  });
  // And a link to a connection's logs, for the same reader: its Logs line says what setting them up takes.
  const linkedLogsConnection: LinkedConnectionState = useLinkedConnection({
    queryParam: CLOUD_CONNECT_LOGS_QUERY_PARAM,
    isIdInLink: isCloudConnectionIdInLink,
    isOn: !disableTelemetryForThisProject && !updateGate.isAllowed,
    read: readLinkedConnectionName,
  });

  useEffect(() => {
    if (disableTelemetryForThisProject) {
      return;
    }

    let isCurrent: boolean = true;

    void readCloudConnections(ProjectUtil.getCurrentProjectId()!).then(
      (connections: Array<CloudConnection> | undefined) => {
        if (isCurrent) {
          setKnown(connections);
        }
      },
    );

    return () => {
      isCurrent = false;
    };
  }, [refreshCounter, knownVersion, disableTelemetryForThisProject]);

  /*
   * A link naming a connection opens its form to edit it, once it is read
   * (#11039) - for someone who may change it. Anyone else sees the list,
   * whose Edit says what it takes; a connection gone since opens nothing.
   */
  useEffect(() => {
    const linked: string | null = Navigation.getQueryStringByName(
      CLOUD_CONNECT_CONNECTION_QUERY_PARAM,
    );

    if (
      disableTelemetryForThisProject ||
      !updateGate.isAllowed ||
      !isCloudConnectionIdInLink(linked)
    ) {
      return;
    }

    let isCurrent: boolean = true;

    void readLinkedConnection(linked).then(
      (connection: CloudConnection | null) => {
        if (isCurrent && connection && connection.provider) {
          const provider: CloudProvider = connection.provider;

          setFormState(
            (
              current:
                | { provider: CloudProvider; connection?: CloudConnection }
                | undefined,
            ) => {
              return current || { provider, connection };
            },
          );
        }
      },
    );

    return () => {
      isCurrent = false;
    };
  }, [disableTelemetryForThisProject]);

  /*
   * A link to a connection's logs opens its streaming dialog on them, once
   * it is read (#12549) - for someone who may change it, and when the link
   * opens no form. Anyone else sees the list on that connection, whose Logs
   * line says what it takes; a connection gone since opens nothing.
   */
  useEffect(() => {
    const linked: string | null = Navigation.getQueryStringByName(
      CLOUD_CONNECT_LOGS_QUERY_PARAM,
    );

    if (
      disableTelemetryForThisProject ||
      !updateGate.isAllowed ||
      !isCloudConnectionIdInLink(linked) ||
      isCloudConnectionIdInLink(
        Navigation.getQueryStringByName(CLOUD_CONNECT_CONNECTION_QUERY_PARAM),
      )
    ) {
      return;
    }

    let isCurrent: boolean = true;

    readConnectionToStream({ connectionId: linked })
      .then((connection: CloudConnection) => {
        if (isCurrent) {
          setStreamTarget((current: StreamTarget | null) => {
            return current || { connection, forLogs: true };
          });
        }
      })
      .catch(() => {
        // Gone, or not readable: the list, as before.
      });

    return () => {
      isCurrent = false;
    };
  }, [disableTelemetryForThisProject]);

  /*
   * Whether this OneUptime can sign in to an AWS role, asked once: the AWS
   * form offers a role only then. A failed ask is read as "no", and the
   * form offers an access key.
   */
  useEffect(() => {
    if (disableTelemetryForThisProject || !createGate.isAllowed) {
      return;
    }

    let isCurrent: boolean = true;

    getCloudConnectionAwsRoleSetup()
      .then((setup: CloudConnectionAwsRoleSetup) => {
        if (isCurrent) {
          setAwsRoleSetup(setup);
        }
      })
      .catch(() => {
        if (isCurrent) {
          setAwsRoleSetup({ isAvailable: false, externalId: "" });
        }
      });

    return () => {
      isCurrent = false;
    };
  }, [disableTelemetryForThisProject]);

  if (disableTelemetryForThisProject) {
    return (
      <ResellerPlanNotice
        project={props.currentProject}
        product="Cloud Monitoring"
      />
    );
  }

  const connectionCounts: Partial<Record<CloudProvider, number>> = {};

  for (const connection of known || []) {
    if (connection.provider) {
      connectionCounts[connection.provider] =
        (connectionCounts[connection.provider] || 0) + 1;
    }
  }

  /*
   * The list shows once there is something in it: until then the tiles
   * are the way in, and an empty table under them would only repeat
   * "nothing connected yet". Once it has shown a row it stays, so a search
   * that finds nothing can still be cleared.
   */
  const showsList: boolean = (known || []).length > 0 || listHasRows;

  const resourcesRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.CLOUD_MONITORED_RESOURCES] as Route,
  );

  const closeForm: () => void = (): void => {
    setFormState(undefined);

    // A form opened from a link is not opened again by a refresh.
    if (
      Navigation.getQueryStringByName(CLOUD_QUERY_PARAM) ||
      Navigation.getQueryStringByName(CLOUD_CONNECT_CONNECTION_QUERY_PARAM)
    ) {
      Navigation.setQueryString({
        [CLOUD_QUERY_PARAM]: "",
        [CLOUD_CONNECT_CONNECTION_QUERY_PARAM]: "",
      });
    }
  };

  const refreshList: () => void = (): void => {
    setRefreshCounter((value: number): number => {
      return value + 1;
    });
  };

  // The streaming dialog closes: what it saw arrive, in the list too.
  const closeStreamDialog: () => void = (): void => {
    setStreamTarget(null);
    refreshList();

    // A dialog opened from a link is not opened again by a refresh.
    if (Navigation.getQueryStringByName(CLOUD_CONNECT_LOGS_QUERY_PARAM)) {
      Navigation.setQueryString({ [CLOUD_CONNECT_LOGS_QUERY_PARAM]: "" });
    }
  };

  return (
    <Fragment>
      <div className="space-y-6" data-testid="cloud-connect-page">
        <Card
          title="Connect a cloud account"
          description="See every resource in your AWS, Azure and Google Cloud accounts, with its key metrics. One command in your cloud's terminal connects an account."
        >
          <div>
            <CloudConnectionTiles
              connectionCounts={connectionCounts}
              canConnect={createGate.isAllowed}
              connectDisabledReason={createGate.disabledReason}
              onConnect={(provider: CloudProvider) => {
                setNotice(undefined);
                setFormState({ provider });
              }}
            />

            {!createGate.isAllowed && createGate.disabledReason ? (
              <div
                className="mt-4 flex items-start gap-2 text-sm text-gray-600"
                data-testid="cloud-connect-locked"
              >
                <Icon
                  icon={IconProp.Lock}
                  className="mt-0.5 h-4 w-4 flex-shrink-0 text-gray-400"
                />
                <span>{createGate.disabledReason}</span>
              </div>
            ) : (
              <></>
            )}

            {/* Side by side from xl, as the tiles above: narrower, they stack. */}
            <ul
              className="mt-5 grid grid-cols-1 gap-3 border-t border-gray-200 pt-4 text-sm text-gray-600 xl:grid-cols-3"
              data-testid="cloud-connect-promises"
            >
              <li className="flex items-start gap-2">
                <Icon
                  icon={IconProp.ShieldCheck}
                  className="mt-0.5 h-4 w-4 flex-shrink-0 text-gray-400"
                />
                <span>
                  {translator.translateText(
                    "Read-only: OneUptime can read, never change, anything in your cloud.",
                  )}
                </span>
              </li>
              <li className="flex items-start gap-2">
                <Icon
                  icon={IconProp.Clock}
                  className="mt-0.5 h-4 w-4 flex-shrink-0 text-gray-400"
                />
                <span>
                  {translator.translateText(
                    "Resources and their key metrics are read every few minutes.",
                  )}
                </span>
              </li>
              <li className="flex items-start gap-2">
                <Icon
                  icon={IconProp.Bell}
                  className="mt-0.5 h-4 w-4 flex-shrink-0 text-gray-400"
                />
                <span>
                  {translator.translateText(
                    "Chart them, and alert on them with a metric monitor.",
                  )}
                </span>
              </li>
            </ul>
          </div>
        </Card>

        {notice ? (
          <Alert
            type={AlertType.SUCCESS}
            title={notice}
            dataTestId="cloud-connect-saved"
            onClose={() => {
              setNotice(undefined);
            }}
          />
        ) : (
          <></>
        )}

        <div className={showsList ? "" : "hidden"}>
          <CloudConnectionsTable
            refreshToggle={String(refreshCounter)}
            updateGate={updateGate}
            linkedConnection={
              linkedConnection.filterId
                ? linkedConnection
                : linkedLogsConnection
            }
            resourcesRoute={resourcesRoute}
            onEdit={(connection: CloudConnection) => {
              if (connection.provider) {
                setNotice(undefined);
                setFormState({ provider: connection.provider, connection });
              }
            }}
            onConnectionsLoaded={(totalCount: number) => {
              if (totalCount > 0) {
                setListHasRows(true);
              }

              // A later load follows a change in the list: count again.
              if (listHasLoaded.current) {
                setKnownVersion((value: number): number => {
                  return value + 1;
                });
              }

              listHasLoaded.current = true;
            }}
          />
        </div>

        <div
          className="flex items-start gap-2 px-1 text-sm text-gray-500"
          data-testid="cloud-connect-collector-note"
        >
          <Icon
            icon={IconProp.Info}
            className="mt-0.5 h-4 w-4 flex-shrink-0 text-gray-400"
          />
          <span>
            {translator.translateText(
              "Already run an OpenTelemetry Collector?",
            )}{" "}
            <a
              href={cloudConnectionDocsUrl(
                "/docs/telemetry/cloud-resources",
              ).toString()}
              target="_blank"
              rel="noopener noreferrer"
              className="font-medium text-indigo-600 hover:text-indigo-700"
            >
              {translator.translateText(
                "Send cloud metrics from your own collector",
              )}
            </a>
          </span>
        </div>
      </div>

      {formState ? (
        <CloudConnectionFormModal
          provider={formState.provider}
          connection={formState.connection}
          awsRoleSetup={awsRoleSetup}
          onClose={closeForm}
          onSaved={(saved: CloudConnectionSaved) => {
            const provider: CloudProvider = formState.provider;

            closeForm();

            /*
             * A new connection says what it collects, and offers its logs'
             * one more step (CloudConnectedDialog).
             */
            if (saved.isNew) {
              setConnected({ ...saved, provider });
            } else {
              setNotice(
                translator.translateText(
                  "Saved. The connection is read again within a minute.",
                ),
              );
            }

            refreshList();
          }}
        />
      ) : (
        <></>
      )}

      {connected ? (
        <CloudConnectedDialog
          name={connected.name}
          provider={connected.provider}
          readIntervalInMinutes={connected.readIntervalInMinutes}
          canSetUpLogs={updateGate.isAllowed}
          setUpLogsDisabledReason={updateGate.disabledReason}
          onSetUpLogs={
            connected.connectionId
              ? async (): Promise<void> => {
                  const connection: CloudConnection =
                    await readConnectionToStream({
                      connectionId: connected.connectionId as string,
                      tested: connected.reach,
                    });

                  setConnected(null);
                  setStreamTarget({ connection, forLogs: true });
                }
              : undefined
          }
          onClose={(): void => {
            setConnected(null);
          }}
        />
      ) : (
        <></>
      )}

      {streamTarget ? (
        <CloudStreamSetupDialog
          connection={streamTarget.connection}
          forLogs={streamTarget.forLogs}
          onClose={closeStreamDialog}
          onChanged={refreshList}
        />
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default CloudConnectPage;
