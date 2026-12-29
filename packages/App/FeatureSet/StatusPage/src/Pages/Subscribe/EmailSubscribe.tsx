import SubscribeConfirmation, {
  SubscribeConfirmationTone,
} from "../../Components/Subscribe/SubscribeConfirmation";
import IconProp from "Common/Types/Icon/IconProp";
import Page from "../../Components/Page/Page";
import API from "../../Utils/API";
import { STATUS_PAGE_API_URL } from "../../Utils/Config";
import StatusPageModelAPI from "../../Utils/ModelAPI";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import StatusPageUtil from "../../Utils/StatusPage";
import {
  getCachedSubscribeResources,
  getOrFetchSubscribeResources,
} from "../../Utils/SubscribeResourceCache";
import UserUtil from "../../Utils/User";
import SubscribeSideMenu from "./SideMenu";
import { getFirstEnabledSubscribePage } from "./FirstEnabledSubscribeChannel";
import {
  SubscribePageProps,
  getSubscribePreferenceFields,
  isSubscribeChannelMenuShown,
} from "./SubscribePageUtils";
import { getSubscribeToReportsField } from "./SubscribeReport";
import Navigation from "Common/UI/Utils/Navigation";
import Route from "Common/Types/API/Route";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import URL from "Common/Types/API/URL";
import BadDataException from "Common/Types/Exception/BadDataException";
import Email from "Common/Types/Email";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import ObjectID from "Common/Types/ObjectID";
import Card from "Common/UI/Components/Card/Card";
import { CategoryCheckboxOptionsAndCategories } from "Common/UI/Components/CategoryCheckbox/Index";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import ModelForm, {
  FormType,
  ModelField,
} from "Common/UI/Components/Forms/ModelForm";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { FormSkeleton } from "../../Components/Skeleton/PageSkeletons";
import SubscriberUtil from "Common/UI/Utils/StatusPage";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import StatusPageSubscriber from "Common/Models/DatabaseModels/StatusPageSubscriber";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import { GetReactElementFunction } from "Common/UI/Types/FunctionTypes";

