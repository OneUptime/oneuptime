import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Footer from "../Footer/Footer";
import ProjectBlocked from "../Project/ProjectBlocked";
import {
  getEndedPurchaseMarketplace,
  MarketplacePurchaseEndedCopy,
} from "../Billing/MarketplacePurchaseEnded";
import Header from "../Header/Header";
import NavBar from "../NavBar/NavBar";
import WelcomeNextStep from "../Home/WelcomeChecklist/WelcomeNextStep";
import Route from "Common/Types/API/Route";
import SubscriptionStatus, {
  SubscriptionStatusUtil,
} from "Common/Types/Billing/SubscriptionStatus";
import SSOAuthorizationException from "Common/Types/Exception/SsoAuthorizationException";
import CloudMarketplace, {
  CloudMarketplaceUtil,
} from "Common/Types/Marketplace/CloudMarketplace";
import AppLink from "../AppLink/AppLink";
import MasterPage from "Common/UI/Components/MasterPage/MasterPage";
import TopAlert, { TopAlertType } from "Common/UI/Components/TopAlert/TopAlert";
import ServerSendingTopAlert from "Common/UI/Components/ServerSending/ServerSendingTopAlert";
import ServerImpactBanner from "../ServerImpact/ServerImpactBanner";
import { DefinitionOpenedContext } from "Common/UI/Components/Glossary/DefinitionOpened";
import { recordGlossaryDefinitionOpened } from "Common/UI/Utils/GlossaryEvents";
import { ADMIN_DASHBOARD_URL, BILLING_ENABLED } from "Common/UI/Config";
import URL from "Common/Types/API/URL";
import {
  ADMIN_CALL_AND_SMS_SETTINGS_ROUTE,
  ADMIN_EMAIL_SETTINGS_ROUTE,
  ADMIN_GLOBAL_PROBES_ROUTE,
  ADMIN_HEALTH_ROUTE,
  ADMIN_PUSH_SETTINGS_ROUTE,
} from "../../Utils/ServerEmail";
import Navigation from "Common/UI/Utils/Navigation";
import Project from "Common/Models/DatabaseModels/Project";
import React, { FunctionComponent, ReactElement, useEffect } from "react";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";

export interface ComponentProps {
  children: ReactElement | Array<ReactElement>;
  isLoading: boolean;
  projects: Array<Project>;
  error: string;
  onProjectSelected: (project: Project) => void;
  showProjectModal: boolean;
  paymentMethodsCount?: number | undefined;
  onProjectModalClose: () => void;
  selectedProject: Project | null;
  hideNavBarOn: Array<Route>;
  /*
   * Called once the shell has sent the user to the project's SSO page for an
   * SSO error, so the owner of `error` can clear it. A handled error left in
   * place cannot fire the redirect again when the same failure recurs, since
   * setting the same string is not a state change.
   */
  onSsoErrorHandled?: (() => void) | undefined;
  // The header reports a project that requires SSO through this.
  onSsoAuthorizationRequired?: (() => void) | undefined;
  /*
   * A master admin blocked the selected project
   * (BlockedProject.isSelectedProjectBlocked): its pages show why instead.
   */
  isSelectedProjectBlocked?: boolean | undefined;
}

