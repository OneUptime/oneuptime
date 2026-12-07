"use strict";

/*
 * BEHIND AN OUTBOUND PROXY, npm start SAYS WHAT EACH PART STILL NEEDS,
 * BEFORE DOCKER PULLS ANYTHING (#12973).
 *
 * Three parts of a Docker Compose install reach the internet, and each takes
 * its proxy from a place of its own:
 *
 *   - Docker itself, as it pulls OneUptime's images: the Docker daemon's own
 *     proxy (a systemd drop-in, or Docker Desktop's settings). Never the
 *     shell's: `docker compose up` asks the daemon to pull, and the daemon
 *     does not read the shell npm start runs in;
 *   - OneUptime's app, worker and global Runner: HTTPS_PROXY, HTTP_PROXY and
 *     NO_PROXY in config.env, which docker-compose.base.yml hands them;
 *   - the probes: GLOBAL_PROBE_1_HTTPS_PROXY_URL and the settings beside it.
 *
 * A server that reaches the internet only through a proxy failed its first
 * `npm start` in its first pull, with a registry timeout and nothing to say
 * why. So npm start now warns, before it pulls:
 *
 *   - when a proxy is set, in the shell or in config.env, and docker info
 *     shows none for the daemon;
 *   - when the shell has a proxy config.env does not name: the containers
 *     send directly, or - with a config.env from before these settings,
 *     which npm run update adds - take the shell's;
 *   - when the proxy the containers get is on this server's loopback
 *     address, which inside a container is the container itself.
 */

const DOCS_URL =
  "https://oneuptime.com/docs/installation/docker-compose#behind-an-outbound-proxy";

// The settings docker-compose.base.yml hands the app and the global Runner.
const CONTAINER_PROXY_SETTINGS = ["HTTPS_PROXY", "HTTP_PROXY"];

// The names a proxy is read from in a shell, as curl and Node read them.
const SHELL_PROXY_VARIABLES = [
  "HTTPS_PROXY",
  "https_proxy",
  "HTTP_PROXY",
  "http_proxy",
  "ALL_PROXY",
  "all_proxy",
];

const LOOPBACK_HOST =
  /^(localhost|.+\.localhost|127(\.\d{1,3}){3}|::1|0\.0\.0\.0)$/i;

// The first proxy `env` names, in the order above: { name, value }, or null.
const proxyIn = (env, names) => {
  for (const name of names) {
    const value = String((env || {})[name] || "").trim();

    if (value) {
      return { name: name, value: value };
    }
  }

  return null;
};

/*
 * A proxy as these lines name it: host:port, never its user name or
 * password. null for a value that is not a URL.
 */
const proxyHostOf = (value) => {
  try {
    const parsed = new URL(value.includes("://") ? value : `http://${value}`);
    const host = parsed.hostname.replace(/^\[|\]$/g, "");
    const port =
      parsed.port ||
      (parsed.protocol === "https:"
        ? "443"
        : parsed.protocol === "http:"
          ? "80"
          : "");

    if (!host) {
      return null;
    }

    return {
      host: host,
      shown: `${parsed.hostname}${port ? `:${port}` : ""}`,
    };
  } catch {
    return null;
  }
};

const described = (value) => {
  const proxy = proxyHostOf(value);

  return proxy ? proxy.shown : "a value that is not a URL";
};

/*
 * The Docker daemon's own proxy, as docker info shows it: { httpProxy,
 * httpsProxy }, or null when docker info does not answer.
 */
const daemonProxyOf = (runCommand) => {
  const info = runCommand("docker", [
    "info",
    "--format",
    "{{.HTTPProxy}}|{{.HTTPSProxy}}",
  ]);

  if (!info || info.error || info.status !== 0) {
    return null;
  }

  const fields = String(info.stdout || "")
    .trim()
    .split("|");

  return {
    httpProxy: (fields[0] || "").trim(),
    httpsProxy: (fields[1] || "").trim(),
  };
};

/*
 * Pure but for runCommand: the shell's environment, config.env's settings (a
 * Map) and a runCommand (spawnSync's signature; null when Docker does not
 * answer) in, Preflight's findings out.
 */
const outboundProxyFindings = (options) => {
  const env = options.env || {};
  const settings = options.settings || new Map();
  const runCommand = options.runCommand || null;
  const findings = [];

  const shellProxy = proxyIn(env, SHELL_PROXY_VARIABLES);

  // What Compose hands the containers: config.env's value over the shell's, as npm start exports it.
  const composeEnv = Object.assign({}, env, Object.fromEntries(settings));
  const containerProxy = proxyIn(composeEnv, CONTAINER_PROXY_SETTINGS);
  const fromConfig = Boolean(
    containerProxy && settings.has(containerProxy.name),
  );

  if (shellProxy && !containerProxy) {
    findings.push({
      level: "warn",
      message: `Your shell sends through a proxy (${shellProxy.name}, ${described(shellProxy.value)}), but config.env names none, so OneUptime's app and global Runner send directly. If this server reaches the internet only through it, set HTTPS_PROXY and HTTP_PROXY in config.env, then run npm start again. See ${DOCS_URL}`,
    });
  } else if (containerProxy && !fromConfig) {
    findings.push({
      level: "warn",
      message: `OneUptime's app and global Runner take the proxy in your shell (${containerProxy.name}, ${described(containerProxy.value)}), as config.env names none. Set HTTPS_PROXY, HTTP_PROXY and NO_PROXY in config.env, so they keep it whatever shell runs npm start: npm run update adds them. See ${DOCS_URL}`,
    });
  }

  if (containerProxy) {
    const proxy = proxyHostOf(containerProxy.value);

    if (proxy && LOOPBACK_HOST.test(proxy.host)) {
      findings.push({
        level: "warn",
        message: `${containerProxy.name} ${fromConfig ? "in config.env" : "from your shell"} is ${proxy.shown}, this server's loopback address. Inside OneUptime's containers that address is the container itself, so every request they send to the internet fails. Name the proxy by an address the containers reach, such as this server's own address, then run npm start again. See ${DOCS_URL}`,
      });
    }
  }

  const anyProxy = containerProxy || shellProxy;

  if (anyProxy && runCommand) {
    const daemon = daemonProxyOf(runCommand);

    if (daemon === null) {
      findings.push({
        level: "warn",
        message: `Could not read the Docker daemon's proxy (docker info). If pulling OneUptime's images times out, give the daemon your proxy as ${DOCS_URL} shows, restart Docker, then run npm start again.`,
      });
    } else if (!daemon.httpProxy && !daemon.httpsProxy) {
      findings.push({
        level: "warn",
        message: `This server sends through a proxy (${described(anyProxy.value)}), but the Docker daemon has none (docker info), and it is the daemon that pulls OneUptime's images: the pulls will time out. Give the daemon your proxy (sudo systemctl edit docker, as ${DOCS_URL} shows), restart Docker, then run npm start again. If Docker reaches its registry another way, such as a registry mirror, ignore this.`,
      });
    }
  }

  return findings;
};

module.exports = {
  DOCS_URL,
  CONTAINER_PROXY_SETTINGS,
  SHELL_PROXY_VARIABLES,
  proxyHostOf,
  daemonProxyOf,
  outboundProxyFindings,
};
