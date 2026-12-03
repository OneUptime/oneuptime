import net from "net";
import http from "http";
import { Duplex } from "stream";
import {
  Aedes,
  AuthenticateError,
  Client,
  PublishPacket,
  Subscription,
} from "aedes";
import WebSocket, { WebSocketServer } from "ws";
import Express from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import Telemetry, {
  Span,
  SpanKind,
  SpanStatusCode,
} from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import TelemetryContext from "Common/Server/Utils/Telemetry/TelemetryContext";
import {
  COMPONENT_ATTRIBUTE_KEY,
  TelemetryComponent,
  UNIT_OF_WORK_ATTRIBUTE_KEY,
  UnitOfWork,
} from "Common/Types/Telemetry/UnitOfWork";
import IngestRequestMetrics from "./Middleware/IngestRequestMetrics";
import ObjectID from "Common/Types/ObjectID";
import TelemetryIngestionKeyService from "Common/Server/Services/TelemetryIngestionKeyService";
import PayAsYouGoBillingService from "Common/Server/Services/PayAsYouGoBillingService";
import PaymentRequiredException from "Common/Types/Exception/PaymentRequiredException";
import ProjectBlockedException from "Common/Types/Exception/ProjectBlockedException";
import ProjectService from "Common/Server/Services/ProjectService";
import TelemetryIngestionKeyLastUsed from "Common/Server/Utils/Telemetry/TelemetryIngestionKeyLastUsed";
import TelemetryIngestionKeySecretDigest from "Common/Server/Utils/Telemetry/TelemetryIngestionKeySecretDigest";
import SecretDigest from "Common/Server/Utils/Telemetry/SecretDigest";
import TelemetryIngestionKeyGuard, {
  TELEMETRY_INGEST_REFUSAL_REASON_FOR_KEY_REFUSAL,
  TelemetryIngestionKeyRefusal,
} from "Common/Server/Utils/Telemetry/TelemetryIngestionKeyGuard";
import TelemetryIngestionKeyPolicy from "Common/Types/Telemetry/TelemetryIngestionKeyPolicy";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";
import TelemetryIngestRefusalRecorder, {
  recordTelemetryIngestBillingRefusal,
} from "Common/Server/Utils/Telemetry/TelemetryIngestRefusalRecorder";
import IoTDeviceCredentialService, {
  IoTDeviceCredentialContext,
} from "Common/Server/Services/IoTDeviceCredentialService";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import { TelemetryIngestShedError } from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import {
  QUEUE_REFUSAL_SURFACE_FOR_SIGNAL,
  getTelemetryIngestRefusalReasonForBudget,
} from "Common/Types/Telemetry/TelemetryIngestRefusal";
import {
  MQTT_INGEST_ENABLED,
  MQTT_INGEST_PORT,
  MQTT_MAX_CONNECTIONS,
  MQTT_WEBSOCKET_PATH,
} from "./Config";
import GracefulShutdown, {
  ShutdownPriority,
} from "Common/Server/Utils/GracefulShutdown";
import MqttPacketSizeGuard from "./Utils/MqttPacketSizeGuard";
import MqttMetricsBatcher, { MqttBatchFull } from "./Utils/MqttMetricsBatcher";
import {
  buildOtlpResourceMetrics,
  parseMqttPublish,
  MqttIngestPayload,
  MqttPublishParseResult,
  MQTT_MAX_PAYLOAD_BYTES,
  scopePublishToDevice,
} from "./Utils/MqttTelemetryMapper";

/*
 * MQTT ingestion for IoT devices — an in-process broker started from
 * the Telemetry FeatureSet alongside the gRPC OTLP server (same
 * pattern: a non-HTTP listener that authenticates a telemetry
 * ingestion key and feeds the shared BullMQ ingest pipeline).
 *
 * Listeners:
 *   - raw TCP on MQTT_INGEST_PORT (default 1883) — for devices that
 *     can reach the app service directly (in-cluster, port-forward,
 *     or an operator-exposed LoadBalancer),
 *   - MQTT-over-WebSocket at MQTT_WEBSOCKET_PATH on the main HTTP
 *     server — rides the existing Nginx ingress on 80/443, so it
 *     works on every deployment with zero extra network surface.
 *
 * AUTH: CONNECT carries the project's Telemetry Ingestion Key as the
 * password (username is ignored; the key is accepted there as a
 * fallback for clients that only expose one field). The key resolves
 * to a projectId through the same cached lookup the HTTP OTLP path
 * uses, and like the HTTP and gRPC paths we reject bad credentials
 * explicitly (CONNACK rc=4) so a misconfigured device fails loudly
 * instead of silently dropping data. An MQTT 3.1.1 CONNACK carries no
 * reason, so unlike gRPC's status details the device is not told why;
 * the broker logs it. The key is checked again on every publish, so
 * one switched off, expired, deleted or given a new secret closes a
 * session that is already open within a few seconds (issue #8147).
 *
 * On success the MQTT clientId is namespaced
 * by projectId: aedes keys its session/takeover map on clientId
 * globally, so without the prefix a client in one project could evict
 * (and fire the Last Will of) another project's device that happens
 * to use the same clientId.
 *
 * INGESTION happens in authorizePublish (which aedes also applies to
 * Last Will messages, with the deceased client attached) — a device
 * that sets its Will to oneuptime/<fleet>/<device>/status = "offline"
 * gets iot_device_up=0 published on its behalf the moment its session
 * dies, which is what the stock iot-device-offline alert template and
 * the inventory isUp column key off. Ingestion is at-least-once: a
 * QoS 1/2 retransmission is authorized (and therefore ingested)
 * again, so duplicate datapoints are possible when an ack is lost.
 *
 * SUBSCRIPTIONS are denied (granted qos 128): ingestion is one-way in
 * this iteration, and because fleet names are only unique per project
 * a cross-project subscriber must never see another tenant's topics.
 * Since nothing can ever subscribe, the retain flag is cleared on
 * every accepted publish — otherwise aedes' in-memory persistence
 * would pin every retained payload for the life of the process.
 */

