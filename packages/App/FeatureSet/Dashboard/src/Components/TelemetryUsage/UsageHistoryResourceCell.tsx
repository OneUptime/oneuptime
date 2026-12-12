import ServiceElement from "../Service/ServiceElement";
import { getTelemetryUsageResourceRoute } from "./ProjectTelemetryUsage";
import Service from "Common/Models/DatabaseModels/Service";
import TelemetryUsageBilling from "Common/Models/DatabaseModels/TelemetryUsageBilling";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import Link from "Common/UI/Components/Link/Link";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import {
  getTelemetryUsageResourceTypeLabel,
  TELEMETRY_USAGE_RESOURCE_TYPE_LABELS,
} from "Common/UI/Components/TelemetryUsage/TelemetryUsageWords";
import TelemetryServiceUtil from "Common/UI/Utils/TelemetryService";
import {
  ResolvedTelemetryEntity,
  TelemetryEntityNameMap,
} from "Common/UI/Utils/Telemetry/TelemetryEntityDisplay";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Renders the Resource / Service cell of the Telemetry Usage History table.
 *
 * Non-Service telemetry (Host, DockerHost, PodmanHost, KubernetesCluster,
 * DatabaseServer, RUM applications, etc.) has no Service relation row. Rather
 * than showing a generic "Host telemetry" label for every host, we resolve
 * each visible row's primaryEntityId via useTelemetryEntityNames and link
 * straight to the resource's page, falling back to the translated type label
 * when the resource has been deleted or is unreadable.
 */

export interface UsageHistoryEntityLookupInput {
  ids: Array<string>;
  typeHints: Record<string, ServiceType>;
}

export const extractNonServiceEntityLookup: (
  rows: ReadonlyArray<TelemetryUsageBilling>,
  projectId: string | null,
) => UsageHistoryEntityLookupInput = (
  rows: ReadonlyArray<TelemetryUsageBilling>,
  projectId: string | null,
): UsageHistoryEntityLookupInput => {
  const seenIds: Set<string> = new Set();
  const typeHints: Record<string, ServiceType> = {};

  for (const row of rows) {
    if (row.service) {
      continue;
    }

    const id: string = row.primaryEntityId
      ? row.primaryEntityId.toString().trim()
      : "";
    if (!id || (projectId && id === projectId)) {
      continue;
    }

    const entityType: ServiceType | undefined = row.primaryEntityType;
    if (entityType === ServiceType.Unknown) {
      continue;
    }

    seenIds.add(id);
    if (entityType) {
      typeHints[id] = entityType;
    }
  }

  return {
    ids: Array.from(seenIds).sort(),
    typeHints,
  };
};

export const getUsageHistoryResourceTypeOptions: () => Array<DropdownOption> =
  (): Array<DropdownOption> => {
    return Object.keys(TELEMETRY_USAGE_RESOURCE_TYPE_LABELS).map(
      (value: string): DropdownOption => {
        return {
          value,
          label: TELEMETRY_USAGE_RESOURCE_TYPE_LABELS[value] as string,
        };
      },
    );
  };

export interface ComponentProps {
  item: TelemetryUsageBilling;
  projectId: ObjectID | null;
  resolvedEntities: TelemetryEntityNameMap;
}

const UsageHistoryResourceCell: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { item, projectId, resolvedEntities } = props;

  const service: Service | undefined = item["service"] as Service | undefined;
  if (service) {
    return <ServiceElement service={service} />;
  }

  const primaryEntityType: ServiceType | undefined = item[
    "primaryEntityType"
  ] as ServiceType | undefined;

  if (
    projectId &&
    (primaryEntityType === ServiceType.Unknown ||
      TelemetryServiceUtil.isUnknownServiceId(item.primaryEntityId, projectId))
  ) {
    return (
      <ServiceElement
        service={TelemetryServiceUtil.getUnknownService(projectId)}
      />
    );
  }

  const primaryEntityIdStr: string = item.primaryEntityId
    ? item.primaryEntityId.toString()
    : "";
  const resolved: ResolvedTelemetryEntity | undefined = primaryEntityIdStr
    ? resolvedEntities[primaryEntityIdStr]
    : undefined;

  if (resolved && resolved.name) {
    const resolvedType: ServiceType | null =
      resolved.entityType || primaryEntityType || null;
    const route: Route | undefined = getTelemetryUsageResourceRoute({
      primaryEntityId: primaryEntityIdStr,
      primaryEntityType: resolvedType,
      name: resolved.name,
      byProduct: {},
      total: { dataIngestedInGB: 0 },
      retentionInDays: 0,
      sessionReplayRetentionInDays: null,
    });
    const typeLabel: string = getTelemetryUsageResourceTypeLabel(
      resolvedType,
      translator,
    );

    return (
      <div className="min-w-0" data-testid="usage-history-resolved-resource">
        {route ? (
          <Link
            to={route}
            className="font-medium text-indigo-600 hover:underline"
            dataTestId="usage-history-resource-link"
          >
            <bdi>{resolved.name}</bdi>
          </Link>
        ) : (
          <bdi className="font-medium text-gray-900">{resolved.name}</bdi>
        )}
        <div className="text-xs text-gray-500">{typeLabel}</div>
      </div>
    );
  }

  if (primaryEntityType) {
    return (
      <div className="text-gray-700" data-testid="usage-history-type-fallback">
        {getTelemetryUsageResourceTypeLabel(primaryEntityType, translator)}
      </div>
    );
  }

  return <TableEmptyValue />;
};

export default UsageHistoryResourceCell;
