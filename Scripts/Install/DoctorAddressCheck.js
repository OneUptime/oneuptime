// What the proxy in front of OneUptime lets through, as the server checks it (#12976).

const http = require("http");
const https = require("https");
const {
  PROXY_PROTOCOL_SETTING,
  ingressRequestOf,
  readsProxyProtocol,
} = require("./FollowIngressPort");
const { isPlaceholderValue } = require("./ReplacePlaceholderSecrets");
const { finding } = require("./DoctorFinding");
const { listed } = require("./StartOutput");

/*
 * WHY
 *
 * The doctor asks HOST for the address proof, and reads two things of how
 * that request arrived: the host name, and whether it came as HTTPS
 * (#7050). A proxy in front of OneUptime breaks more than that, and each
 * was learnt from a symptom, weeks apart: live updates that fall back to
 * long-polling without a word when the proxy drops the Upgrade header,
 * telemetry batches, attachments and probes' screenshots refused by a
 * proxy's 1 MB default, OTLP over gRPC that never arrives.
 *
 * WHAT IT ASKS, AND OF WHOM
 *
 * The server makes the check (Common/Server/Utils/Network/AddressCheck): it
 * opens HTTP_PROTOCOL://HOST as a visitor does, through whatever is in
 * front, with a WebSocket request for live updates, bodies of 5 and 50 MB
 * to an address that counts them and keeps none, and over HTTPS a gRPC
 * call. It answers what did not get through as OneUptime Health's findings,
 * with the fix of the proxy its answers named - the words Admin > Health >
 * Network & domains and diagnose.sh say too. This asks it to: POST
 * /api/admin/health/address-check, at the ingress on this server, as
 * Doctor.js's askTheServer asks it (ONEUPTIME_HTTP_PORT under the name
 * localhost, or 127.0.0.1:7848 while INGRESS_PROXY_PROTOCOL=true, #12980),
 * never at HOST, with config.env's key in the clusterkey header, URI-encoded
 * as every request that presents the key. Node's http, which follows no
 * redirect, so the header goes nowhere else. The check sends 55 MB and may
 * take half a minute, so this waits longer than the doctor's other requests.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts. Every effect is passed in, so the tests run it
 * without a server.
 */

// Where the server takes it: packages/App/API/AdminHealth.ts's POST /address-check.
const ADDRESS_CHECK_PATH = "/api/admin/health/address-check";

/*
 * How long the check may take: the server gives each step 5 seconds and the
 * bodies 15 in all (Common/Types/InstallationHealth/AddressCheck), so 25 at
 * most, and a check already under way on the App server is joined.
 */
const ADDRESS_CHECK_TIMEOUT_MS = 60 * 1000;

// What each step that got through says, by the step's name.
const PASSED_WORDS = {
  websocket: () => {
    return "WebSocket connections are passed on";
  },
  "request-size": (step) => {
    return `requests of ${megabytesOf(step.bytes)} get through`;
  },
  grpc: () => {
    return "OTLP over gRPC is answered";
  },
};

// A size as the server's findings say it: "5 MB", "50 MB".
const megabytesOf = (bytes) => {
  const megabytes = Math.max(0, Number(bytes) || 0) / (1000 * 1000);

  return `${Number(megabytes.toFixed(1))} MB`;
};

/*
 * POSTs nothing, with options.method and options.headers: { status, body,
 * json } or { error } (an error code). It never follows a redirect, and
 * waits ADDRESS_CHECK_TIMEOUT_MS for the answer.
 */
const defaultRequest = (url, options) => {
  return new Promise((resolve) => {
    let settled = false;
    const finish = (answer) => {
      if (!settled) {
        settled = true;
        resolve(answer);
      }
    };

    let request;

    try {
      const client = url.indexOf("https:") === 0 ? https : http;
      const headers = Object.assign(
        { "Content-Length": "0" },
        (options && options.headers) || {},
      );

      request = client.request(
        url,
        {
          method: (options && options.method) || "POST",
          headers: headers,
          timeout: ADDRESS_CHECK_TIMEOUT_MS,
        },
        (response) => {
          let body = "";
          response.setEncoding("utf8");
          response.on("data", (chunk) => {
            if (body.length < 1024 * 1024) {
              body += chunk;
            }
          });
          response.on("end", () => {
            let json = null;

            try {
              json = JSON.parse(body);
            } catch (_error) {
              json = null;
            }

            finish({ status: response.statusCode, body: body, json: json });
          });
        },
      );
    } catch (error) {
      finish({ error: (error && error.code) || "EINVAL" });
      return;
    }

    request.on("timeout", () => {
      request.destroy();
      finish({ error: "ETIMEDOUT" });
    });
    request.on("error", (error) => {
      finish({ error: (error && error.code) || "ERROR" });
    });
    request.end();
  });
};

/*
 * Has the server check HOST through the proxy in front (#12976): its
 * answer, { status, json: { result, findings } }, or { error }; null, asking
 * nothing, while config.env holds no key of its own. given: Doctor.js's run
 * options, for given.request; settings: config.env's (Config.js).
 */
