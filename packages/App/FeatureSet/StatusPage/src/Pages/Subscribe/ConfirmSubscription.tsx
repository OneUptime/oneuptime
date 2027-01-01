import SubscribeConfirmation, {
  SubscribeConfirmationTone,
} from "../../Components/Subscribe/SubscribeConfirmation";
import Page from "../../Components/Page/Page";
import API from "../../Utils/API";
import { STATUS_PAGE_API_URL } from "../../Utils/Config";
import { readStatusPageVerificationToken } from "../../Utils/StatusPageRequestLinkStorage";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import StatusPageUtil from "../../Utils/StatusPage";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import BadDataException from "Common/Types/Exception/BadDataException";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { FormSkeleton } from "../../Components/Skeleton/PageSkeletons";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import Navigation from "Common/UI/Utils/Navigation";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import PageComponentProps from "../PageComponentProps";
import {
  ConfirmationSignUpChannels,
  LINK_NOT_VALID_STATUS_CODES,
  SUBSCRIPTION_CANCELLED_STATUS_CODE,
  getConfirmationSignUpPage,
} from "./ConfirmationSignUpPage";
import {
  ManageLinkChannels,
  getManageLinkRequestPage,
} from "./ManageLinkRequestPage";

export interface ComponentProps extends PageComponentProps {
  /*
   * The channels the page offers that confirm by a link, for the way to a
   * new link when this one has expired, is not valid, or is of a
   * subscription that was cancelled.
   */
  signUpChannels: ConfirmationSignUpChannels & Partial<ManageLinkChannels>;
}

// What opening the link came to.
enum ConfirmationState {
  Confirming = "confirming",
  Confirmed = "confirmed",
  // The subscription was cancelled, and stays so.
  Cancelled = "cancelled",
  // The link confirms nothing: it has expired, or it is not valid.
  LinkNotValid = "link-not-valid",
  // Something else went wrong: the server, the network.
  Failed = "failed",
}

