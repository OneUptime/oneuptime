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

Stellen Sie über den SMPP-v3.4-Transceiver-Client von OneUptime eine direkte Verbindung zu einem internen Unternehmens-SMSC, einem privaten LTE-/5G-Core oder einem Carrier-MPLS-Bind her:

- Unterstützt TCP und TLS, mit benutzerdefinierter interner CA-PEM-Überprüfung. Ohne `port` verbindet sich OneUptime mit `2775`, auch bei TLS: Setzen Sie `port`, wenn Ihr SMSC TLS auf einem anderen Port annimmt, etwa `2776`.
- Handelt GSM-7- und UCS-2-Unicode-Kodierung automatisch aus und teilt lange Warnungen in mehrteilige UDH-verkettete Segmente auf.
- Hält persistente gepoolte Binds mit `enquire_link`-Keep-Alives aufrecht und wertet `deliver_sm`-Zustellberichte (DLRs) in Echtzeit aus, um `SmsLog` und Bereitschafts-Timelines zu aktualisieren.

Konfigurieren Sie den Dienst unter **Admin Dashboard > Einstellungen > Anrufe und SMS**, indem Sie **SMPP** auswählen und `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber` sowie optional `customCaPem` angeben.

## Native SNPP-Pager

Für Krankenhäuser, Produktionsanlagen und Versorgungsbetriebe mit lokalen Paging-Terminals (Spok, Amcom, PageGate) wählen Sie unter der Karte **SMS-Anbieter** die Option **SNPP (Pager)** aus:

- Implementiert RFC 1861 Level 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT` sowie optionale `LOGI`-Authentifizierung und `LEVE`-Priorität) über TCP (Port `444`) oder TLS.
- Leitet Benachrichtigungen an numerische oder alphanumerische Pager-IDs weiter, die als Benachrichtigungsnummer der jeweiligen Einsatzkraft hinterlegt sind.

## Offline-SIP Voice Gateway

Das eigenständige **SIP Voice Gateway** (`rust/crates/ou-sip-gateway`) macht jede lokale SIP-Telefonanlage (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) zu einem vollständig interaktiven OneUptime-Sprachanbieter ganz ohne Cloud-TTS oder CPaaS-Aufrufe:

- **Signalisierung:** RFC 3261 SIP über UDP, TCP oder TLS mit Digest-Authentifizierung nach RFC 2617 MD5 und RFC 7616 SHA-256.
- **Medien:** RTP-Streaming nach RFC 3550 mit 8 kHz G.711 PCMU (`PT 0`) und PCMA (`PT 8`). Das Gateway spricht nur G.711, Ihre PBX muss also eines der beiden Formate anbieten. Einen Anruf ohne sie lehnt es ab, und sein Log nennt die angebotenen Formate.
- **Klingeldauer:** Das Telefon der Person, die alarmiert wird, klingelt 30 Sekunden lang. Nimmt in dieser Zeit niemand ab, beendet das Gateway das Klingeln und meldet OneUptime, dass niemand geantwortet hat.
- **Interaktives DTMF:** Erfasst sowohl `telephone-event`-Pakete nach RFC 4733 als auch In-Band-Goertzel-Audiotöne mit sofortigem Barge-in während der Wiedergabe (`1` Bestätigen, `2` Eskalieren, `3` Beheben). Der Anruf sagt, was die Taste bewirkt hat, etwa dass der Vorfall bestätigt ist oder dass Sie ihn nicht beheben dürfen, und endet dann. Bewirkt eine Taste nichts, sagt er das und fragt erneut, höchstens zweimal. Drückt niemand eine Taste, sagt er alles ein zweites Mal.
- **Offline-Sprachsynthese:** Verwendet lokale neuronale Piper-ONNX-Stimmmodelle unter `/voices` für die Sprachen, die sie sprechen, und das integrierte eSpeak-NG für jede andere Sprache. Kann keines von beiden die Sprache einer Person lesen, spricht der Anruf Englisch.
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

> [!NOTE]
> Jeder Anruf belegt zwei Ports des Audiobereichs, der Standardbereich (10000 bis 10200) reicht also für 101 Anrufe gleichzeitig. Werden mehr Personen auf einmal angerufen, wartet der nächste Anruf bis zu einer Minute auf einen Port. Danach nutzt er einen beliebigen anderen freien Port, und eine Firewall, die nur den Bereich durchlässt, kann den Anruf stumm lassen. Den Bereich erweitern Sie mit `sipVoiceGateway.rtp.portMin` und `sipVoiceGateway.rtp.portMax` oder mit `SIP_RTP_PORT_MIN` und `SIP_RTP_PORT_MAX` in `config.env`.

> [!IMPORTANT]
> Nur Ihre PBX muss die Audioports (10000 bis 10200) erreichen. Lassen Sie diese in Ihrer Firewall nur für die Adresse der PBX durch, und für die Adressen Ihrer Telefone, wenn die PBX sie ihren Ton direkt senden lässt (Direct Media). Das Gateway nimmt Ton und Tasten nur von der Adresse an, die die PBX für einen Anruf nennt. Hinter einer Adressübersetzung (NAT) lernt es die wirkliche Adresse einmal, zu Beginn des Anrufs. Verwirft es etwas anderes, steht das einmal pro Anruf in seinem Protokoll. Wenn Ihre PBX den Ton verschlüsseln kann, setzen Sie `SIP_SRTP_MODE=required` in `config.env` oder `sipVoiceGateway.sip.srtpMode: required`.

### Neuronale Offline-Piper-Stimmen installieren

Das Container-Image enthält sowohl die neuronale **Piper ONNX**-TTS-Binärdatei (`piper`) als auch **eSpeak-NG** ohne Downloads zur Laufzeit, sodass Sprachanrufe sofort offline funktionieren. Um von eSpeak-NG auf natürliche mehrsprachige neuronale Stimmen (z. B. Französisch `fr_FR`, Deutsch `de_DE` oder Englisch `en_US`) umzustellen, legen Sie zusammengehörige `.onnx`- und `.onnx.json`-Dateien in `/voices` ab:

1. Laden Sie die Stimmpaket-Paare auf einem mit dem Internet verbundenen Staging-Host herunter (jedes `.onnx`-Modell benötigt seine zugehörige `.onnx.json`-Metadatendatei):

```bash title="Mehrsprachige Piper-Stimmen bereitlegen"
mkdir -p ./piper-voices
# French (fr_FR), German (de_DE), and English (en_US) medium neural voices
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx.json
```

2. Übertragen Sie `./piper-voices` in das abgeschottete Netzwerk und befüllen Sie einen Kubernetes-PersistentVolumeClaim, der unter `sipVoiceGateway.tts.voicesPvcName` angegeben ist (oder kopieren Sie die Dateien in das Docker-Compose-Volume `sip-voice-gateway-voices`; kleine Stimmpakete lassen sich auch über eine ConfigMap einbinden):

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. Prüfen Sie, ob `GET /voices` auf dem Gateway-Container `"activeEngine": "piper"`, `"piperBinaryAvailable": true`, Ihre bereitgestellten Modelle in `piperVoices` sowie eine leere `orphanedPiperVoices`-Liste ohne `warning` meldet. OneUptime leitet die Sprache jedes Anrufs (z. B. `fr-FR`, `de-DE` oder `en-US`) automatisch an die passende Stimmdatei weiter.

### Sprachen eines Anrufs

OneUptime sagt dem Gateway in der Sprache der angerufenen Person, was es sprechen soll, und zusätzlich auf Englisch. Das Gateway lässt nie eine Sprache von der Stimme einer anderen vorlesen. Diese Sprachen von OneUptime spricht jede Engine:

- **Piper** spricht eine Sprache, sobald Sie eine Stimme dafür installiert haben. Es gibt Stimmen für Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`).
- **eSpeak-NG** braucht keine Stimmdateien. Es spricht alle Sprachen von OneUptime außer 日本語, dessen Kanji es nicht liest.
- Für **日本語** spricht der Anruf Englisch. Für Piper gibt es japanische Stimmen, sie brauchen aber ein neueres Piper als das im Image.

