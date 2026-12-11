"use strict";

const dns = require("node:dns").promises;
const net = require("node:net");

const FORBIDDEN_HOSTNAMES = new Set(["localhost", "metadata.google.internal"]);

function classifyIpv4(ip) {
  const parts = ip.split(".").map(Number);
  if (
    parts.length !== 4 ||
    parts.some((n) => !Number.isInteger(n) || n < 0 || n > 255)
  ) {
    return "forbidden";
  }
  const [a, b, c, d] = parts;
  if (
    (a === 100 && b === 100 && c === 100 && d === 200) ||
    (a === 168 && b === 63 && c === 129 && d === 16) ||
    (a === 192 && b === 0 && c === 0 && d === 192)
  ) {
    return "forbidden";
  }
  if (a === 0 || a === 127 || (a === 169 && b === 254) || a >= 224) {
    return "forbidden";
  }
  if (
    a === 10 ||
    (a === 172 && b >= 16 && b <= 31) ||
    (a === 192 && b === 168) ||
    (a === 100 && b >= 64 && b <= 127)
  ) {
    return "private";
  }
  return "public";
}

function classifyIp(rawIp) {
  const ip = String(rawIp || "")
    .trim()
    .toLowerCase();
  if (net.isIPv4(ip)) {
    return classifyIpv4(ip);
  }
  if (!net.isIPv6(ip)) {
    return "forbidden";
  }
  if (
    ip === "::" ||
    ip === "::1" ||
    ip.startsWith("fe80:") ||
    ip.startsWith("ff") ||
    ip.startsWith("fd00:ec2:")
  ) {
    return "forbidden";
  }
  if (ip.startsWith("::ffff:")) {
    return classifyIpv4(ip.slice(7));
  }
  if (ip.startsWith("fc") || ip.startsWith("fd")) {
    return "private";
  }
  return "public";
}

function isAllowedTier(tier, allowPrivateNetworks) {
  if (tier === "public") {
    return true;
  }
  return tier === "private" && Boolean(allowPrivateNetworks);
}

async function assertUrlAllowed(rawUrl, options = {}) {
  const allowPrivate = Boolean(options.allowPrivateNetworks);
  const lookupFn =
    options.lookup || ((host) => dns.lookup(host, { all: true }));

  let parsed;
  try {
    parsed = new URL(rawUrl);
  } catch {
    throw new Error(`Invalid URL: ${rawUrl}`);
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new Error(`Disallowed URL scheme: ${parsed.protocol}`);
  }

  const host = parsed.hostname
    .replace(/^\[|\]$/g, "")
    .toLowerCase()
    .replace(/\.$/, "");
  if (!host || FORBIDDEN_HOSTNAMES.has(host) || host.endsWith(".localhost")) {
    throw new Error(`Blocked forbidden hostname: ${host}`);
  }

  if (net.isIP(host)) {
    const tier = classifyIp(host);
    if (!isAllowedTier(tier, allowPrivate)) {
      throw new Error(`Blocked ${tier} IP address: ${host}`);
    }
    return parsed;
  }

  const records = await lookupFn(host);
  if (!Array.isArray(records) || records.length === 0) {
    throw new Error(`DNS lookup returned no addresses for ${host}`);
  }
  for (const rec of records) {
    const tier = classifyIp(rec.address);
    if (!isAllowedTier(tier, allowPrivate)) {
      throw new Error(`Blocked ${tier} resolved IP for ${host}`);
    }
  }
  return parsed;
}

module.exports = { classifyIp, assertUrlAllowed };
