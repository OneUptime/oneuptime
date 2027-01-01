import PageMap from "./Utils/PageMap";
import PublicDashboardSignIn from "./Utils/SignIn";
import { DashboardSignedInVisitor } from "./Pages/DashboardView/DashboardSignedIn";
import { DASHBOARD_LOGIN_CODE_PARAMETER } from "Common/Types/Dashboard/DashboardPrivateUserSignIn";
import Route from "Common/Types/API/Route";
import AuthPageSkeleton from "Common/UI/Components/AuthPage/AuthPageSkeleton";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import RouteMap from "./Utils/RouteMap";
import RouteParams from "./Utils/RouteParams";
import PublicDashboardUtil, {
  PUBLIC_DASHBOARD_FORGOT_PASSWORD_PATH,
  PUBLIC_DASHBOARD_RESET_PASSWORD_PATH,
  PUBLIC_DASHBOARD_SIGN_IN_PATH,
} from "./Utils/PublicDashboard";
import DashboardThemeUtil from "./Utils/DashboardTheme";
import { PUBLIC_DASHBOARD_API_URL } from "./Utils/Config";
import { getDashboardImageUrl } from "./Utils/DashboardImages";
import { loadWidgetWords } from "./Utils/WidgetWords";
import API from "./Utils/API";
import {
  PUBLIC_DASHBOARD_IMAGES_BY_ROUTE,
  PUBLIC_DASHBOARD_IMAGES_FIELD,
} from "Common/Types/Dashboard/PublicDashboardImages";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Navigation from "Common/UI/Utils/Navigation";
import { getCurrentVisitorLanguage } from "Common/UI/Utils/VisitorLanguage";
import React, { lazy, Suspense, useState } from "react";
import {
  Route as PageRoute,
  Routes,
  useLocation,
  useNavigate,
  useParams,
} from "react-router-dom";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import BadDataException from "Common/Types/Exception/BadDataException";
import { isDashboardMasterPasswordRequired } from "Common/Types/Dashboard/DashboardAccess";
import {
  DASHBOARD_THEME_COLUMN,
  UNKNOWN_DASHBOARD_THEME,
  parseDashboardTheme,
} from "Common/Types/Dashboard/DashboardTheme";
import useAsyncEffect from "use-async-effect";

/*
 * Each page is a file of its own, loaded when it is drawn, so a visitor
 * downloads the page they see and no other: a dashboard's comes without the
 * form of a password prompt (#22197) and without the sign-in pages of a
 * dashboard that asks its visitors to sign in (#10250)
 * (packages/Common/Scripts/first-load-budgets.js).
 */
type DashboardViewPageModule =
  typeof import("./Pages/DashboardView/DashboardViewPage");
type MasterPasswordPageModule =
  typeof import("./Pages/MasterPassword/MasterPassword");
type NotFoundPageModule = typeof import("./Pages/NotFound/NotFound");
type ForbiddenPageModule = typeof import("./Pages/Forbidden/Forbidden");
type SignInPageModule = typeof import("./Pages/SignIn/SignIn");
type ForgotPasswordPageModule = typeof import("./Pages/SignIn/ForgotPassword");
type ResetPasswordPageModule = typeof import("./Pages/SignIn/ResetPassword");

const loadDashboardViewPage: () => Promise<DashboardViewPageModule> =
  (): Promise<DashboardViewPageModule> => {
    return import("./Pages/DashboardView/DashboardViewPage");
  };

/*
 * The dashboard, once its code and its widgets' words in the visitor's
 * language are both in (WidgetWords.ts): asked for together, so neither
 * waits for the other.
 */
const DashboardViewPage: React.LazyExoticComponent<
  DashboardViewPageModule["default"]
> = lazy(() => {
  return Promise.all([
    loadDashboardViewPage(),
    loadWidgetWords(getCurrentVisitorLanguage()),
  ]).then(([page]: [DashboardViewPageModule, void]) => {
    return page;
  });
});

/*
 * The password prompt. What the password opens is fetched behind it, while
 * the visitor types, so the dashboard opens as soon as it is unlocked.
 */
const MasterPassword: React.LazyExoticComponent<
  MasterPasswordPageModule["default"]
