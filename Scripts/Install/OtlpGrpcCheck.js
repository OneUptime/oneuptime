"use strict";

/*
 * OTLP OVER gRPC, ON A PORT OF ITS OWN (#12977)
 *
 * The ingress takes OTLP over gRPC without TLS on the port
 * ONEUPTIME_OTLP_GRPC_PORT publishes: 4317 in config.example.env, the
 * OpenTelemetry default, so an exporter set to insecure, or a proxy of yours
 * that ends TLS and passes gRPC on as h2c, reaches OneUptime. Empty closes
 * it. npm run doctor asks it as such an exporter would: HTTP/2 with prior
 * knowledge, a POST of one empty message to the trace service, with no
 * ingestion key. Any grpc-status in the answer (UNAUTHENTICATED, for the
 * missing key) means the port, the ingress and the telemetry ingest all
 * answered. Nothing is stored: the request carries no key and no data.
 *
 * otlpGrpcTargetOf and otlpGrpcFindings are pure. askOtlpGrpc never throws:
 * it resolves { httpStatus, grpcStatus } for an answer, or { error } with a
 * code.
 *
 * While the ingress takes the PROXY protocol from a load balancer in front
 * (INGRESS_PROXY_PROTOCOL, #12980), the port drops a connection that does
 * not open with it: with { proxyProtocol: true } the connection opens with a
 * header that names no address ("PROXY UNKNOWN"), as a load balancer's
 * health check does, and the ingress keeps the connection's own.
 */

const http2 = require("http2");
const net = require("net");

const SETTING = "ONEUPTIME_OTLP_GRPC_PORT";
const CONFIG_FILE = "config.env";
const TRACE_EXPORT_PATH =
  "/opentelemetry.proto.collector.trace.v1.TraceService/Export";
const ASK_TIMEOUT_MS = 5000;
const PORT_NUMBER = /^\d{1,5}$/;
// One gRPC message of no bytes: not compressed, length 0.
const EMPTY_MESSAGE = Buffer.from([0, 0, 0, 0, 0]);
const PROXY_PROTOCOL_HEADER = "PROXY UNKNOWN\r\n";
// What gRPC calls the codes an empty, unauthenticated request can get.
const GRPC_STATUS_NAMES = {
  0: "OK",
  3: "INVALID_ARGUMENT",
  7: "PERMISSION_DENIED",
  8: "RESOURCE_EXHAUSTED",
  12: "UNIMPLEMENTED",
  13: "INTERNAL",
  14: "UNAVAILABLE",
  16: "UNAUTHENTICATED",
};
const DOCS_URL =
  "https://oneuptime.com/docs/installation/docker-compose#send-otlp-over-grpc";
const KUBERNETES_DOCS_SECTION = "Send OTLP over gRPC";
const KUBERNETES_DOCS_REF = `See "${KUBERNETES_DOCS_SECTION}" in the chart's docs/configuration.md.`;
const KUBERNETES_PORT_NAME = "otlp-grpc";
const EXTERNAL_HOST_PATTERN = /^([0-9A-Fa-f:]+|[A-Za-z0-9.-]+)$/;

const isOff = (value) => {
  return ["off", "false", "no", "0"].includes(
    String(value || "")
      .replace(/\s/g, "")
      .toLowerCase(),
  );
};

/*
 * Pure: where the gateway's OTLP over gRPC port is on a Kubernetes
 * <release>-nginx Service JSON object: { port, externalAddress }, or null
 * when the Service has no otlp-grpc port (nginx.ports.otlpGrpc: null).
 * externalAddress is the first LoadBalancer IP/hostname or externalIP, or
 * null when the Service has none.
 */
const kubernetesOtlpGrpcServiceOf = (service) => {
  if (!service || typeof service !== "object" || !service.spec) {
    return null;
  }

  const ports = Array.isArray(service.spec.ports) ? service.spec.ports : [];
  const entry = ports.find((item) => {
    return item && item.name === KUBERNETES_PORT_NAME;
  });

  if (!entry) {
    return null;
  }

  const portText = String(entry.port === undefined ? "" : entry.port).trim();

  if (
    !PORT_NUMBER.test(portText) ||
    Number(portText) === 0 ||
    Number(portText) > 65535
  ) {
    return null;
  }

  const ingress =
    service.status &&
    service.status.loadBalancer &&
    Array.isArray(service.status.loadBalancer.ingress)
      ? service.status.loadBalancer.ingress
      : [];
  const externalIps = Array.isArray(service.spec.externalIPs)
    ? service.spec.externalIPs
    : [];
  const candidates = [];

  for (const item of ingress) {
    if (item && typeof item.ip === "string" && item.ip.trim()) {
      candidates.push(item.ip.trim());
    }

    if (item && typeof item.hostname === "string" && item.hostname.trim()) {
      candidates.push(item.hostname.trim());
    }
  }

  for (const ip of externalIps) {
    if (typeof ip === "string" && ip.trim()) {
      candidates.push(ip.trim());
    }
  }

  const externalAddress =
    candidates.find((value) => {
      return EXTERNAL_HOST_PATTERN.test(value);
    }) || null;

  return {
    port: Number(portText),
    externalAddress: externalAddress,
  };
};

