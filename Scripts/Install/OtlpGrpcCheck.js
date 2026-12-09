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

const isOff = (value) => {
  return ["off", "false", "no", "0"].includes(
    String(value || "")
      .replace(/\s/g, "")
      .toLowerCase(),
  );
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

module.exports = {
  DOCS_URL,
  SETTING,
  TRACE_EXPORT_PATH,
  askOtlpGrpc,
  otlpGrpcFindings,
  otlpGrpcTargetOf,
};
