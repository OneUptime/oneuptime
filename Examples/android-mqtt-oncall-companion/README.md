# OneUptime Android MQTT On-Call Companion (Reference Template)

A minimal, auditable, **100% pure-Kotlin** Android on-call paging companion template designed for sovereign, air-gapped, and regulated enterprise deployments where cross-platform JS runtimes, Google Play Services, Firebase/FCM, and public cloud push relays are prohibited.

Pair this companion with OneUptime's **Native MQTT Custom Notification Channels** (`Settings -> Custom Notification Channels -> MQTT Broker`).

---

## Security & Audit Properties

| Property | Implementation |
| --- | --- |
| **Zero Google Play Services / Firebase / FCM / Expo / Analytics** | `:core` has **zero** third-party runtime dependencies; `:app` depends strictly on `:core`, `androidx.core:core-ktx`, and `androidx.appcompat:appcompat`. |
| **Cleartext traffic disabled** | `android:usesCleartextTraffic="false"` and `android:allowBackup="false"` in `AndroidManifest.xml`. |
| **Strict TLS & mTLS** | `TlsContextFactory` speaks TLS 1.3 and TLS 1.2 only, and supports internal PKI PEM CA bundles (`custom_ca_pem`) and optional mutual TLS client certificate + PKCS#8 key pairs (`client_cert_pem` / `client_key_pem`). `MinimalMqttClient` enforces HTTPS-style hostname verification (`endpointIdentificationAlgorithm = "HTTPS"`) and SNI. |
| **HMAC-SHA256 verification** | `SignatureVerifier` performs constant-time `MessageDigest.isEqual` verification of OneUptime's `X-OneUptime-Signature` MQTT 5.0 User Property (`sha256=<hex>`). Fails closed whenever `hmac_secret` is configured. |
| **No long-lived API keys on device** | Direct notification buttons (**Acknowledge**, **Escalate**, **Resolve**) send `POST` requests to OneUptime's 7-day signed `actions.*` URLs. `ActionClient` never attaches `Authorization` headers and disables HTTP redirects (`instanceFollowRedirects = false`). |
| **Strict origin allowlist** | `ActionUrlValidator` strips any `actions.*` URL or `record.url` link whose scheme, host, or port does not match the MDM-configured `oneuptime_base_url` over HTTPS. |
| **Auditable wire code** | Pure-Kotlin RFC 8259 JSON parser (`MinimalJson`, bounded nesting depth 32 and 256 KB size cap) and pure-Kotlin MQTT 5.0 / 3.1.1 subscriber (`MinimalMqttClient`, QoS 0/1/2 + PINGREQ liveness). |

---

## Architecture

- **`:core`** (pure JVM Kotlin, zero runtime dependencies)
  - `MinimalMqttClient.kt` — TCP/TLS (`mqtt://` / `mqtts://`) MQTT 5.0 subscriber with automatic fallback to MQTT 3.1.1, MQTT 5.0 User Property parsing, QoS 1 (`PUBACK`) & QoS 2 (`PUBREC`/`PUBREL`/`PUBCOMP`) deduplication, and keep-alive `PINGREQ`/`PINGRESP`.
  - `TlsContextFactory.kt` — Internal CA bundle + mTLS client key manager factory.
  - `SignatureVerifier.kt` — Constant-time `X-OneUptime-Signature` HMAC-SHA256 verification.
  - `MqttPayloadParser.kt` & `OneUptimePayload.kt` — OneUptime Custom Notification Channel JSON v1 parser (supports `on-call.incident.created`, `on-call.alert.created`, `on-call.incidentEpisode.created`, `on-call.alertEpisode.created`, `notification`, and `test`; omits Escalate on observer pages).
  - `ActionUrlValidator.kt` & `ActionClient.kt` — Origin-pinned, no-redirect HTTPS `POST` client for 1-tap signed action callbacks.
  - `CompanionProcessor.kt` & `ReconnectBackoff.kt` — End-to-end incoming message security gate and exponential reconnect backoff with jitter.
- **`:app`** (pure Kotlin AndroidX)
  - `MqttOnCallForegroundService.kt` — `remoteMessaging` foreground service with network-recovery wakeups and `ACTION_APPLICATION_RESTRICTIONS_CHANGED` hot-reload.
  - `OnCallNotificationHelper.kt` — High-importance `USAGE_ALARM` notification channel with Do-Not-Disturb bypass, Ack/Escalate/Resolve action buttons, and deep link tap to OneUptime's mobile web UI.
  - `PageActionReceiver.kt` — Executes signed action `POST`s off the UI thread and updates the notification in-place with OneUptime's returned state (`Acknowledged.`, `Escalated.`, `Resolved.`).
  - `ManagedConfigReader.kt` & `res/xml/app_restrictions.xml` — Android Enterprise MDM Managed Configurations schema.
  - `MainActivity.kt` — Status screen, Android 13+ notification permission prompt, and Android Doze "Unrestricted" battery optimization exemption prompt.
  - `BootCompletedReceiver.kt` — Restarts the persistent MQTT listener after reboot or MDM app update.