/*
 * Pure: NGINX_PROXY_PROTOCOL and NGINX_HTTP2 from a Kubernetes nginx Pod
 * or Deployment JSON object: { proxyProtocol, http2Off }. Kubernetes keeps
 * the last entry when an env var appears more than once (extraEnv).
 */
const kubernetesOtlpGrpcEnvOf = (workload) => {
  const containers =
    workload &&
    workload.spec &&
    workload.spec.template &&
    workload.spec.template.spec &&
    Array.isArray(workload.spec.template.spec.containers)
      ? workload.spec.template.spec.containers
      : workload && workload.spec && Array.isArray(workload.spec.containers)
        ? workload.spec.containers
        : [];
  const values = {};

  for (const container of containers) {
    for (const variable of (container && container.env) || []) {
      if (variable && typeof variable.value === "string") {
        values[variable.name] = variable.value;
      }
    }
  }

  return {
    proxyProtocol: String(values.NGINX_PROXY_PROTOCOL || "").trim() === "true",
    http2Off: isOff(values.NGINX_HTTP2),
  };
};

/*
 * Where to ask the port config.env publishes: { address, port, value }, or
 * null when the setting is empty (the port is closed) or leaves the port to
 * Docker (npm start stops on that, and says the line to write). A value with
 * an address (127.0.0.1:4317) is asked at that address; one on every
 * address, at 127.0.0.1.
 */
const otlpGrpcTargetOf = (settings) => {
  const value = String(settings.get(SETTING) || "").trim();

  if (!value) {
    return null;
  }

  const lastColon = value.lastIndexOf(":");
  const port = lastColon === -1 ? value : value.slice(lastColon + 1);
  let address =
    lastColon === -1
      ? ""
      : value.slice(0, lastColon).replace(/^\[/, "").replace(/\]$/, "");

  if (!PORT_NUMBER.test(port) || Number(port) === 0 || Number(port) > 65535) {
    return null;
  }

  if (!address || address === "0.0.0.0" || address === "::") {
    address = "127.0.0.1";
  }

  return { address: address, port: Number(port), value: value };
};

const urlHostOf = (address) => {
  return address.indexOf(":") === -1 ? address : `[${address}]`;
};

const describeTarget = (target) => {
  return `${urlHostOf(target.address)}:${target.port}`;
};

// A connection to `target` that opens with PROXY_PROTOCOL_HEADER.
const proxyProtocolConnection = (target) => {
  return () => {
    const socket = net.connect({ host: target.address, port: target.port });

    socket.write(PROXY_PROTOCOL_HEADER);

    return socket;
  };
};

/*
 * One unary call, as an OpenTelemetry exporter with insecure: true makes it.
 * `connect` stands in for http2.connect in the tests; `proxyProtocol` opens
 * the connection with the PROXY protocol.
 */
