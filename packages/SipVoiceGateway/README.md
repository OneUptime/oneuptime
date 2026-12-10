# OneUptime SIP Voice Gateway (`@oneuptime/sip-voice-gateway`)

Standalone, zero-runtime-dependency offline SIP + RTP + local TTS Voice Gateway for OneUptime self-hosted and air-gapped on-call voice alerting.

## Capabilities

- **RFC 3261 SIP UAC** over UDP, TCP, and TLS (with custom CA support and RFC 2617 MD5 / RFC 7616 SHA-256 Digest authentication).
- **RFC 3550 RTP media engine** streaming 8 kHz G.711 PCMU (`PT 0`) and PCMA (`PT 8`) 20 ms frames.
- **Dual DTMF capture with immediate audio barge-in:**
  - RFC 4733 `telephone-event` RTP packets (primary).
  - Pure-Node Goertzel in-band audio DTMF detector (automatic fallback for legacy PBXs).
- **100% offline speech synthesis (zero external API calls):**
  1. **Piper ONNX** neural voices mounted in `PIPER_VOICES_DIR` (default `/voices`).
  2. **eSpeak-NG** built into the container image.
  3. **Synthetic PCM16** tone fallback for tests and minimal environments.
- **HMAC-SHA256 authenticated HTTP control API** (`X-OneUptime-Signature: sha256=<hex>`):
  - `GET /healthz` — liveness/readiness check and active TTS backend.
  - `GET /voices` — active TTS engine and discovered local Piper `.onnx` voice models.
  - `POST /test` — SIP `OPTIONS` PBX reachability check.
  - `POST /call` — outbound call dispatch with DTMF action callbacks (`1` Acknowledge, `2` Escalate, `3` Resolve) and signed call-outcome webhooks.

## Building & Running

Every release from 18.5.0 on publishes the image as `oneuptime/sip-voice-gateway` on Docker Hub and `ghcr.io/oneuptime/sip-voice-gateway` on the GitHub Container Registry, with these tags. Each has an Enterprise Edition twin with `enterprise-` in front (`enterprise-18.5.0`, `enterprise-release`, `enterprise-stable`), as the Probe's and the Runner's do.

- `<version>`, such as `18.5.0`: that release's image.
- `release`: the newest release, once its end-to-end tests have passed.
- `stable`: the stable channel's release. It first appears when the stable channel promotes a release that holds the gateway, 18.5.0 or later, and follows the channel from then on. Until then, an install on the stable channel (`APP_TAG=stable` or `enterprise-stable`) cannot pull the gateway.

Docker Compose runs it at the install's `APP_TAG` (`oneuptime/sip-voice-gateway:${APP_TAG}`), under the `sip-voice-gateway` profile.

```bash
# Build container image from repository root (npm run prerun renders Dockerfile.tpl into Dockerfile)
npm run prerun
docker build -f packages/SipVoiceGateway/Dockerfile -t oneuptime/sip-voice-gateway:latest .

# Run locally
cd packages/SipVoiceGateway
npm install
npm test
PORT=3500 GATEWAY_SECRET=change-me SIP_PBX_HOST=10.0.0.10 npm start
```
