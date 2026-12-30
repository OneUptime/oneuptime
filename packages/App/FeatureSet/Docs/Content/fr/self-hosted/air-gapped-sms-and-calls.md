# SMS et appels en réseau isolé

Exécutez les alertes d'astreinte par SMS, bipeur et appels vocaux interactifs au sein de réseaux privés isolés (air-gapped), classifiés ou restreints, sans aucune connectivité Internet sortante. OneUptime inclut des protocoles natifs pour les modems cellulaires sur site, les SMSC télécoms, les bipeurs hospitaliers et les PBX SIP locaux.

:::cards
- [Architecture](#architecture): Comment les SMS et la voix hors ligne joignent les intervenants d'astreinte sans API cloud.
- [Passerelles SMS matérielles](#passerelles-sms-matérielles): Envoyer des SMS et des appels via SMSEagle ou les routeurs cellulaires Teltonika RUTOS.
- [SMPP v3.4 natif](#smpp-v34-natif): Se connecter directement à un SMSC interne ou d'opérateur via TCP ou TLS.
- [Bipeurs SNPP natifs](#bipeurs-snpp-natifs): Alerter les intervenants via des terminaux de radiomessagerie sur site conformes à la RFC 1861.
- [SIP Voice Gateway hors ligne](#sip-voice-gateway-hors-ligne): Passer des appels DTMF interactifs via Wazo Platform, Asterisk, FreePBX, Cisco CUCM ou Avaya.
:::

## Architecture

Dans un réseau isolé, OneUptime associe un transport SMS ou bipeur hors ligne au conteneur autonome **SIP Voice Gateway** (`oneuptime/sip-voice-gateway`). Chaque saut réseau reste à l'intérieur de votre LAN privé ou de votre VPC, et toute la synthèse vocale s'exécute localement avec Piper ONNX ou eSpeak-NG.

```mermaid title="Alertes SMS et vocales en réseau isolé"
flowchart TB
    App["Application OneUptime"]
    Smpp["SMSC SMPP ou<br/>modem SMSEagle"]
    SipGw["SIP Voice Gateway<br/>Piper TTS hors ligne"]
    Pbx["PBX SIP sur site<br/>Asterisk ou CUCM"]
    Phone["Téléphone d'astreinte<br/>SMS et voix"]
    App -->|"SMPP ou HTTP"| Smpp
    App -->|"HTTP signé"| SipGw
    SipGw -->|"SIP et G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## Passerelles SMS matérielles

Utilisez le fournisseur **Modèle HTTP** pour communiquer directement avec des passerelles cellulaires matérielles sur site en HTTP ou en HTTPS avec autorité de certification privée :

- **SMSEagle** (boîtiers NXS, MHD et LXS) : sélectionnez le préréglage `SMSEagle`, saisissez l'URL du boîtier (par exemple `https://10.0.0.25`) et indiquez votre jeton d'accès API. Prend en charge aussi bien les SMS (`api/v2/messages/sms`) que les appels vocaux TTS/sonnerie (`api/v2/calls/tts`).
- **Teltonika RUTOS** (routeurs cellulaires RUT241, RUT956, RUTX11) : sélectionnez le préréglage `Teltonika`, saisissez l'adresse du routeur et renseignez ses identifiants.
- **Équipements HTTP / REST personnalisés** : définissez vos propres modèles d'URL, d'en-têtes, de méthode et de corps JSON ou formulaire avec les variables `{{to}}`, `{{message}}`, `{{from}}`, `{{acknowledgeUrl}}`, `{{escalateUrl}}` et `{{resolveUrl}}`.

Pour les certificats internes auto-signés, collez votre certificat d'autorité interne dans **Certificat CA personnalisé** (`customCaPem`). Toutes les requêtes restent sur votre réseau privé grâce au client HTTP privé à résolution DNS épinglée de OneUptime.

## SMPP v3.4 natif

Connectez-vous directement à un SMSC d'entreprise interne, un cœur de réseau privé LTE/5G ou une liaison MPLS d'opérateur grâce au client transceiver SMPP v3.4 de OneUptime :

- Prend en charge TCP et TLS, avec vérification par certificat CA interne au format PEM. Sans `port`, OneUptime se connecte à `2775`, y compris en TLS : indiquez `port` quand votre SMSC reçoit TLS sur un autre, comme `2776`.
- Négocie automatiquement l'encodage GSM-7 et Unicode UCS-2, et découpe les alertes longues en segments concaténés UDH multi-parties.
- Maintient des liaisons persistantes en pool avec des signaux de maintien `enquire_link` et analyse en temps réel les accusés de réception `deliver_sm` (DLR) pour mettre à jour `SmsLog` et les chronologies d'astreinte.

Configurez-le dans **Admin Dashboard > Paramètres > Appel et SMS** en sélectionnant **SMPP** et en fournissant `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber` ainsi que, de façon facultative, `customCaPem`.

## Bipeurs SNPP natifs

Pour les hôpitaux, sites industriels et installations de services publics exploitant des terminaux de radiomessagerie sur site (Spok, Amcom, PageGate), sélectionnez **SNPP (Bipeur)** dans la carte **Fournisseur de SMS** :

- Implémente la RFC 1861 niveaux 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT`, ainsi que l'authentification optionnelle `LOGI` et la priorité `LEVE`) sur TCP (port `444`) ou TLS.
- Achemine les messages vers les identifiants de bipeur numériques ou alphanumériques configurés dans le numéro de téléphone de notification de chaque intervenant.

## SIP Voice Gateway hors ligne

Le conteneur autonome **SIP Voice Gateway** (`rust/crates/ou-sip-gateway`) transforme n'importe quel PBX SIP sur site (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) en un fournisseur vocal OneUptime entièrement interactif, sans aucun appel TTS cloud ni CPaaS :

- **Signalisation :** SIP RFC 3261 sur UDP, TCP ou TLS avec authentification Digest MD5 RFC 2617 et SHA-256 RFC 7616.
- **Média :** flux RTP RFC 3550 8 kHz G.711 PCMU (`PT 0`) et PCMA (`PT 8`). La passerelle ne parle que G.711 : votre PBX doit donc proposer l'un des deux formats. Elle refuse un appel qui n'en a aucun, et son journal indique les formats proposés.
- **Durée de sonnerie :** le téléphone de la personne alertée sonne pendant 30 secondes. Si personne ne décroche pendant ce temps, la passerelle arrête la sonnerie et signale à OneUptime que personne n'a répondu.
- **DTMF interactif :** capture à la fois les paquets `telephone-event` RFC 4733 et les tonalités audio intrabande via l'algorithme de Goertzel avec interruption immédiate de la lecture (`1` Prendre en compte, `2` Escalader, `3` Résoudre). L'appel dit ce que la touche a fait, par exemple que l'incident est pris en compte ou que vous n'êtes pas autorisé à le résoudre, puis se termine. Si une touche ne fait rien, il le dit et repose la question, deux fois au plus. Si personne n'appuie sur une touche, il redit tout une seconde fois.
- **Synthèse vocale hors ligne :** utilise les modèles de voix neuronales Piper ONNX locaux montés dans `/voices` pour les langues qu'ils parlent, et eSpeak-NG, intégré, pour toutes les autres. Quand aucun des deux ne sait lire la langue d'une personne, l'appel parle anglais.
- **Authentification :** toutes les requêtes `/call`, `/test`, liens d'action et webhooks de statut d'appel sont signées par HMAC-SHA256 (`X-OneUptime-Signature`).

### Déployer le SIP Voice Gateway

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
> Si votre PBX SIP s'exécute en dehors du cluster Kubernetes et nécessite un flux média UDP RTP bidirectionnel direct sans NAT, définissez `sipVoiceGateway.rtp.hostNetwork: true` et indiquez dans `sipVoiceGateway.sip.localIp` l'adresse IP du nœud joignable par le PBX.

> [!NOTE]
> Chaque appel utilise deux ports de la plage audio : la plage par défaut (10000 à 10200) suffit donc pour 101 appels simultanés. Quand davantage de personnes sont appelées en même temps, l'appel suivant attend un port pendant une minute au plus. Ensuite, il utilise n'importe quel autre port libre, et un pare-feu qui ne laisse passer que la plage peut rendre l'appel muet. Pour élargir la plage, définissez `sipVoiceGateway.rtp.portMin` et `sipVoiceGateway.rtp.portMax`, ou `SIP_RTP_PORT_MIN` et `SIP_RTP_PORT_MAX` dans `config.env`.

> [!IMPORTANT]
> Seul votre PBX doit pouvoir joindre les ports audio (10000 à 10200). Dans votre pare-feu, ne les ouvrez que pour son adresse, et pour celles de vos téléphones si le PBX leur fait envoyer le son directement (direct media). La passerelle n'accepte le son et les touches que depuis l'adresse que le PBX indique pour un appel. Derrière une traduction d'adresses (NAT), elle apprend l'adresse réelle une seule fois, au début de l'appel. Quand elle rejette autre chose, son journal le dit, une fois par appel. Si votre PBX sait chiffrer le son, définissez `SIP_SRTP_MODE=required` dans `config.env`, ou `sipVoiceGateway.sip.srtpMode: required`.

### Installer des voix neuronales Piper hors ligne

L'image de conteneur embarque à la fois le binaire de synthèse vocale neuronale **Piper ONNX** (`piper`) et **eSpeak-NG** sans aucun téléchargement à l'exécution, de sorte que les appels vocaux fonctionnent immédiatement hors ligne. Pour passer d'eSpeak-NG à des voix neuronales multilingues naturelles (par exemple français `fr_FR`, allemand `de_DE` ou anglais `en_US`), déposez des paires de fichiers `.onnx` et `.onnx.json` dans `/voices` :

1. Téléchargez les paires de packs vocaux sur un poste de préparation connecté à Internet (chaque modèle `.onnx` nécessite son fichier compagnon `.onnx.json`) :

```bash title="Préparer des voix Piper multilingues"
mkdir -p ./piper-voices
# French (fr_FR), German (de_DE), and English (en_US) medium neural voices
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx.json
```

2. Transférez `./piper-voices` dans le réseau isolé et alimentez un PersistentVolumeClaim Kubernetes référencé par `sipVoiceGateway.tts.voicesPvcName` (ou copiez les fichiers dans le volume Docker Compose `sip-voice-gateway-voices` ; les petits packs vocaux peuvent aussi être montés via un ConfigMap) :

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. Vérifiez que `GET /voices` sur le conteneur de la passerelle renvoie `"activeEngine": "piper"`, `"piperBinaryAvailable": true`, vos modèles dans `piperVoices` et une liste `orphanedPiperVoices` vide sans `warning`. OneUptime associe automatiquement la langue de chaque appel (comme `fr-FR`, `de-DE` ou `en-US`) au fichier vocal correspondant.

### Langues d'un appel

OneUptime indique à la passerelle ce qu'elle doit dire dans la langue de la personne appelée, et aussi en anglais. La passerelle ne fait jamais lire une langue par la voix d'une autre. Voici les langues d'OneUptime que parle chaque moteur :

- **Piper** parle une langue dès que vous avez installé une voix pour elle. Il existe des voix pour Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`).
- **eSpeak-NG** n'a besoin d'aucun fichier de voix. Il parle toutes les langues d'OneUptime sauf 日本語, dont il ne lit pas les kanji.
- Pour **日本語**, l'appel parle anglais. Il existe des voix japonaises pour Piper, mais elles demandent un Piper plus récent que celui de l'image.

Quand aucun des deux moteurs ne peut parler, par exemple parce qu'un fichier de voix est endommagé ou que le disque est plein, la passerelle n'appelle pas. Le journal de l'alerte dit pourquoi, et la politique d'astreinte continue. `GET /voices` donne la raison dans `warning`, et `GET /healthz` dans `ttsWarning`, jusqu'à ce que la voix fonctionne à nouveau.

### Enregistrement de trunk SIP REGISTER

Par défaut (`SIP_REGISTER_ENABLED=false`), la passerelle vocale SIP fonctionne en mode trunk IP statique. Pour les autocommutateurs tels que **Wazo Platform**, **Asterisk / FreePBX**, **3CX**, **Cisco CUCM** ou **FreeSWITCH** qui exigent un enregistrement RFC 3261 `REGISTER` actif (ou routent les SDA entrants vers un compte SIP enregistré derrière un NAT), activez l'enregistrement du trunk :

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

Avec Docker Compose, définissez `SIP_REGISTER_ENABLED=true`, `SIP_REGISTER_EXPIRES=300` ainsi qu'en option `SIP_AUTH_USERNAME` et `SIP_PUBLIC_HOST` dans `config.env`. L'état d'enregistrement en direct (`disabled`, `registering`, `registered`, `failed`), l'expiration et l'état dégradé sont exposés sur `GET /healthz` et `POST /test`, et la passerelle envoie un désenregistrement propre `Expires: 0` à l'arrêt.

### Quand OneUptime ne répond pas à la passerelle

Pendant que OneUptime redémarre, par exemple lors d'une mise à niveau, la passerelle l'interroge de nouveau pendant une demi-minute. L'appelant entend qu'il doit rester en ligne, et il est mis en relation dès que OneUptime répond.

S'il ne répond pas dans ce délai, l'appelant entend que l'appel ne peut pas aboutir et qu'il doit réessayer plus tard. La passerelle signale l'appel dès que OneUptime répond de nouveau, pendant une journée au plus, et les propriétaires de la politique sont prévenus de l'appel manqué. Une passerelle elle-même redémarrée avant cela perd ce signalement : seul son journal nomme alors l'appel.

Une passerelle que l'on arrête ne prend plus de nouveaux appels et laisse ceux en cours se poursuivre pendant une minute au plus. Docker Compose et le chart Helm lui donnent 90 secondes. Dans Kubernetes, `sipVoiceGateway.terminationGracePeriodSeconds` change ce délai.

### Médias vocaux chiffrés (SDES-SRTP)

En complément de SIP sur TLS (`transport: tls`), la passerelle vocale SIP prend en charge **RFC 3711 / RFC 4568 SDES-SRTP** (`AES_CM_128_HMAC_SHA1_80` et `AES_CM_128_HMAC_SHA1_32`) pour chiffrer de bout en bout l'audio G.711 et les tonalités DTMF RFC 4733 sur les appels sortants comme sur les ponts B2BUA entrants :

- `off` (par défaut) : `RTP/AVP` en clair pour une rétrocompatibilité maximale.
- `optional` : propose SDES-SRTP de façon opportuniste et bascule sur `RTP/AVP` si le pair ne le prend pas en charge.
- `required` : propose uniquement `RTP/SAVP` et rejette les pairs non chiffrés avec `488 Not Acceptable Here`.

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

Avec Docker Compose, définissez `SIP_SRTP_MODE=required` (ou `optional`) dans `config.env`. Les clés maîtresses en ligne `a=crypto` sont automatiquement masquées des journaux et messages d'erreur.

## Authentification par OAuth2 et échange de jetons (Modèle HTTP)

Quand une passerelle interne de SMS ou de voix interdit les clés API statiques de longue durée (par exemple une passerelle placée derrière **Keycloak**, **Authentik** ou **Wazo `wazo-auth`**), dépliez la section **Avancé** du fournisseur **Modèle HTTP** et réglez **Authentification par jeton** (`tokenAuthMode`) sur l'une de ces valeurs :

- **Identifiants client OAuth 2.0** (`oauth2-client-credentials`) : échange `oauth2ClientId` et le `oauth2ClientSecret` chiffré (avec `oauth2Scope` en option) contre un jeton auprès de `tokenUrl`, en `application/x-www-form-urlencoded` ou `application/json`.
- **Point de terminaison de connexion personnalisé** (`custom-login`) : envoie à `tokenUrl` un contenu de votre choix en JSON ou en formulaire (`tokenBodyTemplate`), ou des identifiants HTTP Basic, et extrait le jeton de session de n'importe quel chemin JSON imbriqué (`tokenResponseJsonPath`, p. ex. `data.token`).

Les jetons sont gardés en cache pour chaque configuration de fournisseur et renouvelés 30 secondes avant leur expiration. Quand beaucoup d'alertes arrivent en même temps, elles partagent une seule demande de jeton, et si le point de terminaison des SMS ou des appels répond par un HTTP `401`, le jeton gardé est écarté automatiquement et une nouvelle tentative est faite, une seule fois. Toutes les demandes de jeton respectent `customCaPem` et le `ssl.trustedCaBundle` du cluster, et les secrets client comme les jetons émis sont retirés des journaux et des messages d'erreur.

```json title="Exemple de Keycloak OAuth 2.0 client_credentials (providerConfig)"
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

```json title="Exemple de Wazo wazo-auth custom-login (providerConfig)"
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

## Étapes suivantes

:::cards
- [Fournisseurs SMS et appels](/docs/self-hosted/sms-and-call-providers): Comparer les 13 fournisseurs cloud et auto-hébergés ainsi que le routage combiné.
- [Installation isolée (air-gapped)](/docs/installation/air-gapped): Empaqueter et répliquer les images de conteneurs OneUptime dans un environnement hors ligne.
- [Accès au réseau privé](/docs/self-hosted/private-network-access): Configurer les listes d'autorisation et les autorités de certification personnalisées pour les points de terminaison internes.
- [Passerelle SMS et appels](/docs/self-hosted/sms-and-call-gateway): Créer un adaptateur webhook JSON personnalisé si nécessaire.
:::
