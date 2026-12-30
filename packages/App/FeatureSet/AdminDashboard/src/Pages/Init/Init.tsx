import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import {
  ServerHealthFindingCounts,
  ServerSendingStatusAnswer,
} from "Common/Types/ServerSending/ServerSendingStatus";
import PageLoader from "Common/UI/Components/Loader/PageLoader";
import Page from "Common/UI/Components/Page/Page";
import { BILLING_ENABLED } from "Common/UI/Config";
import Navigation from "Common/UI/Utils/Navigation";
import ServerSendingStatusLoader from "Common/UI/Utils/ServerSending";
import { isServerSetupOpen } from "Common/UI/Utils/ServerSetupChecklistRequest";
import React, { FunctionComponent, ReactElement, useEffect } from "react";

/*
 * Where /admin lands. While a required check of the server's setup is still
 * open - email, HTTPS, who can sign up - on a self-hosted server, that is
 * Server setup: a new server's first admin is shown what is left without
 * having to find it. Once it is set up, while OneUptime Health's latest
 * check finds something to fix (#12790), OneUptime Health: a failed
 * migration or an expired certificate is the first thing seen. Otherwise,
 * or when neither can be read, Users, as before.
 */
export const getInitialPage: (
  isSetupOpen: boolean,
  health?: ServerHealthFindingCounts | null | undefined,
) => PageMap = (
  isSetupOpen: boolean,
  health?: ServerHealthFindingCounts | null | undefined,
): PageMap => {
  if (!BILLING_ENABLED && isSetupOpen) {
    return PageMap.SERVER_SETUP;
  }

  if (health && health.fixCount > 0) {
    return PageMap.HEALTH;
  }

  return PageMap.USERS;
};

const Init: FunctionComponent = (): ReactElement => {
  useEffect(() => {
    let isCurrent: boolean = true;

    const isSetupOpen: Promise<boolean> = (
      BILLING_ENABLED ? Promise.resolve(false) : isServerSetupOpen()
    ).catch((): boolean => {
      return false;
    });

    // The read every page's banner shares (#12790): no request of its own.
    const status: Promise<ServerSendingStatusAnswer | null> =
      ServerSendingStatusLoader.load().catch((): null => {
        return null;
      });

    Promise.all([isSetupOpen, status])
      .then(
        ([isOpen, sending]: [
          boolean,
          ServerSendingStatusAnswer | null,
        ]): void => {
          if (!isCurrent) {
            return;
          }

          Navigation.navigate(
            RouteMap[getInitialPage(isOpen, sending?.health)] as Route,
            {
              forceNavigate: true,
            },
          );
        },
      )
      .catch((): void => {
        // Navigation does not throw.
      });

    return () => {
      isCurrent = false;
    };
  }, []);

  return (
    <Page title={""} breadcrumbLinks={[]}>
      <PageLoader isVisible={true} />
    </Page>
  );
};

export default Init;
