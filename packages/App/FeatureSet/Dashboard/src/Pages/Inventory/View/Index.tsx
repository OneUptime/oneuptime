import PageComponentProps from "../../PageComponentProps";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import useInventoryItem, {
  UseInventoryItemResult,
} from "../../../Components/Inventory/useInventoryItem";
import {
  InventoryLivenessBadge,
  InventorySourceBadge,
  InventoryTypeBadge,
} from "../../../Components/Inventory/InventoryBadges";
import InventoryAttributes from "../../../Components/Inventory/InventoryAttributes";
import InventoryAssetDetailsCard from "../../../Components/Inventory/InventoryAssetDetailsCard";
import ManagedDeviceCard from "../../../Components/DeviceManagement/ManagedDeviceCard";
import ManagedDeviceAppsTable from "../../../Components/DeviceManagement/ManagedDeviceAppsTable";
import { MANAGED_DEVICE_RESOURCE_TYPE } from "Common/Types/DeviceManagement/ManagedDeviceIdentity";
import { SecurityConnectionKind } from "Common/Types/SecurityCase/SecurityConnection";
import {
  InventorySourceDescriptor,
  getInventorySourceDescriptor,
} from "../../../Components/Inventory/InventorySource";
import {
  TypedRowLink,
  resolveTypedRowLink,
} from "../../../Components/Inventory/ResolveTypedRowLink";
import Card from "Common/UI/Components/Card/Card";
import RecordActivityLine from "Common/UI/Components/Detail/RecordActivityLine";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import AppLink from "../../../Components/AppLink/AppLink";
import OverviewCustomFields from "../../../Components/CustomFields/OverviewCustomFields";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import InventoryItemCustomField from "Common/Models/DatabaseModels/InventoryItemCustomField";
import Navigation from "Common/UI/Utils/Navigation";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import React, {
  Fragment,
  FunctionComponent,
  lazy,
  ReactElement,
  Suspense,
  useEffect,
  useState,
} from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";

/*
 * What Security Events found about the record downloads when its card
 * draws (#12636), as a monitor's does (#12616): the card's API reads the
 * setup model, which brings the detection rule library with it.
 */
const ResourceSecurityCard: React.LazyExoticComponent<
  typeof import("../../../Components/SecurityConnections/ResourceSecurityCard").default
> = lazy(() => {
  return import("../../../Components/SecurityConnections/ResourceSecurityCard");
});

/*
 * An inventory item at a glance: what it is, where it came from, whether it
 * is still reporting, its asset details when it is a machine, and the
 * attributes it is identified by.
 *
 * The header carries the three badges rather than a wall of key/value rows,
 * because those three facts are what a reader needs before anything else on
 * the page means much — a "last seen 4 months ago" is alarming for a
 * discovered service and meaningless for a hand-registered vendor API, and
 * the source badge is what tells the two apart.
 */