const SubscribePage: FunctionComponent<SubscribePageProps> = (
  props: SubscribePageProps,
): ReactElement => {
  const { t } = useTranslation();
  const translator: Translator = useTranslator();
  const [isSuccess, setIsSuccess] = useState<boolean>(false);
  /*
   * The manage tab gets its own flag: the server answers a manage request the
   * same way whether or not anything matched, so it must not reuse the
   * subscribe tab's success copy.
   */
  const [isManageLinkRequested, setIsManageLinkRequested] =
    useState<boolean>(false);

  /*
   * The status page this tab shows: the page this form subscribes to, in
   * the address it posts to and in what it sends - never a page another tab
   * opened since (#5277). Checked below, before anything is drawn.
   */
  const id: ObjectID = StatusPageUtil.getStatusPageId() as ObjectID;
  const cachedResources: CategoryCheckboxOptionsAndCategories | null =
    getCachedSubscribeResources(id);

  const [
    categoryCheckboxOptionsAndCategories,
    setCategoryCheckboxOptionsAndCategories,
  ] = useState<CategoryCheckboxOptionsAndCategories>(
    cachedResources || {
      categories: [],
      options: [],
    },
  );
  /*
   * Start in the loading state only when the effect below actually needs to
   * fetch. When this status page's resources are already cached from another
   * subscribe channel, render the form immediately with zero skeleton flicker.
   */
  const [isLaoding, setIsLoading] = useState<boolean>(
    Boolean(props.allowSubscribersToChooseResources) && !cachedResources,
  );
  const [error, setError] = useState<string | undefined>(undefined);

  const fetchCheckboxOptionsAndCategories: PromiseVoidFunction =
    async (): Promise<void> => {
      try {
        const cached: CategoryCheckboxOptionsAndCategories | null =
          getCachedSubscribeResources(id);
        if (cached) {
          setCategoryCheckboxOptionsAndCategories(cached);
          setIsLoading(false);
          return;
        }

        setIsLoading(true);

        const result: CategoryCheckboxOptionsAndCategories =
          await getOrFetchSubscribeResources(id, () => {
            return SubscriberUtil.getCategoryCheckboxPropsBasedOnResources(
              id,
              URL.fromString(STATUS_PAGE_API_URL.toString()).addRoute(
                `/resources/${id.toString()}`,
              ),
              StatusPageModelAPI,
            );
          });

        setCategoryCheckboxOptionsAndCategories(result);
      } catch (err) {
        setError(API.getFriendlyMessage(err));
      }

      setIsLoading(false);
    };

  useEffect(() => {
    if (!props.enableEmailSubscribers) {
      const isPreview: boolean = Boolean(StatusPageUtil.isPreviewPage());
      const fallbackPage: PageMap =
        getFirstEnabledSubscribePage({
          channels: {
            enableEmailSubscribers: false,
            enableSMSSubscribers: props.enableSMSSubscribers,
            enableSlackSubscribers: props.enableSlackSubscribers,
            enableMicrosoftTeamsSubscribers:
              props.enableMicrosoftTeamsSubscribers,
            enableWebhookSubscribers: props.enableWebhookSubscribers,
          },
          isPreview: isPreview,
        }) || (isPreview ? PageMap.PREVIEW_OVERVIEW : PageMap.OVERVIEW);

      Navigation.navigate(
        RouteUtil.populateRouteParams(RouteMap[fallbackPage] as Route),
      );
      return;
    }

    if (!props.allowSubscribersToChooseResources) {
      setIsLoading(false);
      return;
    }

    fetchCheckboxOptionsAndCategories().catch((error: Error) => {
      setError(error.message);
    });
  }, [
    props.enableEmailSubscribers,
    props.enableSMSSubscribers,
    props.enableSlackSubscribers,
    props.enableMicrosoftTeamsSubscribers,
    props.enableWebhookSubscribers,
    props.allowSubscribersToChooseResources,
  ]);

  if (!id) {
    throw new BadDataException("Status Page ID is required");
  }

  StatusPageUtil.checkIfUserHasLoggedIn();

  if (!props.enableEmailSubscribers) {
    return <></>;
  }

  /*
   * A page that takes only its private users as subscribers: a reader
   * subscribes the address they signed in with, shown and not editable
   * (the server holds a sign-up to it too). Nobody is signed in on a page
   * with no sign-in - a public one - so there it can only say so.
   */
  const signInEmail: Email | null = props.subscribeWithSignInEmail
    ? UserUtil.getEmail(id)
    : null;
  const mustSignInToSubscribe: boolean =
    Boolean(props.subscribeWithSignInEmail) && !signInEmail;

  const fields: Array<ModelField<StatusPageSubscriber>> = [
    {
      field: {
        subscriberEmail: true,
      },
      title: t("subscribe.email.yourEmail"),
      /*
       * The card above says where updates go; the field says more only for
       * a signed-in reader, whose address it fills in. The model's English
       * column description ("Email address of the subscriber.") never shows.
       */
      description: signInEmail
        ? t("subscribe.email.signedInEmailDescription")
        : "",
      hideColumnDescription: true,
      fieldType: FormFieldSchemaType.Email,
      required: true,
      placeholder: t("subscribe.email.placeholder"),
      isPlaceholderTranslated: true,
      disableSpellCheck: true,
      disabled: Boolean(signInEmail),
    },
    // On a page that sends reports: whether they come too.
    ...(props.reports
      ? [
          getSubscribeToReportsField({
            reports: props.reports,
            title: t("subscribe.report.title"),
            translator: translator,
          }),
        ]
      : []),
    // On a page that lets subscribers choose: Preferences, folded.
    ...getSubscribePreferenceFields({
      allowSubscribersToChooseResources: Boolean(
        props.allowSubscribersToChooseResources,
      ),
      allowSubscribersToChooseEventTypes: Boolean(
        props.allowSubscribersToChooseEventTypes,
      ),
      translate: (key: string): string => {
        return t(key);
      },
      resourceOptions: categoryCheckboxOptionsAndCategories,
      eventTypeOptions: SubscriberUtil.getDropdownPropsBasedOnEventTypes(),
    }),
  ];

  const getNewSubscriptionContentElement: GetReactElementFunction =
    (): ReactElement => {
      if (mustSignInToSubscribe) {
        return (
          <p
            className="text-center text-gray-500 my-10"
            data-testid="email-subscribe-sign-in-required"
          >
            {t("subscribe.email.signInToSubscribe")}
          </p>
        );
      }

      return (
        <ModelForm<StatusPageSubscriber>
          modelType={StatusPageSubscriber}
          modelAPI={StatusPageModelAPI}
          id="email-form"
          name="Status Page > Email Subscribe"
          fields={fields}
          initialValues={
            signInEmail ? { subscriberEmail: signInEmail } : undefined
          }
          createOrUpdateApiUrl={URL.fromString(
            STATUS_PAGE_API_URL.toString(),
          ).addRoute(`/subscribe/${id.toString()}`)}
          requestHeaders={API.getDefaultHeaders()}
          formType={FormType.Create}
          submitButtonText={t("subscribe.submit")}
          onBeforeCreate={async (item: StatusPageSubscriber) => {
            // The page the request goes to: the one this form was drawn for.
            item.statusPageId = id;

            if (signInEmail) {
              item.subscriberEmail = signInEmail;
            }

            return item;
          }}
          onSuccess={() => {
            setIsSuccess(true);
          }}
          maxPrimaryButtonWidth={true}
        />
      );
    };

  const getManageExistingSubscriptionContentElement: GetReactElementFunction =
    (): ReactElement => {
      return (
        <ModelForm<StatusPageSubscriber>
          modelType={StatusPageSubscriber}
          modelAPI={StatusPageModelAPI}
          id="email-form"
          name="Status Page > Mage Subscribe"
          fields={[
            {
              field: {
                subscriberEmail: true,
              },
              title: t("subscribe.email.managePrompt"),
              description: t("subscribe.email.manageDescription"),
              fieldType: FormFieldSchemaType.Email,
              required: true,
              placeholder: t("subscribe.email.managePlaceholder"),
              isPlaceholderTranslated: true,
              disableSpellCheck: true,
            },
          ]}
          createOrUpdateApiUrl={URL.fromString(
            STATUS_PAGE_API_URL.toString(),
          ).addRoute(`/manage-subscription/${id.toString()}`)}
          requestHeaders={API.getDefaultHeaders()}
          formType={FormType.Create}
          submitButtonText={t("subscribe.sendManagementLink")}
          onBeforeCreate={async (item: StatusPageSubscriber) => {
            // The page the request goes to: the one this form was drawn for.
            item.statusPageId = id;
            return item;
          }}
          onSuccess={() => {
            setIsManageLinkRequested(true);
          }}
          maxPrimaryButtonWidth={true}
        />
      );
    };

  return (
    <Page
      title={t("subscribe.title")}
      isTitleTranslated={true}
      breadcrumbLinks={[
        {
          title: t("nav.overview"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            StatusPageUtil.isPreviewPage()
              ? (RouteMap[PageMap.PREVIEW_OVERVIEW] as Route)
              : (RouteMap[PageMap.OVERVIEW] as Route),
          ),
        },
        {
          title: t("subscribe.title"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            StatusPageUtil.isPreviewPage()
              ? (RouteMap[PageMap.PREVIEW_SUBSCRIBE_EMAIL] as Route)
              : (RouteMap[PageMap.SUBSCRIBE_EMAIL] as Route),
          ),
        },
      ]}
      sideMenu={
        /*
         * The channels, only when there is more than one to pick
         * from (isSubscribeChannelMenuShown).
         */
        isSubscribeChannelMenuShown(props) ? (
          <SubscribeSideMenu
            isPreviewStatusPage={Boolean(StatusPageUtil.isPreviewPage())}
            enableEmailSubscribers={props.enableEmailSubscribers}
            enableSMSSubscribers={props.enableSMSSubscribers}
            enableSlackSubscribers={props.enableSlackSubscribers}
            enableMicrosoftTeamsSubscribers={
              props.enableMicrosoftTeamsSubscribers
            }
            enableWebhookSubscribers={props.enableWebhookSubscribers}
          />
        ) : undefined
      }
    >
      {isLaoding ? <FormSkeleton /> : <></>}

      {error ? <ErrorMessage message={error} /> : <></>}

      {!isLaoding && !error ? (
        <div className="justify-center">
          <div>
            {isSuccess && (
              <SubscribeConfirmation
                title={t("subscribe.checkEmailTitle")}
                message={t("subscribe.emailSentCheckSpam")}
                icon={IconProp.Email}
                tone={SubscribeConfirmationTone.NextStep}
              />
            )}

            {isManageLinkRequested && (
              <SubscribeConfirmation
                title={t("subscribe.checkEmailTitle")}
                message={t("subscribe.manageLinkSentEmail")}
                icon={IconProp.Email}
                tone={SubscribeConfirmationTone.NextStep}
              />
            )}

            {!isSuccess && !isManageLinkRequested ? (
              <div className="">
                <Card
                  title={t("subscribe.email.title")}
                  description={t("subscribe.email.description")}
                >
                  <Tabs
                    label={t("subscribe.email.title")}
                    wrap={true}
                    tabs={[
                      {
                        name: t("subscribe.newSubscription"),
                        children: getNewSubscriptionContentElement(),
                      },
                      {
                        name: t("subscribe.manageExisting"),
                        children: getManageExistingSubscriptionContentElement(),
                      },
                    ]}
                    onTabChange={() => {}}
                  />
                </Card>
              </div>
            ) : (
              <></>
            )}
          </div>
        </div>
      ) : (
        <></>
      )}
    </Page>
  );
};

export default SubscribePage;
