import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * THE WORDS FOR AN ADDRESS THAT CAME THROUGH A PROXY NOTHING VOUCHES FOR
 * (#11389, #11498).
 *
 * A private address the project has not listed as a proxy may be a TCP
 * proxy that passed on the X-Forwarded-For the client wrote, so the client
 * may have written the address. Nothing blocks one automatically: a
 * playbook's run card says so of the Block Address target that waits for a
 * person, and a case's Response Plan says it beside the address's block -
 * which proxy, why it is not trusted, and how to trust it - before the
 * person blocks it.
 */

// A private address nobody listed (UnvouchedProxyReason.PrivateUnlisted).
export const UNVOUCHED_PROXY_TARGET: string = translationKey(
  "Came through {{proxy}}, a private address you haven't listed as a proxy: the client may have written this address",
);

// Proxies the events cannot all name (UnvouchedProxyReason.Unnamed).
export const UNVOUCHED_PROXY_TARGET_UNKNOWN: string = translationKey(
  "Came through proxies OneUptime can't name: the client may have written this address",
);

// Where a load balancer of the project's that passes on what a client wrote connects from (UnvouchedProxyReason.PassesOn).
export const UNVOUCHED_PROXY_PASSES_ON: string = translationKey(
  "Came through {{proxy}}, where one of your load balancers that works at the TCP level connects from: the client may have written this address",
);

// An address that is none of the project's trusted proxies now (UnvouchedProxyReason.NotTrusted).
export const UNVOUCHED_PROXY_NOT_TRUSTED: string = translationKey(
  "Came through {{proxy}}, which isn't one of your trusted proxies now: the client may have written this address",
);

/*
 * How to trust the proxy, worded by what the reader may do with Trusted
 * Proxies (Project.securityTrustedProxies, which a Project Owner, a Project
 * Admin or a Security Admin edits): list it, or ask one of them to.
 */
export const UNVOUCHED_PROXY_LIST_IT: string = translationKey(
  "If it's your HTTP proxy, list it under {{trustedProxies}}.",
);

export const UNVOUCHED_PROXY_ASK_TO_LIST_IT: string = translationKey(
  "If it's your HTTP proxy, a Project Owner, Project Admin or Security Admin can list it under {{trustedProxies}}.",
);

// A load balancer's that passes on what a client wrote: listing it would not help.
export const UNVOUCHED_PROXY_NEVER_TRUSTED: string = translationKey(
  "OneUptime never trusts it, even listed: {{trustedAutomatically}} says why.",
);