// MQTT 3.1.1 CONNACK return code 4 — bad user name or password.
const CONNACK_BAD_USERNAME_OR_PASSWORD: number = 4;
// MQTT 3.1.1 CONNACK return code 3 — server unavailable.
const CONNACK_SERVER_UNAVAILABLE: number = 3;

/*
 * Hard cap on a single MQTT packet as declared by its remaining-length
 * header: payload cap plus headroom for the topic and packet header.
 * Enforced on the raw byte stream BEFORE the packet is buffered (see
 * MqttPacketSizeGuard) — mqtt-packet would otherwise accumulate up to
 * ~256 MB per connection before authorizePublish ever runs.
 */
const MQTT_MAX_PACKET_BYTES: number = MQTT_MAX_PAYLOAD_BYTES + 8 * 1024;

/*
 * projectId per authenticated client. WeakMap so state dies with the
 * client object — including the dead client aedes hands back when it
 * authorizes a Last Will publish.
 */
interface MqttAuthContext {
  projectId: ObjectID;
  /*
   * Present when the client authenticated with a project-wide ingestion
   * key. Absent for a device credential, which is not an ingestion key.
   */
  ingestionKey?: MqttIngestionKeyContext;
  /*
   * Present when the client authenticated with a per-device credential
   * (username = credential id, password = device secret) instead of a
   * project-wide ingestion key. Device-authenticated clients may only
   * publish under their own oneuptime/<fleet>/<device>/... topics, and
   * every publish re-validates the credential through the service's
   * cache, so a credential switched off or deleted cuts a connected device
   * off within about a second on every server (issue #8371).
   */
  device?: MqttDeviceContext;
}

/*
 * The device credential a client connected with. The secret it presented is
 * kept as its digest, never the secret (SecretDigest): a heap snapshot of a
 * broker with a fleet on it holds no device's live password. Each publish
 * compares it with the credential's current digest, so a credential whose
 * secret is no longer the one the device holds stops the session too.
 */
interface MqttDeviceContext {
  credentialId: string;
  projectId: string;
  fleetName: string;
  externalId: string;
  secretKeyDigest: string;
}

/*
 * The ingestion key a client connected with, and how it proved it held it.
 *
 * Every publish checks the key again (issue #8147): a key switched off,
 * past its expiry, deleted or given a new secret stops a session that is
 * already open within CURRENT_STATE_FRESH_MS (TelemetryIngestionKeyService),
 * not when the device next reconnects - which, for a gateway with a
 * keep-alive, can be weeks. A new secret is caught by comparing digests:
 * the session keeps the digest of the secret it presented at CONNECT, never
 * the secret, so a heap snapshot of a broker with a thousand gateways on it
 * holds no live credential (TelemetryIngestionKeySecretDigest).
 */
interface MqttIngestionKeyContext {
  ingestionKeyId: ObjectID;
  secretKeyDigest: string;
  /*
   * Set once a publish found the key stopped and the client was closed:
   * nothing it publishes after - the Last Will aedes publishes as it closes
   * the client - is ingested, checked or counted again.
   */
  isStopped: boolean;
}

const clientAuthContexts: WeakMap<Client, MqttAuthContext> = new WeakMap();

function makeAuthenticateError(
  message: string,
  returnCode: number,
): AuthenticateError {
  return Object.assign(new Error(message), {
    returnCode,
  }) as AuthenticateError;
}

/*
 * Telemetry ingestion keys, device credential ids and device secrets
 * are all UUIDs by construction. Rejecting non-UUID credentials up
 * front keeps garbage CONNECT floods off Postgres entirely (the
 * secretKey columns are uuid-typed, so a non-UUID value would
 * otherwise error the query itself).
 */
const UUID_REGEX: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/*
 * Whether a device credential, as it is now, is still the one a session
 * proved it held: the same project, and the secret whose digest the session
 * kept. Digests compare in constant time (SecretDigest.matches); both sides
 * are digests of lower-cased UUIDs, as Postgres compares them.
 */
function isSameDeviceCredential(
  context: IoTDeviceCredentialContext,
  device: MqttDeviceContext,
): boolean {
  return (
    context.projectId.toLowerCase() === device.projectId.toLowerCase() &&
    SecretDigest.matches(context.secretKeyDigest, device.secretKeyDigest)
  );
}