---

## OneUptime Server Configuration

1. In OneUptime **Admin Dashboard -> Custom Notification Channels**, create a channel with transport **MQTT Broker**:
   - **Broker URL**: `mqtts://mqtt.corp.internal:8883`
   - **Topic template**: `oneuptime/pages/{{userEmail}}` (or per-team/user topic matching your broker ACLs)
   - **QoS**: `1` (or `2`)
   - **Signing Secret**: configure a shared HMAC-SHA256 secret (published in the `X-OneUptime-Signature` MQTT 5.0 User Property)
   - **Custom CA Certificate (PEM)**: your internal PKI CA if the broker uses a private CA
2. Add the channel to your project's **On-Call Policies / User Notification Rules**.

---

## Enterprise MDM Deployment (`app_restrictions.xml`)

This template declares Android Enterprise Managed Configurations in [`app/src/main/res/xml/app_restrictions.xml`](app/src/main/res/xml/app_restrictions.xml), compatible with Microsoft Intune, Omnissa Workspace ONE, Ivanti/MobileIron, Headwind MDM, and Android Management API.

| Restriction Key | Type | Required | Description |
| --- | --- | --- | --- |
| `broker_url` | string | Yes | Internal TLS broker URL, e.g. `mqtts://mqtt.corp.internal:8883`. |
| `mqtt_topic` | string | Yes | Subscribed topic, e.g. `oneuptime/pages/alice@corp.internal` (populate via your MDM user-email macro). |
| `oneuptime_base_url` | string | Yes | Trusted HTTPS origin for action POSTs and deep links, e.g. `https://oneuptime.corp.internal`. |
| `mqtt_qos` | integer | No | QoS level `0`, `1` (default), or `2`. |
| `mqtt_client_id` | string | No | Stable client ID; auto-generated per device if omitted. |
| `mqtt_username` | string | No | Broker authentication username. |
| `mqtt_password` | string | No | Broker authentication password. |
| `mqtt_keep_alive_seconds` | integer | No | Keep-alive heartbeat interval in seconds (default `45`). |
| `hmac_secret` | string | Recommended | Shared HMAC-SHA256 secret matching the OneUptime Custom Notification Channel. |
| `custom_ca_pem` | string | Recommended | Internal PKI CA certificate bundle in PEM format (trusted for both MQTT TLS and OneUptime HTTPS callbacks). |
| `client_cert_pem` | string | Optional | Device mTLS client certificate chain (PEM) for mutual TLS with the broker. |
| `client_key_pem` | string | Optional | Device mTLS unencrypted PKCS#8 private key (`-----BEGIN PRIVATE KEY-----`). |

When `broker_url`, `mqtt_topic`, or `oneuptime_base_url` is provisioned by MDM, local edits in `MainActivity` are locked automatically, and policy updates pushed by the MDM hot-reload the MQTT connection without reinstalling the APK.

---

## Running Unit & Integration Tests (No Android SDK Required)

All protocol, TLS/mTLS, HMAC, allowlist, and end-to-end loopback broker + HTTP action callback tests run on any standard JDK 17 host without the Android SDK:

```bash
gradle :core:test -PcoreOnly=true
```

Or inside Docker:

```bash
docker run --rm -v "$PWD":/work -w /work gradle:8.10.2-jdk17-alpine \
  gradle :core:test -PcoreOnly=true --no-daemon
```

---

## Reproducible Offline Android Build

1. **Populate an internal Maven mirror or Gradle cache** on a connected staging machine (JDK 17 + Android SDK Platform 35 / Build-Tools 35):
   ```bash
   gradle :app:assembleRelease :core:test
   ```
   Copy `$GRADLE_USER_HOME/caches` (or mirror the artifacts into your internal Nexus / Artifactory Maven repository and point `settings.gradle.kts` `repositories { maven { url = uri("https://maven.corp.internal/...") } }` at it).
2. **Build completely offline** inside the air-gapped build environment:
   ```bash
   gradle :app:assembleRelease :core:test --offline --no-daemon
   ```
3. **Sign the release APK** with your organization's internal Android signing keystore (`apksigner`) and publish to your private MDM app catalog:
   ```bash
   apksigner sign \
     --ks /path/to/internal-release.jks \
     --out oneuptime-mqtt-companion-signed.apk \
     app/build/outputs/apk/release/app-release-unsigned.apk
   ```
4. **Verify zero Google Play Services / Firebase dependencies** during security audit:
   ```bash
   gradle :app:dependencies --configuration releaseRuntimeClasspath --offline \
     | grep -iE "gms|firebase|fcm|expo|crashlytics|analytics" || echo "Verified: zero prohibited SDKs"
   ```
