# Air-gapped SMS og anrop

Kjør vaktvarsling via SMS, personsøker og interaktive taleanrop i air-gapped, graderte eller begrensede private nettverk helt uten utgående internettilkobling. OneUptime inkluderer innebygde protokoller for lokale mobilmodemer, telekom-SMSC-er, sykehuspersonsøkere og lokale SIP-PBX-er.

:::cards
- [Arkitektur](#arkitektur): Hvordan offline SMS og tale når vakthavende uten sky-API-er.
- [Maskinvarebaserte SMS-gatewayer](#maskinvarebaserte-sms-gatewayer): Send SMS og anrop via SMSEagle eller Teltonika RUTOS-mobilrutere.
- [Innebygd SMPP v3.4](#innebygd-smpp-v34): Koble direkte til en intern eller operatørbasert SMSC over TCP eller TLS.
- [Innebygde SNPP-personsøkere](#innebygde-snpp-personsøkere): Tilkall vakthavende over lokale RFC 1861-personsøkerterminaler.
- [Offline SIP Voice Gateway](#offline-sip-voice-gateway): Foreta interaktive DTMF-anrop via Wazo Platform, Asterisk, FreePBX, Cisco CUCM eller Avaya.
:::

## Arkitektur

I et air-gapped nettverk kombinerer OneUptime en offline SMS- eller personsøkertransport med den frittstående containeren **SIP Voice Gateway** (`oneuptime/sip-voice-gateway`). Hvert nettverkshopp forblir inne i ditt private LAN eller VPC, og all talesyntese kjører lokalt med Piper ONNX eller eSpeak-NG.

```mermaid title="Air-gapped SMS- og talevarsling"
flowchart TB
    App["OneUptime-app"]
    Smpp["SMPP-SMSC eller<br/>SMSEagle-modem"]
    SipGw["SIP Voice Gateway<br/>Offline Piper TTS"]
    Pbx["Lokal SIP-PBX<br/>Asterisk eller CUCM"]
    Phone["Vakttelefon<br/>SMS og tale"]
    App -->|"SMPP eller HTTP"| Smpp
    App -->|"Signert HTTP"| SipGw
    SipGw -->|"SIP og G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## Maskinvarebaserte SMS-gatewayer

Bruk leverandøren **HTTP-mal** for å kommunisere direkte med lokale mobilbaserte maskinvaregatewayer over HTTP eller HTTPS med privat CA:

- **SMSEagle** (NXS-, MHD- og LXS-enheter): Velg forhåndsinnstillingen `SMSEagle`, skriv inn enhetens URL (for eksempel `https://10.0.0.25`), og oppgi API-tilgangstokenet ditt. Støtter både SMS (`api/v2/messages/sms`) og TTS-/ringeanrop (`api/v2/calls/tts`).
- **Teltonika RUTOS** (RUT241-, RUT956- og RUTX11-mobilrutere): Velg forhåndsinnstillingen `Teltonika`, skriv inn ruteradressen, og oppgi påloggingsinformasjonen til ruteren.
- **Egendefinerte HTTP- / REST-enheter**: Definer din egen URL, headere, metode og maler for JSON- eller skjemabody med variablene `{{to}}`, `{{message}}`, `{{from}}`, `{{acknowledgeUrl}}`, `{{escalateUrl}}` og `{{resolveUrl}}`.

For interne selvsignerte sertifikater limer du inn det interne CA-sertifikatet ditt i **Egendefinert CA-sertifikat** (`customCaPem`). Alle forespørsler forblir på det private nettverket ditt via OneUptimes DNS-låste private HTTP-klient.

## Innebygd SMPP v3.4

Koble direkte til en intern bedrifts-SMSC, et privat LTE/5G-kjernenett eller en operatør-MPLS-forbindelse med OneUptimes rene Node SMPP v3.4-transceiverklient:

- Støtter TCP (standardport `2775`) og TLS (standardport `2776`) med verifisering mot egendefinert intern CA-PEM.
- Forhandler automatisk GSM-7- og UCS-2-Unicode-koding og deler lange varsler inn i flerdelte UDH-sammenkjedede segmenter.
- Opprettholder vedvarende delte forbindelser med `enquire_link`-keep-alives og tolker `deliver_sm`-leveringskvitteringer (DLR-er) i sanntid for å oppdatere `SmsLog` og vakttidslinjer.

Konfigurer dette under **Admin Dashboard > Innstillinger > Anrop og SMS** ved å velge **SMPP** og oppgi `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber` og valgfritt `customCaPem`.

## Innebygde SNPP-personsøkere

For sykehus, produksjonsgulv og forsyningsanlegg som driver lokale personsøkerterminaler (Spok, Amcom, PageGate), velger du **SNPP (Personsøker)** på kortet **SMS-leverandør**:

- Implementerer RFC 1861 Level 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT`, samt valgfri `LOGI`-autentisering og `LEVE`-prioritet) over TCP (port `444`) eller TLS.
- Ruter til numeriske eller alfanumeriske personsøker-ID-er som er konfigurert på varslingstelefonnummeret til hver vakthavende.

## Offline SIP Voice Gateway

Den frittstående **SIP Voice Gateway** (`packages/SipVoiceGateway`) gjør enhver lokal SIP-PBX (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) til en fullstendig interaktiv taleleverandør for OneUptime helt uten sky-TTS eller CPaaS-kall:

- **Signalering:** RFC 3261 SIP over UDP, TCP eller TLS med RFC 2617 MD5- og RFC 7616 SHA-256 Digest-autentisering.
- **Medier:** RFC 3550 8 kHz G.711 PCMU (`PT 0`) og PCMA (`PT 8`) RTP-strømming.
- **Interaktiv DTMF:** Fanger opp både RFC 4733 `telephone-event`-pakker og in-band Goertzel-lydtoner med umiddelbar avbrytelse av avspilling (`1` Bekreft, `2` Eskaler, `3` Løs).
- **Offline talesyntese:** Bruker lokale nevrale Piper ONNX-stemmemodeller montert på `/voices` når de er til stede, og faller automatisk tilbake på innebygd flerspråklig eSpeak-NG-syntese.
- **Autentisering:** Alle forespørsler til `/call`, `/test`, handlingslenker og webhooks for anropsstatus signeres med HMAC-SHA256 (`X-OneUptime-Signature`).

### Distribuer SIP Voice Gateway

:::tabs
@tab Docker Compose
```bash title="config.env"
COMPOSE_PROFILES=sip-voice-gateway

# SIP Voice Gateway container settings
SIP_VOICE_GATEWAY_SECRET=replace-with-random-hmac-secret
SIP_PBX_HOST=10.0.0.10
SIP_PBX_PORT=5060
SIP_TRANSPORT=udp
SIP_USERNAME=oneuptime-trunk
SIP_PASSWORD=replace-with-sip-password
SIP_FROM_NUMBER=+14155550100

# Route OneUptime voice calls to the sidecar
GLOBAL_CALL_PROVIDER=sip-voice-gateway
GLOBAL_CALL_PROVIDER_CONFIG_JSON='{"gatewayUrl":"http://sip-voice-gateway:3500","fromNumber":"+14155550100"}'
GLOBAL_CALL_PROVIDER_SECRETS_JSON='{"sharedSecret":"replace-with-random-hmac-secret"}'
```
@tab Kubernetes
```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  existingSecret:
    name: oneuptime-sip-gateway-secret
    gatewaySecretKey: gatewaySecret
    sipPasswordKey: sipPassword
  sip:
    pbxHost: "10.0.0.10"
    pbxPort: 5060
    transport: udp
    username: "oneuptime-trunk"
    fromNumber: "+14155550100"
  tts:
    engine: auto
    # Optional PVC containing offline Piper .onnx voice models mounted at /voices
    voicesPvcName: ""
  rtp:
    portMin: 10000
    portMax: 10200
    hostNetwork: false

callProvider:
  provider: "sip-voice-gateway"
  configJson: '{"gatewayUrl":"http://oneuptime-sip-voice-gateway:3500","fromNumber":"+14155550100"}'
  existingSecret:
    name: oneuptime-call-provider-secret
    secretsKey: secretsJson
```
:::

> [!TIP]
> Hvis SIP-PBX-en din kjører utenfor Kubernetes-klyngen og krever direkte toveis UDP RTP-medier uten NAT, setter du `sipVoiceGateway.rtp.hostNetwork: true` og setter `sipVoiceGateway.sip.localIp` til node-IP-en som PBX-en kan nå.

### Installer offline nevrale Piper-stemmer

Containerimaget leveres med **eSpeak-NG** forhåndsinstallert, slik at taleanrop fungerer rett ut av boksen uten ekstra filer. For naturlig nevral tale offline plasserer du en Piper `.onnx`-modellfil og den tilhørende `.onnx.json`-metadatafilen i volumet `/voices` (for eksempel `en_US-lessac-medium.onnx`). Bekreft funnede modeller ved å sende `GET /voices` til gatewaycontaineren.

## Neste steg

:::cards
- [SMS- og anropsleverandører](/docs/self-hosted/sms-and-call-providers): Sammenlign alle 13 skybaserte og selvdriftede leverandører og kombinert ruting.
- [Air-gapped installasjon](/docs/installation/air-gapped): Pakk og speil OneUptime-containerimages til et offline miljø.
- [Tilgang til privat nettverk](/docs/self-hosted/private-network-access): Konfigurer tillatelseslister og egendefinerte CA-er for interne endepunkter.
- [SMS- og anropsgateway](/docs/self-hosted/sms-and-call-gateway): Bygg en egendefinert JSON-webhookadapter ved behov.
:::