> = lazy(() => {
  return import("./Pages/MasterPassword/MasterPassword").then(
    (page: MasterPasswordPageModule) => {
      loadDashboardViewPage().catch((): void => {
        // The dashboard asks for it again when it opens, and says if it fails.
      });

      return page;
    },
  );
});

const NotFoundPage: React.LazyExoticComponent<NotFoundPageModule["default"]> =
  lazy(() => {
    return import("./Pages/NotFound/NotFound");
  });

const ForbiddenPage: React.LazyExoticComponent<ForbiddenPageModule["default"]> =
  lazy(() => {
    return import("./Pages/Forbidden/Forbidden");
  });

const SignInPage: React.LazyExoticComponent<SignInPageModule["default"]> = lazy(
  () => {
    return import("./Pages/SignIn/SignIn");
  },
);

const ForgotPasswordPage: React.LazyExoticComponent<
  ForgotPasswordPageModule["default"]
> = lazy(() => {
  return import("./Pages/SignIn/ForgotPassword");
});

const ResetPasswordPage: React.LazyExoticComponent<
  ResetPasswordPageModule["default"]
> = lazy(() => {
  return import("./Pages/SignIn/ResetPassword");
});

/*
 * The code single sign-on hands a dashboard's page back in its address
 * (#10250), exchanged for the session on this host, then taken out of the
 * address - with history.replaceState, so neither Back nor a bookmark keeps
 * it. Answers what went wrong, or null once it is exchanged or there is
 * none.
 */
const PUBLIC_DASHBOARD_LOGIN_CODE_STORAGE_KEY: string =
  "oneuptime-public-dashboard-login-code";

const exchangeLoginCodeInAddress: (
  dashboardId: ObjectID,
) => Promise<string | null> = async (
  dashboardId: ObjectID,
): Promise<string | null> => {
  let loginCode: string | null = Navigation.getQueryStringByName(
    DASHBOARD_LOGIN_CODE_PARAMETER,
  );

  if (!loginCode) {
    try {
      loginCode = window.sessionStorage.getItem(
        PUBLIC_DASHBOARD_LOGIN_CODE_STORAGE_KEY,
      );
      window.sessionStorage.removeItem(PUBLIC_DASHBOARD_LOGIN_CODE_STORAGE_KEY);
    } catch {
      const win: Record<string, unknown> = window as unknown as Record<
        string,
        unknown
      >;
      const fallback: unknown =
        win["__ONEUPTIME_PUBLIC_DASHBOARD_LOGIN_CODE__"];
      delete win["__ONEUPTIME_PUBLIC_DASHBOARD_LOGIN_CODE__"];
      loginCode = typeof fallback === "string" ? fallback : null;
    }
  } else {
    try {
      window.sessionStorage.removeItem(PUBLIC_DASHBOARD_LOGIN_CODE_STORAGE_KEY);
    } catch {
      // Ignore storage errors.
    }
  }

  if (!loginCode) {
    return null;
  }

  try {
    const address: globalThis.URL = new globalThis.URL(window.location.href);
    address.searchParams.delete(DASHBOARD_LOGIN_CODE_PARAMETER);
    window.history.replaceState(
      window.history.state,
      "",
      `${address.pathname}${address.search}${address.hash}`,
    );
  } catch {
    // The code is spent once either way: the address is only tidied.
  }

  try {
    await PublicDashboardSignIn.exchangeLoginCode({ dashboardId, loginCode });
    return null;
  } catch (err) {
    return API.getFriendlyMessage(err);
  }
};