async function resolveAuthContext(
  username: string | undefined,
  password: Buffer | undefined,
): Promise<MqttAuthContext | null> {
  const usernameText: string = username?.trim() || "";
  const passwordText: string = password?.toString("utf8").trim() || "";

  /*
   * PER-DEVICE credential: username carries the credential id and the
   * password carries the device secret. A UUID username that matches
   * a registered credential must present the matching secret — no
   * fall-through to project auth on a wrong secret, so a stolen
   * credential id cannot be retried against the project-key path.
   */
  if (usernameText && UUID_REGEX.test(usernameText)) {
    const context: IoTDeviceCredentialContext | null =
      await IoTDeviceCredentialService.getCredentialContext(usernameText);

    if (context) {
      if (
        !passwordText ||
        !UUID_REGEX.test(passwordText) ||
        !SecretDigest.matches(
          SecretDigest.of(passwordText),
          context.secretKeyDigest,
        )
      ) {
        return null;
      }

      // Device credentials do not resolve a project key: asked here instead.
      if (
        await ProjectService.isProjectBlocked(new ObjectID(context.projectId))
      ) {
        throw new ProjectBlockedException();
      }

      /*
       * Admission, like every other ingest path's: a refusal a moment old
       * answers again rather than asking Stripe on every connect (#12353).
       */
      await PayAsYouGoBillingService.requirePayAsYouGo(
        new ObjectID(context.projectId),
        { allowStaleDenial: true },
      );

      return {
        projectId: new ObjectID(context.projectId),
        device: {
          credentialId: context.credentialId,
          projectId: context.projectId,
          fleetName: context.fleetName,
          externalId: context.externalId,
          secretKeyDigest: SecretDigest.of(passwordText),
        },
      };
    }
  }

  /*
   * PROJECT-WIDE ingestion key: rides the password field (username is
   * ignored); some constrained MQTT clients only expose a username,
   * so accept the key there as a fallback. Anything this throws is
   * infrastructural (e.g. Postgres down) and propagates to the
   * authenticate catch, which answers CONNACK rc=3 (server
   * unavailable) so well-behaved devices retry later instead of
   * concluding their credentials are wrong.
   */
  const projectSecretKey: string = passwordText || usernameText;

  if (!projectSecretKey || !UUID_REGEX.test(projectSecretKey)) {
    return null;
  }

  const policy: TelemetryIngestionKeyPolicy | null =
    await TelemetryIngestionKeyService.getPolicyFromSecretKey(projectSecretKey);

  if (!policy) {
    return null;
  }

  /*
   * Kill switch, expiry, and the key TYPE.
   *
   * The type check matters MORE here than on the gRPC port, not less. This
   * broker's WebSocket listener rides the ordinary HTTP ingress, so unlike
   * raw MQTT over TCP it is reachable straight from page JavaScript — which
   * means a Browser key lifted out of a customer's page source could be
   * replayed into MQTT ingest by the same script that scraped it, from any
   * origin, with no Origin check to fail (a WebSocket handshake's Origin is
   * not something this broker inspects). No OneUptime browser SDK publishes
   * MQTT; browser keys exist for OTLP, session replay and Sentry's browser
   * SDKs. So a Browser key presented at CONNECT has no honest explanation,
   * and is refused.
   */
  if (isIngestionKeyRefused(policy)) {
    return null;
  }

  const ingestionKey: MqttIngestionKeyContext = {
    ingestionKeyId: policy.ingestionKeyId,
    secretKeyDigest: TelemetryIngestionKeySecretDigest.of(projectSecretKey),
    isStopped: false,
  };

  /*
   * And the key as it is now, as every publish asks it. The lookup by
   * secret above can be a second behind on servers that did not make a
   * change, and up to a minute while Redis is down (issue #8370), so a key
   * stopped moments ago could still pass it - and a gateway thrown off on
   * its publish would reconnect straight into a session it may not use.
   * Asked here, it is refused with rc=4 instead, within the same few
   * seconds as the publish.
   */
  const current: TelemetryIngestionKeyPolicy | null =
    await getCurrentIngestionKeyPolicy({
      projectId: policy.projectId,
      ingestionKey: ingestionKey,
    });

  if (!current) {
    return null;
  }

  return { projectId: policy.projectId, ingestionKey: ingestionKey };
}

/*
 * Whether this key may not send over MQTT - switched off, past its expiry,
 * or a Browser key - and if so, says why in the log and counts it against
 * the key.
 */
function isIngestionKeyRefused(policy: TelemetryIngestionKeyPolicy): boolean {
  const refusal: TelemetryIngestionKeyRefusal | null =
    TelemetryIngestionKeyGuard.getRefusal({
      policy: policy,
      surface: TelemetryIngestSurface.Mqtt,
    });

  if (!refusal) {
    return false;
  }

  /*
   * CONNACK rc=4 carries no reason string on the wire — MQTT 3.1.1 has no
   * field for one — and a client closed on its publish is told nothing at
   * all, so this log line is the only place the WHY exists. It names the
   * key id and the refusal reason and never the credential: on this
   * transport the password IS the ingestion key, which is why nothing in
   * this file ever logs it.
   */
  logger.warn(
    `MQTT: ingestion key ${policy.ingestionKeyId.toString()} refused — ${refusal.reason}.`,
    { service: "telemetry" },
  );

  // Counted against the key, for its page (issue #6378).
  TelemetryIngestRefusalRecorder.record({
    projectId: policy.projectId,
    ingestionKeyId: policy.ingestionKeyId,
    reason: TELEMETRY_INGEST_REFUSAL_REASON_FOR_KEY_REFUSAL[refusal.reason],
    surface: TelemetryIngestSurface.Mqtt,
  });

  return true;
}

/*
 * The key a client connected with, as it is now (issue #8147) - or null
 * when it may no longer send: deleted, given a new secret, switched off or
 * past its expiry (TelemetryIngestionKeyService.getCurrentPolicyById, kept
 * for a few seconds, so publishes do not read Postgres). A key that is
 * gone, or has a new secret, is not counted: like a token no key has at
 * CONNECT, the secret the client holds opens no key. Anything the lookup
 * throws is infrastructural and propagates.
 */
async function getCurrentIngestionKeyPolicy(data: {
  projectId: ObjectID;
  ingestionKey: MqttIngestionKeyContext;
}): Promise<TelemetryIngestionKeyPolicy | null> {
  const current: TelemetryIngestionKeyPolicy | null =
    await TelemetryIngestionKeyService.getCurrentPolicyById({
      ingestionKeyId: data.ingestionKey.ingestionKeyId,
      secretKeyDigest: data.ingestionKey.secretKeyDigest,
    });

  /*
   * A key never moves between projects; a different project on the row
   * would mean the id now names something else, and is no key of this
   * session's.
   */
  if (
    !current ||
    current.projectId.toString().toLowerCase() !==
      data.projectId.toString().toLowerCase()
  ) {
    logger.warn(
      `MQTT: ingestion key ${data.ingestionKey.ingestionKeyId.toString()} refused — it was deleted, or its secret was reset.`,
      { service: "telemetry" },
    );
    return null;
  }

  if (isIngestionKeyRefused(current)) {
    return null;
  }

  return current;
}