Kann keine der beiden Engines sprechen, etwa weil eine Stimmdatei beschädigt oder die Festplatte voll ist, ruft das Gateway nicht an. Das Protokoll des Alarms nennt den Grund, und die Bereitschaftsrichtlinie geht weiter. `GET /voices` nennt den Grund in `warning` und `GET /healthz` in `ttsWarning`, bis die Sprachausgabe wieder funktioniert.

### SIP-REGISTER-Trunk-Registrierung

Standardmäßig (`SIP_REGISTER_ENABLED=false`) arbeitet das SIP Voice Gateway als statischer IP-Peer-Trunk. Für Telefonanlagen wie **Wazo Platform**, **Asterisk / FreePBX**, **3CX**, **Cisco CUCM** oder **FreeSWITCH**, die eine aktive RFC-3261-`REGISTER`-Bindung erfordern (oder eingehende Durchwahlen hinter NAT an ein registriertes SIP-Konto leiten), aktivieren Sie die Trunk-Registrierung:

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

Setzen Sie für Docker Compose `SIP_REGISTER_ENABLED=true`, `SIP_REGISTER_EXPIRES=300` sowie optional `SIP_AUTH_USERNAME` und `SIP_PUBLIC_HOST` in `config.env`. Der aktuelle Registrierungsstatus (`disabled`, `registering`, `registered`, `failed`), der Ablaufzeitpunkt und ein beeinträchtigter Zustand werden über `GET /healthz` und `POST /test` gemeldet, und das Gateway sendet beim Herunterfahren eine geordnete Abmeldung mit `Expires: 0`.

### Wenn OneUptime dem Gateway nicht antwortet

