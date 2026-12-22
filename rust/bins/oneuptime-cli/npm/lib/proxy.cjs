"use strict";

/*
 * The proxy a download of the native CLI goes through, found as npm and curl
 * find theirs, and the requests that go through it with Node's own modules.
 *
 * npm hands its settings to install scripts as npm_config_* variables:
 * `https-proxy` as npm_config_https_proxy, `proxy` as npm_config_proxy and
 * `noproxy` as npm_config_noproxy. They come before the environment's
 * HTTPS_PROXY, HTTP_PROXY and NO_PROXY (in either case, lower case first, as
 * curl reads them). An https URL goes through the https proxy, else through
 * the http one, as npm does; an http URL goes through the http proxy only.
 */

const http = require("http");
const https = require("https");
const net = require("net");
const tls = require("tls");

const HTTPS_PROXY_SOURCES = [
  "npm_config_https_proxy",
  "https_proxy",
  "HTTPS_PROXY",
  "npm_config_proxy",
  "http_proxy",
  "HTTP_PROXY",
];
const HTTP_PROXY_SOURCES = ["npm_config_proxy", "http_proxy", "HTTP_PROXY"];
const NO_PROXY_SOURCES = ["npm_config_noproxy", "no_proxy", "NO_PROXY"];

function firstSetting(env, names) {
  for (const name of names) {
    const value = env[name];
    if (typeof value === "string" && value.trim() !== "") {
      return { name, value: value.trim() };
    }
  }
  return null;
}

// The port a URL reaches, its default one when it names none.
function portOf(url) {
  if (url.port) {
    return url.port;
  }
  return url.protocol === "https:" ? "443" : "80";
}

// A host name as a URL holds it, without the brackets of an IPv6 address.
function bareHost(hostname) {
  return hostname.replace(/^\[/, "").replace(/\]$/, "").toLowerCase();
}

// An entry of NO_PROXY: a host and, when it names one, the port it is for.
function parseNoProxyEntry(raw) {
  const entry = raw.trim().toLowerCase();
  const bracketed = /^\[([^\]]+)\](?::(\d+))?$/.exec(entry);
  if (bracketed) {
    return { host: bracketed[1], port: bracketed[2] || null };
  }
  // A bare IPv6 address has more than one colon, and no port.
  if ((entry.match(/:/g) || []).length > 1) {
    return { host: entry, port: null };
  }
  const withPort = /^(.*):(\d+)$/.exec(entry);
  if (withPort) {
    return { host: withPort[1], port: withPort[2] };
  }
  return { host: entry, port: null };
}

/*
 * Whether `url` is reached directly, as `noProxy` (a list split by commas or
 * spaces) says: `*` is every host; a name is that host and the hosts under
 * it (`example.com` and `.example.com` both reach `cdn.example.com`, and
 * `*.example.com` is the same); an address is that address; `host:port` is
 * that host on that port only.
 */
function bypassesProxy(url, noProxy) {
  if (!noProxy) {
    return false;
  }
  const host = bareHost(url.hostname);
  const port = portOf(url);
  for (const raw of String(noProxy).split(/[\s,]+/)) {
    if (!raw.trim()) {
      continue;
    }
    if (raw.trim() === "*") {
      return true;
    }
    const entry = parseNoProxyEntry(raw);
    if (entry.port && entry.port !== port) {
      continue;
    }
    const name = entry.host.replace(/^\*\./, ".").replace(/^\./, "");
    if (!name) {
      continue;
    }
    if (host === name || host.endsWith(`.${name}`)) {
      return true;
    }
  }
  return false;
}

/*
 * The proxy `url` goes through as `env` says, or null when it goes direct:
 * `{ url, source }`, `source` the setting that named it. A proxy named
 * without a scheme (`proxy.corp:3128`) is an http one. npm's `proxy=false`
 * turns its proxy off.
 */
function proxyFor(url, env = process.env) {
  const target = url instanceof URL ? url : new URL(String(url));
  const setting = firstSetting(
    env,
    target.protocol === "https:" ? HTTPS_PROXY_SOURCES : HTTP_PROXY_SOURCES,
  );
  if (!setting || setting.value.toLowerCase() === "false") {
    return null;
  }
  const noProxy = NO_PROXY_SOURCES.map((name) => {
    return env[name] || "";
  })
    .filter(Boolean)
    .join(",");
  if (bypassesProxy(target, noProxy)) {
    return null;
  }
  const written = /^[a-z][a-z0-9+.-]*:\/\//i.test(setting.value)
    ? setting.value
    : `http://${setting.value}`;
  let proxyUrl;
  try {
    proxyUrl = new URL(written);
  } catch (err) {
    throw new Error(
      `${setting.name} is not a proxy URL (${err.message}); give it as http://host:port.`,
    );
  }
  if (proxyUrl.protocol !== "http:" && proxyUrl.protocol !== "https:") {
    throw new Error(
      `${setting.name} names a ${proxyUrl.protocol.replace(/:$/, "")} proxy; the installer goes through http and https proxies only.`,
    );
  }
  return { url: proxyUrl, source: setting.name };
}

