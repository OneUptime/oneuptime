import React, { FunctionComponent, ReactElement } from "react";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Query from "Common/Types/BaseDatabase/Query";
import ObjectID from "Common/Types/ObjectID";
import TelemetrySourceMap from "Common/Models/DatabaseModels/TelemetrySourceMap";
import Service from "Common/Models/DatabaseModels/Service";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import Columns from "Common/UI/Components/ModelTable/Columns";
import Filter from "Common/UI/Components/ModelFilter/Filter";
import FieldType from "Common/UI/Components/Types/FieldType";
import ProjectUtil from "Common/UI/Utils/Project";
import ServiceElement from "../Service/ServiceElement";

/*
 * Reusable Source Maps table (#11684).
 *
 * Shared across Service > Source Maps (scoped to one service),
 * Exceptions > Settings (project-wide with a Service column), and
 * RUM > Application > Settings (scoped to the app's service when resolved).
 */

export interface SourceMapsTableProps {
  /** Scope the table to one service; omit to show source maps across the project. */
  serviceId?: ObjectID | undefined;
  id?: string | undefined;
  name?: string | undefined;
  userPreferencesKey?: string | undefined;
  description?: string | undefined;
}

const SourceMapsTable: FunctionComponent<SourceMapsTableProps> = (
  props: SourceMapsTableProps,
): ReactElement => {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  const query: Query<TelemetrySourceMap> = {
    ...(projectId ? { projectId } : {}),
    ...(props.serviceId ? { serviceId: props.serviceId } : {}),
  };

  const filters: Array<Filter<TelemetrySourceMap>> = [
    ...(props.serviceId
      ? []
      : [
          {
            field: {
              service: {
                name: true,
              },
            },
            type: FieldType.Entity,
            title: "Service",
            filterEntityType: Service,
            filterQuery: {
              ...(projectId ? { projectId } : {}),
            },
            filterDropdownField: {
              label: "name",
              value: "_id",
            },
          },
        ]),
    {
      field: {
        serviceVersion: true,
      },
      type: FieldType.Text,
      title: "Release",
    },
    {
      field: {
        bundlePath: true,
      },
      type: FieldType.Text,
      title: "Bundle",
    },
  ];

  const columns: Columns<TelemetrySourceMap> = [
    ...(props.serviceId
      ? []
      : [
          {
            field: {
              service: {
                name: true,
                serviceColor: true,
              },
            },
            title: "Service",
            type: FieldType.Entity,
            getElement: (item: TelemetrySourceMap): ReactElement => {
              if (!item.service) {
                return <></>;
              }
              return <ServiceElement service={item.service} />;
            },
          },
        ]),
    {
      field: {
        bundlePath: true,
      },
      title: "Bundle",
      type: FieldType.Text,
    },
    {
      field: {
        serviceVersion: true,
      },
      title: "Release",
      type: FieldType.Text,
    },
    {
      field: {
        sizeInBytes: true,
      },
      title: "Size (bytes)",
      type: FieldType.Number,
    },
    {
      field: {
        createdAt: true,
      },
      title: "Uploaded At",
      type: FieldType.DateTime,
    },
  ];

  const defaultDescription: string = props.serviceId
    ? "Source maps that unminify this service's browser stack traces, matched by release (service.version). Kept for 90 days."
    : "Source maps that unminify browser stack traces, matched by service and release (service.version). Kept for 90 days.";

  return (
    <ModelTable<TelemetrySourceMap>
      modelType={TelemetrySourceMap}
      query={query}
      id={props.id || "source-maps-table"}
      name={props.name || "Source Maps"}
      isDeleteable={true}
      isEditable={false}
      isCreateable={false}
      isViewable={false}
      singularName="Source Map"
      userPreferencesKey={props.userPreferencesKey || "source-maps-table"}
      cardProps={{
        title: "Source Maps",
        description: props.description || defaultDescription,
      }}
      noItemsMessage={
        "No source maps yet. Upload them from CI with a telemetry ingestion key; the Source Maps docs page shows how."
      }
      showRefreshButton={true}
      searchableFields={["bundlePath", "serviceVersion"]}
      sortBy="createdAt"
      sortOrder={SortOrder.Descending}
      filters={filters}
      columns={columns}
    />
  );
};

export default SourceMapsTable;