const ConfirmSubscription: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  // The status page this tab shows (checked below, before anything is drawn).
  const id: ObjectID = StatusPageUtil.getStatusPageId() as ObjectID;

  const [state, setState] = useState<ConfirmationState>(
    ConfirmationState.Confirming,
  );
  const [failure, setFailure] = useState<string>("");

  const confirmSubscription: PromiseVoidFunction = async (): Promise<void> => {
    let statusPageSubscriberId: string = "";

    try {
      statusPageSubscriberId =
        Navigation.parseIdParam(
          Navigation.getLastParamAsString(),
        )?.toString() || "";
    } catch {
      statusPageSubscriberId = "";
    }

    const token: string | null = readStatusPageVerificationToken();

    // A link with a part missing confirms nothing.
    if (!token || !statusPageSubscriberId) {
      setState(ConfirmationState.LinkNotValid);
      return;
    }

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get({
          url: URL.fromString(STATUS_PAGE_API_URL.toString())
            .addRoute(`/confirm-subscription/${statusPageSubscriberId}`)
            .addQueryParam("verification-token", token),
        });

      if (response instanceof HTTPErrorResponse) {
        if (LINK_NOT_VALID_STATUS_CODES.includes(response.statusCode)) {
          setState(ConfirmationState.LinkNotValid);
          return;
        }

        if (response.statusCode === SUBSCRIPTION_CANCELLED_STATUS_CODE) {
          setState(ConfirmationState.Cancelled);
          return;
        }

        throw response;
      }

      setState(ConfirmationState.Confirmed);
    } catch (err) {
      setFailure(API.getFriendlyMessage(err));
      setState(ConfirmationState.Failed);
    }
  };

  useEffect(() => {
    confirmSubscription().catch((error: Error) => {
      setFailure(error.message);
      setState(ConfirmationState.Failed);
    });
  }, []);

  if (!id) {
    throw new BadDataException("Status Page ID is required");
  }

  /*
   * Like Unsubscribe and UpdateSubscription, token-based confirmation works
   * without signing in on a private status page: the confirmation code proves
   * the request came from the subscription's own inbox or phone, and the
   * master page keeps private page chrome hidden for signed-out visitors.
   */
  const isPreview: boolean = Boolean(StatusPageUtil.isPreviewPage());

  const overviewRoute: Route = RouteUtil.populateRouteParams(
    isPreview
      ? (RouteMap[PageMap.PREVIEW_OVERVIEW] as Route)
      : (RouteMap[PageMap.OVERVIEW] as Route),
  );

  // Where to sign up again for a new link.
  const signUpPage: PageMap | null = getConfirmationSignUpPage({
    channels: props.signUpChannels,
    isPreview: isPreview,
  });

  // Where a confirmed subscriber can manage their subscription preferences.
  const managePreferencesPage: PageMap | null = getManageLinkRequestPage({
    channels: {
      enableEmailSubscribers: props.signUpChannels.enableEmailSubscribers,
      enableSMSSubscribers: props.signUpChannels.enableSMSSubscribers,
      enableSlackSubscribers: Boolean(
        props.signUpChannels.enableSlackSubscribers,
      ),
      enableMicrosoftTeamsSubscribers: Boolean(
        props.signUpChannels.enableMicrosoftTeamsSubscribers,
      ),
      enableWebhookSubscribers: Boolean(
        props.signUpChannels.enableWebhookSubscribers,
      ),
    },
    isPreview: isPreview,
  });

  const subscribeAgain: ReactElement | undefined = signUpPage ? (
    <Button
      title={t("subscribe.confirm.subscribeAgain")}
      isTitleTranslated={true}
      buttonStyle={ButtonStyleType.PRIMARY}
      dataTestId="confirm-subscription-subscribe-again"
      onClick={() => {
        Navigation.navigate(
          RouteUtil.populateRouteParams(RouteMap[signUpPage] as Route),
        );
      }}
    />
  ) : undefined;

  const renderBody: () => ReactElement = (): ReactElement => {
    if (state === ConfirmationState.Confirming) {
      return <FormSkeleton />;
    }

    if (state === ConfirmationState.Confirmed) {
      return (
        <SubscribeConfirmation
          title={t("subscribe.confirm.successTitle")}
          message={t("subscribe.confirm.success")}
          icon={IconProp.CheckCircle}
          tone={SubscribeConfirmationTone.Done}
          dataTestId="confirm-subscription-success"
          actions={
            <>
              <Button
                title={t("subscribe.confirm.returnToStatusPage")}
                isTitleTranslated={true}
                buttonStyle={ButtonStyleType.PRIMARY}
                dataTestId="confirm-subscription-return-to-status-page"
                onClick={() => {
                  Navigation.navigate(overviewRoute);
                }}
              />
              {managePreferencesPage ? (
                <Button
                  title={t("subscribe.confirm.managePreferences")}
                  isTitleTranslated={true}
                  buttonStyle={ButtonStyleType.OUTLINE}
                  dataTestId="confirm-subscription-manage-preferences"
                  onClick={() => {
                    Navigation.navigate(
                      RouteUtil.populateRouteParams(
                        RouteMap[managePreferencesPage] as Route,
                      ),
                    );
                  }}
                />
              ) : null}
            </>
          }
        />
      );
    }

    if (state === ConfirmationState.Cancelled) {
      return (
        <SubscribeConfirmation
          message={t("subscribe.unsubscribe.alreadyUnsubscribed")}
          icon={IconProp.BellSlash}
          tone={SubscribeConfirmationTone.NextStep}
          dataTestId="confirm-subscription-cancelled"
          actions={subscribeAgain}
        />
      );
    }

    if (state === ConfirmationState.LinkNotValid) {
      return (
        <div data-testid="confirm-subscription-link-not-valid">
          <ErrorMessage
            message={t("subscribe.confirm.linkNotValid")}
            action={subscribeAgain}
          />
        </div>
      );
    }

    return <ErrorMessage message={failure} />;
  };

  return (
    <Page
      title={t("subscribe.confirm.title")}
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
          title: t("subscribe.confirm.title"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            StatusPageUtil.isPreviewPage()
              ? (RouteMap[PageMap.PREVIEW_CONFIRM_SUBSCRIPTION] as Route)
              : (RouteMap[PageMap.CONFIRM_SUBSCRIPTION] as Route),
          ),
        },
      ]}
    >
      {renderBody()}
    </Page>
  );
};

export default ConfirmSubscription;
