import { translationKey } from "../Translator";
import {
  SecurityBlockAction,
  SecurityBlockIndicatorType,
} from "./SecurityBlock";
import { SecurityBlockReason } from "./SecurityBlockReason";

/*
 * HOW CROWDSEC HOLDS A BLOCK, AND WHICH OF ITS BOUNCERS ENFORCE IT
 * (#11158, #11516, #11520), in the reader's language.
 *
 * OneUptime makes a decision in CrowdSec's Local API for each block it
 * holds there, and CrowdSec's bouncers enforce it where they run. Not every
 * bouncer enforces every decision, as their sources say (CrowdSec v1.8.2 and
 * its bouncers of the same time):
 *
 *   - a ban of an address or a range: every bouncer;
 *   - a captcha (Challenge with a captcha on the connection): the nginx and
 *     OpenResty bouncers show one once they have a captcha provider's keys,
 *     and ban until then (their FALLBACK_REMEDIATION, ban by default); the
 *     Traefik bouncer once its captcha provider is set, banning until then;
 *     the Cloudflare Worker bouncer shows Turnstile in a zone whose actions
 *     include captcha. The firewall bouncer enforces bans only
 *     (supported_decisions_types: [ban]), and lets the address through;
 *   - a decision of scope AS, a whole network: only a bouncer that asks
 *     LAPI for AS decisions reads it - the Cloudflare Worker bouncer, which
 *     matches it against each request's AS. The firewall, nginx, OpenResty
 *     and Traefik bouncers read addresses and ranges alone (their stream
 *     asks for no scopes, so LAPI hands them Ip and Range decisions).
 *
 * So a block's Enforced At says what CrowdSec holds it as, and the
 * bouncers that do not enforce it, where any do not. And a block CrowdSec
 * does not hold says why, as the sentences below, which the destination
 * puts on the block's row and the Dashboard words.
 */

// What a block's row says, after "Not applied: ", when CrowdSec does not hold it.
export const CROWDSEC_NOT_HELD_SENTENCES: {
  cannotChallenge: string;
  networksOnly: string;
  allowlist: string;
} = {
  cannotChallenge: translationKey(
    "OneUptime challenges through CrowdSec only once its connection's Challenge with a captcha is on",
  ),
  networksOnly: translationKey(
    "OneUptime bans addresses, ranges and networks by their AS in CrowdSec, nothing else",
  ),
  allowlist: translationKey(
    "CrowdSec's allowlist {{allowlist}} holds {{value}}",
  ),
};

export function crowdSecCannotChallengeReason(): SecurityBlockReason {
  return { template: CROWDSEC_NOT_HELD_SENTENCES.cannotChallenge };
}

export function crowdSecNetworksOnlyReason(): SecurityBlockReason {
  return { template: CROWDSEC_NOT_HELD_SENTENCES.networksOnly };
}

export function crowdSecAllowlistReason(data: {
  value: string;
  allowlist: string;
}): SecurityBlockReason {
  return {
    template: CROWDSEC_NOT_HELD_SENTENCES.allowlist,
    values: { allowlist: data.allowlist || "(unnamed)", value: data.value },
  };
}

// What CrowdSec holds a block as.
export enum CrowdSecHeldAs {
  Ban = "Ban",
  Captcha = "Captcha",
  NetworkBan = "NetworkBan",
  NetworkCaptcha = "NetworkCaptcha",
}

/*
 * What a block's chip says on hover where CrowdSec holds it: the decision,
 * when it was last read back there, and the bouncers that do not enforce
 * it. {{network}} is the AS as blocks write it ("AS64500").
 */
export const CROWDSEC_HELD_AS_TOOLTIPS: Readonly<
  Record<CrowdSecHeldAs, string>
> = {
  [CrowdSecHeldAs.Ban]: translationKey(
    "{{destination}} holds this block as a ban decision. Last confirmed {{time}}.",
  ),
  [CrowdSecHeldAs.Captcha]: translationKey(
    "{{destination}} holds this block as a captcha decision. Last confirmed {{time}}. Its nginx, OpenResty, Traefik and Cloudflare Worker bouncers show a captcha; its firewall bouncer cannot, and lets the address through.",
  ),
  [CrowdSecHeldAs.NetworkBan]: translationKey(
    "{{destination}} holds this block as a ban of {{network}}. Last confirmed {{time}}. Only a bouncer that reads AS decisions enforces it, such as the Cloudflare Worker bouncer; the firewall, nginx, OpenResty and Traefik bouncers do not.",
  ),
  [CrowdSecHeldAs.NetworkCaptcha]: translationKey(
    "{{destination}} holds this block as a captcha decision for {{network}}. Last confirmed {{time}}. Only a bouncer that reads AS decisions shows it, such as the Cloudflare Worker bouncer; the firewall, nginx, OpenResty and Traefik bouncers do not.",
  ),
};

/*
 * What CrowdSec holds a block as, from what the block blocks and what
 * CrowdSec is to do with it (getSecurityBlockActionAt): a ban or a captcha,
 * of an address or a range, or of a whole network by its AS.
 */
export function getCrowdSecHeldAs(data: {
  indicatorType: SecurityBlockIndicatorType | string | undefined | null;
  action: SecurityBlockAction | string | undefined | null;
}): CrowdSecHeldAs {
  const isChallenge: boolean = data.action === SecurityBlockAction.Challenge;

  if (data.indicatorType === SecurityBlockIndicatorType.Asn) {
    return isChallenge
      ? CrowdSecHeldAs.NetworkCaptcha
      : CrowdSecHeldAs.NetworkBan;
  }

  return isChallenge ? CrowdSecHeldAs.Captcha : CrowdSecHeldAs.Ban;
}
