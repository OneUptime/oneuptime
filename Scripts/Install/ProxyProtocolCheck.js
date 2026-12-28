"use strict";

/*
 * THE PROXY PROTOCOL, FROM A LOAD BALANCER IN FRONT (#12980)
 *
 * A load balancer that ends each connection itself - DigitalOcean's,
 * Hetzner's, Linode's, an AWS Classic Load Balancer, HAProxy - hands
 * OneUptime's ingress every visitor from its own address, so every visitor
 * looks like one: one person's failed sign-ins lock the others out, and IP
 * allowlists see the load balancer. Most such load balancers can send the
 * PROXY protocol, which names the visitor at the start of each connection.
 *
 * INGRESS_PROXY_PROTOCOL=true has the ingress take only connections that
 * open with it where ONEUPTIME_HTTP_PORT, STATUS_PAGE_HTTPS_PORT and
 * ONEUPTIME_OTLP_GRPC_PORT publish it, and take the visitor's address from
 * it for a connection from one of INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES:
 * IP addresses and CIDR ranges, separated by commas or spaces, the load
 * balancer's. This server's own requests go to 127.0.0.1:7848 instead
 * (FollowIngressPort.js). packages/Nginx/envsubst-on-templates.sh takes the
 * same list, and leaves out an entry that is no address with a warning;
 * npm start stops on one first.
 *
 * npm start stops on a switch turned on without an address to trust, or
 * with one that is no address, and says when every address is trusted:
 * then anyone who reaches the ports without the load balancer can name any
 * address as theirs. proxyProtocolFindings is pure.
 */

const {
  PROXY_PROTOCOL_SETTING,
  readsProxyProtocol,
} = require("./FollowIngressPort");

const TRUSTED_ADDRESSES_SETTING = "INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES";
const CONFIG_FILE = "config.env";
const DOCS_URL =
  "https://oneuptime.com/docs/installation/docker-compose#behind-a-load-balancer-that-sends-the-proxy-protocol";

const IPV4_ADDRESS = /^\d{1,3}(\.\d{1,3}){3}$/;
const IPV6_GROUP = /^[0-9A-Fa-f]{1,4}$/;
const PREFIX_LENGTH = /^\d{1,3}$/;

// Four numbers from 0 to 255, separated by dots.
const isIpv4Address = (address) => {
  return (
    IPV4_ADDRESS.test(address) &&
    address.split(".").every((octet) => {
      return Number(octet) <= 255;
    })
  );
};

// Eight groups of hex digits, separated by colons, or fewer around one "::".
const isIpv6Address = (address) => {
  const halves = address.split("::");

  if (halves.length > 2) {
    return false;
  }

  const groups = [].concat(
    ...halves.map((half) => {
      return half === "" ? [] : half.split(":");
    }),
  );

  if (
    !groups.every((group) => {
      return IPV6_GROUP.test(group);
    })
  ) {
    return false;
  }

  return halves.length === 2 ? groups.length <= 7 : groups.length === 8;
};

/*
 * Whether one entry is an IP address or a CIDR range, as nginx's
 * set_real_ip_from takes it, and as envsubst-on-templates.sh reads it.
 */
const isAddressOrRange = (entry) => {
  const parts = String(entry).split("/");

  if (parts.length > 2) {
    return false;
  }

  const [address, prefix] = parts;
  const isIpv6 = address.indexOf(":") !== -1;

  if (prefix !== undefined) {
    if (!PREFIX_LENGTH.test(prefix) || Number(prefix) > (isIpv6 ? 128 : 32)) {
      return false;
    }
  }

  return isIpv6 ? isIpv6Address(address) : isIpv4Address(address);
};

/*
 * The setting's entries: { valid, invalid }, each a list, in the order
 * written. Commas and spaces separate them.
 */
const trustedAddressesOf = (value) => {
  const entries = String(value === undefined || value === null ? "" : value)
    .split(/[\s,]+/)
    .filter(Boolean);

  return {
    valid: entries.filter(isAddressOrRange),
    invalid: entries.filter((entry) => {
      return !isAddressOrRange(entry);
    }),
  };
};

// Whether a range takes in every address: 0.0.0.0/0 or ::/0, any address with prefix 0.
const isEveryAddress = (entry) => {
  return /\/0+$/.test(entry);
};

/*
 * Pure: config.env's settings in, npm start's findings out, as Preflight.js
 * says them ({ id, level: "stop" | "warn", message }, the id npm run doctor
 * --json names each by, #12821); none while INGRESS_PROXY_PROTOCOL is empty,
 * unset or false.
 */
const proxyProtocolFindings = (settings) => {
  const switchValue = String(settings.get(PROXY_PROTOCOL_SETTING) || "").trim();

  if (!readsProxyProtocol(switchValue)) {
    if (switchValue && switchValue !== "false") {
      return [
        {
          id: "proxy-protocol-setting-invalid",
          level: "warn",
          message: `${PROXY_PROTOCOL_SETTING} in ${CONFIG_FILE} is "${switchValue}", and only true turns the PROXY protocol on, so it stays off. Write ${PROXY_PROTOCOL_SETTING}=true to turn it on, or leave it empty. See ${DOCS_URL}`,
        },
      ];
    }

    return [];
  }

  const trusted = trustedAddressesOf(settings.get(TRUSTED_ADDRESSES_SETTING));
  const findings = [];

  if (trusted.invalid.length > 0) {
    findings.push({
      id: "proxy-protocol-trusted-address-invalid",
      level: "stop",
      message: `${TRUSTED_ADDRESSES_SETTING} in ${CONFIG_FILE} names ${trusted.invalid
        .map((entry) => {
          return `"${entry}"`;
        })
        .join(
          ", ",
        )}, which is no IP address or CIDR range. Name your load balancer's addresses alone, separated by commas, such as ${TRUSTED_ADDRESSES_SETTING}=10.0.0.0/8,192.0.2.10. See ${DOCS_URL}`,
    });
  } else if (trusted.valid.length === 0) {
    findings.push({
      id: "proxy-protocol-trusted-addresses-empty",
      level: "stop",
      message: `${PROXY_PROTOCOL_SETTING}=true in ${CONFIG_FILE}, but ${TRUSTED_ADDRESSES_SETTING} names no address to take visitors' addresses from, so every visitor would keep the load balancer's. Set it to the addresses your load balancer connects to this server from, such as ${TRUSTED_ADDRESSES_SETTING}=10.0.0.0/8. See ${DOCS_URL}`,
    });
  }

  const everyAddress = trusted.valid.filter(isEveryAddress);

  if (everyAddress.length > 0) {
    findings.push({
      id: "proxy-protocol-trusts-every-address",
      level: "warn",
      message: `${TRUSTED_ADDRESSES_SETTING} in ${CONFIG_FILE} trusts every address (${everyAddress.join(", ")}): anyone who reaches this server's ports without going through the load balancer can name any address as theirs, and so get past sign-in limits and IP allowlists. Name the load balancer's addresses instead, or let nothing but the load balancer reach those ports. See ${DOCS_URL}`,
    });
  }

  return findings;
};

module.exports = {
  DOCS_URL,
  TRUSTED_ADDRESSES_SETTING,
  isAddressOrRange,
  trustedAddressesOf,
  proxyProtocolFindings,
};