const askOtlpGrpc = (target, options) => {
  const timeoutMs = (options && options.timeoutMs) || ASK_TIMEOUT_MS;
  const connect = (options && options.connect) || http2.connect;
  const connectOptions = Object.assign(
    {},
    (options && options.connectOptions) || {},
    options && options.proxyProtocol
      ? { createConnection: proxyProtocolConnection(target) }
      : {},
  );

  return new Promise((resolve) => {
    let settled = false;
    let session = null;
    let timer = null;
    const finish = (answer) => {
      if (settled) {
        return;
      }

      settled = true;
      clearTimeout(timer);

      if (session) {
        session.destroy();
      }

      resolve(answer);
    };

    timer = setTimeout(() => {
      finish({ error: "ETIMEDOUT" });
    }, timeoutMs);

    try {
      session = connect(
        `http://${urlHostOf(target.address)}:${target.port}`,
        connectOptions,
      );
    } catch (error) {
      finish({ error: (error && error.code) || "ERR_HTTP2_CONNECT" });
      return;
    }

    session.on("error", (error) => {
      finish({ error: (error && error.code) || "ERR_HTTP2_SESSION" });
    });

    let httpStatus = null;
    let grpcStatus = null;
    let stream;

    try {
      stream = session.request({
        ":method": "POST",
        ":path": TRACE_EXPORT_PATH,
        "content-type": "application/grpc",
        te: "trailers",
      });
    } catch (error) {
      finish({ error: (error && error.code) || "ERR_HTTP2_STREAM" });
      return;
    }

    stream.on("response", (headers) => {
      httpStatus = Number(headers[":status"]) || null;

      if (headers["grpc-status"] !== undefined) {
        grpcStatus = String(headers["grpc-status"]);
      }
    });
    stream.on("trailers", (trailers) => {
      if (trailers["grpc-status"] !== undefined) {
        grpcStatus = String(trailers["grpc-status"]);
      }
    });
    stream.on("data", () => {});
    stream.on("end", () => {
      finish({ httpStatus: httpStatus, grpcStatus: grpcStatus });
    });
    /*
     * A connection that fails cancels the stream first, with the session's
     * error (ECONNREFUSED, say) as its cause: that is the one to say.
     */
    stream.on("error", (error) => {
      const cause = error && error.cause;

      finish({
        error:
          (cause && cause.code) || (error && error.code) || "ERR_HTTP2_STREAM",
      });
    });
    stream.end(EMPTY_MESSAGE);
  });
};

const grpcStatusOf = (code) => {
  const name = GRPC_STATUS_NAMES[Number(code)];

  return name ? `${code} ${name}` : String(code);
};

/*
 * Pure: config.env's settings and the answer in, npm run doctor's findings
 * out, each with its id (#12821): none while the port is closed.
 */
const otlpGrpcFindings = (settings, answer) => {
  const target = otlpGrpcTargetOf(settings);

  if (!target) {
    return [];
  }

  const where = describeTarget(target);
  const http2Off = isOff(settings.get("NGINX_HTTP2"));

  if (answer && answer.grpcStatus !== null && answer.grpcStatus !== undefined) {
    return [
      {
        id: "otlp-grpc-answers",
        level: "ok",
        message: `OneUptime takes OTLP over gRPC without TLS at ${where} (${SETTING}): its telemetry ingest answered a call there with grpc-status ${grpcStatusOf(answer.grpcStatus)}.`,
        fix: null,
        details: [],
      },
    ];
  }

  if (http2Off) {
    return [
      {
        id: "otlp-grpc-http2-off",
        level: "warn",
        message: `${SETTING} publishes OTLP over gRPC at ${where}, but NGINX_HTTP2=off in ${CONFIG_FILE} turns HTTP/2 off there, and gRPC runs over HTTP/2 only: exporters that send OTLP over gRPC get nothing through.`,
        fix: `Remove NGINX_HTTP2=off from ${CONFIG_FILE} once you have upgraded past the nginx issue it was set for, then run npm start. Or leave ${SETTING} empty to close the port. See ${DOCS_URL}`,
        details: [],
      },
    ];
  }

  if (answer && answer.httpStatus) {
    const ingestDown = [502, 503, 504].includes(answer.httpStatus);

    return [
      {
        id: ingestDown ? "otlp-grpc-ingest-down" : "otlp-grpc-port-taken",
        level: "warn",
        message: ingestDown
          ? `The ingress answers OTLP over gRPC at ${where} (${SETTING}), but the telemetry ingest behind it does not (HTTP ${answer.httpStatus}): telemetry sent over gRPC is lost.`
          : `Something answers at ${where} (${SETTING}) with HTTP ${answer.httpStatus} and no grpc-status, so it is not OneUptime's OTLP over gRPC port: exporters that send there get nothing through.`,
        fix: ingestDown
          ? "Check that the app is running (docker compose ps app), and read its log for the reason: docker compose logs app."
          : `Check what listens on port ${target.port} of this server, then run npm start. See ${DOCS_URL}`,
        details: [],
      },
    ];
  }

  const error = (answer && answer.error) || "no answer";

  return [
    {
      id: "otlp-grpc-unreachable",
      level: "warn",
      message: `Nothing answers OTLP over gRPC at ${where}, which ${SETTING} publishes (${error}): exporters that send OTLP over gRPC get nothing through.`,
      fix: `Run npm start, which publishes the port, then check that the ingress is running: docker compose ps ingress. To close the port instead, leave ${SETTING} empty in ${CONFIG_FILE}. See ${DOCS_URL}`,
      details: [],
    },
  ];
};

