# Air-gapped SMS en oproepen

Voer on-call sms-, pager- en interactieve spraakoproepmeldingen uit binnen air-gapped, geclassificeerde of afgeschermde privénetwerken zonder uitgaande internetverbinding. OneUptime bevat native protocollen voor on-premises mobiele modems, telecom-SMSC's, ziekenhuispagers en lokale SIP-PBX'en.

:::cards
- [Architectuur](#architectuur): Hoe offline sms en spraak bereikbaarheidsmedewerkers bereiken zonder cloud-API's.
- [Hardware-smsgateways](#hardware-smsgateways): Verstuur sms en oproepen via SMSEagle of mobiele Teltonika RUTOS-routers.
- [Native SMPP v3.4](#native-smpp-v34): Maak rechtstreeks verbinding met een interne of provider-SMSC via TCP of TLS.
- [Native SNPP-pagers](#native-snpp-pagers): Roep medewerkers op via lokale RFC 1861-pagingterminals.
- [Offline SIP Voice Gateway](#offline-sip-voice-gateway): Voer interactieve DTMF-oproepen uit via Wazo Platform, Asterisk, FreePBX, Cisco CUCM of Avaya.
:::

## Architectuur

In een air-gapped netwerk combineert OneUptime een offline sms- of pagertransport met de zelfstandige container **SIP Voice Gateway** (`oneuptime/sip-voice-gateway`). Elke netwerkhop blijft binnen uw eigen LAN of VPC, en alle spraaksynthese draait lokaal met Piper ONNX of eSpeak-NG.

```mermaid title="Air-gapped sms- en spraakmeldingen"
flowchart TB
    App["OneUptime-app"]
    Smpp["SMPP-SMSC of<br/>SMSEagle-modem"]
    SipGw["SIP Voice Gateway<br/>Offline Piper TTS"]
    Pbx["Lokale SIP-PBX<br/>Asterisk of CUCM"]
    Phone["On-call-telefoon<br/>Sms en spraak"]
    App -->|"SMPP of HTTP"| Smpp
    App -->|"Ondertekende HTTP"| SipGw
    SipGw -->|"SIP en G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## Hardware-smsgateways

Gebruik de provider **HTTP-sjabloon** om rechtstreeks via HTTP of HTTPS met een eigen CA te communiceren met on-premises mobiele hardwaregateways:

- **SMSEagle** (NXS-, MHD- en LXS-appliances): Selecteer de voorinstelling `SMSEagle`, voer de URL van het apparaat in (zoals `https://10.0.0.25`) en voer uw API-toegangstoken in. Ondersteunt zowel sms (`api/v2/messages/sms`) als TTS-/beloproepen (`api/v2/calls/tts`).
- **Teltonika RUTOS** (mobiele routers RUT241, RUT956 en RUTX11): Selecteer de voorinstelling `Teltonika`, voer het adres van de router in en geef de inloggegevens van de router op.
- **Aangepaste HTTP- / REST-appliances**: Definieer uw eigen URL, headers, methode en JSON- of formulierbody-sjablonen met de variabelen `{{to}}`, `{{message}}`, `{{from}}`, `{{acknowledgeUrl}}`, `{{escalateUrl}}` en `{{resolveUrl}}`.

Plak voor interne zelfondertekende certificaten uw interne CA-certificaat in **Aangepast CA-certificaat** (`customCaPem`). Alle verzoeken blijven op uw privénetwerk via de DNS-gepinde privé-HTTP-client van OneUptime.

## Native SMPP v3.4

Maak rechtstreeks verbinding met een interne bedrijfs-SMSC, een privé-LTE/5G-core of een MPLS-verbinding van een telecomprovider met behulp van de SMPP v3.4-transceiverclient van OneUptime:

- Ondersteunt TCP en TLS, met verificatie via een aangepaste interne CA-PEM. Zonder `port` maakt OneUptime verbinding met `2775`, ook met TLS: stel `port` in als uw SMSC TLS op een andere aanneemt, zoals `2776`.
- Onderhandelt automatisch over GSM-7- en UCS-2-Unicode-codering en splitst lange waarschuwingen in meerdelige UDH-geconcateneerde segmenten.
- Onderhoudt persistente gepoolde verbindingen met `enquire_link`-keep-alives en verwerkt realtime `deliver_sm`-afleveringsbevestigingen (DLR's) om `SmsLog` en bereikbaarheidstijdlijnen bij te werken.

Configureer dit onder **Admin Dashboard > Instellingen > Oproep en sms** door **SMPP** te selecteren en `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber` en optioneel `customCaPem` in te vullen.

## Native SNPP-pagers

Voor ziekenhuizen, productievloeren en nutsbedrijven die on-premises pagingterminals gebruiken (Spok, Amcom, PageGate), selecteert u **SNPP (Pager)** onder de kaart **Sms-provider**:

- Implementeert RFC 1861 Level 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT`, plus optionele `LOGI`-authenticatie en `LEVE`-prioriteit) over TCP (poort `444`) of TLS.
- Routeert naar numerieke of alfanumerieke pager-ID's die zijn ingesteld op het meldingstelefoonnummer van elke bereikbaarheidsmedewerker.

## Offline SIP Voice Gateway

De zelfstandige **SIP Voice Gateway** (`rust/crates/ou-sip-gateway`) maakt van elke on-premises SIP-PBX (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) een volledig interactieve spraakprovider voor OneUptime zonder cloud-TTS of CPaaS-aanroepen:

- **Signalering:** RFC 3261 SIP over UDP, TCP of TLS met RFC 2617 MD5- en RFC 7616 SHA-256-Digest-authenticatie.
- **Media:** RFC 3550 8 kHz G.711 PCMU (`PT 0`) en PCMA (`PT 8`) RTP-streaming. De gateway spreekt alleen G.711, dus uw PBX moet een van de twee formaten aanbieden. Een oproep zonder deze formaten weigert hij, en zijn log noemt de aangeboden formaten.
- **Beltijd:** De telefoon van iemand die wordt opgeroepen, gaat 30 seconden over. Neemt in die tijd niemand op, dan stopt de gateway het bellen en meldt hij OneUptime dat niemand heeft opgenomen.
- **Interactieve DTMF:** Legt zowel RFC 4733 `telephone-event`-pakketten als in-band Goertzel-audiotonen vast met directe onderbreking van het afspelen (`1` Bevestigen, `2` Escaleren, `3` Oplossen). Het gesprek zegt wat de toets heeft gedaan, bijvoorbeeld dat het incident is bevestigd of dat je het niet mag oplossen, en eindigt dan. Doet een toets niets, dan zegt het dat en vraagt het opnieuw, hooguit twee keer. Drukt niemand op een toets, dan zegt het alles een tweede keer.
- **Offline spraaksynthese:** Gebruikt lokale neurale Piper ONNX-stemmodellen op `/voices` voor de talen die ze spreken, en de ingebouwde eSpeak-NG voor elke andere taal. Als geen van beide de taal van een persoon kan lezen, spreekt de oproep Engels.
- **Authenticatie:** Alle verzoeken voor `/call`, `/test`, actielinks en oproepstatuswebhooks worden ondertekend met HMAC-SHA256 (`X-OneUptime-Signature`).

### De SIP Voice Gateway uitrollen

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
> Als uw SIP-PBX buiten het Kubernetes-cluster draait en directe bidirectionele UDP-RTP-media zonder NAT vereist, stelt u `sipVoiceGateway.rtp.hostNetwork: true` in en zet u `sipVoiceGateway.sip.localIp` op het node-IP dat door de PBX bereikbaar is.

> [!NOTE]
> Elk gesprek gebruikt twee poorten van het audiobereik, dus het standaardbereik (10000 tot 10200) is genoeg voor 101 gesprekken tegelijk. Worden er meer mensen tegelijk gebeld, dan wacht het volgende gesprek tot een minuut op een poort. Daarna gebruikt het een willekeurige andere vrije poort, en een firewall die alleen het bereik doorlaat, kan het gesprek stil maken. Vergroot het bereik met `sipVoiceGateway.rtp.portMin` en `sipVoiceGateway.rtp.portMax`, of met `SIP_RTP_PORT_MIN` en `SIP_RTP_PORT_MAX` in `config.env`.

> [!IMPORTANT]
> Alleen uw PBX hoeft de audiopoorten (10000 tot 10200) te bereiken. Laat ze in uw firewall alleen door voor het adres van de PBX, en voor de adressen van uw telefoons als de PBX die hun geluid rechtstreeks laat sturen (direct media). De gateway neemt geluid en toetsen alleen aan van het adres dat de PBX voor een gesprek noemt. Achter een adresvertaling (NAT) leert hij het echte adres één keer, aan het begin van het gesprek. Als hij iets anders weggooit, staat dat één keer per gesprek in zijn logboek. Als uw PBX het geluid kan versleutelen, stelt u `SIP_SRTP_MODE=required` in `config.env` in, of `sipVoiceGateway.sip.srtpMode: required`.

### Offline neurale Piper-stemmen installeren

De containerimage bevat zowel de neurale **Piper ONNX**-TTS-binary (`piper`) als **eSpeak-NG** zonder downloads tijdens uitvoering, zodat spraakoproepen direct offline werken. Om van eSpeak-NG over te schakelen op natuurlijke meertalige neurale stemmen (bijvoorbeeld Frans `fr_FR`, Duits `de_DE` of Engels `en_US`), plaatst u bijbehorende `.onnx`- en `.onnx.json`-bestanden in `/voices`:

1. Download de stempakketparen op een staging-host met internettoegang (elk `.onnx`-model vereist zijn bijbehorende `.onnx.json`-metadatabestand):

```bash title="Meertalige Piper-stemmen klaarzetten"
mkdir -p ./piper-voices
# French (fr_FR), German (de_DE), and English (en_US) medium neural voices
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx.json
```

2. Breng `./piper-voices` over naar het air-gapped netwerk en vul een Kubernetes PersistentVolumeClaim waarnaar `sipVoiceGateway.tts.voicesPvcName` verwijst (of kopieer de bestanden naar het Docker Compose-volume `sip-voice-gateway-voices`; kleine stempakketten kunnen ook via een ConfigMap worden gekoppeld):

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. Controleer of `GET /voices` op de gatewaycontainer `"activeEngine": "piper"`, `"piperBinaryAvailable": true`, uw modellen in `piperVoices` en een lege `orphanedPiperVoices`-lijst zonder `warning` meldt. OneUptime stuurt de taal van elke oproep (zoals `fr-FR`, `de-DE` of `en-US`) automatisch door naar het bijbehorende stembestand.

### Talen van een oproep

OneUptime vertelt de gateway wat die moet zeggen in de taal van de persoon die wordt gebeld, en ook in het Engels. De gateway laat nooit de ene taal voorlezen door de stem van een andere. Deze talen van OneUptime spreekt elke engine:

- **Piper** spreekt een taal zodra u er een stem voor hebt geïnstalleerd. Er zijn stemmen voor Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`).
- **eSpeak-NG** heeft geen stembestanden nodig. Het spreekt alle talen van OneUptime behalve 日本語, waarvan het de kanji niet leest.
- Voor **日本語** spreekt de oproep Engels. Er zijn Japanse stemmen voor Piper, maar die hebben een nieuwere Piper nodig dan die in de image.

Als geen van beide engines kan spreken, bijvoorbeeld omdat een stembestand beschadigd is of de schijf vol is, belt de gateway niet. Het logboek van de oproep zegt waarom, en het oproepbeleid gaat verder. `GET /voices` noemt de reden in `warning` en `GET /healthz` in `ttsWarning`, totdat de spraak weer werkt.

### SIP REGISTER-trunkregistratie

Standaard (`SIP_REGISTER_ENABLED=false`) werkt de SIP Voice Gateway als een statische IP-peer-trunk. Voor PBX'en zoals **Wazo Platform**, **Asterisk / FreePBX**, **3CX**, **Cisco CUCM** of **FreeSWITCH** die een actieve RFC 3261 `REGISTER`-binding vereisen (of inkomende DID's achter NAT naar een geregistreerd SIP-account routeren), schakelt u trunkregistratie in:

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

Stel voor Docker Compose `SIP_REGISTER_ENABLED=true`, `SIP_REGISTER_EXPIRES=300` en optioneel `SIP_AUTH_USERNAME` en `SIP_PUBLIC_HOST` in `config.env` in. De actuele registratiestatus (`disabled`, `registering`, `registered`, `failed`), vervaltijd en verminderde gezondheid worden gerapporteerd op `GET /healthz` en `POST /test`, en bij afsluiten stuurt de gateway netjes een afmelding met `Expires: 0`.

### Wanneer OneUptime de gateway niet antwoordt

Terwijl OneUptime herstart, bijvoorbeeld tijdens een upgrade, vraagt de gateway het een halve minuut lang opnieuw. De beller hoort dat hij aan de lijn moet blijven, en wordt doorverbonden zodra OneUptime antwoordt.

Antwoordt het niet binnen die tijd, dan hoort de beller dat de oproep niet kan worden doorverbonden en dat hij het later opnieuw moet proberen. De gateway meldt de oproep zodra OneUptime weer antwoordt, tot een dag lang, en de eigenaren van het beleid krijgen bericht van de gemiste oproep. Een gateway die daarvoor zelf wordt herstart, verliest die melding: dan noemt alleen haar logboek de oproep.

Een gateway die wordt gestopt, neemt geen nieuwe oproepen aan en laat lopende oproepen nog maximaal een minuut doorgaan. Docker Compose en de Helm-chart geven haar 90 seconden. In Kubernetes wijzigt `sipVoiceGateway.terminationGracePeriodSeconds` die tijd.

### Versleutelde spraakmedia (SDES-SRTP)

Naast SIP over TLS (`transport: tls`) ondersteunt de SIP Voice Gateway **RFC 3711 / RFC 4568 SDES-SRTP** (`AES_CM_128_HMAC_SHA1_80` en `AES_CM_128_HMAC_SHA1_32`) om G.711-spraakaudio en RFC 4733 DTMF-cijfers end-to-end te versleutelen voor zowel uitgaande oproepen als inkomende B2BUA-bruggen:

- `off` (standaard): onversleutelde `RTP/AVP` voor maximale achterwaartse compatibiliteit.
- `optional`: biedt opportunistisch SDES-SRTP aan en valt terug op `RTP/AVP` als de tegenpartij geen SRTP ondersteunt.
- `required`: biedt alleen `RTP/SAVP` aan en weigert onversleutelde peers met `488 Not Acceptable Here`.

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

Stel voor Docker Compose `SIP_SRTP_MODE=required` (of `optional`) in `config.env` in. Inline `a=crypto`-hoofdsleutels worden automatisch uit logboeken en foutmeldingen verwijderd.

## Authenticatie met OAuth2 en tokenuitwisseling (HTTP-sjabloon)

Staat een interne sms- of spraakgateway geen statische, langlevende API-sleutels toe (bijvoorbeeld een gateway achter **Keycloak**, **Authentik** of **Wazo `wazo-auth`**), klap dan bij de provider **HTTP-sjabloon** de sectie **Geavanceerd** uit en zet **Tokenauthenticatie** (`tokenAuthMode`) op een van deze:

- **OAuth 2.0-clientgegevens** (`oauth2-client-credentials`): wisselt `oauth2ClientId` en het versleutelde `oauth2ClientSecret` (desgewenst met `oauth2Scope`) bij `tokenUrl` in voor een token, via `application/x-www-form-urlencoded` of `application/json`.
- **Aangepast inlogeindpunt** (`custom-login`): stuurt een eigen inhoud als JSON of formulier (`tokenBodyTemplate`) of HTTP Basic-inloggegevens naar `tokenUrl` en haalt het sessietoken uit een willekeurig genest JSON-pad (`tokenResponseJsonPath`, bijv. `data.token`).

Tokens worden per providerconfiguratie in de cache bewaard en 30 seconden voordat ze verlopen vernieuwd. Komen er veel waarschuwingen tegelijk, dan delen ze één tokenverzoek, en antwoordt het eindpunt voor sms of oproepen met HTTP `401`, dan wordt het bewaarde token automatisch weggegooid en wordt het één keer opnieuw geprobeerd. Alle tokenverzoeken volgen `customCaPem` en de `ssl.trustedCaBundle` van het cluster, en zowel clientgeheimen als uitgegeven tokens worden uit logboeken en foutmeldingen verwijderd.

```json title="Voorbeeld van Keycloak OAuth 2.0 client_credentials (providerConfig)"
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

```json title="Voorbeeld van Wazo wazo-auth custom-login (providerConfig)"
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

## Volgende stappen

:::cards
- [SMS- en belproviders](/docs/self-hosted/sms-and-call-providers): Vergelijk alle 13 cloud- en zelf gehoste providers en gecombineerde routering.
- [Air-gapped installatie](/docs/installation/air-gapped): Bundel en spiegel containerimages van OneUptime naar een offline omgeving.
- [Toegang tot privénetwerk](/docs/self-hosted/private-network-access): Configureer toelatingslijsten en aangepaste CA's voor interne endpoints.
- [Sms- en belgateway](/docs/self-hosted/sms-and-call-gateway): Bouw een aangepaste JSON-webhookadapter wanneer dat nodig is.
:::