async function handleAuthorizePublish(
  client: Client | null,
  packet: PublishPacket,
): Promise<void> {
  /*
   * Nothing can ever subscribe here, so retained state could never be
   * read — clear the flag on every accepted publish (including Wills)
   * so aedes' in-memory persistence does not pin each unique topic's
   * last payload for the life of the process.
   */
  packet.retain = false;

  /*
   * client is null only for broker-internal publishes (e.g. persisted
   * wills replayed for a dead broker id — not a path the in-memory
   * persistence produces). Nothing to ingest without a project.
   */
  if (!client) {
    return;
  }

  const authContext: MqttAuthContext | undefined =
    clientAuthContexts.get(client);

  if (!authContext) {
    throw new Error("MQTT: publish rejected — client is not authenticated.");
  }

  const projectId: ObjectID = authContext.projectId;

  if (authContext.device) {
    /*
     * Revocation check on every publish, served from the service's cache
     * (no Postgres read per publish): a credential switched off or deleted
     * through any server cuts a connected device off within about a second
     * (the credential's generation, issue #8371), or within a minute while
     * Redis is down, instead of lingering for the life of its session. A
     * credential whose secret is no longer the one the device connected
     * with stops it too.
     */
    const liveContext: IoTDeviceCredentialContext | null =
      await IoTDeviceCredentialService.getCredentialContext(
        authContext.device.credentialId,
      );

    if (
      !liveContext ||
      !isSameDeviceCredential(liveContext, authContext.device)
    ) {
      logger.warn(
        `MQTT: closing client "${client.id}" — device credential was revoked or deleted.`,
        { service: "telemetry" },
      );
      client.close();
      return;
    }
  }

  /*
   * The ingestion key it connected with, as it is now (issue #8147): a key
   * switched off, past its expiry, deleted or given a new secret since
   * CONNECT closes the client, so it reconnects and is refused with rc=4.
   * Nothing it sent is ingested or stamped - its Last Will, which aedes
   * publishes as the client closes, included.
   */
  let currentIngestionKey: TelemetryIngestionKeyPolicy | null = null;

  if (authContext.ingestionKey) {
    if (authContext.ingestionKey.isStopped) {
      return;
    }

    currentIngestionKey = await getCurrentIngestionKeyPolicy({
      projectId: projectId,
      ingestionKey: authContext.ingestionKey,
    });

    if (!currentIngestionKey) {
      authContext.ingestionKey.isStopped = true;
      logger.warn(
        `MQTT: closing client "${client.id}" — the ingestion key it connected with can no longer send.`,
        { service: "telemetry" },
      );
      client.close();
      return;
    }
  }

  /*
   * A Will packet is the only publish that reaches this hook carrying
   * a clientId (stamped at CONNECT). aedes' periodic will sweep can
   * replay wills for clients that are STILL CONNECTED (e.g. after a
   * forward wall-clock jump makes the broker's own heartbeat look
   * stale) — ingesting those would mark every live device offline at
   * once. A genuine death always closes the client first, so a live
   * client's will replay is accepted (harmless — there are no
   * subscribers) but not ingested.
   */
  const willClientId: string | undefined = (
    packet as PublishPacket & { clientId?: string }
  ).clientId;
  if (willClientId && client.closed === false) {
    logger.warn(
      `MQTT: skipped will replay for still-connected client "${client.id}".`,
      { service: "telemetry" },
    );
    return;
  }

  /*
   * A connected session can outlive its project's payment setup, including
   * device credentials that do not use a project ingestion key - and can
   * outlive its project being blocked by a master admin.
   */
  if (await ProjectService.isProjectBlocked(projectId)) {
    throw new ProjectBlockedException();
  }

  // Admission: on every publish, so a refusal a moment old answers again.
  await PayAsYouGoBillingService.requirePayAsYouGo(projectId, {
    allowStaleDenial: true,
  });

  const payload: Buffer = Buffer.isBuffer(packet.payload)
    ? packet.payload
    : Buffer.from(packet.payload || "", "utf8");
  const startNs: bigint = process.hrtime.bigint();
  const payloadBytes: number = payload.byteLength;

  const parsed: MqttPublishParseResult = parseMqttPublish({
    topic: packet.topic,
    payload,
    nowMs: Date.now(),
  });

  if (parsed.error !== undefined) {
    /*
     * MQTT 3.1.1 has no per-message NACK: erroring the callback would
     * destroy the connection, and at QoS 1 with a persistent session
     * the client is required to retransmit the same message on
     * reconnect ([MQTT-4.4.0-1]) — a poison-message livelock. Accept
     * and drop instead, with a log the operator can find.
     */
    logger.warn(
      `MQTT: dropped publish to "${packet.topic}" — ${parsed.error}`,
      { service: "telemetry" },
    );
    IngestRequestMetrics.recordProtocolIngest({
      signal: "metrics",
      surface: TelemetryIngestSurface.Mqtt,
      outcome: "rejected",
      durationMs: Number(process.hrtime.bigint() - startNs) / 1e6,
      payloadBytes: payloadBytes,
    });
    AppMetrics.getIngestRejectedCounter().add(1, {
      "telemetry.signal": "metrics",
      "telemetry.surface": TelemetryIngestSurface.Mqtt,
      reason: "malformed_payload",
    });
    return;
  }

  if (authContext.device) {
    /*
     * Topic isolation: a device-authenticated client may only publish
     * under its own fleet/device identity. Fleet names compare
     * case-insensitively (fleet find-or-create is case-insensitive);
     * device ids compare byte-exact (device.id labels are verbatim).
     * Violations are dropped, not errored — same no-NACK reasoning as
     * malformed payloads.
     */
    const scoped: MqttIngestPayload | null = scopePublishToDevice({
      payload: parsed.payload,
      device: authContext.device,
    });

    if (!scoped) {
      logger.warn(
        `MQTT: dropped publish to "${packet.topic}" — device credential "${authContext.device.credentialId}" is scoped to fleet "${authContext.device.fleetName}", device "${authContext.device.externalId}".`,
        { service: "telemetry" },
      );
      IngestRequestMetrics.recordProtocolIngest({
        signal: "metrics",
        surface: TelemetryIngestSurface.Mqtt,
        outcome: "rejected",
        durationMs: Number(process.hrtime.bigint() - startNs) / 1e6,
        payloadBytes: payloadBytes,
      });
      AppMetrics.getIngestRejectedCounter().add(1, {
        "telemetry.signal": "metrics",
        "telemetry.surface": TelemetryIngestSurface.Mqtt,
        reason: "device_scope_violation",
      });
      return;
    }

    parsed.payload = scoped;
  }

  if (TelemetryIngestionDisabled.isDisabled()) {
    AppMetrics.getIngestRejectedCounter().add(1, {
      "telemetry.signal": "metrics",
      "telemetry.surface": TelemetryIngestSurface.Mqtt,
      reason: "disabled",
    });
    // Same contract as the other ingest paths: accept and drop.
    return;
  }

  /*
   * The publish's resourceMetrics entry, serialized once: it is queued
   * with its project's other publishes of the moment, as one OTLP/JSON
   * metrics job the worker decodes exactly like an HTTP POST of it
   * (MqttMetricsBatcher, #12280).
   */
  const resourceMetricsJson: string = JSON.stringify(
    buildOtlpResourceMetrics(parsed.payload),
  );

  let outcome: "accepted" | "rejected" | "error" = "error";
  const enqueuePublish: () => Promise<void> = async (): Promise<void> => {
    try {
      // Resolves once the job that holds the publish is queued.
      await MqttMetricsBatcher.add({
        projectId: projectId,
        resourceMetricsJson: resourceMetricsJson,
        packetBytes: payloadBytes,
      });
      outcome = "accepted";
    } catch (err) {
      /*
       * Refused because too many publishes already wait to be queued on
       * this server: not acknowledged, so the device sends it again.
       */
      if (err instanceof MqttBatchFull) {
        outcome = "rejected";
        AppMetrics.getIngestRejectedCounter().add(1, {
          "telemetry.signal": "metrics",
          "telemetry.surface": TelemetryIngestSurface.Mqtt,
          reason: "queue_busy",
        });
      }

      /*
       * Refused while OneUptime catches up (TelemetryIngestShedding): counted
       * against the key the client connected with, as the HTTP and gRPC
       * ports count theirs (#11440), so the project's pages say so. A device
       * credential names no key, and is counted nowhere.
       */
      if (err instanceof TelemetryIngestShedError) {
        outcome = "rejected";
        AppMetrics.getIngestRejectedCounter().add(1, {
          "telemetry.signal": "metrics",
          "telemetry.surface": TelemetryIngestSurface.Mqtt,
          reason: "queue_shed",
        });
        if (currentIngestionKey) {
          TelemetryIngestRefusalRecorder.record({
            projectId: currentIngestionKey.projectId,
            ingestionKeyId: currentIngestionKey.ingestionKeyId,
            reason: getTelemetryIngestRefusalReasonForBudget(err.refusal),
            surface: QUEUE_REFUSAL_SURFACE_FOR_SIGNAL[err.refusal.signal],
          });
        }
      }

      throw err;
    } finally {
      IngestRequestMetrics.recordProtocolIngest({
        signal: "metrics",
        surface: TelemetryIngestSurface.Mqtt,
        outcome: outcome,
        durationMs: Number(process.hrtime.bigint() - startNs) / 1e6,
        payloadBytes: payloadBytes,
      });
    }
  };

  await TelemetryContext.runWithContext(
    {
      projectId: projectId.toString(),
      [UNIT_OF_WORK_ATTRIBUTE_KEY]: UnitOfWork.HttpRequest,
      [COMPONENT_ATTRIBUTE_KEY]: TelemetryComponent.Api,
      telemetryIngestSurface: TelemetryIngestSurface.Mqtt,
    },
    async (): Promise<void> => {
      if (!Telemetry.isSpanExportEnabled()) {
        await enqueuePublish();
        return;
      }

      await Telemetry.startActiveSpan({
        name: "mqtt.publish",
        options: {
          kind: SpanKind.SERVER,
          attributes: {
            "messaging.system": "mqtt",
            "telemetry.signal": "metrics",
            "telemetry.surface": TelemetryIngestSurface.Mqtt,
            "telemetry.payload.bytes": payloadBytes,
          },
        },
        fn: async (span: Span): Promise<void> => {
          try {
            await enqueuePublish();
          } catch (err) {
            span.setStatus({
              code: SpanStatusCode.ERROR,
              message: err instanceof Error ? err.message : String(err),
            });
            throw err;
          } finally {
            span.end();
          }
        },
      });
    },
  );

  /*
   * The key is now in use, so "Last Used At" and the guides' first-data
   * wait see a key that sends only over MQTT (issue #8020). Stamped through
   * the helper the HTTP and gRPC paths use, and only here, once the queue
   * has taken the publish: a CONNECT refused for its key never gets a
   * publish, and a key stopped since CONNECT, a blocked or unpaid project,
   * a dropped payload (malformed, off its device's topics, or ingest
   * switched off), a skipped will replay and a failed enqueue all return or
   * throw before this line. A device credential names no ingestion key, so
   * nothing is stamped for it. Fire and forget, so the publish is never held
   * up by it.
   */
  if (currentIngestionKey) {
    TelemetryIngestionKeyLastUsed.stamp(currentIngestionKey);
  }
}