/*
 * Pure: Kubernetes findings for the <release>-nginx Service's otlp-grpc port
 * (nginx.ports.otlpGrpc, #13104), asked from inside the app pod: the same
 * ids as Docker Compose (otlpGrpcFindings), none when the port is closed.
 * given: { service, address, port, namespace, release, kubectl, http2Off,
 * proxyProtocol }.
 */
const kubernetesOtlpGrpcFindings = (given, answer) => {
  const port = given && Number(given.port);

  if (!given || !Number.isInteger(port) || port < 1 || port > 65535) {
    return [];
  }

  const release = given.release || "oneuptime";
  const namespace = given.namespace || "oneuptime";
  const service = given.service || `${release}-nginx`;
  const address = given.address || service;
  const kubectl = given.kubectl || "kubectl";
  const http2Off = Boolean(given.http2Off);
  const proxyProtocol = Boolean(given.proxyProtocol);
  const where = describeTarget({ address: address, port: port });
  const nginxPods = `${kubectl} -n ${namespace} get pods -l app=${release}-nginx`;
  const nginxLogs = `${kubectl} -n ${namespace} logs deploy/${release}-nginx --tail=200`;
  const appLogs = `${kubectl} -n ${namespace} logs deploy/${release}-app --tail=200`;
  const closePort = `To close the port instead, set nginx.ports.otlpGrpc: null in your Helm values and run helm upgrade. ${KUBERNETES_DOCS_REF}`;

  if (answer && answer.grpcStatus !== null && answer.grpcStatus !== undefined) {
    return [
      {
        id: "otlp-grpc-answers",
        component: "nginx",
        level: "ok",
        message: `OneUptime takes OTLP over gRPC without TLS at ${where} (nginx.ports.otlpGrpc): its telemetry ingest answered a call there with grpc-status ${grpcStatusOf(answer.grpcStatus)}.`,
        fix: null,
        details: [],
      },
    ];
  }

  if (http2Off) {
    return [
      {
        id: "otlp-grpc-http2-off",
        component: "nginx",
        level: "warn",
        message: `The Service ${service} publishes OTLP over gRPC at ${where} (nginx.ports.otlpGrpc), but nginx.http2: false (NGINX_HTTP2=off) turns HTTP/2 off there, and gRPC runs over HTTP/2 only: exporters that send OTLP over gRPC get nothing through.`,
        fix: `Remove nginx.http2: false from your Helm values once you have upgraded past the nginx issue it was set for, then run helm upgrade. ${closePort}`,
        details: [],
      },
    ];
  }

  if (answer && answer.httpStatus) {
    const ingestDown = [502, 503, 504].includes(answer.httpStatus);

    if (ingestDown) {
      return [
        {
          id: "otlp-grpc-ingest-down",
          component: "nginx",
          level: "warn",
          message: `The gateway answers OTLP over gRPC at ${where} (nginx.ports.otlpGrpc), but the telemetry ingest behind it does not (HTTP ${answer.httpStatus}): telemetry sent over gRPC is lost.`,
          fix: `Check that the app or ingest pods are running (${kubectl} -n ${namespace} get pods -l appname=oneuptime), and read their logs for the reason: ${appLogs}.`,
          details: [],
        },
      ];
    }

    return [
      {
        id: "otlp-grpc-port-taken",
        component: "nginx",
        level: "warn",
        message: `Something answers at ${where} (nginx.ports.otlpGrpc) with HTTP ${answer.httpStatus} and no grpc-status, so it is not OneUptime's OTLP over gRPC port: exporters that send there get nothing through.`,
        fix: `Check the gateway pods and image (${nginxPods}; ${nginxLogs}), as an older gateway image does not serve OTLP over gRPC on port 4317. ${closePort}`,
        details: [],
      },
    ];
  }

  const error = (answer && answer.error) || "no answer";
  const proxyNote = proxyProtocol
    ? ` The gateway expects the PROXY protocol (nginx.proxyProtocol.enabled); if nginx was not reloaded after turning it on or off, restart deploy/${release}-nginx.`
    : "";

  return [
    {
      id: "otlp-grpc-unreachable",
      component: "nginx",
      level: "warn",
      message: `Nothing answers OTLP over gRPC at ${where}, which the Service ${service} publishes as nginx.ports.otlpGrpc (${error}): exporters that send OTLP over gRPC get nothing through.`,
      fix: `Check that the gateway pods are running and on the chart's image (${nginxPods}; ${nginxLogs}), and that no NetworkPolicy blocks the app pod from reaching ${service} on port ${port}.${proxyNote} ${closePort}`,
      details: [],
    },
  ];
};

