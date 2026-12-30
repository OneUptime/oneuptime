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

Koble direkte til en intern bedrifts-SMSC, et privat LTE/5G-kjernenett eller en operatør-MPLS-forbindelse med OneUptimes SMPP v3.4-transceiverklient:

- Støtter TCP og TLS, med verifisering mot egendefinert intern CA-PEM. Uten `port` kobler OneUptime til `2775`, også med TLS: angi `port` når SMSC-en din tar TLS på en annen, for eksempel `2776`.
- Forhandler automatisk GSM-7- og UCS-2-Unicode-koding og deler lange varsler inn i flerdelte UDH-sammenkjedede segmenter.
- Opprettholder vedvarende delte forbindelser med `enquire_link`-keep-alives og tolker `deliver_sm`-leveringskvitteringer (DLR-er) i sanntid for å oppdatere `SmsLog` og vakttidslinjer.

Konfigurer dette under **Admin Dashboard > Innstillinger > Anrop og SMS** ved å velge **SMPP** og oppgi `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber` og valgfritt `customCaPem`.

## Innebygde SNPP-personsøkere

For sykehus, produksjonsgulv og forsyningsanlegg som driver lokale personsøkerterminaler (Spok, Amcom, PageGate), velger du **SNPP (Personsøker)** på kortet **SMS-leverandør**:

- Implementerer RFC 1861 Level 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT`, samt valgfri `LOGI`-autentisering og `LEVE`-prioritet) over TCP (port `444`) eller TLS.
- Ruter til numeriske eller alfanumeriske personsøker-ID-er som er konfigurert på varslingstelefonnummeret til hver vakthavende.

## Offline SIP Voice Gateway

Den frittstående **SIP Voice Gateway** (`rust/crates/ou-sip-gateway`) gjør enhver lokal SIP-PBX (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) til en fullstendig interaktiv taleleverandør for OneUptime helt uten sky-TTS eller CPaaS-kall:

- **Signalering:** RFC 3261 SIP over UDP, TCP eller TLS med RFC 2617 MD5- og RFC 7616 SHA-256 Digest-autentisering.
- **Medier:** RFC 3550 8 kHz G.711 PCMU (`PT 0`) og PCMA (`PT 8`) RTP-strømming. Gatewayen snakker bare G.711, så PBX-en din må tilby ett av de to formatene. Den avviser et anrop uten dem, og loggen nevner formatene som ble tilbudt.
- **Ringetid:** Telefonen til den som varsles, ringer i 30 sekunder. Når ingen tar anropet i løpet av den tiden, stopper gatewayen ringingen og melder til OneUptime at ingen svarte.
- **Interaktiv DTMF:** Fanger opp både RFC 4733 `telephone-event`-pakker og in-band Goertzel-lydtoner med umiddelbar avbrytelse av avspilling (`1` Bekreft, `2` Eskaler, `3` Løs). Anropet sier hva tasten gjorde, for eksempel at hendelsen er bekreftet, eller at du ikke har lov til å løse den, og avsluttes så. Gjør en tast ingenting, sier anropet det og spør på nytt, høyst to ganger. Trykker ingen på en tast, sier det alt én gang til.
- **Offline talesyntese:** Bruker lokale nevrale Piper ONNX-stemmemodeller montert på `/voices` for språkene de snakker, og innebygd eSpeak-NG for alle andre språk. Når ingen av dem kan lese språket til en person, snakker anropet engelsk.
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

> [!NOTE]
> Hvert anrop bruker to porter i lydområdet, så standardområdet (10000 til 10200) holder til 101 samtidige anrop. Når flere personer ringes opp på én gang, venter det neste anropet i opptil ett minutt på en port. Deretter bruker det en hvilken som helst annen ledig port, og en brannmur som bare slipper gjennom området, kan gjøre anropet lydløst. Utvid området med `sipVoiceGateway.rtp.portMin` og `sipVoiceGateway.rtp.portMax`, eller med `SIP_RTP_PORT_MIN` og `SIP_RTP_PORT_MAX` i `config.env`.

> [!IMPORTANT]
> Bare PBX-en din trenger å nå lydportene (10000 til 10200). La brannmuren slippe dem gjennom bare for adressen til PBX-en, og for adressene til telefonene dine hvis PBX-en lar dem sende lyden direkte (direct media). Gatewayen tar bare imot lyd og taster fra adressen som PBX-en oppgir for et anrop. Bak en adresseoversettelse (NAT) lærer den den virkelige adressen én gang, i begynnelsen av anropet. Når den forkaster noe annet, står det i loggen, én gang per anrop. Hvis PBX-en din kan kryptere lyden, setter du `SIP_SRTP_MODE=required` i `config.env`, eller `sipVoiceGateway.sip.srtpMode: required`.

### Installer offline nevrale Piper-stemmer

Containerbildet inneholder både den neurale **Piper ONNX**-TTS-binærfilen (`piper`) og **eSpeak-NG** uten nedlastinger under kjøring, slik at taleanrop fungerer offline med én gang. For å bytte fra eSpeak-NG til naturlige flerspråklige neurale stemmer (for eksempel fransk `fr_FR`, tysk `de_DE` eller engelsk `en_US`) legger du parede `.onnx`- og `.onnx.json`-filer i `/voices`:

1. Last ned stemmepakkeparene på en internettkoblet klargjøringsvert (hver `.onnx`-modell krever sin tilhørende `.onnx.json`-sidecarfil):

```bash title="Klargjør flerspråklige Piper-stemmer"
mkdir -p ./piper-voices
# French (fr_FR), German (de_DE), and English (en_US) medium neural voices
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx.json
```

2. Overfør `./piper-voices` over luftgapet og fyll et Kubernetes PersistentVolumeClaim referert til av `sipVoiceGateway.tts.voicesPvcName` (eller kopier filene til Docker Compose-volumet `sip-voice-gateway-voices`; små stemmepakker kan også monteres via en ConfigMap):

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. Bekreft at `GET /voices` på gateway-containeren rapporterer `"activeEngine": "piper"`, `"piperBinaryAvailable": true`, modellene dine i `piperVoices` og en tom `orphanedPiperVoices`-liste uten `warning`. OneUptime ruter automatisk språket for hvert anrop (som `fr-FR`, `de-DE` eller `en-US`) til den tilhørende stemmefilen.

### Språkene i et anrop

OneUptime forteller gatewayen hva den skal si på språket til personen den ringer, og også på engelsk. Gatewayen lar aldri ett språk bli lest opp av stemmen til et annet. Disse av OneUptimes språk snakker hver motor:

- **Piper** snakker et språk når du har installert en stemme for det. Det finnes stemmer for Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`).
- **eSpeak-NG** trenger ingen stemmefiler. Den snakker alle OneUptimes språk unntatt 日本語, der den ikke leser kanji.
- For **日本語** snakker anropet engelsk. Det finnes japanske stemmer for Piper, men de trenger en nyere Piper enn den som er i imaget.

