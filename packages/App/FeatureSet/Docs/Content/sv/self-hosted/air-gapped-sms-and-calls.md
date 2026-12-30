# Air-gapped SMS och samtal

Kör jourlarm via SMS, personsökare och interaktiva röstsamtal i air-gapped, säkerhetsklassade eller begränsade privata nätverk helt utan utgående internetanslutning. OneUptime har inbyggda protokoll för lokala mobilmodem, telekom-SMSC:er, sjukhussökare och lokala SIP-växlar (PBX).

:::cards
- [Arkitektur](#arkitektur): Hur offline-SMS och röstsamtal når jourhavande utan moln-API:er.
- [Hårdvarubaserade SMS-gatewayer](#hårdvarubaserade-sms-gatewayer): Skicka SMS och ring samtal via SMSEagle eller Teltonika RUTOS-mobilroutrar.
- [Inbyggd SMPP v3.4](#inbyggd-smpp-v34): Anslut direkt till en intern SMSC eller operatörs-SMSC över TCP eller TLS.
- [Inbyggda SNPP-personsökare](#inbyggda-snpp-personsökare): Sök jourhavande via lokala RFC 1861-sökningsterminaler.
- [Offline SIP Voice Gateway](#offline-sip-voice-gateway): Ring interaktiva DTMF-samtal via Wazo Platform, Asterisk, FreePBX, Cisco CUCM eller Avaya.
:::

## Arkitektur

I ett air-gapped nätverk kombinerar OneUptime en offline-transport för SMS eller personsökare med den fristående containern **SIP Voice Gateway** (`oneuptime/sip-voice-gateway`). Varje nätverkshopp stannar i ditt privata LAN eller VPC, och all talsyntes körs lokalt med Piper ONNX eller eSpeak-NG.

```mermaid title="Air-gapped SMS- och röstlarm"
flowchart TB
    App["OneUptime-app"]
    Smpp["SMPP SMSC eller<br/>SMSEagle-modem"]
    SipGw["SIP-röstgateway<br/>Offline Piper TTS"]
    Pbx["Lokal SIP PBX<br/>Asterisk eller CUCM"]
    Phone["Jourtelefon<br/>SMS och röst"]
    App -->|"SMPP eller HTTP"| Smpp
    App -->|"Signerat HTTP"| SipGw
    SipGw -->|"SIP och G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## Hårdvarubaserade SMS-gatewayer

Använd leverantören **HTTP-mall** för att kommunicera direkt med lokala hårdvarubaserade mobilgatewayer över HTTP eller HTTPS med privat CA:

- **SMSEagle** (NXS-, MHD- och LXS-enheter): Välj förinställningen `SMSEagle`, ange enhetens URL (till exempel `https://10.0.0.25`) och ange din API-åtkomsttoken. Stöder både SMS (`api/v2/messages/sms`) och TTS-/ringsamtal (`api/v2/calls/tts`).
- **Teltonika RUTOS** (RUT241-, RUT956- och RUTX11-mobilroutrar): Välj förinställningen `Teltonika`, ange routerns adress och uppge routerns inloggningsuppgifter.
- **Anpassade HTTP-/REST-enheter**: Definiera egen URL, headers, metod och mallar för JSON- eller formulärkropp med variablerna `{{to}}`, `{{message}}`, `{{from}}`, `{{acknowledgeUrl}}`, `{{escalateUrl}}` och `{{resolveUrl}}`.

För interna självsignerade certifikat klistrar du in ditt interna CA-certifikat i **Anpassat CA-certifikat** (`customCaPem`). Alla förfrågningar stannar i ditt privata nätverk via OneUptimes DNS-fästa privata HTTP-klient.

## Inbyggd SMPP v3.4

Anslut direkt till en intern företags-SMSC, privat LTE/5G-kärna eller operatörs-MPLS-bindning med OneUptimes klient för SMPP v3.4-transceiver:

- Stöder TCP och TLS, med verifiering mot anpassat internt CA i PEM-format. Utan `port` ansluter OneUptime till `2775`, även med TLS: ange `port` när din SMSC tar TLS på en annan, till exempel `2776`.
- Förhandlar automatiskt GSM-7- och UCS-2 Unicode-kodning och delar upp långa larm i sammanfogade UDH-segment i flera delar.
- Håller beständiga poolade bindningar med `enquire_link`-keep-alives och tolkar leveranskvitton (`deliver_sm`, DLR) i realtid för att uppdatera `SmsLog` och jourtidslinjer.

Konfigurera i **Admin Dashboard > Inställningar > Samtal och SMS** genom att välja **SMPP** och ange `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber` och valfritt `customCaPem`.

## Inbyggda SNPP-personsökare

För sjukhus, produktionsanläggningar och kraftverk som använder lokala sökningsterminaler (Spok, Amcom, PageGate) väljer du **SNPP (personsökare)** under kortet **SMS-leverantör**:

- Implementerar RFC 1861 Level 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT` samt valfri `LOGI`-autentisering och `LEVE`-prioritet) över TCP (port `444`) eller TLS.
- Dirigerar till numeriska eller alfanumeriska personsökar-ID:n som konfigurerats i varje jourhavandes telefonnummer för aviseringar.

## Offline SIP Voice Gateway

Den fristående **SIP Voice Gateway** (`rust/crates/ou-sip-gateway`) gör vilken lokal SIP-växel som helst (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) till en helt interaktiv röstleverantör i OneUptime utan molnbaserad TTS eller CPaaS-anrop:

- **Signalering:** RFC 3261 SIP över UDP, TCP eller TLS med RFC 2617 MD5- och RFC 7616 SHA-256 Digest-autentisering.
- **Media:** RFC 3550 8 kHz G.711 PCMU (`PT 0`) och PCMA (`PT 8`) RTP-strömning. Gatewayen talar bara G.711, så din PBX måste erbjuda ett av de två formaten. Den avvisar ett samtal utan dem, och dess logg anger vilka format som erbjöds.
- **Ringtid:** Telefonen hos den som larmas ringer i 30 sekunder. Om ingen svarar under den tiden avbryter gatewayen ringningen och meddelar OneUptime att ingen svarade.
- **Interaktiv DTMF:** Fångar både RFC 4733 `telephone-event`-paket och in-band Goertzel-ljudtoner med omedelbar avbrytning av uppspelningen (`1` Bekräfta, `2` Eskalera, `3` Lös). Samtalet säger vad knappen gjorde, till exempel att incidenten är bekräftad eller att du inte får lösa den, och avslutas sedan. Gör en knapp ingenting säger samtalet det och frågar igen, högst två gånger. Trycker ingen på en knapp säger det allt en gång till.
- **Offline-talsyntes:** Använder lokala neurala Piper ONNX-röstmodeller monterade på `/voices` för de språk de talar, och inbyggda eSpeak-NG för alla andra språk. När ingen av dem kan läsa en persons språk talar samtalet engelska.
- **Autentisering:** Alla förfrågningar till `/call`, `/test`, åtgärdslänkar och webhooks för samtalsstatus signeras med HMAC-SHA256 (`X-OneUptime-Signature`).

### Driftsätt SIP Voice Gateway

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
> Om din SIP-växel körs utanför Kubernetes-klustret och kräver direkt dubbelriktad UDP RTP-media utan NAT ställer du in `sipVoiceGateway.rtp.hostNetwork: true` och anger `sipVoiceGateway.sip.localIp` till den nod-IP som växeln når.

> [!NOTE]
> Varje samtal använder två portar i ljudintervallet, så standardintervallet (10000 till 10200) räcker till 101 samtal samtidigt. När fler personer rings upp på en gång väntar nästa samtal i upp till en minut på en port. Därefter använder det vilken annan ledig port som helst, och en brandvägg som bara släpper igenom intervallet kan göra samtalet tyst. Utöka intervallet med `sipVoiceGateway.rtp.portMin` och `sipVoiceGateway.rtp.portMax`, eller med `SIP_RTP_PORT_MIN` och `SIP_RTP_PORT_MAX` i `config.env`.

> [!IMPORTANT]
> Bara din växel behöver nå ljudportarna (10000 till 10200). Låt brandväggen släppa igenom dem enbart för växelns adress, och för dina telefoners adresser om växeln låter dem skicka sitt ljud direkt (direct media). Gatewayen tar bara emot ljud och knapptryckningar från den adress som växeln anger för ett samtal. Bakom en adressöversättning (NAT) lär den sig den verkliga adressen en gång, i början av samtalet. När den kastar något annat står det i dess logg, en gång per samtal. Om din växel kan kryptera ljudet anger du `SIP_SRTP_MODE=required` i `config.env`, eller `sipVoiceGateway.sip.srtpMode: required`.

### Installera neurala Piper-röster offline

Containeravbildningen innehåller både den neurala **Piper ONNX**-TTS-binären (`piper`) och **eSpeak-NG** utan nedladdningar under körning, så röstsamtal fungerar offline direkt. För att byta från eSpeak-NG till naturliga flerspråkiga neurala röster (till exempel franska `fr_FR`, tyska `de_DE` eller engelska `en_US`) placerar du parade `.onnx`- och `.onnx.json`-filer i `/voices`:

1. Ladda ned röstpaketparen på en internetansluten förberedelsevärd (varje `.onnx`-modell kräver sin matchande `.onnx.json`-sidecarfil):

```bash title="Förbered flerspråkiga Piper-röster"
mkdir -p ./piper-voices
# French (fr_FR), German (de_DE), and English (en_US) medium neural voices
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx.json
```

2. Överför `./piper-voices` över luftgapet och fyll en Kubernetes PersistentVolumeClaim som anges i `sipVoiceGateway.tts.voicesPvcName` (eller kopiera filerna till Docker Compose-volymen `sip-voice-gateway-voices`; små röstpaket kan även monteras via en ConfigMap):

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. Verifiera att `GET /voices` på gatewaycontainern rapporterar `"activeEngine": "piper"`, `"piperBinaryAvailable": true`, dina modeller i `piperVoices` och en tom `orphanedPiperVoices`-lista utan `warning`. OneUptime dirigerar automatiskt språket för varje samtal (som `fr-FR`, `de-DE` eller `en-US`) till rätt röstfil.

### Ett samtals språk

OneUptime talar om för gatewayen vad den ska säga på språket hos den person den ringer, och även på engelska. Gatewayen låter aldrig ett språk läsas upp av ett annat språks röst. Dessa av OneUptimes språk talar varje motor:

- **Piper** talar ett språk när du har installerat en röst för det. Det finns röster för Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`).
- **eSpeak-NG** behöver inga röstfiler. Den talar alla OneUptimes språk utom 日本語, vars kanji den inte läser.
- För **日本語** talar samtalet engelska. Det finns japanska röster för Piper, men de behöver en nyare Piper än den i imagen.

När ingen av motorerna kan tala, till exempel för att en röstfil är skadad eller disken är full, ringer gatewayen inte. Loggen för larmet säger varför, och jourpolicyn går vidare. `GET /voices` anger orsaken i `warning` och `GET /healthz` i `ttsWarning` tills talet fungerar igen.

### SIP REGISTER-trunkregistrering

Som standard (`SIP_REGISTER_ENABLED=false`) fungerar SIP Voice Gateway som en statisk IP-peer-trunk. För växlar som **Wazo Platform**, **Asterisk / FreePBX**, **3CX**, **Cisco CUCM** eller **FreeSWITCH** som kräver en aktiv RFC 3261 `REGISTER`-bindning (eller dirigerar inkommande DID:er bakom NAT till ett registrerat SIP-konto) aktiverar du trunkregistrering:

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

För Docker Compose anger du `SIP_REGISTER_ENABLED=true`, `SIP_REGISTER_EXPIRES=300` samt valfritt `SIP_AUTH_USERNAME` och `SIP_PUBLIC_HOST` i `config.env`. Aktuell registreringsstatus (`disabled`, `registering`, `registered`, `failed`), utgångstid och försämrad hälsa rapporteras på `GET /healthz` och `POST /test`, och gatewayen skickar en ordnad avregistrering med `Expires: 0` vid avstängning.

### När OneUptime inte svarar gatewayen

Medan OneUptime startar om, till exempel under en uppgradering, frågar gatewayen igen i en halv minut. Den som ringer får höra att hen ska stanna kvar på linjen och kopplas fram så snart OneUptime svarar.

Om det inte svarar inom den tiden får den som ringer höra att samtalet inte kan kopplas fram och att hen ska försöka igen senare. Gatewayen rapporterar samtalet så snart OneUptime svarar igen, i upp till ett dygn, och policyns ägare får besked om det missade samtalet. En gateway som själv startas om innan dess förlorar rapporten: då är det bara dess logg som nämner samtalet.

En gateway som stoppas tar inte emot några nya samtal och låter pågående samtal fortsätta i upp till en minut. Docker Compose och Helm-chartet ger den 90 sekunder. I Kubernetes ändrar `sipVoiceGateway.terminationGracePeriodSeconds` den tiden.

### Krypterad röstmedia (SDES-SRTP)

Tillsammans med SIP över TLS (`transport: tls`) stöder SIP Voice Gateway **RFC 3711 / RFC 4568 SDES-SRTP** (`AES_CM_128_HMAC_SHA1_80` och `AES_CM_128_HMAC_SHA1_32`) för att end-to-end-kryptera G.711-röstljud och RFC 4733 DTMF-siffror för både utgående samtal och inkommande B2BUA-bryggor:

- `off` (standard): okrypterad `RTP/AVP` för maximal bakåtkompatibilitet.
- `optional`: erbjuder SDES-SRTP opportunistiskt och faller tillbaka på `RTP/AVP` om motparten inte stöder SRTP.
- `required`: erbjuder endast `RTP/SAVP` och avvisar okrypterade motparter med `488 Not Acceptable Here`.

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

För Docker Compose anger du `SIP_SRTP_MODE=required` (eller `optional`) i `config.env`. Infogade `a=crypto`-huvudnycklar maskeras automatiskt från loggar och felmeddelanden.

## Autentisering med OAuth2 och tokenutbyte (HTTP-mall)

När en intern SMS- eller röstgateway inte tillåter statiska API-nycklar med lång livslängd (till exempel en gateway bakom **Keycloak**, **Authentik** eller **Wazo `wazo-auth`**) fäller du ut avsnittet **Avancerad** hos leverantören **HTTP-mall** och sätter **Tokenautentisering** (`tokenAuthMode`) till en av dessa:

- **OAuth 2.0-klientuppgifter** (`oauth2-client-credentials`): byter `oauth2ClientId` och den krypterade `oauth2ClientSecret` (om du vill med `oauth2Scope`) mot en token på `tokenUrl` med `application/x-www-form-urlencoded` eller `application/json`.
- **Anpassad inloggningsslutpunkt** (`custom-login`): skickar ett eget innehåll som JSON eller formulär (`tokenBodyTemplate`) eller HTTP Basic-uppgifter till `tokenUrl` och hämtar sessionstoken från valfri nästlad JSON-sökväg (`tokenResponseJsonPath`, t.ex. `data.token`).

Token cachelagras för varje leverantörskonfiguration och förnyas 30 sekunder innan de går ut. Kommer många larm på en gång delar de på en enda tokenbegäran, och svarar slutpunkten för SMS eller samtal med HTTP `401` kasseras den lagrade token automatiskt och ett nytt försök görs en gång. Alla tokenbegäranden följer `customCaPem` och klustrets `ssl.trustedCaBundle`, och både klienthemligheter och utfärdade token tas bort från loggar och felmeddelanden.

```json title="Exempel på Keycloak OAuth 2.0 client_credentials (providerConfig)"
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

```json title="Exempel på Wazo wazo-auth custom-login (providerConfig)"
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

## Nästa steg

:::cards
- [SMS- och samtalsleverantörer](/docs/self-hosted/sms-and-call-providers): Jämför alla 13 molnbaserade och självhostade leverantörer samt kombinerad dirigering.
- [Air-gapped installation](/docs/installation/air-gapped): Paketera och spegla OneUptimes containeravbildningar i en offlinemiljö.
- [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access): Konfigurera tillåtelselistor och anpassade CA-certifikat för interna ändpunkter.
- [SMS- och samtalsgateway](/docs/self-hosted/sms-and-call-gateway): Bygg en anpassad JSON-webhookadapter vid behov.
:::
