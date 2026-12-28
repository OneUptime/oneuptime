import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import PermissionGate from "Common/UI/Utils/PermissionGate";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import DashboardLogsViewer from "../../../Components/Logs/LogsViewer";
import {
  buildSavedViewScope,
  SavedViewScopeKind,
} from "Common/Utils/Telemetry/SavedViewScope";
import Query from "Common/Types/BaseDatabase/Query";
import Log from "Common/Models/AnalyticsModels/Log";
import { STORED_CLOUD_RESOURCE_ID_ATTRIBUTE } from "Common/Types/Cloud/CloudLogGroups";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import { LOGS_TABLE_EMPTY_TITLE } from "Common/UI/Components/LogsViewer/components/LogsTable";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import AppLink from "../../../Components/AppLink/AppLink";
import { SET_UP_CLOUD_LOGS } from "../../../Components/Cloud/Connect/CloudCollectionWords";
import {
  getCloudConnectLogsRoute,
  isCloudConnectionIdInLink,
} from "../../../Components/Cloud/Connect/CloudConnectRoutes";

/*
 * A cloud resource's logs: what its connection's stream delivered about
 * it - for AWS, the CloudWatch Logs group AWS names after the resource (a
 * function's /aws/lambda/<name>, a database's /aws/rds/instance/<name>/...);
 * for Azure, the resource logs its diagnostic setting sends, under its ARM
 * id; for Google Cloud, the log entries Cloud Logging files under its
 * monitored resource. The stream stamps each log with the resource's id as
 * the cloud.resource_id resource attribute (CloudLogGroups), and this tab
 * filters on it. The side menu shows the tab only for a kind of resource
 * that has logs of its own.
 *
 * Its empty list says what is true of the resource's account, in its
 * cloud's words: before its connection streams, how to start - with Set up
 * logs, to the connection's streaming on its logs, for a reader who may
 * read the connection (#12549); once it does, that nothing came from the
 * resource in the time range - which can be older, as a function that
 * stopped running shows - and what to check.
 */

export const CLOUD_RESOURCE_LOGS_NOT_FOUND: string =
  "Cloud resource not found.";

export const CLOUD_RESOURCE_NO_STREAMED_LOGS: string = translationKey(
  "Logs appear here once this resource's AWS account streams its log group: in Cloud > Connect, choose Stream metrics and logs in the account's row.",
);
export const CLOUD_RESOURCE_NO_LOGS_IN_RANGE: string = translationKey(
  "Nothing arrived from this resource's log group in this time range. Choose a longer range, or check that its account streams this log group: in Cloud > Connect, open Stream metrics and logs in the account's row.",
);

// An Azure resource's: its subscription streams resource logs, or metrics alone.
export const AZURE_RESOURCE_NO_STREAMED_LOGS: string = translationKey(
  "Logs appear here once this resource's Azure subscription streams its resource logs: in Cloud > Connect, choose Stream metrics and logs in the account's row.",
);
export const AZURE_RESOURCE_NO_LOGS_IN_RANGE: string = translationKey(
  "Nothing arrived from this resource in this time range. Choose a longer range, or check that its subscription streams logs, not metrics alone: in Cloud > Connect, open Stream metrics and logs in the account's row.",
);

// A Google Cloud resource's: its project's logs come through the stream's filter.
export const GCP_RESOURCE_NO_STREAMED_LOGS: string = translationKey(
  "Logs appear here once this resource's Google Cloud project streams its logs: in Cloud > Connect, choose Stream logs in the account's row.",
);
export const GCP_RESOURCE_NO_LOGS_IN_RANGE: string = translationKey(
  "Nothing arrived from this resource in this time range. Choose a longer range, or check that the stream's filter takes its logs: in Cloud > Connect, open Stream logs in the account's row.",
);

/*
 * Before the account's connection streams, beside Set up logs: what the
 * sentences above say, without the way there they give in words.
 */
export const CLOUD_RESOURCE_LOGS_NOT_STREAMED: string = translationKey(
  "Logs appear here once this resource's AWS account streams its log group.",
);
export const AZURE_RESOURCE_LOGS_NOT_STREAMED: string = translationKey(
  "Logs appear here once this resource's Azure subscription streams its resource logs.",
);
export const GCP_RESOURCE_LOGS_NOT_STREAMED: string = translationKey(
  "Logs appear here once this resource's Google Cloud project streams its logs.",
);