Når ingen av motorene kan snakke, for eksempel fordi en stemmefil er skadet eller disken er full, ringer ikke gatewayen. Loggen for varselet sier hvorfor, og vaktpolicyen går videre. `GET /voices` oppgir årsaken i `warning` og `GET /healthz` i `ttsWarning` til talen virker igjen.

### SIP REGISTER-trunkregistrering

Som standard (`SIP_REGISTER_ENABLED=false`) fungerer SIP Voice Gateway som en statisk IP-peer-trunk. For PBX-er som **Wazo Platform**, **Asterisk / FreePBX**, **3CX**, **Cisco CUCM** eller **FreeSWITCH** som krever en aktiv RFC 3261 `REGISTER`-binding (eller ruter innkommende DID-er bak NAT til en registrert SIP-konto), aktiverer du trunkregistrering:

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "wazo.internal.gov"
    pbxPort: 5061
    transport: tls
    username: "oneuptime-trunk"
    register:
      enabled: true
      expiresSeconds: 300
      authUsername: "oneuptime-trunk" # optional override when Auth ID differs from username
      contactHost: "" # optional public/NodePort IP for inbound DID routing
```

For Docker Compose setter du `SIP_REGISTER_ENABLED=true`, `SIP_REGISTER_EXPIRES=300` og valgfritt `SIP_AUTH_USERNAME` og `SIP_PUBLIC_HOST` i `config.env`. Sanntids registreringsstatus (`disabled`, `registering`, `registered`, `failed`), utløpstidspunkt og degradert helse rapporteres på `GET /healthz` og `POST /test`, og gatewayen sender en kontrollert avregistrering med `Expires: 0` ved avslutning.

### Når OneUptime ikke svarer gatewayen

Mens OneUptime starter på nytt, for eksempel under en oppgradering, spør gatewayen det igjen i et halvt minutt. Den som ringer, hører at de skal bli på linjen, og settes over så snart OneUptime svarer.

Når det ikke svarer innen den tiden, hører den som ringer at anropet ikke kan settes over, og at de må prøve igjen senere. Gatewayen melder anropet så snart OneUptime svarer igjen, i opptil et døgn, og eierne av policyen får beskjed om det tapte anropet. En gateway som selv startes på nytt før det, mister meldingen: da er det bare loggen dens som nevner anropet.

En gateway som stoppes, tar ingen nye anrop og lar pågående anrop fortsette i opptil et minutt. Docker Compose og Helm-chartet gir den 90 sekunder. I Kubernetes endrer `sipVoiceGateway.terminationGracePeriodSeconds` den tiden.

### Krypterte stemmemedier (SDES-SRTP)

I tillegg til SIP over TLS (`transport: tls`) støtter SIP Voice Gateway **RFC 3711 / RFC 4568 SDES-SRTP** (`AES_CM_128_HMAC_SHA1_80` og `AES_CM_128_HMAC_SHA1_32`) for ende-til-ende-kryptering av G.711-stemmelyd og RFC 4733 DTMF-sifre på både utgående anrop og innkommende B2BUA-broer:

- `off` (standard): ukryptert `RTP/AVP` for maksimal bakoverkompatibilitet.
- `optional`: tilbyr SDES-SRTP opportunistisk og faller tilbake til `RTP/AVP` hvis motparten ikke støtter SRTP.
- `required`: tilbyr kun `RTP/SAVP` og avviser ukrypterte motparter med `488 Not Acceptable Here`.

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

For Docker Compose setter du `SIP_SRTP_MODE=required` (eller `optional`) i `config.env`. Innebygde `a=crypto`-hovednøkler fjernes automatisk fra logger og feilmeldinger.

## Autentisering med OAuth2 og tokenutveksling (HTTP-mal)

Når en intern SMS- eller talegateway ikke tillater statiske API-nøkler med lang levetid (for eksempel en gateway bak **Keycloak**, **Authentik** eller **Wazo `wazo-auth`**), utvider du delen **Avansert** hos leverandøren **HTTP-mal** og setter **Token-autentisering** (`tokenAuthMode`) til en av disse:

- **OAuth 2.0-klientlegitimasjon** (`oauth2-client-credentials`): bytter `oauth2ClientId` og den krypterte `oauth2ClientSecret` (eventuelt med `oauth2Scope`) mot et token på `tokenUrl` med `application/x-www-form-urlencoded` eller `application/json`.
- **Tilpasset innloggingsendepunkt** (`custom-login`): sender et eget innhold som JSON eller skjema (`tokenBodyTemplate`) eller HTTP Basic-legitimasjon til `tokenUrl` og henter sesjonstokenet fra en hvilken som helst nestet JSON-sti (`tokenResponseJsonPath`, f.eks. `data.token`).

Tokenene mellomlagres for hver leverandørkonfigurasjon og fornyes 30 sekunder før de utløper. Kommer det mange varsler på én gang, deler de én tokenforespørsel, og svarer endepunktet for SMS eller anrop med HTTP `401`, forkastes det lagrede tokenet automatisk, og det prøves én gang til. Alle tokenforespørsler følger `customCaPem` og klyngens `ssl.trustedCaBundle`, og både klienthemmeligheter og utstedte tokener fjernes fra logger og feilmeldinger.

```json title="Eksempel på Keycloak OAuth 2.0 client_credentials (providerConfig)"
{
  "url": "https://sms-api.internal.example.com/v1/messages",
  "tokenAuthMode": "oauth2-client-credentials",
  "tokenUrl": "https://keycloak.internal.example.com/realms/ops/protocol/openid-connect/token",
  "oauth2ClientId": "oneuptime-sms",
  "oauth2Scope": "sms:send",
  "tokenHeaderName": "Authorization",
  "tokenHeaderPrefix": "Bearer "
}
```

```json title="Eksempel på Wazo wazo-auth custom-login (providerConfig)"
{
  "url": "https://wazo.internal.example.com/api/chatd/1.0/sms",
  "authUsername": "oneuptime-bot",
  "tokenAuthMode": "custom-login",
  "tokenUrl": "https://wazo.internal.example.com/api/auth/0.1/token",
  "tokenContentType": "application/json",
  "tokenBodyTemplate": "{\"backend\":\"wazo_user\",\"expiration\":3600}",
  "tokenResponseJsonPath": "data.token",
  "tokenExpiresInJsonPath": "data.expires_in",
  "tokenHeaderName": "X-Auth-Token",
  "tokenHeaderPrefix": ""
}
```

## Neste steg

:::cards
- [SMS- og anropsleverandører](/docs/self-hosted/sms-and-call-providers): Sammenlign alle 13 skybaserte og selvdriftede leverandører og kombinert ruting.
- [Air-gapped installasjon](/docs/installation/air-gapped): Pakk og speil OneUptime-containerimages til et offline miljø.
- [Tilgang til privat nettverk](/docs/self-hosted/private-network-access): Konfigurer tillatelseslister og egendefinerte CA-er for interne endepunkter.
- [SMS- og anropsgateway](/docs/self-hosted/sms-and-call-gateway): Bygg en egendefinert JSON-webhookadapter ved behov.
:::
