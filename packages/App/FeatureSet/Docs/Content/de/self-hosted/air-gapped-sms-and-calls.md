# Air-Gapped SMS und Anrufe

Betreiben Sie Bereitschaftsalarmierung per SMS, Pager und interaktiven Sprachanrufen in Air-Gapped-, eingestuften oder eingeschränkten privaten Netzwerken völlig ohne ausgehende Internetverbindung. OneUptime enthält native Protokolle für lokale Mobilfunkmodems, Telekommunikations-SMSCs, Krankenhaus-Pager und lokale SIP-Telefonanlagen (PBXs).

:::cards
- [Architektur](#architektur): Wie Offline-SMS und Sprachanrufe Bereitschaftskräfte ohne Cloud-APIs erreichen.
- [Hardware-SMS-Gateways](#hardware-sms-gateways): SMS und Anrufe über SMSEagle oder Teltonika-RUTOS-Mobilfunkrouter senden.
- [Natives SMPP v3.4](#natives-smpp-v34): Direkt über TCP oder TLS mit einem internen oder Carrier-SMSC verbinden.
- [Native SNPP-Pager](#native-snpp-pager): Einsatzkräfte über lokale Paging-Terminals nach RFC 1861 alarmieren.
- [Offline-SIP Voice Gateway](#offline-sip-voice-gateway): Interaktive DTMF-Anrufe über Wazo Platform, Asterisk, FreePBX, Cisco CUCM oder Avaya führen.
:::

## Architektur

In einem Air-Gapped-Netzwerk kombiniert OneUptime einen Offline-SMS- oder Pager-Transport mit dem eigenständigen Container **SIP Voice Gateway** (`oneuptime/sip-voice-gateway`). Jeder Netzwerksprung bleibt innerhalb Ihres privaten LANs oder Ihrer VPC, und die gesamte Sprachsynthese läuft lokal mit Piper ONNX oder eSpeak-NG.

```mermaid title="Air-Gapped SMS- und Sprachalarmierung"
flowchart TB
    App["OneUptime-App"]
    Smpp["SMPP-SMSC oder<br/>SMSEagle-Modem"]
    SipGw["SIP Voice Gateway<br/>Lokales Piper-TTS"]
    Pbx["Lokale SIP-PBX<br/>Asterisk oder CUCM"]
    Phone["Bereitschaftstelefon<br/>SMS und Sprache"]
    App -->|"SMPP oder HTTP"| Smpp
    App -->|"Signiertes HTTP"| SipGw
    SipGw -->|"SIP und G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## Hardware-SMS-Gateways

Verwenden Sie den Anbieter **HTTP-Vorlage**, um lokale Mobilfunk-Hardware-Gateways direkt über HTTP oder HTTPS mit privater CA anzusprechen:

- **SMSEagle** (Appliances der Reihen NXS, MHD und LXS): Wählen Sie die Vorlage `SMSEagle`, geben Sie die Appliance-URL ein (z. B. `https://10.0.0.25`) und hinterlegen Sie Ihren API-Zugriffstoken. Unterstützt sowohl SMS (`api/v2/messages/sms`) als auch TTS-/Klingelanrufe (`api/v2/calls/tts`).
- **Teltonika RUTOS** (Mobilfunkrouter RUT241, RUT956, RUTX11): Wählen Sie die Vorlage `Teltonika`, geben Sie die Router-Adresse ein und hinterlegen Sie die Router-Zugangsdaten.
- **Benutzerdefinierte HTTP-/REST-Appliances**: Definieren Sie eigene Vorlagen für URL, Header, Methode sowie JSON- oder Formular-Bodys mit den Variablen `{{to}}`, `{{message}}`, `{{from}}`, `{{acknowledgeUrl}}`, `{{escalateUrl}}` und `{{resolveUrl}}`.

Für interne selbstsignierte Zertifikate fügen Sie Ihr internes CA-Zertifikat in **Benutzerdefiniertes CA-Zertifikat** (`customCaPem`) ein. Alle Anfragen bleiben über den DNS-gepinnten privaten HTTP-Client von OneUptime in Ihrem privaten Netzwerk.

## Natives SMPP v3.4

Stellen Sie über den reinen Node-SMPP-v3.4-Transceiver-Client von OneUptime eine direkte Verbindung zu einem internen Unternehmens-SMSC, einem privaten LTE-/5G-Core oder einem Carrier-MPLS-Bind her:

- Unterstützt TCP (Standardport `2775`) und TLS (Standardport `2776`) mit benutzerdefinierter interner CA-PEM-Überprüfung.
- Handelt GSM-7- und UCS-2-Unicode-Kodierung automatisch aus und teilt lange Warnungen in mehrteilige UDH-verkettete Segmente auf.
- Hält persistente gepoolte Binds mit `enquire_link`-Keep-Alives aufrecht und wertet `deliver_sm`-Zustellberichte (DLRs) in Echtzeit aus, um `SmsLog` und Bereitschafts-Timelines zu aktualisieren.

Konfigurieren Sie den Dienst unter **Admin Dashboard > Einstellungen > Anrufe und SMS**, indem Sie **SMPP** auswählen und `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber` sowie optional `customCaPem` angeben.

## Native SNPP-Pager

Für Krankenhäuser, Produktionsanlagen und Versorgungsbetriebe mit lokalen Paging-Terminals (Spok, Amcom, PageGate) wählen Sie unter der Karte **SMS-Anbieter** die Option **SNPP (Pager)** aus:

- Implementiert RFC 1861 Level 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT` sowie optionale `LOGI`-Authentifizierung und `LEVE`-Priorität) über TCP (Port `444`) oder TLS.
- Leitet Benachrichtigungen an numerische oder alphanumerische Pager-IDs weiter, die als Benachrichtigungsnummer der jeweiligen Einsatzkraft hinterlegt sind.

## Offline-SIP Voice Gateway

Das eigenständige **SIP Voice Gateway** (`packages/SipVoiceGateway`) macht jede lokale SIP-Telefonanlage (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) zu einem vollständig interaktiven OneUptime-Sprachanbieter ganz ohne Cloud-TTS oder CPaaS-Aufrufe:

- **Signalisierung:** RFC 3261 SIP über UDP, TCP oder TLS mit Digest-Authentifizierung nach RFC 2617 MD5 und RFC 7616 SHA-256.
- **Medien:** RTP-Streaming nach RFC 3550 mit 8 kHz G.711 PCMU (`PT 0`) und PCMA (`PT 8`).
- **Interaktives DTMF:** Erfasst sowohl `telephone-event`-Pakete nach RFC 4733 als auch In-Band-Goertzel-Audiotöne mit sofortigem Barge-in während der Wiedergabe (`1` Bestätigen, `2` Eskalieren, `3` Beheben).
- **Offline-Sprachsynthese:** Verwendet lokale neuronale Piper-ONNX-Stimmmodelle, wenn diese unter `/voices` gemountet sind, und greift automatisch auf die integrierte mehrsprachige eSpeak-NG-Synthese zurück.
- **Authentifizierung:** Alle `/call`-, `/test`-, Aktionslink- und Anrufstatus-Webhook-Anfragen werden mit HMAC-SHA256 (`X-OneUptime-Signature`) signiert.

### SIP Voice Gateway bereitstellen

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
> Wenn Ihre SIP-PBX außerhalb des Kubernetes-Clusters läuft und direkte bidirektionale UDP-RTP-Medienströme ohne NAT benötigt, setzen Sie `sipVoiceGateway.rtp.hostNetwork: true` und tragen Sie unter `sipVoiceGateway.sip.localIp` die für die PBX erreichbare Node-IP ein.

### Neuronale Offline-Piper-Stimmen installieren

Das Container-Image enthält **eSpeak-NG** bereits vorinstalliert, sodass Sprachanrufe ohne zusätzliche Dateien sofort funktionieren. Für natürliche neuronale Sprachausgabe im Offline-Betrieb legen Sie eine beliebige Piper-`.onnx`-Modelldatei und die zugehörige `.onnx.json`-Metadatendatei im Volume `/voices` ab (zum Beispiel `en_US-lessac-medium.onnx`). Prüfen Sie erkannte Modelle mit einer Anfrage an `GET /voices` auf dem Gateway-Container.

## Nächste Schritte

:::cards
- [SMS- und Anrufanbieter](/docs/self-hosted/sms-and-call-providers): Alle 13 Cloud- und Self-Hosted-Anbieter sowie kombiniertes Routing vergleichen.
- [Air-Gapped-Installation](/docs/installation/air-gapped): OneUptime-Container-Images bündeln und in eine Offline-Umgebung spiegeln.
- [Zugriff auf private Netzwerke](/docs/self-hosted/private-network-access): Zulassungslisten und benutzerdefinierte CAs für interne Endpunkte konfigurieren.
- [SMS- und Anruf-Gateway](/docs/self-hosted/sms-and-call-gateway): Bei Bedarf einen benutzerdefinierten JSON-Webhook-Adapter erstellen.
:::
