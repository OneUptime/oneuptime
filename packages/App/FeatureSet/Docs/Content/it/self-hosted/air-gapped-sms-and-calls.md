# SMS e chiamate in rete isolata

Esegui avvisi di reperibilità tramite SMS, cercapersone e chiamate vocali interattive all'interno di reti private isolate, classificate o soggette a restrizioni senza alcuna connettività Internet in uscita. OneUptime include protocolli nativi per modem cellulari on-premises, SMSC di telecomunicazioni, cercapersone ospedalieri e centralini PBX SIP locali.

:::cards
- [Architettura](#architettura): Come SMS e chiamate vocali offline raggiungono il personale reperibile senza API cloud.
- [Gateway SMS hardware](#gateway-sms-hardware): Inviare SMS e chiamate tramite SMSEagle o router cellulari Teltonika RUTOS.
- [SMPP v3.4 nativo](#smpp-v34-nativo): Connettersi direttamente a un SMSC interno o di operatore su TCP o TLS.
- [Cercapersone SNPP nativi](#cercapersone-snpp-nativi): Avvisare gli operatori tramite terminali di paging on-premises RFC 1861.
- [SIP Voice Gateway offline](#sip-voice-gateway-offline): Effettuare chiamate DTMF interattive tramite Wazo Platform, Asterisk, FreePBX, Cisco CUCM o Avaya.
:::

## Architettura

In una rete isolata, OneUptime abbina un trasporto offline per SMS o cercapersone al contenitore autonomo **SIP Voice Gateway** (`oneuptime/sip-voice-gateway`). Ogni hop di rete resta all'interno della tua LAN privata o VPC e tutta la sintesi vocale viene eseguita localmente con Piper ONNX o eSpeak-NG.

```mermaid title="Avvisi SMS e vocali in rete isolata"
flowchart TB
    App["Applicazione OneUptime"]
    Smpp["SMSC SMPP o<br/>modem SMSEagle"]
    SipGw["SIP Voice Gateway<br/>Piper TTS locale"]
    Pbx["PBX SIP locale<br/>Asterisk o CUCM"]
    Phone["Telefono reperibilità<br/>SMS e voce"]
    App -->|"SMPP o HTTP"| Smpp
    App -->|"HTTP firmato"| SipGw
    SipGw -->|"SIP e G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## Gateway SMS hardware

Usa il provider **Modello HTTP** per comunicare direttamente con gateway cellulari hardware on-premises tramite HTTP o HTTPS con CA privata:

- **SMSEagle** (appliance NXS, MHD e LXS): seleziona il preset `SMSEagle`, inserisci l'URL dell'appliance (ad esempio `https://10.0.0.25`) e fornisci il token di accesso API. Supporta sia SMS (`api/v2/messages/sms`) sia chiamate vocali TTS o con squillo (`api/v2/calls/tts`).
- **Teltonika RUTOS** (router cellulari RUT241, RUT956, RUTX11): seleziona il preset `Teltonika`, inserisci l'indirizzo del router e fornisci le credenziali di accesso.
- **Appliance HTTP / REST personalizzate**: definisci URL, intestazioni, metodo e modelli di corpo JSON o form personalizzati con le variabili `{{to}}`, `{{message}}`, `{{from}}`, `{{acknowledgeUrl}}`, `{{escalateUrl}}` e `{{resolveUrl}}`.

Per certificati interni autofirmati, incolla il certificato della tua CA interna in **Certificato CA personalizzato** (`customCaPem`). Tutte le richieste rimangono nella tua rete privata tramite il client HTTP privato con DNS pinning di OneUptime.

## SMPP v3.4 nativo

Connettiti direttamente a un SMSC aziendale interno, a un core privato LTE/5G o a un collegamento MPLS di operatore tramite il client transceiver SMPP v3.4 di OneUptime:

- Supporta TCP e TLS, con verifica PEM di CA interna personalizzata. Senza `port`, OneUptime si connette a `2775`, anche con TLS: indica `port` quando il tuo SMSC riceve TLS su un'altra, come `2776`.
- Negozia automaticamente la codifica GSM-7 e Unicode UCS-2 e suddivide gli avvisi lunghi in segmenti concatenati UDH multiparte.
- Mantiene bind persistenti in pool con keep-alive `enquire_link` e analizza in tempo reale le ricevute di consegna `deliver_sm` (DLR) per aggiornare `SmsLog` e le cronologie di reperibilità.

Configuralo in **Admin Dashboard > Impostazioni > Chiamate e SMS** selezionando **SMPP** e inserendo `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber` e, facoltativamente, `customCaPem`.

## Cercapersone SNPP nativi

Per ospedali, stabilimenti produttivi e impianti di servizi pubblici che utilizzano terminali di paging on-premises (Spok, Amcom, PageGate), seleziona **SNPP (Cercapersone)** nella scheda **Provider SMS**:

- Implementa RFC 1861 livelli 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT`, oltre all'autenticazione opzionale `LOGI` e alla priorità `LEVE`) su TCP (porta `444`) o TLS.
- Instrada gli avvisi agli ID numerici o alfanumerici dei cercapersone configurati nel numero di telefono di notifica di ciascun operatore reperibile.

## SIP Voice Gateway offline

Il contenitore autonomo **SIP Voice Gateway** (`rust/crates/ou-sip-gateway`) trasforma qualsiasi PBX SIP on-premises (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) in un provider vocale OneUptime completamente interattivo senza chiamate TTS cloud né CPaaS:

- **Segnalazione:** SIP RFC 3261 su UDP, TCP o TLS con autenticazione Digest MD5 RFC 2617 e SHA-256 RFC 7616.
- **Media:** streaming RTP RFC 3550 a 8 kHz G.711 PCMU (`PT 0`) e PCMA (`PT 8`). Il gateway parla solo G.711, quindi il PBX deve offrire uno dei due formati. Rifiuta una chiamata che non ha nessuno dei due, e il suo log indica i formati offerti.
- **Durata dello squillo:** il telefono della persona avvisata squilla per 30 secondi. Se nessuno risponde in questo tempo, il gateway interrompe lo squillo e comunica a OneUptime che nessuno ha risposto.
- **DTMF interattivo:** acquisisce sia pacchetti `telephone-event` RFC 4733 sia toni audio in banda tramite algoritmo di Goertzel con interruzione immediata della riproduzione (`1` Riconosci, `2` Escala, `3` Risolvi). La telefonata dice che cosa ha fatto il tasto, per esempio che l'incidente è stato riconosciuto o che non potete risolverlo, e poi termina. Se un tasto non fa nulla, lo dice e chiede di nuovo, al massimo due volte. Se nessuno preme un tasto, ripete tutto una seconda volta.
- **Sintesi vocale offline:** utilizza modelli vocali neurali Piper ONNX locali montati in `/voices` per le lingue che parlano, ed eSpeak-NG integrato per tutte le altre. Quando nessuno dei due sa leggere la lingua di una persona, la chiamata parla inglese.
- **Autenticazione:** tutte le richieste `/call`, `/test`, i link di azione e i webhook di stato delle chiamate sono firmati con HMAC-SHA256 (`X-OneUptime-Signature`).

### Distribuire il SIP Voice Gateway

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
> Se il tuo PBX SIP viene eseguito all'esterno del cluster Kubernetes e richiede traffico media UDP RTP bidirezionale diretto senza NAT, imposta `sipVoiceGateway.rtp.hostNetwork: true` e assegna a `sipVoiceGateway.sip.localIp` l'IP del nodo raggiungibile dal PBX.

> [!NOTE]
> Ogni chiamata usa due porte dell'intervallo audio, quindi l'intervallo predefinito (da 10000 a 10200) basta per 101 chiamate contemporanee. Quando si chiamano più persone insieme, la chiamata successiva attende una porta per un minuto al massimo. Dopo usa qualsiasi altra porta libera, e un firewall che lascia passare solo l'intervallo può rendere muta la chiamata. Per ampliare l'intervallo, imposta `sipVoiceGateway.rtp.portMin` e `sipVoiceGateway.rtp.portMax`, oppure `SIP_RTP_PORT_MIN` e `SIP_RTP_PORT_MAX` in `config.env`.

> [!IMPORTANT]
> Solo il tuo PBX deve poter raggiungere le porte audio (da 10000 a 10200). Nel firewall aprile soltanto per il suo indirizzo, e per quelli dei tuoi telefoni se il PBX fa inviare loro l'audio direttamente (direct media). Il gateway accetta audio e tasti solo dall'indirizzo che il PBX indica per una chiamata. Dietro una traduzione degli indirizzi (NAT), impara l'indirizzo reale una sola volta, all'inizio della chiamata. Quando scarta altro, lo scrive nel suo log, una volta per chiamata. Se il tuo PBX può cifrare l'audio, imposta `SIP_SRTP_MODE=required` in `config.env`, oppure `sipVoiceGateway.sip.srtpMode: required`.

### Installare voci neurali Piper offline

L'immagine del container include sia il binario TTS neurale **Piper ONNX** (`piper`) sia **eSpeak-NG** senza alcun download a runtime, così le chiamate vocali funzionano subito offline. Per passare da eSpeak-NG a voci neurali multilingue naturali (ad esempio francese `fr_FR`, tedesco `de_DE` o inglese `en_US`), inserisci in `/voices` le coppie di file `.onnx` e `.onnx.json`:

1. Scarica le coppie di pacchetti vocali su un host di staging connesso a Internet (ogni modello `.onnx` richiede il file sidecar `.onnx.json` corrispondente):

```bash title="Preparare voci Piper multilingue"
mkdir -p ./piper-voices
# French (fr_FR), German (de_DE), and English (en_US) medium neural voices
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx.json
```

2. Trasferisci `./piper-voices` nella rete air-gapped e carica i file in un PersistentVolumeClaim Kubernetes indicato da `sipVoiceGateway.tts.voicesPvcName` (oppure copiali nel volume `sip-voice-gateway-voices` di Docker Compose; i pacchetti piccoli possono anche essere montati tramite una ConfigMap):

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. Verifica che `GET /voices` sul container del gateway restituisca `"activeEngine": "piper"`, `"piperBinaryAvailable": true`, i modelli caricati in `piperVoices` e una lista `orphanedPiperVoices` vuota senza `warning`. OneUptime indirizza automaticamente la lingua di ogni chiamata (come `fr-FR`, `de-DE` o `en-US`) al file vocale corrispondente.

### Lingue di una chiamata

OneUptime dice al gateway che cosa pronunciare nella lingua della persona chiamata, e anche in inglese. Il gateway non fa mai leggere una lingua dalla voce di un'altra. Queste sono le lingue di OneUptime che ciascun motore parla:

- **Piper** parla una lingua quando ha installato una voce per essa. Ci sono voci per Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`).
- **eSpeak-NG** non ha bisogno di file vocali. Parla tutte le lingue di OneUptime tranne 日本語, di cui non legge i kanji.
- Per **日本語** la chiamata parla inglese. Esistono voci giapponesi per Piper, ma richiedono un Piper più recente di quello nell'immagine.

Quando nessuno dei due motori può parlare, per esempio perché un file vocale è danneggiato o il disco è pieno, il gateway non chiama. Il log dell'avviso dice perché, e la policy di reperibilità prosegue. `GET /voices` indica il motivo in `warning`, e `GET /healthz` in `ttsWarning`, finché la voce non funziona di nuovo.

### Registrazione trunk SIP REGISTER

Per impostazione predefinita (`SIP_REGISTER_ENABLED=false`), il SIP Voice Gateway opera come trunk IP statico. Per centralini come **Wazo Platform**, **Asterisk / FreePBX**, **3CX**, **Cisco CUCM** o **FreeSWITCH** che richiedono un binding RFC 3261 `REGISTER` attivo (o instradano i DID in ingresso verso un account SIP registrato dietro NAT), abilita la registrazione del trunk:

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

Per Docker Compose, imposta `SIP_REGISTER_ENABLED=true`, `SIP_REGISTER_EXPIRES=300` e opzionalmente `SIP_AUTH_USERNAME` e `SIP_PUBLIC_HOST` in `config.env`. Lo stato di registrazione in tempo reale (`disabled`, `registering`, `registered`, `failed`), la scadenza e lo stato degradato sono esposti su `GET /healthz` e `POST /test`, e il gateway invia una deregistrazione pulita con `Expires: 0` allo spegnimento.

### Quando OneUptime non risponde al gateway

Mentre OneUptime si riavvia, per esempio durante un aggiornamento, il gateway glielo richiede per mezzo minuto. Chi chiama sente che deve restare in linea, e viene messo in comunicazione non appena OneUptime risponde.

Se non risponde in quel tempo, chi chiama sente che la chiamata non può essere inoltrata e che deve riprovare più tardi. Il gateway segnala la chiamata non appena OneUptime risponde di nuovo, per un giorno al massimo, e i proprietari della policy vengono avvisati della chiamata persa. Un gateway che viene riavviato a sua volta prima di allora perde la segnalazione: in quel caso solo il suo log nomina la chiamata.

Un gateway che viene fermato non accetta nuove chiamate e lascia proseguire quelle in corso fino a un minuto. Docker Compose e il chart Helm gli danno 90 secondi. In Kubernetes, `sipVoiceGateway.terminationGracePeriodSeconds` cambia quel tempo.

### Media vocali crittografati (SDES-SRTP)

Insieme a SIP su TLS (`transport: tls`), il SIP Voice Gateway supporta **RFC 3711 / RFC 4568 SDES-SRTP** (`AES_CM_128_HMAC_SHA1_80` e `AES_CM_128_HMAC_SHA1_32`) per crittografare end-to-end l'audio G.711 e le cifre DTMF RFC 4733 sia nelle chiamate in uscita sia nei bridge B2BUA in ingresso:

- `off` (predefinito): `RTP/AVP` in chiaro per la massima retrocompatibilità.
- `optional`: offre SDES-SRTP in modo opportunistico e ripiega su `RTP/AVP` se il peer non supporta SRTP.
- `required`: offre solo `RTP/SAVP` e rifiuta i peer non crittografati con `488 Not Acceptable Here`.

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

Per Docker Compose, imposta `SIP_SRTP_MODE=required` (oppure `optional`) in `config.env`. Le chiavi master inline `a=crypto` vengono automaticamente oscurate nei log e nei messaggi di errore.

## Autenticazione con OAuth2 e scambio di token (Modello HTTP)

Quando un gateway interno per SMS o voce non consente chiavi API statiche di lunga durata (per esempio un gateway dietro **Keycloak**, **Authentik** o **Wazo `wazo-auth`**), espandi la sezione **Avanzato** del provider **Modello HTTP** e imposta **Autenticazione tramite token** (`tokenAuthMode`) su uno di questi valori:

- **Credenziali client OAuth 2.0** (`oauth2-client-credentials`): scambia `oauth2ClientId` e l'`oauth2ClientSecret` cifrato (con `oauth2Scope` facoltativo) con un token presso `tokenUrl`, tramite `application/x-www-form-urlencoded` o `application/json`.
- **Endpoint di accesso personalizzato** (`custom-login`): invia a `tokenUrl` un contenuto a tua scelta in JSON o come modulo (`tokenBodyTemplate`), o credenziali HTTP Basic, ed estrae il token di sessione da qualsiasi percorso JSON annidato (`tokenResponseJsonPath`, ad es. `data.token`).

I token vengono tenuti in cache per ogni configurazione del provider e rinnovati 30 secondi prima della scadenza. Quando arrivano molti avvisi insieme, condividono un'unica richiesta di token, e se l'endpoint degli SMS o delle chiamate risponde con HTTP `401`, il token in cache viene scartato automaticamente e si riprova una volta. Tutte le richieste di token rispettano `customCaPem` e l'`ssl.trustedCaBundle` del cluster, e sia i segreti client sia i token emessi vengono rimossi dai log e dai messaggi di errore.

```json title="Esempio di Keycloak OAuth 2.0 client_credentials (providerConfig)"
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

```json title="Esempio di Wazo wazo-auth custom-login (providerConfig)"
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

## Passaggi successivi

:::cards
- [Provider SMS e chiamate](/docs/self-hosted/sms-and-call-providers): Confrontare tutti i 13 provider cloud e self-hosted e l'instradamento combinato.
- [Installazione air-gapped](/docs/installation/air-gapped): Creare bundle e mirror delle immagini dei contenitori OneUptime in un ambiente offline.
- [Accesso alla rete privata](/docs/self-hosted/private-network-access): Configurare liste consentite e CA personalizzate per endpoint interni.
- [Gateway per SMS e chiamate](/docs/self-hosted/sms-and-call-gateway): Creare un adattatore webhook JSON personalizzato quando necessario.
:::