async function createMqttBroker(): Promise<Aedes> {
  /*
   * Aedes 1.x initializes its async persistence layer before the broker can
   * accept connections. Awaiting createBroker is therefore part of startup,
   * not optional scheduling: binding either listener first can hand a client
   * to a broker whose session store is not ready yet.
   */
  const broker: Aedes = await Aedes.createBroker();

  broker.authenticate = (
    client: Client,
    username: Readonly<string | undefined>,
    password: Readonly<Buffer | undefined>,
    done: (error: AuthenticateError | null, success: boolean | null) => void,
  ): void => {
    resolveAuthContext(username as string | undefined, password as Buffer)
      .then((authContext: MqttAuthContext | null) => {
        if (!authContext) {
          logger.warn(
            `MQTT: CONNECT rejected for client "${client.id}" — missing or invalid credentials.`,
            { service: "telemetry" },
          );
          done(
            makeAuthenticateError(
              "Invalid telemetry ingestion key or device credential.",
              CONNACK_BAD_USERNAME_OR_PASSWORD,
            ),
            false,
          );
          return;
        }

        clientAuthContexts.set(client, authContext);

        /*
         * Namespace the clientId by project BEFORE aedes registers the
         * client: aedes keys its global session map on client.id and
         * disconnects an existing client with the same id (MQTT
         * takeover), so an un-namespaced id would let one tenant evict
         * another tenant's device — and fire its Last Will.
         */
        /*
         * Aedes assigns id immediately before it calls authenticate and uses
         * the possibly-updated value when it registers the session. Its 1.x
         * declaration marks the property readonly for consumers even though
         * the broker deliberately keeps it writable at this hook. Reflect
         * preserves the tenant namespace without weakening Client elsewhere.
         */
        Reflect.set(
          client,
          "id",
          `${authContext.projectId.toString()}/${client.id}`,
        );

        if (authContext.device) {
          /*
           * Liveness stamp for the registry UI — throttled inside the
           * service, and deliberately not awaited: a slow heartbeat
           * write must not delay the CONNACK.
           */
          IoTDeviceCredentialService.markConnected(
            new ObjectID(authContext.device.credentialId),
          ).catch((err: unknown) => {
            logger.debug(`MQTT: markConnected failed: ${err}`);
          });
        }

        logger.debug(
          `MQTT: client "${client.id}" authenticated for project ${authContext.projectId.toString()}${authContext.device ? ` (device "${authContext.device.externalId}" in fleet "${authContext.device.fleetName}")` : ""}.`,
        );
        done(null, true);
      })
      .catch((err: unknown) => {
        // Refusals, not outages: the device is not asked to retry.
        if (
          err instanceof PaymentRequiredException ||
          err instanceof ProjectBlockedException
        ) {
          logger.warn(err.message, { service: "telemetry" });

          /*
           * Counted against the project-wide key it was thrown for, when
           * one was (issue #6378); a device credential names no key.
           */
          recordTelemetryIngestBillingRefusal({
            err,
            surface: TelemetryIngestSurface.Mqtt,
          });
          done(
            makeAuthenticateError(
              err.message,
              CONNACK_BAD_USERNAME_OR_PASSWORD,
            ),
            false,
          );
          return;
        }

        logger.error("MQTT: error while authenticating client:", {
          service: "telemetry",
        });
        logger.error(err, { service: "telemetry" });
        done(
          makeAuthenticateError(
            "Authentication is temporarily unavailable.",
            CONNACK_SERVER_UNAVAILABLE,
          ),
          false,
        );
      });
  };

  broker.authorizePublish = (
    client: Client | null,
    packet: PublishPacket,
    callback: (error?: Error | null) => void,
  ): void => {
    handleAuthorizePublish(client, packet)
      .then(() => {
        callback(null);
      })
      .catch((err: Error) => {
        logger.warn(err.message || "MQTT: publish rejected.", {
          service: "telemetry",
        });
        callback(err);
      });
  };

  broker.authorizeSubscribe = (
    _client: Client,
    subscription: Subscription,
    callback: (error: Error | null, subscription?: Subscription | null) => void,
  ): void => {
    /*
     * Grant nothing (SUBACK rc 128). Ingestion is publish-only, and
     * fleet names are only unique per project — a subscription would
     * otherwise be able to observe another tenant's topic space.
     */
    logger.debug(
      `MQTT: denied subscription to "${subscription.topic}" — ingestion is publish-only.`,
    );
    callback(null, null);
  };

  broker.on("clientReady", (): void => {
    try {
      AppMetrics.getMqttConnectionsActive().add(1);
    } catch {
      // Metrics must never disrupt client lifecycle.
    }
  });

  broker.on("clientDisconnect", (): void => {
    try {
      AppMetrics.getMqttConnectionsActive().add(-1);
    } catch {
      // Metrics must never disrupt client lifecycle.
    }
  });

  broker.on("clientError", (client: Client, err: Error): void => {
    logger.debug(
      `MQTT: client "${client?.id}" error: ${err?.message || "unknown"}`,
    );
  });

  broker.on("connectionError", (client: Client, err: Error): void => {
    logger.debug(
      `MQTT: connection error for client "${client?.id}": ${err?.message || "unknown"}`,
    );
  });

  return broker;
}