// The proxy, as an error message may show it: without its credentials.
function describeProxy(proxy) {
  return `${proxy.url.protocol}//${proxy.url.host} (from ${proxy.source})`;
}

function proxyAuthorization(proxyUrl) {
  if (!proxyUrl.username && !proxyUrl.password) {
    return null;
  }
  const user = decodeURIComponent(proxyUrl.username);
  const password = decodeURIComponent(proxyUrl.password);
  return `Basic ${Buffer.from(`${user}:${password}`).toString("base64")}`;
}

// Where a request to the proxy itself goes.
function proxyEndpoint(proxyUrl) {
  return {
    host: bareHost(proxyUrl.hostname),
    port: Number(portOf(proxyUrl)),
    transport: proxyUrl.protocol === "https:" ? https : http,
  };
}

/*
 * An agent whose connections are tunnels through the proxy: a CONNECT to
 * the target's host and port, then TLS to the target inside it, its
 * certificate checked as on a direct connection.
 */
class TunnelingAgent extends https.Agent {
  constructor(proxy, options = {}) {
    super(options);
    this.proxy = proxy;
    this.connectTimeout = options.timeout || 60000;
  }

  createConnection(options, callback) {
    const proxy = this.proxy;
    const endpoint = proxyEndpoint(proxy.url);
    const targetHost = options.host || options.hostname;
    const authority = net.isIPv6(targetHost)
      ? `[${targetHost}]:${options.port}`
      : `${targetHost}:${options.port}`;
    const headers = { Host: authority };
    const authorization = proxyAuthorization(proxy.url);
    if (authorization) {
      headers["Proxy-Authorization"] = authorization;
    }

    let settled = false;
    const settle = (err, socket) => {
      if (settled) {
        return;
      }
      settled = true;
      callback(err, socket);
    };

    const connect = endpoint.transport.request({
      host: endpoint.host,
      port: endpoint.port,
      method: "CONNECT",
      path: authority,
      headers,
      agent: false,
      servername: net.isIP(endpoint.host) ? undefined : endpoint.host,
    });
    connect.setTimeout(this.connectTimeout, () => {
      connect.destroy(
        new Error(`Timed out waiting for the proxy ${describeProxy(proxy)}`),
      );
    });
    connect.once("connect", (res, socket, head) => {
      connect.setTimeout(0);
      if (res.statusCode !== 200) {
        socket.destroy();
        const refusal = new Error(
          `The proxy ${describeProxy(proxy)} refused a tunnel to ${authority}: HTTP ${res.statusCode}${res.statusMessage ? ` ${res.statusMessage}` : ""}`,
        );
        refusal.statusCode = res.statusCode;
        settle(refusal);
        return;
      }
      if (head && head.length > 0) {
        socket.unshift(head);
      }
      const secure = tls.connect({
        ...options,
        socket,
        servername:
          options.servername || (net.isIP(targetHost) ? undefined : targetHost),
      });
      settle(null, secure);
    });
    connect.once("error", (err) => {
      settle(
        new Error(
          `Could not reach the proxy ${describeProxy(proxy)}: ${err.message}`,
        ),
      );
    });
    connect.end();
  }
}

/*
 * GETs `url`, through `proxy` when there is one: an https URL through a
 * CONNECT tunnel, an http URL as an absolute-form request to the proxy.
 * Returns the request, as `https.get` does.
 */
function getVia(url, proxy, options, onResponse) {
  const target = url instanceof URL ? url : new URL(String(url));
  if (!proxy) {
    const transport = target.protocol === "https:" ? https : http;
    return transport.get(target, options, onResponse);
  }
  if (target.protocol === "https:") {
    const agent = new TunnelingAgent(proxy, { timeout: options.timeout });
    return https.get(target, { ...options, agent }, onResponse);
  }
  const endpoint = proxyEndpoint(proxy.url);
  const headers = { ...(options.headers || {}), Host: target.host };
  const authorization = proxyAuthorization(proxy.url);
  if (authorization) {
    headers["Proxy-Authorization"] = authorization;
  }
  const request = endpoint.transport.get(
    {
      host: endpoint.host,
      port: endpoint.port,
      path: target.href,
      headers,
      timeout: options.timeout,
      agent: false,
      servername: net.isIP(endpoint.host) ? undefined : endpoint.host,
    },
    onResponse,
  );
  return request;
}

module.exports = {
  bypassesProxy,
  describeProxy,
  getVia,
  proxyFor,
};
