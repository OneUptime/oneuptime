import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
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
import CloudResourceConnectBanner from "../../../Components/Cloud/CloudResourceConnectBanner";
import {
  getCloudResourceAttributeDisplayKeys,
  getCloudResourceAttributeFilters,
  isCloudResourceScoped,
} from "../Utils/CloudResourceTelemetryScope";
import { AWS_LOG_GROUP_PLATFORMS } from "Common/Types/Cloud/CloudLogGroups";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * What an environment's Logs tab says while it has no logs: how logs reach
 * it. An app's logs reach it with the environment's three attributes; on
 * App Runner, Elastic Beanstalk and ECS (AWS_LOG_GROUP_PLATFORMS) the
 * platform's own CloudWatch Logs reach it too, once the account's
 * connection streams them (CloudLogGroups gives them cloud.platform).
 */
export const CLOUD_ENVIRONMENT_NO_LOGS: string = translationKey(
  "Logs appear here when they carry this environment's cloud.platform, cloud.account.id and cloud.region resource attributes.",
);
export const CLOUD_ENVIRONMENT_NO_LOGS_OR_STREAM: string = translationKey(
  "Logs appear here when they carry this environment's cloud.platform, cloud.account.id and cloud.region resource attributes, or once its AWS account streams CloudWatch Logs: in Cloud > Connect, choose Stream metrics and logs in the account's row.",
);

export function getCloudEnvironmentNoLogsMessage(
  cloudPlatform: string | null | undefined,
): string {
  return (AWS_LOG_GROUP_PLATFORMS as ReadonlyArray<string>).includes(
    cloudPlatform || "",
  )
    ? CLOUD_ENVIRONMENT_NO_LOGS_OR_STREAM
    : CLOUD_ENVIRONMENT_NO_LOGS;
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
      const item: CloudResource | null = await ModelAPI.getItem({
        modelType: CloudResource,
        id: modelId,
        select: {
          resourceIdentifier: true,
          name: true,
          cloudPlatform: true,
          cloudAccountId: true,
          cloudRegion: true,
        },
      });

      if (!item?.resourceIdentifier) {
        setError("Cloud environment not found.");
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

  const logQuery: Query<Log> = useMemo(() => {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const q: any = {
      attributes: getCloudResourceAttributeFilters(cloudResource),
    };
    return q as Query<Log>;
  }, [
    cloudResource?.cloudPlatform,
    cloudResource?.cloudAccountId,
    cloudResource?.cloudRegion,
  ]);

  /*
   * Same labels the Traces and Metrics tabs give their locked chips, so the
   * Logs tab reads "Platform: aws_ecs" rather than the raw
   * "resource.cloud.platform" OTel key. Display only — the values are the
   * genuine scope and are left as they are.
   */
  const attributeFilterDisplayKeys: Record<string, string> = useMemo(() => {
    return getCloudResourceAttributeDisplayKeys(cloudResource);
  }, [
    cloudResource?.cloudPlatform,
    cloudResource?.cloudAccountId,
    cloudResource?.cloudRegion,
  ]);

  if (isLoading) {
    return <PageSkeleton shape="table" />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!cloudResource) {
    return <ErrorMessage message="Cloud environment not found." />;
  }

  /*
   * No platform means no attribute filter, and the viewer would fall back
   * to every log in the project. Show what is actually true instead.
   */
  if (!isCloudResourceScoped(cloudResource)) {
    return (
      <CloudResourceConnectBanner
        modelId={modelId}
        environmentKey={cloudResource.resourceIdentifier}
      />
    );
  }

  return (
    <Fragment>
      <DashboardLogsViewer
        offersCreateMonitor={true}
        id={`cloud-resource-logs-${modelId.toString()}`}
        savedViewScope={buildSavedViewScope(
          SavedViewScopeKind.CloudResource,
          modelId,
        )}
        logQuery={logQuery}
        attributeFilterDisplayKeys={attributeFilterDisplayKeys}
        showFilters={true}
        enableRealtime={true}
        noLogsMessage={getCloudEnvironmentNoLogsMessage(
          cloudResource.cloudPlatform,
        )}
      />
    </Fragment>
  );
};

export default CloudResourceLogs;
