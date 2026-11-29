import NetworkAddressBlockUtil, {
  NetworkAddressBlock,
} from "../../../Utils/NetworkTraffic/NetworkAddressBlock";

/*
 * WHEN CROWDSEC BANS ONE OF THE PROJECT'S OWN ADDRESSES (#11519).
 *
 * OneUptime never blocks an address the project trusts as its own - its
 * Trusted Proxies, load balancers, edges, probes, the addresses its records
 * name (SecurityProtectedAddresses) - in CrowdSec or anywhere. CrowdSec
 * makes its own decisions, though: a scenario that fires on traffic the
 * project's own proxy forwards bans the proxy's address, and every bouncer
 * that reads CrowdSec's Local API cuts off everyone behind it.
 *
 * So an alert CrowdSec sends whose decision holds such an address is said
 * plainly, at once: on its security event (the finding), and in a case of
 * its own that tells the project's security owners, with the fix - lift the
 * ban, which OneUptime does in one click where the connection may change
 * CrowdSec, and allowlist the address in CrowdSec so it is never banned
 * again. Here are the words both read it by, and the commands the fix
 * gives; the server finds them (CrowdSecOwnAddressBans), the case's
 * Response Plan offers them.
 */

// The rule name of the detection: what the case's Response Plan knows it by.
export const CROWDSEC_OWN_ADDRESS_RULE_NAME: string =
  "CrowdSec banned your own address";

// What the finding says of itself: the address, what protects it, in English.
export const CROWDSEC_OWN_ADDRESS_ATTRIBUTE: string =
  "oneuptime.crowdsec.own_address";
export const CROWDSEC_OWN_ADDRESS_SOURCE_ATTRIBUTE: string =
  "oneuptime.crowdsec.own_address.source";
export const CROWDSEC_OWN_ADDRESS_REASON_ATTRIBUTE: string =
  "oneuptime.crowdsec.own_address.reason";

/*
 * The CrowdSec allowlist the fix adds the address to (CrowdSec 1.6.8 and
 * later): adding a value to an allowlist lifts its decisions there and
 * then, and CrowdSec's Security Engine never bans it again.
 */
export const CROWDSEC_OWN_ADDRESSES_ALLOWLIST: string =
  "oneuptime-own-addresses";

// The address or range a ban holds, as a command may name it: its canonical text, or null.
function readValue(value: string): NetworkAddressBlock | null {
  return NetworkAddressBlockUtil.parse(value);
}

// Lifts CrowdSec's decisions on the address or range, on the CrowdSec host.
export function getCrowdSecLiftCommand(value: string): string | null {
  const block: NetworkAddressBlock | null = readValue(value);

  if (!block) {
    return null;
  }

  return NetworkAddressBlockUtil.isSingleAddress(block)
    ? `sudo cscli decisions delete --ip ${block.text}`
    : `sudo cscli decisions delete --range ${block.text}`;
}

// Makes the allowlist, once.
export function getCrowdSecAllowlistCreateCommand(): string {
  return `sudo cscli allowlists create ${CROWDSEC_OWN_ADDRESSES_ALLOWLIST} -d "Your own addresses, from OneUptime"`;
}

// Puts the address or range on it.
export function getCrowdSecAllowlistAddCommand(value: string): string | null {
  const block: NetworkAddressBlock | null = readValue(value);

  return block
    ? `sudo cscli allowlists add ${CROWDSEC_OWN_ADDRESSES_ALLOWLIST} ${block.text} -d "Your own address, from OneUptime"`
    : null;
}
