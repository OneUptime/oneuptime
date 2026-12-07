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

Maak rechtstreeks verbinding met een interne bedrijfs-SMSC, een privé-LTE/5G-core of een MPLS-verbinding van een telecomprovider met behulp van de pure Node SMPP v3.4-transceiverclient van OneUptime:

- Ondersteunt TCP (standaardpoort `2775`) en TLS (standaardpoort `2776`) met verificatie via een aangepaste interne CA-PEM.
- Onderhandelt automatisch over GSM-7- en UCS-2-Unicode-codering en splitst lange meldingen in meerdelige UDH-geconcateneerde segmenten.
- Onderhoudt persistente gepoolde verbindingen met `enquire_link`-keep-alives en verwerkt realtime `deliver_sm`-afleveringsbevestigingen (DLR's) om `SmsLog` en bereikbaarheidstijdlijnen bij te werken.

Configureer dit onder **Admin Dashboard > Instellingen > Oproep en sms** door **SMPP** te selecteren en `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber` en optioneel `customCaPem` in te vullen.

## Native SNPP-pagers

Voor ziekenhuizen, productievloeren en nutsbedrijven die on-premises pagingterminals gebruiken (Spok, Amcom, PageGate), selecteert u **SNPP (Pager)** onder de kaart **Sms-provider**:

- Implementeert RFC 1861 Level 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT`, plus optionele `LOGI`-authenticatie en `LEVE`-prioriteit) over TCP (poort `444`) of TLS.
- Routeert naar numerieke of alfanumerieke pager-ID's die zijn ingesteld op het meldingstelefoonnummer van elke bereikbaarheidsmedewerker.

## Offline SIP Voice Gateway

De zelfstandige **SIP Voice Gateway** (`packages/SipVoiceGateway`) maakt van elke on-premises SIP-PBX (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) een volledig interactieve spraakprovider voor OneUptime zonder cloud-TTS of CPaaS-aanroepen:

- **Signalering:** RFC 3261 SIP over UDP, TCP of TLS met RFC 2617 MD5- en RFC 7616 SHA-256-Digest-authenticatie.
- **Media:** RFC 3550 8 kHz G.711 PCMU (`PT 0`) en PCMA (`PT 8`) RTP-streaming.
- **Interactieve DTMF:** Legt zowel RFC 4733 `telephone-event`-pakketten als in-band Goertzel-audiotonen vast met directe onderbreking van het afspelen (`1` Bevestigen, `2` Escaleren, `3` Oplossen).
- **Offline spraaksynthese:** Gebruikt lokale neurale Piper ONNX-stemmodellen die onder `/voices` zijn aangekoppeld wanneer die aanwezig zijn, en valt automatisch terug op de ingebouwde meertalige eSpeak-NG-synthese.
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

### Offline neurale Piper-stemmen installeren

De containerimage wordt geleverd met **eSpeak-NG** vooraf geïnstalleerd, zodat spraakoproepen direct werken zonder extra bestanden. Voor natuurlijke neurale spraak offline plaatst u een Piper `.onnx`-modelbestand en het bijbehorende `.onnx.json`-metadatabestand in het volume `/voices` (bijvoorbeeld `en_US-lessac-medium.onnx`). Controleer de gevonden modellen door `GET /voices` op de gatewaycontainer aan te roepen.

## Volgende stappen

:::cards
- [SMS- en belproviders](/docs/self-hosted/sms-and-call-providers): Vergelijk alle 13 cloud- en zelf gehoste providers en gecombineerde routering.
- [Air-gapped installatie](/docs/installation/air-gapped): Bundel en spiegel containerimages van OneUptime naar een offline omgeving.
- [Toegang tot privénetwerk](/docs/self-hosted/private-network-access): Configureer toelatingslijsten en aangepaste CA's voor interne endpoints.
- [Sms- en belgateway](/docs/self-hosted/sms-and-call-gateway): Bouw een aangepaste JSON-webhookadapter wanneer dat nodig is.
:::