const App: () => JSX.Element = () => {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());

  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string | null>(null);
  const [dashboardId, setDashboardId] = useState<ObjectID | null>(null);
  const [dashboardName, setDashboardName] = useState<string>("Dashboard");
  const [dashboardLogoUrl, setDashboardLogoUrl] = useState<string | null>(null);
  const [isPublicDashboard, setIsPublicDashboard] = useState<boolean>(false);
  const [isForbidden, setIsForbidden] = useState<boolean>(false);
  /*
   * A dashboard that asks its visitors to sign in (#10250): whether it
   * does, who is signed in - the metadata's answer, from the session's
   * HttpOnly cookie - and what went wrong exchanging a single sign-on
   * code, for the sign-in page to say.
   */
  const [isSignInRequired, setIsSignInRequired] = useState<boolean>(false);
  const [signedInAs, setSignedInAs] = useState<string | null>(null);
  const [signInError, setSignInError] = useState<string | null>(null);
  // The dashboard this address shows, or null when it shows none.
  type GetIdFunction = () => Promise<ObjectID | null>;

  const getId: GetIdFunction = async (): Promise<ObjectID | null> => {
    if (PublicDashboardUtil.isPreviewPage()) {
      const id: string | null = Navigation.getParamByName(
        RouteParams.DashboardId,
        RouteMap[PageMap.PREVIEW_OVERVIEW]!,
      );
      if (id) {
        // Nothing but an id passes: every request of this tab has it in its path.
        return Navigation.parseIdParam(id);
      }
    }

    // Get dashboard ID by hostname (custom domain)
    const response: HTTPResponse<JSONObject> = await API.post<JSONObject>({
      url: URL.fromString(PUBLIC_DASHBOARD_API_URL.toString()).addRoute(
        `/domain`,
      ),
      data: {
        domain: Navigation.getHostname().toString(),
      },
      headers: {},
    });

    /*
     * 404: no dashboard shows on this domain - none was added, or its
     * dashboard is shared only with its project or archived. Any other
     * failure is an error to show.
     */
    if (response.isFailure()) {
      if (response.statusCode === 404) {
        return null;
      }

      throw response;
    }

    if (response.data && response.data["dashboardId"]) {
      return new ObjectID(response.data["dashboardId"] as string);
    }

    throw new BadDataException("Dashboard not found for this domain");
  };

  useAsyncEffect(async () => {
    try {
      setIsLoading(true);

      const id: ObjectID | null = await getId();

      // Nothing to show here: the not-found page, which follows the visitor.
      if (!id) {
        DashboardThemeUtil.setDashboardTheme(UNKNOWN_DASHBOARD_THEME);
        setIsLoading(false);
        return;
      }

      setDashboardId(id);
      PublicDashboardUtil.setDashboardId(id);

      // Back from single sign-on: the session first, so the metadata knows it.
      setSignInError(await exchangeLoginCodeInAddress(id));

      /*
       * Fetch dashboard metadata, its images named by their files: each is
       * drawn from its own route, which the browser keeps (#12479).
       */
      const response: HTTPResponse<JSONObject> = await API.post<JSONObject>({
        url: URL.fromString(PUBLIC_DASHBOARD_API_URL.toString()).addRoute(
          `/metadata/${id.toString()}`,
        ),
        data: {
          [PUBLIC_DASHBOARD_IMAGES_FIELD]: PUBLIC_DASHBOARD_IMAGES_BY_ROUTE,
        },
        headers: {},
      });

      /*
       * The metadata answers only for a dashboard this visitor may see:
       *
       *   404  a dashboard that is not here - one shared only with its
       *        project, an archived one and a missing one answer alike
       *   403  its IP allowlist refuses this address. The client has
       *        already sent the browser to the forbidden page for it
       *        (API.getForbiddenRoute); there the metadata answers 403
       *        again, and this shows the Access Denied page
       *
       * Anything else (a rate limit, a server error) is an error to show,
       * not a dashboard that is missing.
       */
      if (response.isFailure()) {
        PublicDashboardUtil.setRequiresMasterPassword(false);

        /*
         * Access Denied and not found show nothing of the dashboard, its
         * theme included: they follow the visitor - their own pick, else
         * their device. An error keeps the theme the page was sent in.
         */
        if (response.statusCode === 403 || response.statusCode === 404) {
          DashboardThemeUtil.setDashboardTheme(UNKNOWN_DASHBOARD_THEME);
        }

        if (response.statusCode === 403) {
          setIsForbidden(true);
        } else if (response.statusCode !== 404) {
          setError(API.getFriendlyMessage(response));
        }

        setIsLoading(false);
        return;
      }

      if (response.data) {
        /*
         * How the dashboard looks to visitors, its password prompt included:
         * the theme its page was sent in, read again here, so the page is
         * drawn in it even when its server could not read it.
         */
        DashboardThemeUtil.setDashboardTheme(
          parseDashboardTheme(response.data[DASHBOARD_THEME_COLUMN]),
        );

        const name: string = (response.data["name"] as string) || "Dashboard";
        const pageTitle: string =
          (response.data["pageTitle"] as string) || name;
        setDashboardName(name);
        document.title = pageTitle;

        setDashboardLogoUrl(
          getDashboardImageUrl({
            route: "logo",
            dashboardId: id.toString(),
            fileId: response.data["logoFileId"],
          }),
        );

        // Set favicon if available
        const faviconUrl: string | null = getDashboardImageUrl({
          route: "favicon",
          dashboardId: id.toString(),
          fileId: response.data["faviconFileId"],
        });

        if (faviconUrl) {
          let linkElement: HTMLLinkElement | null =
            document.querySelector('link[rel="icon"]');

          if (!linkElement) {
            linkElement = document.createElement("link");
            linkElement.rel = "icon";
            document.head.appendChild(linkElement);
          }

          linkElement.href = faviconUrl;
        }

        const enableMasterPassword: boolean = Boolean(
          response.data["enableMasterPassword"],
        );
        const isPublic: boolean = Boolean(response.data["isPublicDashboard"]);

        setIsPublicDashboard(isPublic);

        /*
         * Whether visitors sign in first, by the rule the server enforces
         * (DashboardAccess), and who has - asked of the server every load,
         * never kept in the browser.
         */
        const requireSignIn: boolean = Boolean(response.data["requireSignIn"]);
        const signedInEmail: unknown = response.data["signedInAs"];

        PublicDashboardUtil.setRequiresSignIn(requireSignIn);
        setIsSignInRequired(requireSignIn);
        setSignedInAs(
          requireSignIn && typeof signedInEmail === "string" && signedInEmail
            ? signedInEmail
            : null,
        );

        /*
         * Whether visitors enter the password first, by the rule the server
         * enforces and the Sharing page writes (DashboardAccess).
         */
        PublicDashboardUtil.setRequiresMasterPassword(
          isDashboardMasterPasswordRequired({
            isPublicDashboard: isPublic,
            enableMasterPassword: enableMasterPassword,
          }),
        );
      }

      setIsLoading(false);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
    }
  }, []);

  if (isLoading) {
    return <PageSkeleton />;
  }

  /*
   * On the page's own ground (the body's), so it is the darkest tone on the
   * dark page, as the dashboard is.
   */
  if (error) {
    return (
      <div className="flex min-h-screen items-center justify-center">
        <ErrorMessage message={error} />
      </div>
    );
  }

  // The dashboard's IP allowlist does not let this visitor in.
  if (isForbidden) {
    return (
      <Suspense fallback={<PageSkeleton />}>
        <ForbiddenPage />
      </Suspense>
    );
  }

  // If dashboard is not public, show 404
  if (!isPublicDashboard) {
    return (
      <Suspense fallback={<PageSkeleton />}>
        <NotFoundPage />
      </Suspense>
    );
  }

  // Check if master password is required and not validated
  if (
    dashboardId &&
    PublicDashboardUtil.requiresMasterPassword() &&
    !PublicDashboardUtil.isMasterPasswordValidated() &&
    !Navigation.getCurrentRoute().toString().includes("master-password")
  ) {
    PublicDashboardUtil.navigateToMasterPasswordPage();
    return <AuthPageSkeleton fields={1} />;
  }

  /*
   * A dashboard that asks its visitors to sign in (#10250): until one of its
   * private users has, every page but the sign-in pages sends them to Sign
   * In - the server answers nothing of the dashboard before - and once they
   * have, Sign In and Forgot password send them on to the dashboard. A
   * reset link's page stays: somebody signed in may still choose a password.
   */
  const currentPath: string = Navigation.getCurrentPath().toString();

  if (
    dashboardId &&
    isSignInRequired &&
    !signedInAs &&
    !PublicDashboardUtil.isAuthPath(currentPath)
  ) {
    PublicDashboardUtil.navigateToSignInPage();
    return <AuthPageSkeleton fields={2} />;
  }

  if (
    dashboardId &&
    isSignInRequired &&
    signedInAs &&
    (currentPath.endsWith(PUBLIC_DASHBOARD_SIGN_IN_PATH) ||
      currentPath.endsWith(PUBLIC_DASHBOARD_FORGOT_PASSWORD_PATH))
  ) {
    PublicDashboardUtil.navigateAfterSignIn();
    return <PageSkeleton />;
  }

  // Who is signed in, for the dashboard's Sign Out.
  const signedIn: DashboardSignedInVisitor | null =
    dashboardId && isSignInRequired && signedInAs
      ? {
          email: signedInAs,
          onSignOut: async (): Promise<void> => {
            await PublicDashboardSignIn.signOut(dashboardId);
            Navigation.navigate(
              new Route(
                PublicDashboardUtil.withLinkTheme(
                  PublicDashboardUtil.getPagePath(
                    PUBLIC_DASHBOARD_SIGN_IN_PATH,
                  ),
                ),
              ),
              { forceNavigate: true },
            );
          },
        }
      : null;

  const signInPage: JSX.Element = (
    <SignInPage dashboardName={dashboardName} initialError={signInError} />
  );

  const forgotPasswordPage: JSX.Element = (
    <ForgotPasswordPage dashboardName={dashboardName} />
  );

  const resetPasswordPage: JSX.Element = (
    <ResetPasswordPage dashboardName={dashboardName} />
  );

  return (
    <Suspense fallback={<PageSkeleton />}>
      <Routes>
        {/* Live routes (custom domain) */}
        <PageRoute
          path={RouteMap[PageMap.OVERVIEW]?.toString() || ""}
          element={
            dashboardId ? (
              <DashboardViewPage
                dashboardId={dashboardId}
                signedIn={signedIn}
              />
            ) : (
              <NotFoundPage />
            )
          }
        />

        <PageRoute
          path={RouteMap[PageMap.SIGN_IN]?.toString() || ""}
          element={signInPage}
        />

        <PageRoute
          path={RouteMap[PageMap.FORGOT_PASSWORD]?.toString() || ""}
          element={forgotPasswordPage}
        />

        <PageRoute
          path={RouteMap[PageMap.RESET_PASSWORD]?.toString() || ""}
          element={resetPasswordPage}
        />

        <PageRoute
          path={PUBLIC_DASHBOARD_RESET_PASSWORD_PATH}
          element={resetPasswordPage}
        />

        <PageRoute
          path={RouteMap[PageMap.MASTER_PASSWORD]?.toString() || ""}
          element={
            <MasterPassword
              dashboardName={dashboardName}
              logoUrl={dashboardLogoUrl}
            />
          }
        />

        <PageRoute
          path={RouteMap[PageMap.FORBIDDEN]?.toString() || ""}
          element={<ForbiddenPage />}
        />

        {/* Preview routes (via /public-dashboard/:dashboardId) */}
        <PageRoute
          path={RouteMap[PageMap.PREVIEW_OVERVIEW]?.toString() || ""}
          element={
            dashboardId ? (
              <DashboardViewPage
                dashboardId={dashboardId}
                signedIn={signedIn}
              />
            ) : (
              <NotFoundPage />
            )
          }
        />

        <PageRoute
          path={RouteMap[PageMap.PREVIEW_SIGN_IN]?.toString() || ""}
          element={signInPage}
        />

        <PageRoute
          path={RouteMap[PageMap.PREVIEW_FORGOT_PASSWORD]?.toString() || ""}
          element={forgotPasswordPage}
        />

        <PageRoute
          path={RouteMap[PageMap.PREVIEW_RESET_PASSWORD]?.toString() || ""}
          element={resetPasswordPage}
        />

        <PageRoute
          path={`/public-dashboard/:dashboardId${PUBLIC_DASHBOARD_RESET_PASSWORD_PATH}`}
          element={resetPasswordPage}
        />

        <PageRoute
          path={RouteMap[PageMap.PREVIEW_MASTER_PASSWORD]?.toString() || ""}
          element={
            <MasterPassword
              dashboardName={dashboardName}
              logoUrl={dashboardLogoUrl}
            />
          }
        />

        <PageRoute
          path={RouteMap[PageMap.PREVIEW_FORBIDDEN]?.toString() || ""}
          element={<ForbiddenPage />}
        />

        {/* Catch-all */}
        <PageRoute path="*" element={<NotFoundPage />} />
      </Routes>
    </Suspense>
  );
};

export default App;
