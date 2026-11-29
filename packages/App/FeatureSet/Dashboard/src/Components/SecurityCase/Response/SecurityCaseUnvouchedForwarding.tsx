import AppLink from "../../AppLink/AppLink";
import {
  TRUSTED_AUTOMATICALLY_TITLE,
  TRUSTED_PROXIES_TITLE,
} from "../../SecurityEvents/SecurityTrustedProxiesCopy";
import {
  TrustedProxiesAccess,
  getTrustedAutomaticallyRoute,
  getTrustedProxiesRoute,
} from "../../SecurityEvents/TrustedProxies/TrustedProxiesPlaces";
import {
  UNVOUCHED_PROXY_ASK_TO_LIST_IT,
  UNVOUCHED_PROXY_LIST_IT,
  UNVOUCHED_PROXY_NEVER_TRUSTED,
  UNVOUCHED_PROXY_NOT_TRUSTED,
  UNVOUCHED_PROXY_PASSES_ON,
  UNVOUCHED_PROXY_TARGET,
  UNVOUCHED_PROXY_TARGET_UNKNOWN,
} from "../../SecurityEvents/UnvouchedProxyCopy";
import { SECURITY_CASE_RESPONSE_TEST_IDS } from "./SecurityCaseResponseCopy";
import Route from "Common/Types/API/Route";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { ResponseUnvouchedForwarding } from "Common/Utils/SecurityCase/ResponsePlan/ResponsePlanTypes";
import { UnvouchedProxyReason } from "Common/Utils/SecurityEvent/ClientAddressTrust";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * BESIDE A CASE'S BLOCK OF AN ADDRESS THAT CAME THROUGH A PROXY NOTHING
 * VOUCHES FOR (#11498).
 *
 * Nothing blocks such an address automatically (#11389): an automatic
 * response leaves it for a person, and a playbook's block waits for one.
 * A person who blocks it from the Response Plan decides for themselves, so
 * the step says what they need to: through which proxy it came and why the
 * project does not trust that proxy - the client may have written the
 * address - and how to trust it, worded by what the reader may do with
 * Trusted Proxies (Security Events > Connections, under More settings):
 *
 *   - one who may change it is told to list the proxy there, a link that
 *     opens the fold at the list;
 *   - one who may see it, not change it, who may - a link to look;
 *   - one who may not see it, the same words, with no link.
 *
 * A proxy that is where a load balancer of the project's that passes on
 * what a client wrote connects from is never trusted, even listed: the
 * step says so, and links to Trusted Automatically, which says why. Proxies
 * the events cannot all name get no way to trust them.
 */

const LINK_CLASS_NAME: string =
  "font-medium text-indigo-600 hover:text-indigo-700 hover:underline";

// The step's first line: through which proxy the address came, and why it is not trusted.
export function describeUnvouchedForwarding(
  forwarding: ResponseUnvouchedForwarding,
  translator: Translator,
): string {
  switch (forwarding.reason) {
    case UnvouchedProxyReason.Unnamed:
      return (
        translator.translateText(UNVOUCHED_PROXY_TARGET_UNKNOWN) ||
        UNVOUCHED_PROXY_TARGET_UNKNOWN
      );
    case UnvouchedProxyReason.PassesOn:
      return translator.translateTemplate(UNVOUCHED_PROXY_PASSES_ON, {
        proxy: forwarding.proxy,
      });
    case UnvouchedProxyReason.NotTrusted:
      return translator.translateTemplate(UNVOUCHED_PROXY_NOT_TRUSTED, {
        proxy: forwarding.proxy,
      });
    case UnvouchedProxyReason.PrivateUnlisted:
    default:
      return translator.translateTemplate(UNVOUCHED_PROXY_TARGET, {
        proxy: forwarding.proxy,
      });
  }
}

// A card's title, a link to it under Connections when the reader may see it.
function CardLink(props: {
  title: string;
  route: Route;
  isLinked: boolean;
}): ReactElement {
  const translator: Translator = useTranslator();
  const title: string = translator.translateText(props.title) || props.title;

  if (!props.isLinked) {
    return <span className="font-medium">{title}</span>;
  }

  return (
    <AppLink
      to={props.route}
      className={LINK_CLASS_NAME}
      dataTestId={SECURITY_CASE_RESPONSE_TEST_IDS.unvouchedLink}
    >
      {title}
    </AppLink>
  );
}

export interface ComponentProps {
  forwarding: ResponseUnvouchedForwarding;
  access: TrustedProxiesAccess;
}

const SecurityCaseUnvouchedForwarding: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const reason: UnvouchedProxyReason = props.forwarding.reason;

  // How to trust it: none for proxies that cannot be named.
  const howToTrust: ReactElement = ((): ReactElement => {
    if (reason === UnvouchedProxyReason.Unnamed) {
      return <></>;
    }

    if (reason === UnvouchedProxyReason.PassesOn) {
      return (
        <TranslatedSentence
          template={UNVOUCHED_PROXY_NEVER_TRUSTED}
          slots={{
            trustedAutomatically: (
              <CardLink
                title={TRUSTED_AUTOMATICALLY_TITLE}
                route={getTrustedAutomaticallyRoute()}
                isLinked={props.access.mayRead}
              />
            ),
          }}
        />
      );
    }

    return (
      <TranslatedSentence
        template={
          props.access.mayUpdate
            ? UNVOUCHED_PROXY_LIST_IT
            : UNVOUCHED_PROXY_ASK_TO_LIST_IT
        }
        slots={{
          trustedProxies: (
            <CardLink
              title={TRUSTED_PROXIES_TITLE}
              route={getTrustedProxiesRoute()}
              isLinked={props.access.mayRead}
            />
          ),
        }}
      />
    );
  })();

  return (
    <div
      className="space-y-0.5 text-xs"
      data-testid={SECURITY_CASE_RESPONSE_TEST_IDS.unvouched}
      data-reason={reason}
    >
      <p className="break-words text-amber-700">
        {describeUnvouchedForwarding(props.forwarding, translator)}
      </p>
      {reason === UnvouchedProxyReason.Unnamed ? (
        <></>
      ) : (
        <p
          className="break-words text-gray-600"
          data-testid={SECURITY_CASE_RESPONSE_TEST_IDS.unvouchedHowTo}
        >
          {howToTrust}
        </p>
      )}
    </div>
  );
};

export default SecurityCaseUnvouchedForwarding;