export interface CloudResourceNoLogsMessages {
  // Before the account's connection streams: how to start.
  notStreaming: string;
  // The same, beside Set up logs.
  notStreamingWithSetUp: string;
  // Once it streams: nothing came in the time range, and what to check.
  inRange: string;
}

export const CLOUD_RESOURCE_NO_LOGS_MESSAGES: Record<
  CloudProvider,
  CloudResourceNoLogsMessages
> = {
  [CloudProvider.AWS]: {
    notStreaming: CLOUD_RESOURCE_NO_STREAMED_LOGS,
    notStreamingWithSetUp: CLOUD_RESOURCE_LOGS_NOT_STREAMED,
    inRange: CLOUD_RESOURCE_NO_LOGS_IN_RANGE,
  },
  [CloudProvider.Azure]: {
    notStreaming: AZURE_RESOURCE_NO_STREAMED_LOGS,
    notStreamingWithSetUp: AZURE_RESOURCE_LOGS_NOT_STREAMED,
    inRange: AZURE_RESOURCE_NO_LOGS_IN_RANGE,
  },
  [CloudProvider.GCP]: {
    notStreaming: GCP_RESOURCE_NO_STREAMED_LOGS,
    notStreamingWithSetUp: GCP_RESOURCE_LOGS_NOT_STREAMED,
    inRange: GCP_RESOURCE_NO_LOGS_IN_RANGE,
  },
};

/*
 * What the empty list says, in the resource's cloud's words (AWS's when it
 * names none): whether its account's connection streams yet.
 */
function getCloudResourceNoLogsMessages(
  resource: Pick<CloudResource, "cloudProvider"> | null | undefined,
): CloudResourceNoLogsMessages {
  const provider: string = (resource?.cloudProvider || "").toLowerCase();

  return provider === CloudProvider.Azure || provider === CloudProvider.GCP
    ? CLOUD_RESOURCE_NO_LOGS_MESSAGES[provider]
    : CLOUD_RESOURCE_NO_LOGS_MESSAGES[CloudProvider.AWS];
}

export function getCloudResourceNoLogsMessage(
  resource:
    | Pick<CloudResource, "cloudConnection" | "cloudProvider">
    | null
    | undefined,
): string {
  const messages: CloudResourceNoLogsMessages =
    getCloudResourceNoLogsMessages(resource);

  return resource?.cloudConnection?.streamKeyCreatedAt
    ? messages.inRange
    : messages.notStreaming;
}

/*
 * The way to the resource's logs, while its account's connection streams
 * nothing - what the empty list says, and the connection Set up logs opens
 * on - or null: it streams, or its connection is not one the reader may
 * read (the logs are read without it, #10310).
 */
export function getCloudResourceLogsSetUp(
  resource:
    | Pick<CloudResource, "cloudConnection" | "cloudProvider">
    | null
    | undefined,
): { message: string; connectionId: string } | null {
  const connectionId: string = resource?.cloudConnection?.id?.toString() || "";

  if (
    resource?.cloudConnection?.streamKeyCreatedAt ||
    !isCloudConnectionIdInLink(connectionId)
  ) {
    return null;
  }

  return {
    message: getCloudResourceNoLogsMessages(resource).notStreamingWithSetUp,
    connectionId,
  };
}

export const CLOUD_RESOURCE_LOGS_SET_UP_TEST_ID: string =
  "cloud-resource-logs-set-up";

/*
 * The empty list while the account streams nothing: drawn as every empty
 * logs list is - what is true, and the one thing to do - with Set up logs
 * to the connection's streaming, on its logs.
 */
