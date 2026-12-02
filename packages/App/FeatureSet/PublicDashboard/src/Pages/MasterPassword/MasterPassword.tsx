import { PUBLIC_DASHBOARD_API_URL } from "../../Utils/Config";
import LogoPlate from "../../Components/LogoPlate";
import AuthPage from "Common/UI/Components/AuthPage/AuthPage";
import AuthPageSkeleton from "Common/UI/Components/AuthPage/AuthPageSkeleton";
import PublicDashboardUtil from "../../Utils/PublicDashboard";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import BasicForm from "Common/UI/Components/Forms/BasicForm";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { JSONObject } from "Common/Types/JSON";
import API from "../../Utils/API";
import Navigation from "Common/UI/Utils/Navigation";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, useEffect, useState } from "react";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import {
  MASTER_PASSWORD_COPY,
  MASTER_PASSWORD_PROMPT_TEST_ID,
  MASTER_PASSWORD_TITLE_TEST_ID,
} from "./MasterPasswordCopy";

export interface ComponentProps {
  dashboardName: string;
  logoUrl?: string | null | undefined;
  darkThemeLogoUrl?: string | null | undefined;
}

const MasterPasswordPage: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): JSX.Element => {
  const translator: Translator = useTranslator();
  const translate: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  const [isSubmitting, setIsSubmitting] = useState<boolean>(false);
  const [formError, setFormError] = useState<string | null>(null);

  const dashboardId: ObjectID | null = PublicDashboardUtil.getDashboardId();

  const redirectToOverview: () => void = (): void => {
    const path: string = PublicDashboardUtil.isPreviewPage()
      ? `/public-dashboard/${PublicDashboardUtil.getDashboardId()?.toString()}`
      : "/";

    // The link's own theme holds on the dashboard too.
    Navigation.navigate(new Route(PublicDashboardUtil.withLinkTheme(path)), {
      forceNavigate: true,
    });
  };

  /*
   * Once, as the prompt opens (and if it is for another dashboard): a
   * visitor with nothing to enter goes straight to the dashboard. Keyed by
   * the id's value - getDashboardId() hands back a new ObjectID each
   * render, and keyed by that, this ran again on the render after a
   * successful unlock and sent the visitor to the bare dashboard address
   * instead of the one they came from, losing its query (a link's own
   * theme, its variables).
   */
  const dashboardIdKey: string = dashboardId?.toString() || "";

  useEffect(() => {
    if (!PublicDashboardUtil.requiresMasterPassword()) {
      redirectToOverview();
      return;
    }

    if (PublicDashboardUtil.isMasterPasswordValidated()) {
      redirectToOverview();
      return;
    }
  }, [dashboardIdKey]);

  if (!dashboardId || !PublicDashboardUtil.requiresMasterPassword()) {
    return <AuthPageSkeleton fields={1} />;
  }

  const handleFormSubmit: (
    values: JSONObject,
    onSubmitSuccessful?: () => void,
  ) => Promise<void> = async (
    values: JSONObject,
    onSubmitSuccessful?: () => void,
  ): Promise<void> => {
    const submittedPassword: string =
      (
        values["password"] as { toString: () => string } | undefined
      )?.toString() || "";

    if (!submittedPassword.trim()) {
      setFormError(translate(MASTER_PASSWORD_COPY.passwordRequired));
      return;
    }

    if (!dashboardId) {
      throw new BadDataException("Dashboard ID not found");
    }

    const url: URL = URL.fromString(
      PUBLIC_DASHBOARD_API_URL.toString(),
    ).addRoute(`/master-password/${dashboardId.toString()}`);

    setIsSubmitting(true);
    setFormError(null);

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url,
          data: {
            password: submittedPassword,
          },
        });

      if (response.isFailure()) {
        throw response;
      }

      PublicDashboardUtil.setMasterPasswordValidated(true);

      const redirectUrl: string | null =
        PublicDashboardUtil.getSafeRedirectUrl();

      if (redirectUrl) {
        Navigation.navigate(new Route(redirectUrl), {
          forceNavigate: true,
        });
      } else {
        redirectToOverview();
      }

      onSubmitSuccessful?.();
    } catch (err) {
      setFormError(API.getFriendlyMessage(err));
    } finally {
      setIsSubmitting(false);
    }
  };

  const title: string =
    props.dashboardName || translate(MASTER_PASSWORD_COPY.fallbackTitle);

  const logo: JSX.Element | undefined =
    props.logoUrl || props.darkThemeLogoUrl ? (
      <div className="flex justify-center">
        <LogoPlate
          className="inline-flex items-center justify-center"
          darkLogo={
            props.darkThemeLogoUrl ? (
              <img
                src={props.darkThemeLogoUrl}
                alt={title}
                className="h-10 w-auto object-contain"
              />
            ) : undefined
          }
        >
          {props.logoUrl ? (
            <img
              src={props.logoUrl}
              alt={title}
              className="h-10 w-auto object-contain"
            />
          ) : undefined}
        </LogoPlate>
      </div>
    ) : undefined;

  /*
   * What the visitor is opening - the dashboard's name - then what to do,
   * once. Uses the shared AuthPage frame for consistent padding, typography,
   * card craft, and dark mode parity with the Sign In pages.
   */
  return (
    <AuthPage
      logo={logo}
      title={title}
      titleTestId={MASTER_PASSWORD_TITLE_TEST_ID}
      subtitle={translate(MASTER_PASSWORD_COPY.prompt)}
      subtitleTestId={MASTER_PASSWORD_PROMPT_TEST_ID}
    >
      <BasicForm
        id="master-password-form"
        name="Password Unlock"
        initialValues={{
          password: "",
        }}
        fields={[
          {
            field: {
              password: true,
            },
            title: MASTER_PASSWORD_COPY.passwordLabel,
            required: true,
            fieldType: FormFieldSchemaType.Password,
            // What unlocks the dashboard: password managers may fill it.
            autoComplete: "current-password",
            isOwnCredential: true,
            showPasswordToggle: true,
            disableSpellCheck: true,
          },
        ]}
        submitButtonText={MASTER_PASSWORD_COPY.submit}
        maxPrimaryButtonWidth={true}
        isLoading={isSubmitting}
        error={formError || undefined}
        onSubmit={(values: JSONObject, onSubmitSuccessful?: () => void) => {
          void handleFormSubmit(values, onSubmitSuccessful);
        }}
        footer={<></>}
      />
    </AuthPage>
  );
};

export default MasterPasswordPage;