/*
 * The transport half of a bridge: how bytes go back to the device and
 * how the underlying connection is paused/closed. One implementation
 * per listener (TCP socket, WebSocket).
 */
interface BridgeTransport {
  send: (chunk: Buffer, callback: (error?: Error | null) => void) => void;
  close: () => void;
  terminate: () => void;
  pause: () => void;
  resume: () => void;
}

interface Bridge {
  stream: Duplex;
  deliver: (chunk: Buffer) => void;
  endInput: () => void;
  failInput: (err: Error) => void;
}

/*
 * Bridge a connection to a Duplex stream aedes can treat like a TCP
 * socket, with three properties both listeners need:
 *
 *   - SIZE GUARD: the raw bytes run through MqttPacketSizeGuard so a
 *     packet declaring more than MQTT_MAX_PACKET_BYTES drops the
 *     connection before mqtt-packet buffers it (aedes has no
 *     max-packet-size option and the MQTT varint allows ~256 MB).
 *
 *   - COALESCED PUSHES: inbound bytes are combined into one push per
 *     macrotask. MQTT clients write packets field-by-field, so one
 *     packet arrives as a synchronous burst of tiny chunks — and a
 *     burst of push()es into an idle non-flowing stream is exactly
 *     the pattern aedes' 'readable' + read(null) loop misses on the
 *     Node 26 runtime (verified against Node 26.3; Node 22 handles
 *     it). A single push carrying the whole burst parses on both.
 *
 *   - BACKPRESSURE: when push() reports the readable buffer is full
 *     (aedes stalls consumption while an ingest enqueue awaits
 *     Redis), the transport is paused until aedes reads again —
 *     otherwise a fast publisher grows the buffer without bound.
 */
function createGuardedBridge(transport: BridgeTransport): Bridge {
  const guard: MqttPacketSizeGuard = new MqttPacketSizeGuard(
    MQTT_MAX_PACKET_BYTES,
  );

  const stream: Duplex = new Duplex({
    read(): void {
      transport.resume();
    },
    write(
      chunk: Buffer,
      _encoding: string,
      callback: (error?: Error | null) => void,
    ): void {
      transport.send(chunk, callback);
    },
    final(callback: (error?: Error | null) => void): void {
      transport.close();
      callback(null);
    },
    destroy(err: Error | null, callback: (error: Error | null) => void): void {
      transport.terminate();
      callback(err);
    },
  });

  let pendingChunks: Array<Buffer> = [];
  let flushScheduled: boolean = false;
  let ended: boolean = false;

  const flushPending: () => void = (): void => {
    flushScheduled = false;
    if (ended || pendingChunks.length === 0) {
      return;
    }
    const buffer: Buffer =
      pendingChunks.length === 1
        ? (pendingChunks[0] as Buffer)
        : Buffer.concat(pendingChunks as unknown as Array<Uint8Array>);
    pendingChunks = [];
    if (!stream.push(buffer)) {
      transport.pause();
    }
  };

  return {
    stream,
    deliver: (chunk: Buffer): void => {
      if (ended) {
        return;
      }
      if (!guard.feed(chunk)) {
        ended = true;
        logger.warn(
          `MQTT: dropped connection — packet exceeds the ${MQTT_MAX_PACKET_BYTES}-byte limit (or has a malformed length header).`,
          { service: "telemetry" },
        );
        stream.destroy(new Error("MQTT packet exceeds the size limit."));
        return;
      }
      pendingChunks.push(chunk);
      if (!flushScheduled) {
        flushScheduled = true;
        setImmediate(flushPending);
      }
    },
    endInput: (): void => {
      /*
       * Deliver anything still buffered, then end the readable side
       * so aedes tears the client session down.
       */
      flushPending();
      ended = true;
      stream.push(null);
    },
    failInput: (err: Error): void => {
      ended = true;
      stream.destroy(err);
    },
  };
}

