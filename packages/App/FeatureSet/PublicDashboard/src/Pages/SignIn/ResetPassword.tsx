import {
  FORGOT_PASSWORD_COPY,
  RESET_PASSWORD_COPY,
  RESET_PASSWORD_DONE_TEST_ID,
  SIGN_IN_COPY,
} from "./SignInCopy";
import API from "../../Utils/API";
import PublicDashboardUtil, {
  PUBLIC_DASHBOARD_FORGOT_PASSWORD_PATH,
  PUBLIC_DASHBOARD_RESET_PASSWORD_PATH,
  PUBLIC_DASHBOARD_SIGN_IN_PATH,
} from "../../Utils/PublicDashboard";
import PublicDashboardSignIn from "../../Utils/SignIn";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { isResetLinkRefusal } from "Common/Types/Accounts/SignInMessages";
import AuthPage, {
  AUTH_PAGE_LINK_CLASS,
} from "Common/UI/Components/AuthPage/AuthPage";
import AuthPageSkeleton from "Common/UI/Components/AuthPage/AuthPageSkeleton";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import BasicForm from "Common/UI/Components/Forms/BasicForm";
import Icon, { IconType, ThickProp } from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import { getNewPasswordFields } from "Common/UI/Components/PasswordRequirements/NewPasswordFields";
import Navigation from "Common/UI/Utils/Navigation";
import SensitiveUrlToken from "Common/UI/Utils/SensitiveUrlToken";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";

/*
 * The page a dashboard's invitation and a reset link open (#10250): a new
 * password, held to the one password rule by the server, then the way to
 * sign in with it. The token is the last part of the address; the server
 * finds the private user by its hash and the dashboard alone, and a link
 * that is spent or ran out offers a new one.
 */
export interface ComponentProps {
  dashboardName: string;
}

// The reset link's token: what follows /reset-password/ in the address.
export const getResetPasswordToken: (path: string) => string = (
  path: string,
): string => {
  const marker: string = `${PUBLIC_DASHBOARD_RESET_PASSWORD_PATH}/`;
  const at: number = path.indexOf(marker);

  if (at < 0) {
    return "";
  }

  return (path.substring(at + marker.length).split(/[/?#]/)[0] || "").trim();
};

const ResetPasswordPage: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  // A word of the page, in the visitor's language, else as written.
  const translate: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };
  const dashboardId: ObjectID | null = PublicDashboardUtil.getDashboardId();
  const [token] = useState<string>((): string => {
    return (
      SensitiveUrlToken.read() ||
      getResetPasswordToken(Navigation.getCurrentPath().toString())
    );
  });
  const passwordRequirementsId: string = useId();
  const headingRef: React.RefObject<HTMLHeadingElement> =
    useRef<HTMLHeadingElement>(null);

  const [isSubmitting, setIsSubmitting] = useState<boolean>(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [isDone, setIsDone] = useState<boolean>(false);

  useEffect(() => {
    if (isDone) {
      headingRef.current?.focus();
    }
  }, [isDone]);

  if (!dashboardId) {
    return <AuthPageSkeleton fields={1} />;
  }

  const signInRoute: Route = new Route(
    PublicDashboardUtil.withLinkTheme(
      PublicDashboardUtil.getPagePath(PUBLIC_DASHBOARD_SIGN_IN_PATH),
    ),
  );

  const forgotPasswordRoute: Route = new Route(
    PublicDashboardUtil.withLinkTheme(
      PublicDashboardUtil.getPagePath(PUBLIC_DASHBOARD_FORGOT_PASSWORD_PATH),
    ),
  );

  const handleSubmit: (values: JSONObject) => Promise<void> = async (
    values: JSONObject,
  ): Promise<void> => {
    const password: string =
      (
        values["password"] as { toString: () => string } | undefined
      )?.toString() || "";

    if (!password) {
      setFormError(translate(SIGN_IN_COPY.passwordRequired));
      return;
    }

    setIsSubmitting(true);
    setFormError(null);

    try {
      await PublicDashboardSignIn.resetPassword({
        dashboardId,
        token,
        password,
      });
      SensitiveUrlToken.clear();
      setIsDone(true);
    } catch (err) {
      setFormError(API.getFriendlyMessage(err));
    }

    setIsSubmitting(false);
  };

  // A link that is spent, ran out or is not one offers a new one.
  const isLinkRefused: boolean = Boolean(
    formError && isResetLinkRefusal(formError),
  );

  if (isDone) {
    return (
      <AuthPage
        cardClassName="text-center"
        cardTestId="dashboard-reset-password-success"
      >
        <div className="mb-6 flex justify-center">
          <div className="flex h-16 w-16 items-center justify-center rounded-full bg-green-100 ring-8 ring-green-50">
            <Icon
              icon={IconProp.Check}
              type={IconType.Success}
              thick={ThickProp.Thick}
              className="h-8 w-8"
            />
          </div>
        </div>
        <h1
          ref={headingRef}
          tabIndex={-1}
          className="text-xl font-semibold tracking-tight text-gray-900 focus:outline-none sm:text-2xl"
        >
          {props.dashboardName || translate(SIGN_IN_COPY.fallbackTitle)}
        </h1>
        <p
          className="mt-3 text-sm leading-relaxed text-gray-600 sm:text-base"
          data-testid={RESET_PASSWORD_DONE_TEST_ID}
        >
          {translate(RESET_PASSWORD_COPY.done)}
        </p>
        <div className="mt-6">
          <Button
            title={translate(RESET_PASSWORD_COPY.signIn)}
            isTitleTranslated={true}
            buttonStyle={ButtonStyleType.PRIMARY}
            dataTestId="dashboard-reset-password-sign-in"
            className="w-full justify-center"
            style={{ width: "100%", marginInlineStart: "0px" }}
            onClick={() => {
              Navigation.navigate(signInRoute);
            }}
          />
        </div>
      </AuthPage>
    );
  }

  return (
    <AuthPage
      title={translate(RESET_PASSWORD_COPY.title)}
      subtitle={props.dashboardName || translate(SIGN_IN_COPY.fallbackTitle)}
      footer={
        <Link
          to={isLinkRefused ? forgotPasswordRoute : signInRoute}
          className={AUTH_PAGE_LINK_CLASS}
        >
          {translate(
            isLinkRefused
              ? RESET_PASSWORD_COPY.requestNewLink
              : FORGOT_PASSWORD_COPY.backToSignIn,
          )}
        </Link>
      }
    >
      <p className="mb-5 text-sm text-gray-600">
        {translate(RESET_PASSWORD_COPY.prompt)}
      </p>
      <BasicForm
        id="dashboard-reset-password-form"
        name="Dashboard Reset Password"
        initialValues={{
          password: "",
        }}
        fields={getNewPasswordFields<JSONObject>({
          translator: translator,
          requirementsId: passwordRequirementsId,
          passwordTitle: translate(RESET_PASSWORD_COPY.passwordLabel),
          includeConfirmation: false,
          showPasswordToggle: true,
        })}
        submitButtonText={RESET_PASSWORD_COPY.submit}
        maxPrimaryButtonWidth={true}
        isLoading={isSubmitting}
        error={formError || undefined}
        onSubmit={(values: JSONObject) => {
          void handleSubmit(values);
        }}
        footer={<></>}
      />
    </AuthPage>
  );
};

export default ResetPasswordPage;
