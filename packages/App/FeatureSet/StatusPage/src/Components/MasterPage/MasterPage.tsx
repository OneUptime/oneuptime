import API from "../../Utils/API";
import { LOGIN_CODE_EXCHANGE_API_URL } from "../../Utils/ApiPaths";
import { STATUS_PAGE_API_URL } from "../../Utils/Config";
import LoginUtil from "../../Utils/Login";
import LoginCodeUtil from "../../Utils/LoginCode";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import RouteParams from "../../Utils/RouteParams";
import StatusPageUtil from "../../Utils/StatusPage";
import {
  getStatusPageImageUrl,
  StatusPageImageRoute,
} from "../../Utils/StatusPageImages";
import UserUtil from "../../Utils/User";
import {
  canRenderStatusPageCustomHtml,
  canUseStatusPageCustomizations,
  getPermittedStatusPageCustomization,
  releaseCredentialsBeforeCustomCode,
} from "../../Utils/StatusPageCustomizations";
import StatusPageSubscriberUnsubscribe from "Common/Types/StatusPage/StatusPageSubscriberUnsubscribe";
import {
  BootstrappedStatusPage,
  getBootstrappedStatusPage,
  STATUS_PAGE_BOOTSTRAP_GLOBAL,
} from "Common/Types/StatusPage/StatusPageBootstrap";
import {
  isOverviewAddress,
  startOverviewReadAhead,
} from "../../Utils/OverviewRead";
import {
  AddressNotSetUpError,
  AddressNotSetUpFacts,
  getAddressNotSetUpFacts,
  isNoStatusPageAnswer,
} from "../../Utils/AddressNotSetUp";
import Banner from "../Banner/Banner";
import Footer from "../Footer/Footer";
import Header from "../Header/Header";
import NavBar from "../NavBar/NavBar";
import {
  getAllSubscribePages,
  getFirstEnabledSubscribePage,
} from "../../Pages/Subscribe/FirstEnabledSubscribeChannel";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import Link from "Common/Types/Link";
import ObjectID from "Common/Types/ObjectID";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { ShellSkeleton } from "../Skeleton/PageSkeletons";
import MasterPage from "Common/UI/Components/MasterPage/MasterPage";
import { BILLING_ENABLED, HOST, env } from "Common/UI/Config";
import Navigation from "Common/UI/Utils/Navigation";
import React, {
  FunctionComponent,
  lazy,
  ReactElement,
  Suspense,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import useAsyncEffect from "use-async-effect";
import { useTranslation } from "react-i18next";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPagePrivateUser from "Common/Models/DatabaseModels/StatusPagePrivateUser";
import { applyStatusPageLanguageSettings } from "../../Utils/i18n";
import StatusPageThemeUtil from "../../Utils/StatusPageTheme";
import { parseStatusPageTheme } from "Common/Types/StatusPage/StatusPageTheme";
import { parseStatusPageVisualTheme } from "Common/Types/StatusPage/StatusPageVisualTheme";
import PublicPageTheme from "Common/Types/Theme/PublicPageTheme";

/*
 * The page an address shows when nothing is set up there (AddressNotSetUp):
 * drawn only where no status page answers - a new install opened at its
 * server's address, say - and never on a status page a visitor opens. So it
 * is a file of its own, which that address loads, with the page's loading
 * shape in its place until it arrives (about 1 KiB gzipped of every status
 * page's first load, packages/Common/Scripts/first-load-budgets.js).
 */
type AddressNotSetUpModule =
  typeof import("../AddressNotSetUp/AddressNotSetUp");

const AddressNotSetUp: React.LazyExoticComponent<
  AddressNotSetUpModule["default"]
> = lazy((): Promise<AddressNotSetUpModule> => {
  return import("../AddressNotSetUp/AddressNotSetUp");
});

export interface ComponentProps {
  children: ReactElement | Array<ReactElement>;
  isLoading?: boolean | undefined;
  error?: string | undefined;
  onLoadComplete: (masterPage: JSONObject) => void;
  isPreview: boolean;
  isPrivateStatusPage: boolean;
  enableEmailSubscribers: boolean;
  enableSMSSubscribers: boolean;
  enableSlackSubscribers?: boolean;
  enableMicrosoftTeamsSubscribers?: boolean;
  enableWebhookSubscribers?: boolean;
}

const DashboardMasterPage: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string | null>(null);
  // Nothing is set up at the address the page was opened at.
  const [addressNotSetUp, setAddressNotSetUp] =
    useState<AddressNotSetUpFacts | null>(null);
  const [masterPageData, setMasterPageData] = useState<JSONObject | null>(null);

  const [statusPageId, setStatusPageId] = useState<ObjectID | null>(null);

  const [headerHtml, setHeaderHtml] = useState<null | string>(null);
  const [footerHtml, setFooterHTML] = useState<null | string>(null);
  const [customCss, setCustomCss] = useState<null | string>(null);
  const [allowStatusPageCustomizations, setAllowStatusPageCustomizations] =
    useState<boolean>(false);

  const [statusPage, setStatusPage] = useState<StatusPage | null>(null);
  const [loginCode] = useState<string | null>(() => {
    return LoginCodeUtil.peek();
  });
  const loginCodeExchangeStarted: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const [hidePoweredByOneUptimeBranding, setHidePoweredByOneUptimeBranding] =
    useState<boolean>(false);

  const canRenderCustomizations: boolean = canUseStatusPageCustomizations({
    allowStatusPageCustomizations: allowStatusPageCustomizations,
    isPreview: props.isPreview,
  });

  /*
   * The address now names another status page than the one this tab loaded
   * - a move inside the app to another page's address. That page is opened
   * in full, with its own name, theme, navigation and sign-in, rather than
   * drawn inside this page's (#5277).
   */
  const isAddressOfAnotherStatusPage: boolean =
    !isLoading && StatusPageUtil.isAddressOfAnotherStatusPage();

  useEffect(() => {
    if (isAddressOfAnotherStatusPage) {
      Navigation.reload();
    }
  }, [isAddressOfAnotherStatusPage]);

  /*
   * Pages shown on their own, without the page's header, navigation and
   * footer: the sign-in pages, the unsubscribe page, and - on a private
   * status page when the visitor has not signed in - token-authenticated
   * subscription confirmation and management pages, so nothing of the
   * private page's chrome or custom HTML is exposed.
   */
  const currentRoutePath: string = Navigation.getCurrentRoute().toString();
  const isPrivateVisitorSignedIn: boolean = Boolean(
    statusPageId &&
      (UserUtil.isLoggedIn(statusPageId) ||
        (StatusPageUtil.requiresMasterPassword() &&
          StatusPageUtil.isMasterPasswordValidated())),
  );
  const isTokenSubscriptionPage: boolean =
    currentRoutePath.includes("/confirm-subscription") ||
    currentRoutePath.includes(
      `/${StatusPageSubscriberUnsubscribe.MANAGE_PAGE_ROUTE_SEGMENT}`,
    );
  const isShownOnItsOwn: boolean =
    Navigation.getCurrentRoute().toString().includes("login") ||
    Navigation.getCurrentRoute().toString().includes("forgot-password") ||
    Navigation.getCurrentRoute().toString().includes("reset-password") ||
    Navigation.getCurrentRoute().toString().includes("sso") ||
    Navigation.getCurrentRoute().toString().includes("magic-link") ||
    Navigation.getCurrentRoute().toString().includes("forbidden") ||
    Navigation.getCurrentRoute().toString().includes("master-password") ||
    Navigation.getCurrentRoute().toString().includes("/unsubscribe") ||
    (props.isPrivateStatusPage &&
      !isPrivateVisitorSignedIn &&
      isTokenSubscriptionPage);

  /*
   * The page's custom header and footer HTML, where it may show: never on a
   * page that works with a credential from a link (a subscription's manage
   * page), since custom HTML can run script (canRenderStatusPageCustomHtml).
   */
  const canRenderCustomHtml: boolean = canRenderStatusPageCustomHtml({
    context: {
      allowStatusPageCustomizations: allowStatusPageCustomizations,
      isPreview: props.isPreview,
    },
    pathname: Navigation.getCurrentRoute().toString(),
  });

  const showsCustomHtml: boolean =
    !isShownOnItsOwn &&
    canRenderCustomHtml &&
    Boolean(headerHtml || footerHtml);

  /*
   * Before that HTML is in the page - before any script it carries can run -
   * the tab lets go of the credential a link left with it: leaving the manage
   * page for the rest of the page drops it (releaseCredentialsBeforeCustomCode).
   * A layout effect, so it runs in the same task as the render that adds the
   * HTML, ahead of any of its handlers.
   */
  useLayoutEffect(() => {
    if (showsCustomHtml) {
      releaseCredentialsBeforeCustomCode();
    }
  }, [showsCustomHtml]);

  useEffect(() => {
    if (!loginCode || !statusPageId || loginCodeExchangeStarted.current) {
      return;
    }

    const loginCodeToExchange: string | null = LoginCodeUtil.consume();

    if (!loginCodeToExchange) {
      return;
    }

    loginCodeExchangeStarted.current = true;

    const exchangeLoginCode: () => Promise<void> = async (): Promise<void> => {
      const overviewRoute: Route = props.isPreview
        ? RouteUtil.populateRouteParams(
            RouteMap[PageMap.PREVIEW_OVERVIEW]!,
            statusPageId,
          )
        : RouteUtil.populateRouteParams(
            RouteMap[PageMap.OVERVIEW]!,
            statusPageId,
          );

      try {
        const response: HTTPResponse<JSONObject> = await API.post<JSONObject>({
          url: URL.fromURL(LOGIN_CODE_EXCHANGE_API_URL).addRoute(
            `/${statusPageId.toString()}`,
          ),
          data: { loginCode: loginCodeToExchange },
        });

        if (response.isFailure()) {
          return;
        }

        const user: StatusPagePrivateUser = BaseModel.fromJSONObject(
          response.data,
          StatusPagePrivateUser,
        );

        LoginUtil.login({ user });

        return Navigation.navigate(overviewRoute, { forceNavigate: true });
      } catch {
        return;
      }
    };

    void exchangeLoginCode();
  }, [statusPageId, loginCode]);

  useEffect(() => {
    if (loginCode || Navigation.getQueryStringByName("token")) {
      Navigation.setQueryString({ loginCode: null, token: null });
    }
  }, [loginCode]);

  useEffect(() => {
    if (!canRenderCustomizations || !customCss) {
      return;
    }

    const style: HTMLStyleElement = document.createElement("style");
    style.innerText = customCss;
    document.head.appendChild(style);

    return () => {
      style.remove();
    };
  }, [canRenderCustomizations, customCss]);

  /*
   * The page this address is, as the server that rendered the page's HTML
   * found it a moment before (StatusPageBootstrap, #12396), and whether
   * anyone may read it. Only at the address it was found by.
   */
  const getBootstrappedPage: () => BootstrappedStatusPage | null =
    (): BootstrappedStatusPage | null => {
      return getBootstrappedStatusPage({
        bootstrap: (window as unknown as Record<string, unknown>)[
          STATUS_PAGE_BOOTSTRAP_GLOBAL
        ],
        hostname: Navigation.getHostname().toString(),
      });
    };

  type GetIdFunction = () => Promise<ObjectID>;

  const getId: GetIdFunction = async (): Promise<ObjectID> => {
    if (StatusPageUtil.isPreviewPage()) {
      const id: string | null = Navigation.getParamByName(
        RouteParams.StatusPageId,
        RouteMap[PageMap.PREVIEW_OVERVIEW]!,
      );
      if (id) {
        /*
         * Nothing but an id passes: every request of this tab has it in its
         * path, and the answer to the first is taken for the page's settings.
         */
        const idInAddress: ObjectID | null = Navigation.parseIdParam(id);

        if (!idInAddress) {
          throw new BadDataException(t("errors.notFound.title"));
        }

        return idInAddress;
      }
    }

    /*
     * The page this address is, as its HTML names it: the page's settings
     * are asked for at once, with no round trip to the API first. Anywhere
     * but the address it was found by, the API is asked.
     */
    const bootstrappedPage: BootstrappedStatusPage | null =
      getBootstrappedPage();

    if (bootstrappedPage) {
      return new ObjectID(bootstrappedPage.statusPageId);
    }

    // get status page id by hostname.
    const response: HTTPResponse<JSONObject> = await API.post<JSONObject>({
      url: URL.fromString(STATUS_PAGE_API_URL.toString()).addRoute(`/domain`),
      data: {
        domain: Navigation.getHostname().toString(),
      },
      headers: {},
    });

    if (response.data && response.data["statusPageId"]) {
      return new ObjectID(response.data["statusPageId"] as string);
    }

    /*
     * The API answered that no status page has this domain - an answer, not
     * a failed request (a firewall's 403, a rate limit's 429), which keeps
     * the generic error below.
     */
    if (
      response instanceof HTTPErrorResponse &&
      isNoStatusPageAnswer(response.statusCode)
    ) {
      throw new AddressNotSetUpError();
    }

    throw new BadDataException("Status Page ID not found");
  };

  useAsyncEffect(async () => {
    try {
      setIsLoading(true);

      const id: ObjectID = await getId();

      setStatusPageId(id);

      StatusPageUtil.setStatusPageId(id);

      /*
       * The overview, asked for now, beside the page's settings, rather than
       * once they have answered and the router has drawn the page
       * (Utils/OverviewRead, #12396): where the page's HTML says anyone may
       * read it, the page was opened at its overview, and no sign-in code
       * waits to be exchanged first. Any other page reads it as before,
       * once the page knows whether the visitor must sign in.
       */
      const bootstrappedPage: BootstrappedStatusPage | null =
        getBootstrappedPage();

      if (
        bootstrappedPage?.isOpenToEveryone &&
        bootstrappedPage.statusPageId === id.toString() &&
        !props.isPreview &&
        !loginCode &&
        isOverviewAddress(Navigation.getCurrentRoute().toString())
      ) {
        startOverviewReadAhead(id);
      }

      /*
       * The page's settings, read with GET (#12390). They name the page's
       * images and never carry their bytes - the header and the cover read
       * each from its own route (Utils/StatusPageImages) - and a page that
       * is for everyone sends them with an ETag that the browser, and any
       * cache in front of OneUptime, keeps for a few seconds. The POST this
       * sent before answered with every image's bytes as arrays of numbers,
       * several times the images' size, on every view, kept by nothing.
       */
      const response: HTTPResponse<JSONObject> = await API.get<JSONObject>({
        url: URL.fromString(STATUS_PAGE_API_URL.toString()).addRoute(
          `/master-page/${id.toString()}`,
        ),
      });

      // A page that could not be read says why, rather than drawing nothing.
      if (response.isFailure()) {
        throw response;
      }

      const serverAllowsStatusPageCustomizations: boolean =
        response.data["allowStatusPageCustomizations"] === true;
      const customizationContext: {
        allowStatusPageCustomizations: boolean;
        isPreview: boolean;
      } = {
        allowStatusPageCustomizations: serverAllowsStatusPageCustomizations,
        isPreview: props.isPreview,
      };

      setAllowStatusPageCustomizations(serverAllowsStatusPageCustomizations);

      setMasterPageData(response.data);

      // set status page.
      const statusPage: StatusPage = BaseModel.fromJSONObject(
        (response.data["statusPage"] as JSONObject) || [],
        StatusPage,
      );

      setStatusPage(statusPage);

      // The name every page of it names the browser tab after (#7467).
      StatusPageUtil.setStatusPageName(statusPage.pageTitle);

      /*
       * The page's theme, from its settings: what the server sent the page's
       * HTML in when it could read them, and the light page otherwise.
       */
      StatusPageThemeUtil.setPageTheme(parseStatusPageTheme(statusPage.theme));
      StatusPageThemeUtil.setVisualTheme(
        parseStatusPageVisualTheme(statusPage.visualTheme),
      );

      // Apply language settings (default language + enabled languages).
      applyStatusPageLanguageSettings({
        defaultLanguage: statusPage.defaultLanguage || null,
        enabledLanguages: statusPage.enabledLanguages || null,
      });

      setCustomCss(
        getPermittedStatusPageCustomization(
          statusPage.customCSS,
          customizationContext,
        ),
      );

      const headHtml: string | null = getPermittedStatusPageCustomization(
        statusPage.headerHTML,
        customizationContext,
      );

      const hidePoweredByOneUptimeBranding: boolean | null =
        statusPage.hidePoweredByOneUptimeBranding || false;

      setHidePoweredByOneUptimeBranding(
        Boolean(hidePoweredByOneUptimeBranding),
      );

      const footHTML: string | null = getPermittedStatusPageCustomization(
        statusPage.footerHTML,
        customizationContext,
      );

      setHeaderHtml(headHtml);
      setFooterHTML(footHTML);

      props.onLoadComplete(response.data);

      // check SSO token.

      setIsLoading(false);
    } catch (err) {
      if (err instanceof AddressNotSetUpError) {
        /*
         * No page here to read a theme from: the one the reader's device
         * asks for, so the explanation is not a white page on a dark screen.
         */
        StatusPageThemeUtil.setPageTheme(PublicPageTheme.System);
        setAddressNotSetUp(
          getAddressNotSetUpFacts({
            visitedHost: window.location.host,
            configuredHost: HOST,
            configuredProtocol: env("HTTP_PROTOCOL"),
            isSelfHosted: !BILLING_ENABLED,
          }),
        );
        setIsLoading(false);
        return;
      }

      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
    }
  }, []);

  if (isLoading || isAddressOfAnotherStatusPage) {
    return <ShellSkeleton />;
  }

  if (addressNotSetUp) {
    return (
      <Suspense fallback={<ShellSkeleton />}>
        <AddressNotSetUp facts={addressNotSetUp} />
      </Suspense>
    );
  }

  if (error) {
    return (
      <div className="flex min-h-screen items-center justify-center px-3">
        <ErrorMessage message={error} />
      </div>
    );
  }

  if (isShownOnItsOwn) {
    return <div className="flex min-h-screen flex-col">{props.children}</div>;
  }

  /*
   * Where each of the page's images is read from, by the file the page's
   * settings name: nothing for an image the page does not have.
   */
  const imageUrlOf: (
    route: StatusPageImageRoute,
    fileId: ObjectID | undefined,
  ) => string | undefined = (
    route: StatusPageImageRoute,
    fileId: ObjectID | undefined,
  ): string | undefined => {
    const fileIdText: string = fileId?.toString() || "";

    if (!statusPageId || !fileIdText) {
      return undefined;
    }

    return getStatusPageImageUrl({
      route: route,
      statusPageId: statusPageId.toString(),
      fileId: fileIdText,
    });
  };

  const logoUrl: string | undefined = imageUrlOf(
    "logo",
    statusPage?.logoFileId,
  );

  // The logo made for the dark theme, if the page has one.
  const darkLogoUrl: string | undefined = imageUrlOf(
    "dark-theme-logo",
    statusPage?.darkThemeLogoFileId,
  );

  // This page's overview, its id filled in on the preview.
  const overviewRoute: Route = RouteUtil.populateRouteParams(
    props.isPreview
      ? RouteMap[PageMap.PREVIEW_OVERVIEW]!
      : RouteMap[PageMap.OVERVIEW]!,
  );

  /*
   * The page's name as visitors read it: the server sends its Page Title,
   * else its name, as pageTitle (StatusPageAPI.readMasterPage, #7467).
   */
  const publicName: string = (statusPage?.pageTitle || "").trim();

  const links: Array<Link> = (
    (JSONFunctions.getJSONValueInPath(
      masterPageData || {},
      "headerLinks",
    ) as Array<JSONObject>) || []
  ).map((link: JSONObject) => {
    return {
      title: link["title"] as string,
      to: link["link"] as URL,
      openInNewTab: true,
    };
  });

  const coverImageUrl: string | undefined = imageUrlOf(
    "cover-image",
    statusPage?.coverImageFileId,
  );

  let subscribeRoute: Route | undefined = undefined;
  let isOnSubscribePage: boolean = false;

  if (
    statusPage?.showSubscriberPageOnStatusPage &&
    (props.enableEmailSubscribers ||
      props.enableSMSSubscribers ||
      props.enableSlackSubscribers ||
      props.enableMicrosoftTeamsSubscribers ||
      props.enableWebhookSubscribers)
  ) {
    const firstEnabledSubscribePage: PageMap | null =
      getFirstEnabledSubscribePage({
        channels: {
          enableEmailSubscribers: props.enableEmailSubscribers,
          enableSMSSubscribers: props.enableSMSSubscribers,
          enableSlackSubscribers: props.enableSlackSubscribers,
          enableMicrosoftTeamsSubscribers:
            props.enableMicrosoftTeamsSubscribers,
          enableWebhookSubscribers: props.enableWebhookSubscribers,
        },
        isPreview: props.isPreview,
      });

    if (firstEnabledSubscribePage) {
      subscribeRoute = RouteUtil.populateRouteParams(
        RouteMap[firstEnabledSubscribePage] as Route,
      );
      isOnSubscribePage = getAllSubscribePages(props.isPreview).some(
        (page: PageMap): boolean => {
          return Navigation.isOnThisPage(
            RouteUtil.populateRouteParams(RouteMap[page] as Route),
          );
        },
      );
    }
  }

  return (
    <div className="status-page-shell flex min-h-screen flex-col">
      <a
        href="#main-content"
        className="sr-only focus:not-sr-only focus:absolute focus:left-4 focus:top-4 focus:z-50 focus:rounded-md focus:bg-gray-900 focus:px-4 focus:py-2 focus:text-sm focus:font-medium focus:text-white focus:shadow-lg"
      >
        {t("a11y.skipToMainContent", {
          defaultValue: "Skip to main content",
        })}
      </a>

      {/*
       * Full-width brand masthead: customer logo/name, header links, and the
       * flush underline section strip anchor the top of every page. Stays
       * outside MasterPage so it remains visible above the offline card.
       */}
      <div className="status-page-masthead w-full border-b border-gray-200 bg-white">
        <div className="mx-auto w-full max-w-5xl px-4 sm:px-6">
          {!canRenderCustomHtml || !headerHtml ? (
            <Header
              logoUrl={logoUrl}
              darkLogoUrl={darkLogoUrl}
              logoAltText={
                statusPage?.logoAltText || publicName || t("common.statusPage")
              }
              name={publicName}
              overviewRoute={overviewRoute}
              subscribeRoute={subscribeRoute}
              isOnSubscribePage={isOnSubscribePage}
              links={links}
              onLogoClicked={() => {
                Navigation.navigate(overviewRoute);
              }}
            />
          ) : (
            <div
              dangerouslySetInnerHTML={{
                __html: headerHtml as string,
              }}
            />
          )}
          <NavBar
            isPrivateStatusPage={props.isPrivateStatusPage}
            show={true}
            isPreview={props.isPreview}
            enableEmailSubscribers={props.enableEmailSubscribers}
            enableSMSSubscribers={props.enableSMSSubscribers}
            enableSlackSubscribers={props.enableSlackSubscribers || false}
            enableMicrosoftTeamsSubscribers={
              props.enableMicrosoftTeamsSubscribers || false
            }
            enableWebhookSubscribers={props.enableWebhookSubscribers || false}
            showIncidentsOnStatusPage={
              statusPage?.showIncidentsOnStatusPage || false
            }
            showAnnouncementsOnStatusPage={
              statusPage?.showAnnouncementsOnStatusPage || false
            }
            showScheduledMaintenanceEventsOnStatusPage={
              statusPage?.showScheduledMaintenanceEventsOnStatusPage || false
            }
            showSubscriberPageOnStatusPage={
              statusPage?.showSubscriberPageOnStatusPage || false
            }
            hasForms={masterPageData?.["hasForms"] === true}
          />
        </div>
      </div>

      <MasterPage
        makeTopSectionUnstick={true}
        isLoading={props.isLoading || false}
        error={props.error || ""}
        disableMainContentWrapper={true}
        className="flex grow flex-col"
      >
        <>
          <div className="mx-auto flex w-full max-w-5xl grow flex-col px-4 sm:px-6">
            <Banner
              imageUrl={coverImageUrl}
              alt={statusPage?.coverImageAltText || ""}
            />
            <main
              id="main-content"
              tabIndex={-1}
              className="grow focus:outline-none"
            >
              {props.children}
            </main>
          </div>
          {!canRenderCustomHtml || !footerHtml ? (
            <Footer
              hidePoweredByOneUptimeBranding={hidePoweredByOneUptimeBranding}
              enabledLanguages={statusPage?.enabledLanguages || null}
              isPrivateStatusPage={props.isPrivateStatusPage}
              isPreview={props.isPreview}
              className="status-page-footer-band mt-auto w-full border-t border-gray-200 bg-white"
              innerClassName="mx-auto w-full max-w-5xl px-4 py-7 sm:px-6 sm:py-8"
              copyright={
                (JSONFunctions.getJSONValueInPath(
                  masterPageData || {},
                  "statusPage.copyrightText",
                ) as string) || ""
              }
              links={(
                (JSONFunctions.getJSONValueInPath(
                  masterPageData || {},
                  "footerLinks",
                ) as Array<JSONObject>) || []
              ).map((link: JSONObject) => {
                return {
                  title: link["title"] as string,
                  to: link["link"] as URL,
                  openInNewTab: true,
                };
              })}
            />
          ) : (
            <div className="mx-auto w-full max-w-5xl px-4 sm:px-6">
              <div
                dangerouslySetInnerHTML={{
                  __html: footerHtml as string,
                }}
              />
            </div>
          )}
        </>
      </MasterPage>
    </div>
  );
};

export default DashboardMasterPage;
