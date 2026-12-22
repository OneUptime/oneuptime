import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import TracesViewer from "../../../Components/Traces/TracesViewer";
import { TraceSpanType } from "Common/Types/Telemetry/TraceSpanType";
import DatabaseServerUnscopedBanner from "../../../Components/DatabaseServer/DatabaseServerUnscopedBanner";
import useDatabaseServerTelemetryScope, {
  UseDatabaseServerTelemetryScopeResult,
} from "../../../Components/DatabaseServer/useDatabaseServerTelemetryScope";
import { isDatabaseServerScoped } from "../Utils/DatabaseTelemetryScope";

/*
 * The database's traces: the query spans your applications send it (each
 * CLIENT span that names one of its endpoints carries that endpoint's key)
 * plus any spans from the pods / containers it runs as.
 */
const DatabaseServerTraces: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const {
    keys,
    entityKeyDisplays,
    isIdOnly,
    isLoading,
    error,
    databaseServer,
  }: UseDatabaseServerTelemetryScopeResult =
    useDatabaseServerTelemetryScope(modelId);

  if (isLoading) {
    return <PageSkeleton shape="table" />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!databaseServer) {
    return <ErrorMessage message="Database not found." />;
  }

  /*
   * No keys means no scope, and the viewer would fall back to every trace
   * in the project. Show what is actually true instead. (A loaded row always
   * has its row key, so this is a defensive guard; a row with ONLY its row
   * key gets the viewer plus an "id only" hint.)
   */
  if (!isDatabaseServerScoped(keys)) {
    return <DatabaseServerUnscopedBanner modelId={modelId} signal="traces" />;
  }

  return (
    <Fragment>
      {isIdOnly ? (
        <div className="mb-4">
          <DatabaseServerUnscopedBanner
            modelId={modelId}
            signal="traces"
            variant="id-only"
          />
        </div>
      ) : (
        <></>
      )}
      <TracesViewer
        offersCreateMonitor={true}
        entityKeysFilter={keys}
        entityKeyDisplays={entityKeyDisplays}
        /*
         * A database's spans are the CLIENT calls services make to it, which
         * are not entry spans: every span, or the list would open empty.
         */
        defaultSpanType={TraceSpanType.All}
      />
    </Fragment>
  );
};

export default DatabaseServerTraces;