export interface MqttTcpListenerHandle {
  server: net.Server;
  activeSockets: Set<net.Socket>;
}

export interface MqttWebSocketListenerHandle {
  wss: WebSocketServer;
  httpServer: http.Server;
  onUpgrade: (req: http.IncomingMessage, socket: Duplex, head: Buffer) => void;
}

export interface MqttServerResources {
  broker: Aedes;
  tcpListener?: MqttTcpListenerHandle | null | undefined;
  wsListener?: MqttWebSocketListenerHandle | null | undefined;
}

// Exported for tests.
export function startTcpListener(
  broker: Aedes,
  maxConnections: number = MQTT_MAX_CONNECTIONS,
): MqttTcpListenerHandle {
  const activeSockets: Set<net.Socket> = new Set();

  const server: net.Server = net.createServer((socket: net.Socket): void => {
    activeSockets.add(socket);
    socket.once("close", (): void => {
      activeSockets.delete(socket);
    });

    const bridge: Bridge = createGuardedBridge({
      send: (chunk: Buffer, callback: (error?: Error | null) => void): void => {
        // Node reports success by passing null, not undefined.
        socket.write(chunk, (err?: Error | null): void => {
          callback(err || null);
        });
      },
      close: (): void => {
        socket.end();
      },
      terminate: (): void => {
        socket.destroy();
      },
      pause: (): void => {
        socket.pause();
      },
      resume: (): void => {
        socket.resume();
      },
    });

    bridge.stream.on("error", (err: Error): void => {
      logger.debug(`MQTT: TCP stream error: ${err?.message || "unknown"}`);
    });

    socket.on("data", bridge.deliver);
    socket.on("end", bridge.endInput);
    socket.on("error", (err: Error): void => {
      bridge.failInput(err);
    });

    broker.handle(bridge.stream);
  });

  // Cap concurrent raw TCP connections so a storm cannot exhaust FDs or RAM.
  server.maxConnections = maxConnections;

  server.on("error", (err: Error): void => {
    logger.error(
      `MQTT: failed to listen on TCP port ${MQTT_INGEST_PORT}: ${err?.message}`,
      { service: "telemetry" },
    );
  });

  server.listen(MQTT_INGEST_PORT, () => {
    logger.info(
      `MQTT ingest server started on TCP port: ${MQTT_INGEST_PORT} (maxConnections=${maxConnections})`,
      {
        service: "telemetry",
      },
    );
  });

  return { server, activeSockets };
}

// Exported for tests.
export function startWebSocketListener(
  broker: Aedes,
  maxConnections: number = MQTT_MAX_CONNECTIONS,
): MqttWebSocketListenerHandle | null {
  const httpServer: http.Server = Express.getHttpServer();

  if (!httpServer) {
    logger.warn(
      "MQTT: HTTP server is not initialized; MQTT-over-WebSocket listener not started.",
      { service: "telemetry" },
    );
    return null;
  }

  /*
   * noServer + hand-rolled upgrade routing: attaching ws in server
   * mode with a `path` option makes it destroy upgrade requests for
   * every OTHER path — which would kill the socket.io /realtime
   * websockets sharing this HTTP server. With noServer we only ever
   * touch upgrades addressed to MQTT_WEBSOCKET_PATH and leave the
   * rest for socket.io's own listener.
   */
  const wss: WebSocketServer = new WebSocketServer({
    noServer: true,
    // MQTT ingest frames are tiny; never accept ws' 100 MiB default.
    maxPayload: MQTT_MAX_PACKET_BYTES,
    /*
     * MQTT-over-WebSocket clients offer the "mqtt" subprotocol and
     * most of them drop the connection when the server does not echo
     * it back. Prefer it; otherwise echo whatever was offered.
     */
    handleProtocols: (protocols: Set<string>): string | false => {
      if (protocols.has("mqtt")) {
        return "mqtt";
      }
      return protocols.values().next().value ?? false;
    },
  });

  const onUpgrade: (
    req: http.IncomingMessage,
    socket: Duplex,
    head: Buffer,
  ) => void = (
    req: http.IncomingMessage,
    socket: Duplex,
    head: Buffer,
  ): void => {
    const url: string = req.url || "";
    const queryIndex: number = url.indexOf("?");
    const pathname: string = queryIndex === -1 ? url : url.slice(0, queryIndex);

    if (pathname !== MQTT_WEBSOCKET_PATH) {
      // Not ours — another listener (e.g. socket.io) handles it.
      return;
    }

    if (wss.clients.size >= maxConnections) {
      logger.warn(
        `MQTT: rejected WebSocket upgrade — active connection limit (${maxConnections}) reached.`,
        { service: "telemetry" },
      );
      socket.write(
        "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 5\r\nConnection: close\r\n\r\n",
      );
      socket.destroy();
      return;
    }

    wss.handleUpgrade(req, socket, head, (ws: WebSocket): void => {
      wss.emit("connection", ws, req);
    });
  };

  httpServer.on("upgrade", onUpgrade);

  wss.on("connection", (socket: WebSocket): void => {
    if (wss.clients.size > maxConnections) {
      logger.warn(
        `MQTT: closed WebSocket connection — active connection limit (${maxConnections}) exceeded.`,
        { service: "telemetry" },
      );
      socket.close(1013, "Try Again Later");
      return;
    }

    const bridge: Bridge = createGuardedBridge({
      send: (chunk: Buffer, callback: (error?: Error | null) => void): void => {
        socket.send(chunk, { binary: true }, (err?: Error): void => {
          callback(err || null);
        });
      },
      close: (): void => {
        socket.close();
      },
      terminate: (): void => {
        socket.terminate();
      },
      pause: (): void => {
        socket.pause();
      },
      resume: (): void => {
        if (socket.isPaused) {
          socket.resume();
        }
      },
    });

    bridge.stream.on("error", (err: Error): void => {
      logger.debug(
        `MQTT: WebSocket stream error: ${err?.message || "unknown"}`,
      );
    });

    socket.on("message", (data: WebSocket.RawData): void => {
      const chunk: Buffer = Array.isArray(data)
        ? Buffer.concat(data as unknown as Array<Uint8Array>)
        : Buffer.isBuffer(data)
          ? data
          : Buffer.from(data);
      bridge.deliver(chunk);
    });

    socket.on("close", bridge.endInput);
    socket.on("error", (err: Error): void => {
      bridge.failInput(err);
    });

    broker.handle(bridge.stream);
  });

  wss.on("error", (err: Error): void => {
    logger.error("MQTT: WebSocket server error:", { service: "telemetry" });
    logger.error(err, { service: "telemetry" });
  });

  logger.info(
    `MQTT-over-WebSocket ingest listener attached at path: ${MQTT_WEBSOCKET_PATH} (maxConnections=${maxConnections})`,
    { service: "telemetry" },
  );

  return { wss, httpServer, onUpgrade };
}