Während OneUptime neu startet, etwa bei einem Upgrade, fragt das Gateway eine halbe Minute lang erneut an. Der Anrufer hört, dass er am Apparat bleiben soll, und wird verbunden, sobald OneUptime antwortet.

Antwortet es in dieser Zeit nicht, hört der Anrufer, dass der Anruf nicht verbunden werden kann und dass er es später noch einmal versuchen soll. Das Gateway meldet den Anruf, sobald OneUptime wieder antwortet, bis zu einem Tag lang, und die Besitzer der Richtlinie erfahren von dem verpassten Anruf. Ein Gateway, das vorher selbst neu gestartet wird, verliert die Meldung: Dann nennt nur sein Protokoll den Anruf.

Ein Gateway, das gestoppt wird, nimmt keine neuen Anrufe an und lässt laufende bis zu eine Minute weitergehen. Docker Compose und das Helm-Chart geben ihm 90 Sekunden. In Kubernetes ändert `sipVoiceGateway.terminationGracePeriodSeconds` diese Zeit.

### Verschlüsselte Sprachmedien (SDES-SRTP)

Neben SIP über TLS (`transport: tls`) unterstützt das SIP Voice Gateway **RFC 3711 / RFC 4568 SDES-SRTP** (`AES_CM_128_HMAC_SHA1_80` und `AES_CM_128_HMAC_SHA1_32`) zur Ende-zu-Ende-Verschlüsselung von G.711-Sprachaudio und RFC-4733-DTMF-Ziffern bei ausgehenden Anrufen sowie eingehenden B2BUA-Verbindungen:

- `off` (Standard): unverschlüsseltes `RTP/AVP` für maximale Abwärtskompatibilität.
- `optional`: bietet SDES-SRTP opportunistisch an und fällt auf `RTP/AVP` zurück, wenn die Gegenstelle kein SRTP unterstützt.
- `required`: bietet ausschließlich `RTP/SAVP` an und lehnt unverschlüsselte Gegenstellen mit `488 Not Acceptable Here` ab.

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

Setzen Sie für Docker Compose `SIP_SRTP_MODE=required` (oder `optional`) in `config.env`. Inline-`a=crypto`-Hauptschlüssel werden automatisch aus Protokollen und Fehlermeldungen entfernt.

## Authentifizierung mit OAuth2 und Token-Austausch (HTTP-Vorlage)

Wenn ein internes SMS- oder Sprach-Gateway keine statischen, langlebigen API-Schlüssel erlaubt (zum Beispiel ein Gateway hinter **Keycloak**, **Authentik** oder **Wazo `wazo-auth`**), klappen Sie beim Anbieter **HTTP-Vorlage** den Abschnitt **Erweitert** auf und setzen **Token-Authentifizierung** (`tokenAuthMode`) auf eines davon:

- **OAuth 2.0 Client Credentials** (`oauth2-client-credentials`): tauscht `oauth2ClientId` und das verschlüsselte `oauth2ClientSecret` (wahlweise mit `oauth2Scope`) an der `tokenUrl` per `application/x-www-form-urlencoded` oder `application/json` gegen ein Token.
- **Benutzerdefinierter Login-Endpunkt** (`custom-login`): sendet einen eigenen Inhalt als JSON oder Formular (`tokenBodyTemplate`) oder HTTP-Basic-Zugangsdaten an die `tokenUrl` und liest das Sitzungstoken aus einem beliebig verschachtelten JSON-Pfad (`tokenResponseJsonPath`, z. B. `data.token`).

Tokens werden je Anbieterkonfiguration zwischengespeichert und 30 Sekunden vor ihrem Ablauf erneuert. Kommen viele Warnungen auf einmal, teilen sie sich eine einzige Token-Anfrage, und antwortet der Endpunkt für SMS oder Anrufe mit HTTP `401`, wird das gespeicherte Token automatisch verworfen und einmal neu versucht. Alle Token-Anfragen beachten `customCaPem` und das `ssl.trustedCaBundle` des Clusters, und Client-Geheimnisse wie ausgestellte Tokens werden aus Logs und Fehlermeldungen entfernt.

```json title="Beispiel für Keycloak OAuth 2.0 client_credentials (providerConfig)"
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

```json title="Beispiel für Wazo wazo-auth custom-login (providerConfig)"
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

## Nächste Schritte

:::cards
- [SMS- und Anrufanbieter](/docs/self-hosted/sms-and-call-providers): Alle 13 Cloud- und Self-Hosted-Anbieter sowie kombiniertes Routing vergleichen.
- [Air-Gapped-Installation](/docs/installation/air-gapped): OneUptime-Container-Images bündeln und in eine Offline-Umgebung spiegeln.
- [Zugriff auf private Netzwerke](/docs/self-hosted/private-network-access): Zulassungslisten und benutzerdefinierte CAs für interne Endpunkte konfigurieren.
- [SMS- und Anruf-Gateway](/docs/self-hosted/sms-and-call-gateway): Bei Bedarf einen benutzerdefinierten JSON-Webhook-Adapter erstellen.
:::