/*
 * Pure: Kubernetes findings for a second request from this computer to the
 * <release>-nginx Service's external address (#13104), showing whether OTLP
 * over gRPC exporters outside the cluster get through.
 * given: { service, address, port, namespace, release, kubectl,
 * proxyProtocol }.
 */
const kubernetesOtlpGrpcFromHereFindings = (given, answer) => {
  const port = given && Number(given.port);
  const address = String((given && given.address) || "").trim();

  if (
    !given ||
    !address ||
    !Number.isInteger(port) ||
    port < 1 ||
    port > 65535
  ) {
    return [];
  }

  const release = given.release || "oneuptime";
  const namespace = given.namespace || "oneuptime";
  const service = given.service || `${release}-nginx`;
  const kubectl = given.kubectl || "kubectl";
  const proxyProtocol = Boolean(given.proxyProtocol);
  const where = describeTarget({ address: address, port: port });

  if (answer && answer.grpcStatus !== null && answer.grpcStatus !== undefined) {
    return [
      {
        id: "otlp-grpc-answers-from-here",
        component: "nginx",
        level: "ok",
        message: `From this computer, OTLP over gRPC without TLS answers at ${where} (${service}): grpc-status ${grpcStatusOf(answer.grpcStatus)}.`,
        fix: null,
        details: [],
      },
    ];
  }

  if (answer && answer.httpStatus) {
    const ingestDown = [502, 503, 504].includes(answer.httpStatus);

    if (ingestDown) {
      return [
        {
          id: "otlp-grpc-ingest-down-from-here",
          component: "nginx",
          level: "warn",
          message: `From this computer, ${where} (${service}) answers OTLP over gRPC, but the telemetry ingest behind it does not (HTTP ${answer.httpStatus}): exporters outside the cluster get nothing through.`,
          fix: `Check that the app or ingest pods are running (${kubectl} -n ${namespace} get pods -l appname=oneuptime), and read their logs for the reason: ${kubectl} -n ${namespace} logs deploy/${release}-app --tail=200.`,
          details: [],
        },
      ];
    }

    return [
      {
        id: "otlp-grpc-port-taken-from-here",
        component: "nginx",
        level: "warn",
        message: `From this computer, something answers at ${where} (${service}) with HTTP ${answer.httpStatus} and no grpc-status, so it is not OneUptime's OTLP over gRPC port: exporters outside the cluster get nothing through.`,
        fix: `Check that the load balancer for ${service} passes TCP or HTTP/2 (h2c) on port ${port} straight through to the gateway without downgrading it to HTTP/1.1. ${KUBERNETES_DOCS_REF}`,
        details: [],
      },
    ];
  }

  const error = (answer && answer.error) || "no answer";
  const proxyNote = proxyProtocol
    ? ` With nginx.proxyProtocol.enabled, also check that the load balancer sends the PROXY protocol on port ${port}, or the gateway drops the connection.`
    : "";

  return [
    {
      id: "otlp-grpc-unreachable-from-here",
      component: "nginx",
      level: "warn",
      message: `From this computer, nothing answers OTLP over gRPC at ${where} (${service}, ${error}): exporters outside the cluster get nothing through.`,
      fix: `Check that the load balancer and firewall for ${service} accept connections on port ${port} from outside the cluster.${proxyNote} If exporters only send from inside the cluster or through an Ingress or Gateway, set nginx.ports.otlpGrpc: null or nginx.service.type: ClusterIP in your Helm values and run helm upgrade.`,
      details: [],
    },
  ];
};

module.exports = {
  ASK_TIMEOUT_MS,
  DOCS_URL,
  KUBERNETES_DOCS_REF,
  KUBERNETES_PORT_NAME,
  PROXY_PROTOCOL_HEADER,
  SETTING,
  TRACE_EXPORT_PATH,
  askOtlpGrpc,
  describeTarget,
  grpcStatusOf,
  isOff,
  kubernetesOtlpGrpcEnvOf,
  kubernetesOtlpGrpcFindings,
  kubernetesOtlpGrpcFromHereFindings,
  kubernetesOtlpGrpcServiceOf,
  otlpGrpcFindings,
  otlpGrpcTargetOf,
};