const askAddressCheck = (given, settings) => {
  const request = given.request || defaultRequest;
  const proxyProtocol = readsProxyProtocol(
    settings.get(PROXY_PROTOCOL_SETTING),
  );
  const ingress = ingressRequestOf(
    settings.get("ONEUPTIME_HTTP_PORT"),
    proxyProtocol,
  );
  const ingressUrl = ingress ? ingress.url : "http://localhost";
  const ingressHost = ingress ? ingress.host : "localhost";
  const secret = String(settings.get("ONEUPTIME_SECRET") || "").trim();

  if (secret && !isPlaceholderValue(secret)) {
    return request(`${ingressUrl}${ADDRESS_CHECK_PATH}`, {
      method: "POST",
      headers: { Host: ingressHost, clusterkey: encodeURIComponent(secret) },
    });
  }

  return Promise.resolve(null);
};

// A step of the check's result, by its name; null when it has none.
const stepOf = (result, name) => {
  const steps = result && Array.isArray(result.steps) ? result.steps : [];

  for (const step of steps) {
    if (step && step.step === name) {
      return step;
    }
  }

  return null;
};

/*
 * Why the check could not open the address from OneUptime's containers,
 * when it could not: the name that did not resolve there, or the answer
 * HOST gave; null when it opened it.
 */
const unreachedWordsOf = (result, answerOf) => {
  const dns = stepOf(result, "dns");
  const reach = stepOf(result, "reach");

  if (dns && dns.outcome !== "ok") {
    return dns.outcome === "failed"
      ? "the name does not resolve there"
      : answerOf({ error: dns.error || "ETIMEDOUT" });
  }

  if (reach && reach.outcome !== "ok") {
    return reach.status
      ? `HTTP ${reach.status}, not this OneUptime`
      : answerOf({ error: reach.error || "ERROR" });
  }

  return null;
};

/*
 * Pure: what to say of the server's answer to the address check, in the
 * server's own words. server: Doctor.js's { fixOf, guideOf, answerOf },
 * which say the fix and guide of its other findings, and an answer that is
 * no finding. Nothing from a server that does not check - one from before
 * the check (404), or none asked (null) - nor from one that refuses the
 * key, which the doctor's question to it says already.
 */
const addressCheckFindings = (response, publicUrl, server) => {
  if (
    !response ||
    response.status === 404 ||
    response.status === 400 ||
    response.status === 401
  ) {
    return [];
  }

  if (
    response.error ||
    response.status !== 200 ||
    !response.json ||
    typeof response.json !== "object"
  ) {
    return [
      finding(
        "address-check-unanswered",
        "note",
        `What the proxy in front of OneUptime lets through to ${publicUrl} was not checked: OneUptime did not finish the check (${server.answerOf(response)}).`,
      ),
    ];
  }

  const answer = response.json;
  const result =
    answer.result && typeof answer.result === "object" ? answer.result : null;
  const address = (result && result.address) || publicUrl;
  const findings = [];
  // Info: worth knowing, nothing to fix - a note, after the rest.
  const notes = [];

  for (const entry of Array.isArray(answer.findings) ? answer.findings : []) {
    if (
      !entry ||
      !entry.sentence ||
      (entry.level !== "fix" &&
        entry.level !== "warn" &&
        entry.level !== "info")
    ) {
      continue;
    }

    const isInfo = entry.level === "info";
    const fix = isInfo ? null : server.fixOf(entry, publicUrl);
    const guide = server.guideOf(entry, fix);

    // With the server's own id, as its other findings (#12821), and its guide.
    (isInfo ? notes : findings).push(
      Object.assign(
        finding(
          { id: entry.id, component: entry.title },
          isInfo ? "note" : entry.level,
          `${entry.title ? `${entry.title}: ` : ""}${entry.sentence}`,
          fix,
        ),
        { source: "server", sentence: entry.sentence },
        guide ? { guide: guide } : {},
      ),
    );
  }

  const unreached = unreachedWordsOf(result, server.answerOf);

  if (unreached) {
    notes.push(
      finding(
        "address-check-unreachable",
        "note",
        `What the proxy in front of OneUptime lets through was not checked: from OneUptime's own containers, ${address} could not be opened (${unreached}).`,
      ),
    );
  }

  const passed = ["websocket", "request-size", "grpc"]
    .map((name) => {
      return stepOf(result, name);
    })
    .filter((step) => {
      return step && step.outcome === "ok";
    })
    .map((step) => {
      return PASSED_WORDS[step.step](step);
    });

  if (passed.length > 0) {
    findings.push(
      finding(
        "address-check-passed",
        "ok",
        `Through ${address}, ${listed(passed)}.`,
      ),
    );
  }

  return findings.concat(notes);
};

module.exports = {
  ADDRESS_CHECK_PATH,
  ADDRESS_CHECK_TIMEOUT_MS,
  addressCheckFindings,
  askAddressCheck,
  defaultRequest,
};