const InventoryItemOverview: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();
  const { item, isLoading, error, reload }: UseInventoryItemResult =
    useInventoryItem(modelId);

  const [typedRowLink, setTypedRowLink] = useState<TypedRowLink | null>(null);

  useEffect(() => {
    if (!item) {
      return;
    }

    let isCancelled: boolean = false;

    resolveTypedRowLink(item)
      .then((link: TypedRowLink | null) => {
        if (!isCancelled) {
          setTypedRowLink(link);
        }
      })
      .catch(() => {
        // Best-effort: a missing cross-link is a missing button, not an error.
      });

    return () => {
      isCancelled = true;
    };
  }, [item]);

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!item) {
    return <ErrorMessage message="This inventory item could not be found." />;
  }

  const entity: InventoryItem = item;
  const sourceDescriptor: InventorySourceDescriptor | null =
    getInventorySourceDescriptor(entity.source);

  return (
    <Fragment>
      <Card
        title={entity.displayName || entity.entityKey || "Unnamed item"}
        description={entity.description || undefined}
        rightElement={
          typedRowLink ? (
            <AppLink
              to={typedRowLink.route}
              className="inline-flex items-center gap-x-1 text-sm font-medium text-indigo-600 hover:text-indigo-800"
            >
              <span>{typedRowLink.label}</span>
              <Icon
                icon={IconProp.ArrowRight}
                size={SizeProp.Smaller}
                className="h-4 w-4"
              />
            </AppLink>
          ) : undefined
        }
      >
        <div className="space-y-4">
          <div className="flex flex-wrap items-center gap-2">
            <InventoryTypeBadge entityType={entity.entityType} />
            <InventorySourceBadge source={entity.source} />
            <InventoryLivenessBadge
              source={entity.source}
              resourceType={entity.resourceType}
              lastSeenAt={entity.lastSeenAt}
              showAge={true}
            />
          </div>

          {sourceDescriptor ? (
            <p className="text-sm text-gray-500">
              {sourceDescriptor.description}
            </p>
          ) : null}

          <dl className="grid grid-cols-1 gap-4 sm:grid-cols-3">
            <div>
              <dt className="text-xs font-medium uppercase tracking-wide text-gray-500">
                {translator.translateText("First seen")}
              </dt>
              <dd className="mt-1 text-sm text-gray-900">
                {entity.firstSeenAt ? (
                  OneUptimeDate.getDateAsLocalFormattedString(
                    entity.firstSeenAt,
                  )
                ) : (
                  <EmptyValue />
                )}
              </dd>
            </div>
            <div>
              <dt className="text-xs font-medium uppercase tracking-wide text-gray-500">
                {translator.translateText("Last seen")}
              </dt>
              <dd className="mt-1 text-sm text-gray-900">
                {entity.lastSeenAt ? (
                  OneUptimeDate.getDateAsLocalFormattedString(entity.lastSeenAt)
                ) : (
                  <EmptyValue />
                )}
              </dd>
            </div>
            <div>
              <dt className="text-xs font-medium uppercase tracking-wide text-gray-500">
                {translator.translateText("Identity key")}
              </dt>
              <dd className="mt-1 flex items-center gap-x-2">
                <span className="font-mono text-sm break-all text-gray-900">
                  {entity.entityKey || <EmptyValue />}
                </span>
                {entity.entityKey ? (
                  <CopyTextButton
                    textToBeCopied={entity.entityKey}
                    iconOnly={true}
                    title="Copy identity key"
                  />
                ) : null}
              </dd>
            </div>
          </dl>

          {entity.labels && entity.labels.length > 0 ? (
            <div>
              <h3 className="text-xs font-medium uppercase tracking-wide text-gray-500">
                {translator.translateText("Labels")}
              </h3>
              <div className="mt-2 flex flex-wrap gap-1">
                {entity.labels.map((label: string): ReactElement => {
                  return (
                    <Pill
                      key={label}
                      text={label}
                      isUserContent={true}
                      tone={PillTone.Neutral}
                      isDotHidden={true}
                    />
                  );
                })}
              </div>
            </div>
          ) : null}

          {/* The item's line: its ID, who created it and who last changed it. */}
          <RecordActivityLine
            modelType={InventoryItem}
            recordId={modelId}
            className="border-t border-gray-100 pt-3"
          />
        </div>
      </Card>

      {/*
       * Hosts and network devices: the same asset facts for both, with the
       * unknown ones named (issue #4569). Nothing for any other type. A
       * network device can be read again from it (Refresh); once it has
       * been, the item is read again too - the server copied the reading
       * onto it - so the attributes below say the same.
       */}
      <InventoryAssetDetailsCard item={entity} onRefreshed={reload} />

      {/*
       * A device a device management service enrolls (Esper, issue #9586):
       * what the service knows about it, and its installed apps. The item
       * points at the device it is the host of.
       */}
      {entity.resourceType === MANAGED_DEVICE_RESOURCE_TYPE &&
      entity.resourceId ? (
        <Fragment>
          <ManagedDeviceCard managedDeviceId={entity.resourceId} />
          <ManagedDeviceAppsTable managedDeviceId={entity.resourceId} />
        </Fragment>
      ) : (
        <></>
      )}

      {/*
       * What Security Events found about the machine this week - by its
       * names and its public addresses - for whoever may read it. Nothing
       * for an item that is not a machine (Components/SecurityConnections).
       */}
      <Suspense fallback={<></>}>
        <ResourceSecurityCard
          kind={SecurityConnectionKind.InventoryItem}
          modelId={modelId}
        />
      </Suspense>

      <InventoryAttributes
        identifyingAttributes={entity.identifyingAttributes}
        descriptiveAttributes={entity.descriptiveAttributes}
      />

      <OverviewCustomFields
        modelId={modelId}
        modelType={InventoryItem}
        customFieldType={InventoryItemCustomField}
        resourceName="Inventory Item"
      />
    </Fragment>
  );
};

export default InventoryItemOverview;
