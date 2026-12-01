import PageComponentProps from "../../PageComponentProps";
import MonitorsTable from "../../../Components/Monitor/MonitorTable";
import NothingToAddNotice from "../../../Components/MonitorGroup/NothingToAddNotice";
import {
  SERVICE_MONITOR_COPY,
  ServiceMonitorLinkCounts,
  ServiceMonitorLinkResult,
  buildCreateMonitorForServiceRoute,
  getLinkMonitorsErrorMessage,
  getMonitorsToLinkToServiceQuery,
  getNothingToLinkToServiceMessage,
  linkMonitorToService,
  unlinkMonitorFromService,
} from "../../../Components/Service/ServiceMonitorLinks";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Includes from "Common/Types/BaseDatabase/Includes";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { CardButtonSchema } from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import Modal from "Common/UI/Components/Modal/Modal";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

type MonitorsToOfferState = "loading" | "failed" | "loaded";

interface LinkMonitorsFormValues {
  monitors: Array<string>;
}

const ServiceViewMonitors: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const [linkedMonitorIds, setLinkedMonitorIds] =
    useState<Array<ObjectID> | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string | null>(null);
  const [refreshToggle, setRefreshToggle] = useState<string>("");

  // Unlink confirmation dialog
  const [showRemoveModal, setShowRemoveModal] = useState<boolean>(false);
  const [selectedMonitor, setSelectedMonitor] = useState<Monitor | null>(null);
  const [isRemoveLoading, setIsRemoveLoading] = useState<boolean>(false);
  const [removeError, setRemoveError] = useState<string | null>(null);

  // Link existing monitors dialog
  const [showLinkModal, setShowLinkModal] = useState<boolean>(false);
  const [offerCounts, setOfferCounts] =
    useState<ServiceMonitorLinkCounts | null>(null);
  const [offerState, setOfferState] = useState<MonitorsToOfferState>("loading");
  const [offerError, setOfferError] = useState<string>("");
  const [isLinkLoading, setIsLinkLoading] = useState<boolean>(false);
  const [linkError, setLinkError] = useState<string>("");
  const [pickedMonitorIds, setPickedMonitorIds] = useState<Array<string>>([]);

  const fetchLinkedMonitors: (options?: {
    showPageLoader?: boolean;
  }) => Promise<void> = async (options?: {
    showPageLoader?: boolean;
  }): Promise<void> => {
    const showPageLoader: boolean = options?.showPageLoader ?? true;

    try {
      if (showPageLoader) {
        setIsLoading(true);
      }

      const result: ListResult<Monitor> = await ModelAPI.getList<Monitor>({
        modelType: Monitor,
        query: {
          services: new Includes([modelId]),
          isArchived: false,
        },
        select: {
          _id: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        sort: {},
      });

      setLinkedMonitorIds(
        result.data
          .map((monitor: Monitor): ObjectID | null => {
            return (
              monitor.id || (monitor._id ? new ObjectID(monitor._id) : null)
            );
          })
          .filter((id: ObjectID | null): id is ObjectID => {
            return id !== null;
          }),
      );
      setRefreshToggle(String(Date.now()));
      setIsLoading(false);
    } catch (err) {
      setIsLoading(false);
      setError(API.getFriendlyMessage(err));
    }
  };

  const countMonitorsToOffer: PromiseVoidFunction = async (): Promise<void> => {
    setOfferState("loading");
    setOfferError("");
    setLinkError("");

    try {
      const toOffer: number = await ModelAPI.count<Monitor>({
        modelType: Monitor,
        query: getMonitorsToLinkToServiceQuery({
          linkedMonitorIds: linkedMonitorIds || [],
        }),
      });

      const inProject: number | undefined =
        toOffer > 0
          ? undefined
          : await ModelAPI.count<Monitor>({
              modelType: Monitor,
              query: { isArchived: false },
            });

      setOfferCounts({ inProject, toOffer });
      setOfferState("loaded");
    } catch (err) {
      setOfferError(API.getFriendlyMessage(err));
      setOfferState("failed");
    }
  };

  useEffect(() => {
    fetchLinkedMonitors().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  const areLinkedMonitorsRead: boolean = linkedMonitorIds !== null;

  useEffect(() => {
    if (showLinkModal && areLinkedMonitorsRead) {
      countMonitorsToOffer().catch((err: Error) => {
        setOfferError(API.getFriendlyMessage(err));
        setOfferState("failed");
      });
    }
  }, [showLinkModal, areLinkedMonitorsRead]);

  const closeLinkModal: () => void = (): void => {
    setShowLinkModal(false);
    setLinkError("");
    setOfferError("");
    setOfferState("loading");
    setOfferCounts(null);
    setPickedMonitorIds([]);
  };

  const linkPickedMonitors: (
    pickedIds: Array<string>,
  ) => Promise<void> = async (pickedIds: Array<string>): Promise<void> => {
    setIsLinkLoading(true);
    setLinkError("");

    const result: ServiceMonitorLinkResult = {
      linked: 0,
      total: pickedIds.length,
      firstError: undefined,
    };
    const notLinkedIds: Array<string> = [];

    for (const monitorId of pickedIds) {
      try {
        await linkMonitorToService({
          monitorId: new ObjectID(monitorId),
          serviceId: modelId,
        });
        result.linked++;
      } catch (err) {
        notLinkedIds.push(monitorId);
        if (!result.firstError) {
          result.firstError = API.getFriendlyMessage(err);
        }
      }
    }

    if (result.linked > 0) {
      await fetchLinkedMonitors({ showPageLoader: false });
    }

    setPickedMonitorIds(notLinkedIds);
    setIsLinkLoading(false);

    const message: string | null = getLinkMonitorsErrorMessage(
      result,
      translator,
    );

    if (message) {
      setLinkError(message);
      return;
    }

    closeLinkModal();
  };

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (isLoading) {
    return <PageSkeleton shape="table" />;
  }

  const canCreateMonitor: boolean = PermissionGate.check(
    new Monitor(),
    ModelAction.Create,
  ).isAllowed;

  const canLinkMonitor: boolean = PermissionGate.checkColumnUpdate(
    new Monitor(),
    "services",
  ).isAllowed;

  const createMonitorRoute: ReturnType<
    typeof buildCreateMonitorForServiceRoute
  > = buildCreateMonitorForServiceRoute(modelId);

  const linkMonitorsButton: CardButtonSchema | null =
    PermissionGate.gateCardButton(
      {
        title: SERVICE_MONITOR_COPY.linkButton,
        buttonStyle: ButtonStyleType.NORMAL,
        onClick: () => {
          setShowLinkModal(true);
        },
        icon: IconProp.Link,
        isLoading: false,
      },
      new Monitor(),
      ModelAction.Update,
    );

  const createMonitorButton: CardButtonSchema | null =
    PermissionGate.gateCardButton(
      {
        title: SERVICE_MONITOR_COPY.createButton,
        buttonStyle: ButtonStyleType.PRIMARY,
        onClick: () => {
          Navigation.navigate(createMonitorRoute);
        },
        icon: IconProp.Add,
        isLoading: false,
      },
      new Monitor(),
      ModelAction.Create,
    );

  const cardButtons: Array<CardButtonSchema> = [
    ...(linkMonitorsButton ? [linkMonitorsButton] : []),
    ...(createMonitorButton ? [createMonitorButton] : []),
  ];

  const monitorsToOfferQuery: Record<string, unknown> =
    getMonitorsToLinkToServiceQuery({
      linkedMonitorIds: linkedMonitorIds || [],
    });

  const nothingToLinkMessage: string | undefined =
    offerState === "loaded" &&
    offerCounts &&
    pickedMonitorIds.length === 0 &&
    !isLinkLoading
      ? getNothingToLinkToServiceMessage(offerCounts)
      : undefined;

  const renderLinkModal: () => ReactElement = (): ReactElement => {
    if (offerState === "failed") {
      return (
        <ConfirmModal
          title={SERVICE_MONITOR_COPY.linkDialogTitle}
          description={SERVICE_MONITOR_COPY.linkDialogDescription}
          error={offerError}
          submitButtonText="Try again"
          onClose={closeLinkModal}
          onSubmit={() => {
            countMonitorsToOffer().catch((err: Error) => {
              setOfferError(API.getFriendlyMessage(err));
              setOfferState("failed");
            });
          }}
        />
      );
    }

    if (nothingToLinkMessage) {
      if (!canCreateMonitor) {
        return (
          <Modal
            title={SERVICE_MONITOR_COPY.linkDialogTitle}
            onClose={closeLinkModal}
            closeButtonText="Close"
          >
            <NothingToAddNotice reason={nothingToLinkMessage} />
          </Modal>
        );
      }

      return (
        <Modal
          title={SERVICE_MONITOR_COPY.linkDialogTitle}
          onClose={closeLinkModal}
          submitButtonText={SERVICE_MONITOR_COPY.createButton}
          onSubmit={() => {
            closeLinkModal();
            Navigation.navigate(createMonitorRoute);
          }}
        >
          <NothingToAddNotice reason={nothingToLinkMessage} />
        </Modal>
      );
    }

    return (
      <BasicFormModal<LinkMonitorsFormValues>
        title={SERVICE_MONITOR_COPY.linkDialogTitle}
        name="Link Monitors to Service"
        description={SERVICE_MONITOR_COPY.linkDialogDescription}
        isLoading={offerState === "loading" || isLinkLoading}
        error={linkError || undefined}
        submitButtonText={SERVICE_MONITOR_COPY.linkButton}
        onClose={closeLinkModal}
        onSubmit={async (values: LinkMonitorsFormValues) => {
          await linkPickedMonitors(values.monitors || []);
        }}
        formProps={{
          id: "link-monitors-to-service",
          initialValues: {
            monitors: pickedMonitorIds,
          },
          fields: [
            {
              field: {
                monitors: true,
              },
              title: SERVICE_MONITOR_COPY.monitorsField,
              fieldType: FormFieldSchemaType.MultiSelectDropdown,
              dropdownModal: {
                type: Monitor,
                labelField: "name",
                valueField: "_id",
                query: monitorsToOfferQuery,
                emptyListText: translationKey("No monitors to link yet."),
              },
              required: true,
              placeholder: SERVICE_MONITOR_COPY.monitorsPlaceholder,
            },
          ],
        }}
      />
    );
  };

  return (
    <Fragment>
      <MonitorsTable
        disableCreate={true}
        isDeleteable={false}
        refreshToggle={refreshToggle}
        query={{
          services: new Includes([modelId]),
          isArchived: false,
        }}
        actionButtons={
          canLinkMonitor
            ? [
                {
                  buttonStyleType: ButtonStyleType.DANGER_OUTLINE,
                  /*
                   * Member-list literal: unlinks the monitor from this
                   * service without deleting the monitor itself.
                   */
                  title: "Remove",
                  icon: IconProp.Close,
                  onClick: (
                    monitor: Monitor,
                    onCompleteAction: VoidFunction,
                  ) => {
                    setSelectedMonitor(monitor);
                    setShowRemoveModal(true);
                    onCompleteAction();
                  },
                },
              ]
            : []
        }
        cardButtons={cardButtons}
        title="Monitors"
        description="Monitors watching this service. Link existing monitors or create a new one pre-linked here so its incidents and alerts attach to this service."
        noItemsMessage={SERVICE_MONITOR_COPY.tableNoItems}
      />

      {showRemoveModal ? (
        <ConfirmModal
          title={SERVICE_MONITOR_COPY.removeDialogTitle}
          description={
            <div>
              {translator.translateTemplate(
                SERVICE_MONITOR_COPY.removeDialogDescription,
                {
                  monitorName: selectedMonitor?.name || "",
                },
              )}
            </div>
          }
          error={removeError || ""}
          isLoading={isRemoveLoading}
          submitButtonType={ButtonStyleType.DANGER}
          submitButtonText="Remove"
          onClose={() => {
            setShowRemoveModal(false);
            setRemoveError(null);
            setSelectedMonitor(null);
          }}
          onSubmit={async () => {
            if (!selectedMonitor?.id) {
              return;
            }
            try {
              setIsRemoveLoading(true);
              await unlinkMonitorFromService({
                monitorId: selectedMonitor.id,
                serviceId: modelId,
              });
              setIsRemoveLoading(false);
              setSelectedMonitor(null);
              setShowRemoveModal(false);
              setRemoveError(null);
              fetchLinkedMonitors({ showPageLoader: false }).catch(
                (err: Error) => {
                  setError(API.getFriendlyMessage(err));
                },
              );
            } catch (err) {
              setIsRemoveLoading(false);
              setRemoveError(API.getFriendlyMessage(err));
            }
          }}
        />
      ) : (
        <></>
      )}

      {showLinkModal ? renderLinkModal() : <></>}
    </Fragment>
  );
};

export default ServiceViewMonitors;
