# Air-gapped SMS og opkald

Kør vagtalarmering via SMS, personsøger og interaktive taleopkald i air-gapped, klassificerede eller begrænsede private netværk helt uden udgående internetforbindelse. OneUptime indeholder indbyggede protokoller til lokale mobilmodemer, tele-SMSC'er, hospitalspersonsøgere og lokale SIP-PBX'er.

:::cards
- [Arkitektur](#arkitektur): Sådan når offline SMS og tale frem til vagthavende uden cloud-API'er.
- [Hardware-SMS-gateways](#hardware-sms-gateways): Send SMS og opkald via SMSEagle eller Teltonika RUTOS-mobilroutere.
- [Indbygget SMPP v3.4](#indbygget-smpp-v34): Opret direkte forbindelse til en intern eller operatørbaseret SMSC over TCP eller TLS.
- [Indbyggede SNPP-personsøgere](#indbyggede-snpp-personsøgere): Tilkald vagthavende via lokale RFC 1861-personsøgerterminaler.
- [Offline SIP Voice Gateway](#offline-sip-voice-gateway): Foretag interaktive DTMF-opkald via Wazo Platform, Asterisk, FreePBX, Cisco CUCM eller Avaya.
:::

## Arkitektur

I et air-gapped netværk kombinerer OneUptime en offline SMS- eller personsøgertransport med den selvstændige container **SIP Voice Gateway** (`oneuptime/sip-voice-gateway`). Hvert netværkshop forbliver i dit private LAN eller VPC, og al talesyntese kører lokalt med Piper ONNX eller eSpeak-NG.

```mermaid title="Air-gapped SMS- og talealarmering"
flowchart TB
    App["OneUptime-app"]
    Smpp["SMPP-SMSC eller<br/>SMSEagle-modem"]
    SipGw["SIP Voice Gateway<br/>Offline Piper TTS"]
    Pbx["Lokal SIP-PBX<br/>Asterisk eller CUCM"]
    Phone["Vagttelefon<br/>SMS og tale"]
    App -->|"SMPP eller HTTP"| Smpp
    App -->|"Signeret HTTP"| SipGw
    SipGw -->|"SIP og G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## Hardware-SMS-gateways

Brug udbyderen **HTTP-skabelon** til at kommunikere direkte med lokale mobilbaserede hardwaregateways over HTTP eller HTTPS med privat CA:

- **SMSEagle** (NXS-, MHD- og LXS-enheder): Vælg forudindstillingen `SMSEagle`, indtast enhedens URL (f.eks. `https://10.0.0.25`), og angiv dit API-adgangstoken. Understøtter både SMS (`api/v2/messages/sms`) og TTS-/ringeopkald (`api/v2/calls/tts`).
- **Teltonika RUTOS** (RUT241-, RUT956- og RUTX11-mobilroutere): Vælg forudindstillingen `Teltonika`, indtast routerens adresse, og angiv routerens legitimationsoplysninger.
- **Brugerdefinerede HTTP- / REST-enheder**: Definer din egen URL, headers, metode samt skabeloner til JSON- eller formularbody med variablerne `{{to}}`, `{{message}}`, `{{from}}`, `{{acknowledgeUrl}}`, `{{escalateUrl}}` og `{{resolveUrl}}`.

Ved interne selvsignerede certifikater skal du indsætte dit interne CA-certifikat i **Brugerdefineret CA-certifikat** (`customCaPem`). Alle anmodninger forbliver på dit private netværk via OneUptimes DNS-låste private HTTP-klient.

## Indbygget SMPP v3.4

Opret direkte forbindelse til en intern virksomheds-SMSC, et privat LTE/5G-kernenetværk eller en operatør-MPLS-forbindelse med OneUptimes SMPP v3.4-transceiverklient:

- Understøtter TCP og TLS med brugerdefineret intern CA-PEM-verifikation. Uden `port` forbinder OneUptime til `2775`, også med TLS: angiv `port`, når din SMSC tager TLS på en anden, for eksempel `2776`.
- Forhandler automatisk GSM-7- og UCS-2-Unicode-kodning og opdeler lange advarsler i flerdelte UDH-sammenkædede segmenter.
- Vedligeholder vedvarende puljede forbindelser med `enquire_link`-keep-alives og parser `deliver_sm`-leveringskvitteringer (DLR'er) i realtid for at opdatere `SmsLog` og vagttidslinjer.

Konfigurer dette under **Admin Dashboard > Indstillinger > Opkald og SMS** ved at vælge **SMPP** og angive `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber` og valgfrit `customCaPem`.

## Indbyggede SNPP-personsøgere

Til hospitaler, produktionsgulve og forsyningsanlæg, der driver lokale personsøgerterminaler (Spok, Amcom, PageGate), skal du vælge **SNPP (Personsøger)** på kortet **SMS-udbyder**:

- Implementerer RFC 1861 Level 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT` samt valgfri `LOGI`-godkendelse og `LEVE`-prioritet) over TCP (port `444`) eller TLS.
- Router til numeriske eller alfanumeriske personsøger-ID'er, der er konfigureret på hver vagthavendes notifikationstelefonnummer.

## Offline SIP Voice Gateway

Den selvstændige **SIP Voice Gateway** (`rust/crates/ou-sip-gateway`) gør enhver lokal SIP-PBX (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) til en fuldt interaktiv OneUptime-taleudbyder helt uden cloud-TTS- eller CPaaS-kald:

- **Signalering:** RFC 3261 SIP over UDP, TCP eller TLS med RFC 2617 MD5- og RFC 7616 SHA-256 Digest-godkendelse.
- **Medier:** RFC 3550 8 kHz G.711 PCMU (`PT 0`) og PCMA (`PT 8`) RTP-streaming. Gatewayen taler kun G.711, så din PBX skal tilbyde et af de to formater. Den afviser et opkald uden dem, og dens log nævner de formater, der blev tilbudt.
- **Ringetid:** Telefonen hos den, der tilkaldes, ringer i 30 sekunder. Når ingen tager opkaldet i den tid, stopper gatewayen ringningen og melder til OneUptime, at ingen svarede.
- **Interaktiv DTMF:** Registrerer både RFC 4733 `telephone-event`-pakker og in-band Goertzel-lydtoner med øjeblikkelig afbrydelse af afspilning (`1` Bekræft, `2` Eskalér, `3` Løs). Opkaldet siger, hvad der kom ud af tasten, for eksempel at hændelsen er bekræftet, eller at du ikke må løse den, og slutter så. Gør en tast ingenting, siger opkaldet det og spørger igen, højst to gange. Trykker ingen på en tast, siger det det hele én gang til.
- **Offline talesyntese:** Bruger lokale neurale Piper ONNX-stemmemodeller monteret på `/voices` til de sprog, de taler, og den indbyggede eSpeak-NG til alle andre sprog. Når ingen af dem kan læse en persons sprog, taler opkaldet engelsk.
- **Godkendelse:** Alle anmodninger til `/call`, `/test`, handlingslinks og webhooks for opkaldsstatus signeres med HMAC-SHA256 (`X-OneUptime-Signature`).

### Udrul SIP Voice Gateway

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
> Hvis din SIP-PBX kører uden for Kubernetes-klyngen og kræver direkte tovejs UDP RTP-medier uden NAT, skal du sætte `sipVoiceGateway.rtp.hostNetwork: true` og sætte `sipVoiceGateway.sip.localIp` til den node-IP, som PBX'en kan nå.

> [!NOTE]
> Hvert opkald bruger to porte i lydområdet, så standardområdet (10000 til 10200) rækker til 101 samtidige opkald. Når flere personer ringes op på én gang, venter det næste opkald op til et minut på en port. Derefter bruger det en hvilken som helst anden ledig port, og en firewall, der kun lader området passere, kan gøre opkaldet tavst. Udvid området med `sipVoiceGateway.rtp.portMin` og `sipVoiceGateway.rtp.portMax` eller med `SIP_RTP_PORT_MIN` og `SIP_RTP_PORT_MAX` i `config.env`.

> [!IMPORTANT]
> Kun din PBX skal kunne nå lydportene (10000 til 10200). Lad din firewall åbne dem for dens adresse alene, og for dine telefoners adresser, hvis PBX'en lader dem sende deres lyd direkte (direct media). Gatewayen tager kun imod lyd og taster fra den adresse, som PBX'en oplyser for et opkald. Bag en adresseoversættelse (NAT) lærer den den rigtige adresse én gang, i begyndelsen af opkaldet. Når den kasserer noget andet, står det i dens log, én gang pr. opkald. Hvis din PBX kan kryptere lyden, skal du sætte `SIP_SRTP_MODE=required` i `config.env` eller `sipVoiceGateway.sip.srtpMode: required`.

### Installer offline neurale Piper-stemmer

Containerbilledet indeholder både **Piper ONNX** neurale TTS-binærfilen (`piper`) og **eSpeak-NG** uden downloads under kørsel, så taleopkald fungerer offline med det samme. For at skifte fra eSpeak-NG til naturlige flersprogede neurale stemmer (for eksempel fransk `fr_FR`, tysk `de_DE` eller engelsk `en_US`) skal du klargøre parrede `.onnx`- og `.onnx.json`-stemmefiler i `/voices`:

1. Download stemmepakkeparrene på en internetforbundet klargøringsvært (hver `.onnx`-model kræver sin tilhørende `.onnx.json`-sidecarfil):

```bash title="Klargør flersprogede Piper-stemmer"
mkdir -p ./piper-voices
# French (fr_FR), German (de_DE), and English (en_US) medium neural voices
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx.json
```

2. Overfør `./piper-voices` til det isolerede netværk og fyld et Kubernetes PersistentVolumeClaim angivet i `sipVoiceGateway.tts.voicesPvcName` (eller kopiér filerne ind i Docker Compose-volumet `sip-voice-gateway-voices`; mindre stemmepakker kan også monteres via en ConfigMap):

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. Bekræft at `GET /voices` på gateway-containeren rapporterer `"activeEngine": "piper"`, `"piperBinaryAvailable": true`, dine klargjorte modeller i `piperVoices` samt en tom `orphanedPiperVoices`-liste uden `warning`. OneUptime dirigerer automatisk hvert opkalds sprog (såsom `fr-FR`, `de-DE` eller `en-US`) til den matchende stemmefil.

### Et opkalds sprog

OneUptime fortæller gatewayen, hvad den skal sige, på sproget hos den person, den ringer til, og også på engelsk. Gatewayen lader aldrig ét sprog blive læst op af et andet sprogs stemme. Disse af OneUptimes sprog taler hver motor:

- **Piper** taler et sprog, når du har installeret en stemme til det. Der er stemmer til Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`).
- **eSpeak-NG** kræver ingen stemmefiler. Den taler alle OneUptimes sprog undtagen 日本語, hvis kanji den ikke læser.
- For **日本語** taler opkaldet engelsk. Der findes japanske stemmer til Piper, men de kræver en nyere Piper end den, der er i imaget.

Når ingen af motorerne kan tale, for eksempel fordi en stemmefil er beskadiget eller disken er fuld, ringer gatewayen ikke. Loggen for tilkaldet siger hvorfor, og vagtpolitikken går videre. `GET /voices` nævner årsagen i `warning` og `GET /healthz` i `ttsWarning`, indtil talen virker igen.

### SIP REGISTER-trunkregistrering

Som standard (`SIP_REGISTER_ENABLED=false`) fungerer SIP Voice Gateway som en statisk IP-peer-trunk. Til PBX'er såsom **Wazo Platform**, **Asterisk / FreePBX**, **3CX**, **Cisco CUCM** eller **FreeSWITCH**, der kræver en aktiv RFC 3261 `REGISTER`-binding (eller dirigerer indgående DID'er til en registreret SIP-konto bag NAT), skal du aktivere trunkregistrering:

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

I Docker Compose angiver du `SIP_REGISTER_ENABLED=true`, `SIP_REGISTER_EXPIRES=300` samt valgfrit `SIP_AUTH_USERNAME` og `SIP_PUBLIC_HOST` i `config.env`. Aktuel registreringsstatus (`disabled`, `registering`, `registered`, `failed`), udløbstidspunkt og forringet sundhed rapporteres på `GET /healthz` og `POST /test`, og gatewayen sender en kontrolleret afregistrering med `Expires: 0` ved nedlukning.

### Når OneUptime ikke svarer gatewayen

Mens OneUptime genstarter, for eksempel under en opgradering, spørger gatewayen det igen i et halvt minut. Den, der ringer, hører, at de skal blive på linjen, og bliver stillet igennem, når OneUptime svarer.

Når det ikke svarer inden for den tid, hører den, der ringer, at opkaldet ikke kan stilles igennem, og at de skal prøve igen senere. Gatewayen melder opkaldet, når OneUptime svarer igen, i op til et døgn, og politikkens ejere får besked om det ubesvarede opkald. En gateway, der selv genstartes før det, mister meldingen: så nævner kun dens log opkaldet.

En gateway, der stoppes, tager ingen nye opkald og lader dem, der er i gang, fortsætte i op til et minut. Docker Compose og Helm-chartet giver den 90 sekunder. I Kubernetes ændrer `sipVoiceGateway.terminationGracePeriodSeconds` den tid.

### Krypterede stemmemedier (SDES-SRTP)

Ud over SIP over TLS (`transport: tls`) understøtter SIP Voice Gateway **RFC 3711 / RFC 4568 SDES-SRTP** (`AES_CM_128_HMAC_SHA1_80` og `AES_CM_128_HMAC_SHA1_32`) til ende-til-ende-kryptering af G.711-stemmelyd og RFC 4733 DTMF-cifre ved både udgående opkald og indgående B2BUA-broer:

- `off` (standard): ubehandlet `RTP/AVP` for maksimal bagudkompatibilitet.
- `optional`: tilbyder SDES-SRTP opportunistisk og falder tilbage til `RTP/AVP`, hvis modparten ikke understøtter SRTP.
- `required`: tilbyder kun `RTP/SAVP` og afviser ukrypterede modparter med `488 Not Acceptable Here`.

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

I Docker Compose angiver du `SIP_SRTP_MODE=required` (eller `optional`) i `config.env`. Indlejrede `a=crypto`-hovednøgler redigeres automatisk væk fra logfiler og fejlmeddelelser.

## Godkendelse med OAuth2 og tokenudveksling (HTTP-skabelon)

Når en intern SMS- eller talegateway ikke tillader statiske API-nøgler med lang levetid (for eksempel en gateway bag **Keycloak**, **Authentik** eller **Wazo `wazo-auth`**), folder du afsnittet **Avanceret** ud hos udbyderen **HTTP-skabelon** og sætter **Token-godkendelse** (`tokenAuthMode`) til en af disse:

- **OAuth 2.0-klientoplysninger** (`oauth2-client-credentials`): ombytter `oauth2ClientId` og den krypterede `oauth2ClientSecret` (eventuelt med `oauth2Scope`) til et token på `tokenUrl` med `application/x-www-form-urlencoded` eller `application/json`.
- **Brugerdefineret login-endepunkt** (`custom-login`): sender dit eget indhold som JSON eller formular (`tokenBodyTemplate`) eller HTTP Basic-loginoplysninger til `tokenUrl` og læser sessionstokenet fra en vilkårligt indlejret JSON-sti (`tokenResponseJsonPath`, f.eks. `data.token`).

Tokens gemmes i cachen for hver udbyderkonfiguration og fornyes 30 sekunder, før de udløber. Kommer der mange advarsler på én gang, deles de om én tokenanmodning, og svarer endepunktet for SMS eller opkald med HTTP `401`, kasseres det gemte token automatisk, og der prøves igen én gang. Alle tokenanmodninger følger `customCaPem` og klyngens `ssl.trustedCaBundle`, og både klienthemmeligheder og udstedte tokens fjernes fra logge og fejlmeddelelser.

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

## Næste trin

:::cards
- [SMS- og opkaldsudbydere](/docs/self-hosted/sms-and-call-providers): Sammenlign alle 13 cloud- og self-hosted udbydere samt kombineret routing.
- [Air-gapped installation](/docs/installation/air-gapped): Pak og spejl OneUptime-containerimages til et offline miljø.
- [Adgang til privat netværk](/docs/self-hosted/private-network-access): Konfigurer tilladelseslister og brugerdefinerede CA'er til interne endpoints.
- [SMS- og opkaldsgateway](/docs/self-hosted/sms-and-call-gateway): Byg en brugerdefineret JSON-webhookadapter efter behov.
:::