const DashboardMasterPage: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  let isOnHideNavbarPage: boolean = false;

  for (const route of props.hideNavBarOn) {
    if (Navigation.isOnThisPage(route)) {
      isOnHideNavbarPage = true;
    }
  }

  /*
   * An SSO error is a redirect to the project's SSO page, not a message. The
   * SSO route needs the project id; without one there is nowhere to send the
   * user, so the error is shown instead of being swallowed.
   */
  const shouldRedirectToSso: boolean =
    Boolean(props.error) &&
    SSOAuthorizationException.isException(props.error) &&
    Boolean(ProjectUtil.getCurrentProjectId());

  /*
   * In an effect, never during render: navigating while rendering updates the
   * router mid-render, react-router drops a navigate made before its first
   * commit, and every re-render would navigate to /sso again, including the
   * one after the user leaves it. Passive effects run after the whole tree's
   * layout effects, which is when App's navigate hook becomes usable, so this
   * works even when the error is present on the first render. Keyed on the
   * error (and on whether it can redirect yet), so re-renders never navigate
   * again.
   */
  useEffect(() => {
    if (!shouldRedirectToSso) {
      return;
    }

    Navigation.navigate(
      RouteUtil.populateRouteParams(RouteMap[PageMap.PROJECT_SSO] as Route),
    );
    props.onSsoErrorHandled?.();
  }, [props.error, shouldRedirectToSso]);

  const error: string = shouldRedirectToSso ? "" : props.error;

  /*
   * The blocked project's own pages - every route under its id - show why
   * they cannot open, with no menu of pages that would not open either. The
   * header stays, so the project picker switches to another project, and
   * the person's own pages (profile, log out, invitations) open as usual.
   */
  const showProjectBlocked: boolean =
    Boolean(props.isSelectedProjectBlocked) &&
    ProjectUtil.getProjectIdFromUrl() !== null;

  let isSubscriptionInactiveOrOverdue: boolean = false;
  let isSubscriptionOverdue: boolean = false;

  if (props.selectedProject) {
    isSubscriptionInactiveOrOverdue =
      ProjectUtil.setIsSubscriptionInactiveOrOverdue({
        paymentProviderMeteredSubscriptionStatus:
          props.selectedProject?.paymentProviderMeteredSubscriptionStatus ||
          SubscriptionStatus.Active,
        paymentProviderSubscriptionStatus:
          props.selectedProject?.paymentProviderSubscriptionStatus ||
          SubscriptionStatus.Active,
      });

    isSubscriptionOverdue =
      SubscriptionStatusUtil.isSubscriptionOverdue(
        props.selectedProject?.paymentProviderMeteredSubscriptionStatus ||
          SubscriptionStatus.Active,
      ) ||
      SubscriptionStatusUtil.isSubscriptionOverdue(
        props.selectedProject?.paymentProviderSubscriptionStatus ||
          SubscriptionStatus.Active,
      );
  }

  /*
   * A project whose marketplace purchase has ended owes no invoice: its
   * banner says what ended, and leads to where it is paid for again.
   */
  const endedMarketplace: CloudMarketplace | null = getEndedPurchaseMarketplace(
    props.selectedProject,
  );

  return (
    <div>
      {/*
       * A master admin is told, on every page, while the server cannot send
       * email, its SMS, calls or push fail (#12938), its global probes
       * have stopped reporting, or OneUptime Health finds something to fix
       * (#12790) - and where to fix it, in the Admin Dashboard. Nobody else
       * sees it.
       */}
      <ServerSendingTopAlert
        emailSettingsLink={URL.fromString(
          ADMIN_DASHBOARD_URL.toString(),
        ).addRoute(ADMIN_EMAIL_SETTINGS_ROUTE)}
        globalProbesLink={URL.fromString(
          ADMIN_DASHBOARD_URL.toString(),
        ).addRoute(ADMIN_GLOBAL_PROBES_ROUTE)}
        callAndSmsSettingsLink={URL.fromString(
          ADMIN_DASHBOARD_URL.toString(),
        ).addRoute(ADMIN_CALL_AND_SMS_SETTINGS_ROUTE)}
        pushSettingsLink={URL.fromString(
          ADMIN_DASHBOARD_URL.toString(),
        ).addRoute(ADMIN_PUSH_SETTINGS_ROUTE)}
        healthLink={URL.fromString(ADMIN_DASHBOARD_URL.toString()).addRoute(
          ADMIN_HEALTH_ROUTE,
        )}
        emailLogsLink={
          props.selectedProject?.id
            ? RouteUtil.populateRouteParams(
                RouteMap[PageMap.SETTINGS_NOTIFICATION_LOGS] as Route,
              )
            : undefined
        }
        openLinksInNewTab={true}
      />
      {/*
       * Every member of the project is told, on the pages it is about,
       * while this server is behind on storing telemetry, sending
       * notifications or checking monitors, and since when (#12798).
       * Nothing anywhere else, nor on OneUptime Cloud.
       */}
      <ServerImpactBanner />
      {BILLING_ENABLED && endedMarketplace && !showProjectBlocked && (
        <TopAlert
          alertType={TopAlertType.DANGER}
          title={translator.translateTemplate(
            MarketplacePurchaseEndedCopy.bannerTitle,
            {
              marketplace:
                CloudMarketplaceUtil.getDisplayName(endedMarketplace),
            },
          )}
          description={
            <AppLink
              className="underline"
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.SETTINGS_BILLING] as Route,
              )}
            >
              {translator.translateText(
                MarketplacePurchaseEndedCopy.bannerLink,
              ) || ""}
            </AppLink>
          }
        />
      )}
      {BILLING_ENABLED &&
        isSubscriptionInactiveOrOverdue &&
        !endedMarketplace &&
        !showProjectBlocked && (
          <TopAlert
            alertType={TopAlertType.DANGER}
            title={
              isSubscriptionOverdue
                ? "Your project will become inactive soon because some of the invoices are unpaid"
                : "Your project is not active because some invoices are unpaid. If left unpaid, your project will be deleted."
            }
            description={
              <AppLink
                className="underline"
                to={RouteUtil.populateRouteParams(
                  RouteMap[PageMap.SETTINGS_BILLING_INVOICES] as Route,
                )}
              >
                {translator.translateText(
                  "Click here to pay your unpaid invoices.",
                ) || ""}
              </AppLink>
            }
          />
        )}

      <MasterPage
        footer={<Footer />}
        header={
          <Header
            projects={props.projects}
            onProjectSelected={props.onProjectSelected}
            showProjectModal={props.showProjectModal}
            onProjectModalClose={props.onProjectModalClose}
            selectedProject={props.selectedProject || null}
            paymentMethodsCount={props.paymentMethodsCount}
            onSsoAuthorizationRequired={props.onSsoAuthorizationRequired}
          />
        }
        navBar={
          <NavBar
            show={
              props.projects.length > 0 &&
              !isOnHideNavbarPage &&
              !showProjectBlocked
            }
          />
        }
        isLoading={props.isLoading}
        error={error}
        /*
         * min-h-screen, not h-screen: the top section sticks inside this box,
         * so a fixed 100vh height caps its containing block at one viewport and
         * the header scrolls away for good once the page is longer than that.
         * The min-height still keeps the footer pushed to the bottom on short
         * pages, because <main> grows.
         */
        className="flex flex-col min-h-screen"
      >
        {showProjectBlocked ? (
          <ProjectBlocked />
        ) : (
          <>
            {/*
             * After a Welcome checklist step's record is created, the page
             * it lands on says what is next (issue #6803). Nothing anywhere
             * else.
             */}
            <WelcomeNextStep />
            {/*
             * Which dotted words people open the definition of (#7019):
             * every defined term on the Dashboard's pages tells this, and
             * it sends glossary/definition_opened where product analytics
             * is set up and the person allows it (GlossaryEvents).
             */}
            <DefinitionOpenedContext.Provider
              value={recordGlossaryDefinitionOpened}
            >
              {props.children}
            </DefinitionOpenedContext.Provider>
          </>
        )}
      </MasterPage>
    </div>
  );
};

export default DashboardMasterPage;