export const CloudResourceLogsSetUp: FunctionComponent<{
  message: string;
  connectionId: string;
}> = (props: { message: string; connectionId: string }): ReactElement => {
  const translator: Translator = useTranslator();
  const say: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };
  const route: Route = getCloudConnectLogsRoute(props.connectionId);

  return (
    <div
      className="mx-auto max-w-2xl px-4 py-10 text-center"
      data-testid={CLOUD_RESOURCE_LOGS_SET_UP_TEST_ID}
    >
      <div className="mx-auto flex h-10 w-10 items-center justify-center rounded-full bg-gray-100">
        <Icon icon={IconProp.Logs} className="h-5 w-5 text-gray-500" />
      </div>
      <h3 className="mt-3 text-sm font-semibold text-gray-900">
        {say(LOGS_TABLE_EMPTY_TITLE)}
      </h3>
      <p className="mt-1 text-sm text-gray-500">{say(props.message)}</p>
      <AppLink
        to={route}
        className="mt-3 inline-flex items-center gap-1 rounded-sm text-sm font-medium text-indigo-600 hover:text-indigo-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2"
        dataTestId={`${CLOUD_RESOURCE_LOGS_SET_UP_TEST_ID}-action`}
      >
        <span>{say(SET_UP_CLOUD_LOGS)}</span>
        <Icon icon={IconProp.ChevronRight} className="h-4 w-4" />
      </AppLink>
    </div>
  );
};

export function getCloudResourceLogsViewerId(modelId: ObjectID): string {
  return `cloud-resource-streamed-logs-${modelId.toString()}`;
}

// The logs of the resource, by its id - never every log of the project.
export function getCloudResourceLogsQuery(
  providerResourceId: string,
): Query<Log> {
  /*
   * `any` sidesteps a TS2589 deep-instantiation on Query<Log> with inline
   * attribute maps - the workaround every resource's Logs tab uses.
   */
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const query: any = {
    attributes: {
      [STORED_CLOUD_RESOURCE_ID_ATTRIBUTE]: providerResourceId,
    },
  };

  return query as Query<Log>;
}

const CloudResourceLogs: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const [cloudResource, setCloudResource] = useState<CloudResource | null>(
    null,
  );
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const fetchData: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    setError("");
    try {
      /*
       * Its connection's columns are read through the resource for who may
       * read the connection itself (#10310): every reader of the project's
       * cloud resources, but a team kept from its connections, which reads
       * the logs without them.
       */
      const item: CloudResource | null = await ModelAPI.getItem({
        modelType: CloudResource,
        id: modelId,
        select: PermissionGate.getSelectReadableThroughRelations(
          CloudResource,
          {
            name: true,
            providerResourceId: true,
            // Its cloud, and whether its account's connection streams: what the empty list says.
            cloudProvider: true,
            cloudConnection: {
              _id: true,
              streamKeyCreatedAt: true,
            },
          },
        ),
      });

      if (!item?.providerResourceId) {
        setError(CLOUD_RESOURCE_LOGS_NOT_FOUND);
        setIsLoading(false);
        return;
      }

      setCloudResource(item);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }
    setIsLoading(false);
  };

  useEffect(() => {
    fetchData().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  const providerResourceId: string = cloudResource?.providerResourceId || "";

  const logQuery: Query<Log> = useMemo(() => {
    return getCloudResourceLogsQuery(providerResourceId);
  }, [providerResourceId]);
  const setUp: { message: string; connectionId: string } | null =
    getCloudResourceLogsSetUp(cloudResource);

  if (isLoading) {
    return <PageSkeleton shape="table" />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!cloudResource || !providerResourceId) {
    return <ErrorMessage message={CLOUD_RESOURCE_LOGS_NOT_FOUND} />;
  }

  return (
    <Fragment>
      {/*
       * The filter matches the resource's id, an ARN the locked chip would
       * show whole; the chip names the resource instead, without touching
       * the filter.
       */}
      <DashboardLogsViewer
        offersCreateMonitor={true}
        id={getCloudResourceLogsViewerId(modelId)}
        savedViewScope={buildSavedViewScope(
          SavedViewScopeKind.CloudMonitoredResource,
          modelId,
        )}
        logQuery={logQuery}
        attributeFilterDisplayKeys={{
          [STORED_CLOUD_RESOURCE_ID_ATTRIBUTE]: "Resource",
        }}
        attributeFilterDisplayValues={{
          [STORED_CLOUD_RESOURCE_ID_ATTRIBUTE]:
            cloudResource.name || providerResourceId,
        }}
        showFilters={true}
        enableRealtime={true}
        noLogsMessage={getCloudResourceNoLogsMessage(cloudResource)}
        emptyContentWhenUnfiltered={
          setUp ? (
            <CloudResourceLogsSetUp
              message={setUp.message}
              connectionId={setUp.connectionId}
            />
          ) : undefined
        }
      />
    </Fragment>
  );
};

export default CloudResourceLogs;