/*
 * Close the MQTT TCP listener, WebSocket listener, and Aedes broker during
 * graceful shutdown so connections drain cleanly and timers/sockets never
 * leak (#12030).
 */
export async function shutdownMqttServer(
  resources: MqttServerResources,
): Promise<void> {
  const { broker, tcpListener, wsListener } = resources;

  // Stop accepting new WebSocket upgrades on the shared HTTP server first.
  if (
    wsListener?.httpServer &&
    typeof wsListener.httpServer.removeListener === "function"
  ) {
    wsListener.httpServer.removeListener("upgrade", wsListener.onUpgrade);
  }

  // Stop accepting new TCP connections.
  const closeTcp: Promise<void> =
    tcpListener?.server && typeof tcpListener.server.close === "function"
      ? new Promise<void>((resolve: () => void): void => {
          try {
            tcpListener.server.close((err?: Error): void => {
              if (
                err &&
                (err as NodeJS.ErrnoException).code !== "ERR_SERVER_NOT_RUNNING"
              ) {
                logger.warn(`MQTT: error closing TCP server: ${err.message}`, {
                  service: "telemetry",
                });
              }
              resolve();
            });
          } catch (err) {
            logger.warn(
              `MQTT: TCP server close threw: ${err instanceof Error ? err.message : String(err)}`,
              { service: "telemetry" },
            );
            resolve();
          }
        })
      : Promise.resolve();

  // Stop accepting new WebSocket connections.
  const closeWs: Promise<void> =
    wsListener?.wss && typeof wsListener.wss.close === "function"
      ? new Promise<void>((resolve: () => void): void => {
          try {
            wsListener.wss.close((err?: Error): void => {
              if (err) {
                logger.warn(
                  `MQTT: error closing WebSocket server: ${err.message}`,
                  { service: "telemetry" },
                );
              }
              resolve();
            });
          } catch (err) {
            logger.warn(
              `MQTT: WebSocket server close threw: ${err instanceof Error ? err.message : String(err)}`,
              { service: "telemetry" },
            );
            resolve();
          }
        })
      : Promise.resolve();

  /*
   * Queue the publishes that wait to share a job now, while their clients
   * are still connected to be acknowledged (#12280).
   */
  await MqttMetricsBatcher.flushAll();

  // Close the Aedes broker (disconnects all registered MQTT sessions).
  const closeBroker: Promise<void> =
    broker && typeof broker.close === "function"
      ? new Promise<void>((resolve: () => void): void => {
          try {
            broker.close((): void => {
              resolve();
            });
          } catch (err) {
            logger.warn(
              `MQTT: broker close threw: ${err instanceof Error ? err.message : String(err)}`,
              { service: "telemetry" },
            );
            resolve();
          }
        })
      : Promise.resolve();

  await closeBroker;

  /*
   * And any published while the broker closed, before the queue's own
   * connection is closed after this (ShutdownPriority.DataStores).
   */
  await MqttMetricsBatcher.flushAll();

  /*
   * Tear down any remaining TCP sockets (e.g. idle/unauthenticated connections
   * Aedes never registered) and remaining WebSocket clients so server.close
   * callbacks resolve promptly.
   */
  if (tcpListener?.activeSockets) {
    for (const socket of tcpListener.activeSockets) {
      if (!socket.destroyed) {
        socket.destroy();
      }
    }
  }

  if (wsListener?.wss?.clients) {
    for (const client of wsListener.wss.clients) {
      try {
        client.terminate();
      } catch {
        // Ignore already-closed client sockets.
      }
    }
  }

  await Promise.all([closeTcp, closeWs]);

  logger.info("MQTT ingest server shut down cleanly.", {
    service: "telemetry",
  });
}

export async function startMqttServer(): Promise<void> {
  if (!MQTT_INGEST_ENABLED) {
    logger.info(
      "MQTT_INGEST_ENABLED=false — MQTT ingest listeners not started.",
      { service: "telemetry" },
    );
    return;
  }

  const broker: Aedes = await createMqttBroker();

  const tcpListener: MqttTcpListenerHandle = startTcpListener(
    broker,
    MQTT_MAX_CONNECTIONS,
  );
  const wsListener: MqttWebSocketListenerHandle | null = startWebSocketListener(
    broker,
    MQTT_MAX_CONNECTIONS,
  );

  GracefulShutdown.registerHandler(
    "MqttServer",
    ShutdownPriority.HttpServer,
    async (): Promise<void> => {
      await shutdownMqttServer({
        broker,
        tcpListener,
        wsListener,
      });
    },
  );
}
