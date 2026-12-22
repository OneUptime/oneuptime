import PageComponentProps from "../../PageComponentProps";
import ArchiveResourceCard from "../../../Components/TelemetryResource/ArchiveResourceCard";
import ResourceDetailsCard from "../../../Components/TelemetryResource/ResourceDetailsCard";
import TelemetryResourceRetentionSettings from "../../../Components/TelemetryResource/TelemetryResourceRetentionSettings";
import {
  isResourceRetentionCardDrawn,
  TELEMETRY_RESOURCE_MORE_SETTINGS_TEST_ID,
} from "../../../Components/TelemetryResource/TelemetryResourceMoreSettings";
import {
  RUM_RETENTION_MORE_DESCRIPTION,
  SESSION_REPLAY_RETENTION_TITLE,
} from "../../../Components/TelemetryResource/TelemetryRetentionFold";
import useRetentionFold, {
  RetentionFold,
} from "../../../Components/TelemetryResource/UseRetentionFold";
import SessionReplayRetentionSettingsCard from "../../../Components/SessionReplay/SessionReplayRetentionSettingsCard";
import SourceMapsTable from "../../../Components/Telemetry/SourceMapsTable";
import AdvancedPageSection from "Common/UI/Components/AdvancedPageSection/AdvancedPageSection";
import { foldedSectionItem } from "Common/UI/Components/FoldedSection/FoldedSectionItem";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import RumApplication from "Common/Models/DatabaseModels/RumApplication";
import Service from "Common/Models/DatabaseModels/Service";
import ObjectID from "Common/Types/ObjectID";
import { useParams } from "react-router-dom";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

const RumApplicationSettings: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const { id } = useParams();
  const modelId: ObjectID = new ObjectID(id || "");
  const [matchedServiceId, setMatchedServiceId] = useState<
    ObjectID | undefined
  >(undefined);

  useEffect(() => {
    let cancelled: boolean = false;
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId || !id) {
      return;
    }

    const resolveService: () => Promise<void> = async (): Promise<void> => {
      try {
        const app: RumApplication | null =
          await ModelAPI.getItem<RumApplication>({
            modelType: RumApplication,
            id: modelId,
            select: {
              appIdentifier: true,
            },
          });

        const appIdentifier: string | undefined = app?.appIdentifier?.trim();
        if (cancelled || !appIdentifier) {
          return;
        }

        const services: ListResult<Service> = await ModelAPI.getList<Service>({
          modelType: Service,
          query: {
            projectId,
            name: appIdentifier,
          },
          select: {
            _id: true,
          },
          limit: 1,
          skip: 0,
          sort: {},
        });

        const serviceIdString: string | undefined =
          services.data[0]?._id?.toString();
        if (!cancelled && serviceIdString) {
          setMatchedServiceId(new ObjectID(serviceIdString));
        }
      } catch {
        // Best-effort scope lookup; falls back to project source maps.
      }
    };

    void resolveService();

    return () => {
      cancelled = true;
    };
  }, [id]);

  /*
   * Retention overrides - an Enterprise feature most projects never use -
   * and how long session replays are kept wait folded under More settings
   * (TelemetryRetentionFold), each named in the folded header.
   */
  const retentionFold: RetentionFold = useRetentionFold({
    isEnterpriseCardDrawn: isResourceRetentionCardDrawn(),
    hasOwnRetention: true,
  });

  return (
    <Fragment>
      {/*
       * The service.name its SDK reports never changes: it is shown, never
       * edited (its column takes no updates).
       */}
      <ResourceDetailsCard<RumApplication>
        modelType={RumApplication}
        modelId={modelId}
        id="rum-application-details"
        title="Application Details"
        description="How this resource is named, described and labelled everywhere it appears."
        nameField={{
          title: "Display Name",
          description:
            "Shown everywhere this resource appears. Telemetry is not matched by the display name, so renaming is safe.",
          placeholder: "Storefront",
        }}
        descriptionField={{
          placeholder: "Customer-facing storefront web app",
        }}
        identityFields={[
          {
            column: "appIdentifier",
            title: "App Name (service.name)",
          },
        ]}
      />
      <SourceMapsTable
        serviceId={matchedServiceId}
        id="rum-source-maps-table"
        name="RUM > Source Maps"
        userPreferencesKey="rum-source-maps-table"
        description="Source maps that unminify this application's browser stack traces, matched by release (service.version). Kept for 90 days."
      />
      <AdvancedPageSection
        description={RUM_RETENTION_MORE_DESCRIPTION}
        items={[
          ...retentionFold.items,
          foldedSectionItem(SESSION_REPLAY_RETENTION_TITLE),
        ]}
        dataTestId={TELEMETRY_RESOURCE_MORE_SETTINGS_TEST_ID}
      >
        <TelemetryResourceRetentionSettings<RumApplication>
          modelType={RumApplication}
          modelId={modelId}
          resourceName="RUM application"
          modelDetailIdPrefix="rum-application"
          onRetentionChange={retentionFold.onRetentionChange}
        />
        <SessionReplayRetentionSettingsCard rumApplicationId={modelId} />
      </AdvancedPageSection>
      <ArchiveResourceCard<RumApplication>
        modelType={RumApplication}
        modelId={modelId}
        singularName="application"
        listRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.RUM_APPLICATIONS] as Route,
        )}
      />
    </Fragment>
  );
};

export default RumApplicationSettings;
