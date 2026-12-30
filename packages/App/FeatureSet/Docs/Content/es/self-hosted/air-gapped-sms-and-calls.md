# SMS y llamadas en entornos aislados

Ejecuta alertas de guardia por SMS, buscapersonas y llamadas de voz interactivas dentro de redes privadas aisladas, clasificadas o restringidas sin ninguna conectividad saliente a Internet. OneUptime incluye protocolos nativos para módems celulares locales, SMSC de telecomunicaciones, buscapersonas hospitalarios y centralitas PBX SIP locales.

:::cards
- [Arquitectura](#arquitectura): Cómo llegan los SMS y las llamadas sin conexión al personal de guardia sin API en la nube.
- [Pasarelas SMS de hardware](#pasarelas-sms-de-hardware): Enviar SMS y llamadas mediante SMSEagle o routers celulares Teltonika RUTOS.
- [SMPP v3.4 nativo](#smpp-v34-nativo): Conectar directamente con un SMSC interno o de operador mediante TCP o TLS.
- [Buscapersonas SNPP nativos](#buscapersonas-snpp-nativos): Avisar al personal de guardia mediante terminales locales de radiobúsqueda RFC 1861.
- [SIP Voice Gateway sin conexión](#sip-voice-gateway-sin-conexión): Realizar llamadas DTMF interactivas mediante Wazo Platform, Asterisk, FreePBX, Cisco CUCM o Avaya.
:::

## Arquitectura

En una red aislada, OneUptime combina un transporte local de SMS o buscapersonas con el contenedor independiente **SIP Voice Gateway** (`oneuptime/sip-voice-gateway`). Cada salto de red permanece dentro de tu LAN privada o VPC, y toda la síntesis de voz se ejecuta localmente con Piper ONNX o eSpeak-NG.

```mermaid title="Alertas por SMS y voz en entornos aislados"
flowchart TB
    App["Aplicación OneUptime"]
    Smpp["SMSC SMPP o<br/>módem SMSEagle"]
    SipGw["SIP Voice Gateway<br/>Piper TTS sin conexión"]
    Pbx["PBX SIP local<br/>Asterisk o CUCM"]
    Phone["Teléfono de guardia<br/>SMS y voz"]
    App -->|"SMPP o HTTP"| Smpp
    App -->|"HTTP firmado"| SipGw
    SipGw -->|"SIP y G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## Pasarelas SMS de hardware

Usa el proveedor **Plantilla HTTP** para comunicarte directamente con pasarelas celulares de hardware locales mediante HTTP o HTTPS con CA privada:

- **SMSEagle** (equipos NXS, MHD y LXS): selecciona el ajuste preestablecido `SMSEagle`, introduce la URL del equipo (por ejemplo `https://10.0.0.25`) e indica tu token de acceso a la API. Admite tanto SMS (`api/v2/messages/sms`) como llamadas de voz TTS o de timbre (`api/v2/calls/tts`).
- **Teltonika RUTOS** (routers celulares RUT241, RUT956, RUTX11): selecciona el ajuste preestablecido `Teltonika`, introduce la dirección del router y proporciona sus credenciales.
- **Equipos HTTP / REST personalizados**: define tu propia URL, encabezados, método y plantillas de cuerpo JSON o de formulario con las variables `{{to}}`, `{{message}}`, `{{from}}`, `{{acknowledgeUrl}}`, `{{escalateUrl}}` y `{{resolveUrl}}`.

Para certificados internos autofirmados, pega el certificado de tu CA interna en **Certificado CA personalizado** (`customCaPem`). Todas las solicitudes permanecen en tu red privada mediante el cliente HTTP privado con fijación de DNS de OneUptime.

## SMPP v3.4 nativo

Conéctate directamente a un SMSC empresarial interno, un núcleo privado LTE/5G o un enlace MPLS de operador usando el cliente transceptor SMPP v3.4 de OneUptime:

- Admite TCP y TLS, con verificación PEM de CA interna personalizada. Sin `port`, OneUptime se conecta a `2775`, también con TLS: indica `port` cuando tu SMSC reciba TLS en otro, como `2776`.
- Negocia automáticamente la codificación GSM-7 y Unicode UCS-2 y divide las alertas largas en segmentos concatenados UDH multiparte.
- Mantiene enlaces persistentes en grupo con latidos `enquire_link` y analiza en tiempo real los acuses de entrega `deliver_sm` (DLR) para actualizar `SmsLog` y las cronologías de guardia.

Configúralo en **Admin Dashboard > Ajustes > Llamadas y SMS** seleccionando **SMPP** e indicando `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber` y, opcionalmente, `customCaPem`.

## Buscapersonas SNPP nativos

En hospitales, plantas de fabricación y empresas de suministros que operan terminales locales de radiobúsqueda (Spok, Amcom, PageGate), selecciona **SNPP (Buscapersonas)** en la tarjeta **Proveedor de SMS**:

- Implementa RFC 1861 niveles 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT`, además de la autenticación opcional `LOGI` y la prioridad `LEVE`) sobre TCP (puerto `444`) o TLS.
- Dirige los avisos a los identificadores de buscapersonas numéricos o alfanuméricos configurados en el número de teléfono de notificación de cada miembro de guardia.

## SIP Voice Gateway sin conexión

El contenedor independiente **SIP Voice Gateway** (`rust/crates/ou-sip-gateway`) convierte cualquier PBX SIP local (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) en un proveedor de voz de OneUptime totalmente interactivo sin llamadas a TTS en la nube ni CPaaS:

- **Señalización:** SIP RFC 3261 sobre UDP, TCP o TLS con autenticación Digest MD5 RFC 2617 y SHA-256 RFC 7616.
- **Medios:** transmisión RTP RFC 3550 a 8 kHz G.711 PCMU (`PT 0`) y PCMA (`PT 8`). La pasarela solo habla G.711, así que su PBX debe ofrecer uno de los dos formatos. Rechaza una llamada que no tenga ninguno, y su registro indica los formatos ofrecidos.
- **Tiempo de timbre:** el teléfono de la persona a la que se avisa suena durante 30 segundos. Si nadie contesta en ese tiempo, la pasarela deja de llamar e informa a OneUptime de que nadie contestó.
- **DTMF interactivo:** captura tanto paquetes `telephone-event` RFC 4733 como tonos de audio en banda mediante Goertzel con interrupción inmediata de la reproducción (`1` Reconocer, `2` Escalar, `3` Resolver). La llamada dice qué ha hecho la tecla, por ejemplo que el incidente está reconocido o que no tienes permiso para resolverlo, y termina. Si una tecla no hace nada, lo dice y vuelve a preguntar, como mucho dos veces. Si nadie pulsa una tecla, lo dice todo una segunda vez.
- **Síntesis de voz sin conexión:** utiliza modelos de voz neuronales Piper ONNX locales montados en `/voices` para los idiomas que hablan, y el eSpeak-NG integrado para todos los demás. Cuando ninguno puede leer el idioma de una persona, la llamada habla en inglés.
- **Autenticación:** todas las solicitudes a `/call`, `/test`, los enlaces de acción y los webhooks de estado de llamada se firman con HMAC-SHA256 (`X-OneUptime-Signature`).

### Desplegar el SIP Voice Gateway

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
> Si tu PBX SIP se ejecuta fuera del clúster de Kubernetes y requiere medios UDP RTP bidireccionales directos sin NAT, configura `sipVoiceGateway.rtp.hostNetwork: true` y establece `sipVoiceGateway.sip.localIp` con la IP del nodo accesible desde la PBX.

> [!NOTE]
> Cada llamada usa dos puertos del rango de audio, así que el rango predeterminado (de 10000 a 10200) alcanza para 101 llamadas a la vez. Cuando se llama a más personas al mismo tiempo, la siguiente llamada espera un puerto hasta un minuto. Después usa cualquier otro puerto libre, y un cortafuegos que solo deja pasar el rango puede dejar la llamada sin sonido. Para ampliar el rango, configura `sipVoiceGateway.rtp.portMin` y `sipVoiceGateway.rtp.portMax`, o `SIP_RTP_PORT_MIN` y `SIP_RTP_PORT_MAX` en `config.env`.

> [!IMPORTANT]
> Solo tu PBX necesita llegar a los puertos de audio (de 10000 a 10200). Haz que tu cortafuegos los deje pasar solo para su dirección, y para las de tus teléfonos si la PBX hace que envíen el sonido directamente (direct media). La pasarela acepta sonido y teclas solo desde la dirección que la PBX indica para una llamada. Detrás de una traducción de direcciones (NAT), aprende la dirección real una sola vez, al principio de la llamada. Cuando descarta otra cosa, lo dice en su registro, una vez por llamada. Si tu PBX puede cifrar el sonido, configura `SIP_SRTP_MODE=required` en `config.env`, o `sipVoiceGateway.sip.srtpMode: required`.

### Instalar voces neuronales Piper sin conexión

La imagen de contenedor incluye tanto el binario neuronal **Piper ONNX** (`piper`) como **eSpeak-NG** sin descargas en tiempo de ejecución, de modo que las llamadas de voz funcionan sin conexión desde el primer momento. Para cambiar de eSpeak-NG a voces neuronales multilingües naturales (por ejemplo francés `fr_FR`, alemán `de_DE` o inglés `en_US`), coloque los archivos emparejados `.onnx` y `.onnx.json` en `/voices`:

1. Descargue los pares de paquetes de voz en un equipo de preparación con acceso a internet (cada modelo `.onnx` requiere su archivo complementario `.onnx.json`):

```bash title="Preparar voces multilingües de Piper"
mkdir -p ./piper-voices
# French (fr_FR), German (de_DE), and English (en_US) medium neural voices
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx.json
```

2. Transfiera `./piper-voices` a través del entorno aislado y cargue los archivos en un PersistentVolumeClaim de Kubernetes referenciado por `sipVoiceGateway.tts.voicesPvcName` (o cópielos en el volumen `sip-voice-gateway-voices` de Docker Compose; los paquetes pequeños también pueden montarse mediante un ConfigMap):

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. Verifique que `GET /voices` en el contenedor de la pasarela devuelve `"activeEngine": "piper"`, `"piperBinaryAvailable": true`, sus modelos cargados en `piperVoices` y una lista `orphanedPiperVoices` vacía sin `warning`. OneUptime enruta automáticamente el idioma de cada llamada (como `fr-FR`, `de-DE` o `en-US`) al archivo de voz correspondiente.

### Idiomas de una llamada

OneUptime le indica a la pasarela qué decir en el idioma de la persona a la que llama, y también en inglés. La pasarela nunca hace leer un idioma con la voz de otro. Estos son los idiomas de OneUptime que habla cada motor:

- **Piper** habla un idioma cuando usted ha instalado una voz para él. Hay voces para Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`).
- **eSpeak-NG** no necesita archivos de voz. Habla todos los idiomas de OneUptime salvo 日本語, cuyos kanji no lee.
- Para **日本語** la llamada habla en inglés. Hay voces japonesas para Piper, pero necesitan un Piper más nuevo que el de la imagen.

Cuando ninguno de los motores puede hablar, por ejemplo porque un archivo de voz está dañado o el disco está lleno, la pasarela no llama. El registro del aviso dice por qué, y la política de guardia continúa. `GET /voices` indica el motivo en `warning`, y `GET /healthz` en `ttsWarning`, hasta que la voz vuelva a funcionar.

### Registro de troncal SIP REGISTER

De forma predeterminada (`SIP_REGISTER_ENABLED=false`), el SIP Voice Gateway funciona como un troncal IP estático. Para centrales PBX como **Wazo Platform**, **Asterisk / FreePBX**, **3CX**, **Cisco CUCM** o **FreeSWITCH** que requieren un enlace RFC 3261 `REGISTER` activo (o enrutan DID entrantes a una cuenta SIP registrada detrás de NAT), habilite el registro de troncal:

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

Para Docker Compose, configure `SIP_REGISTER_ENABLED=true`, `SIP_REGISTER_EXPIRES=300` y opcionalmente `SIP_AUTH_USERNAME` y `SIP_PUBLIC_HOST` en `config.env`. El estado de registro en vivo (`disabled`, `registering`, `registered`, `failed`), la marca de expiración y el estado degradado se muestran en `GET /healthz` y `POST /test`, y la pasarela envía una baja ordenada con `Expires: 0` al apagarse.

### Cuando OneUptime no responde al gateway

Mientras OneUptime se reinicia, por ejemplo durante una actualización, el gateway le vuelve a preguntar durante medio minuto. Quien llama oye que debe permanecer en línea, y se le pone en comunicación en cuanto OneUptime responde.

Si no responde en ese tiempo, quien llama oye que no se puede pasar la llamada y que debe volver a intentarlo más tarde. El gateway informa de la llamada en cuanto OneUptime vuelve a responder, durante un día como máximo, y se avisa a los propietarios de la política de la llamada perdida. Un gateway que se reinicia él mismo antes de eso pierde el informe: entonces solo su registro nombra la llamada.

Un gateway que se detiene no acepta llamadas nuevas y deja que las que están en curso sigan hasta un minuto. Docker Compose y el chart de Helm le dan 90 segundos. En Kubernetes, `sipVoiceGateway.terminationGracePeriodSeconds` cambia ese tiempo.

### Medios de voz cifrados (SDES-SRTP)

Junto con SIP sobre TLS (`transport: tls`), el SIP Voice Gateway admite **RFC 3711 / RFC 4568 SDES-SRTP** (`AES_CM_128_HMAC_SHA1_80` y `AES_CM_128_HMAC_SHA1_32`) para cifrar audio de voz G.711 y dígitos DTMF RFC 4733 de extremo a extremo tanto en llamadas salientes como en puentes B2BUA entrantes:

- `off` (predeterminado): `RTP/AVP` sin cifrar para máxima compatibilidad retroactiva.
- `optional`: ofrece SDES-SRTP de forma oportunista y recurre a `RTP/AVP` si el par remoto no admite SRTP.
- `required`: ofrece solo `RTP/SAVP` y rechaza pares sin cifrar con `488 Not Acceptable Here`.

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

Para Docker Compose, configure `SIP_SRTP_MODE=required` (u `optional`) en `config.env`. Las claves maestras en línea `a=crypto` se ocultan automáticamente de los registros y mensajes de error.

## Autenticación con OAuth2 e intercambio de tokens (Plantilla HTTP)

Cuando una pasarela interna de SMS o de voz no permite claves de API estáticas de larga duración (por ejemplo, una pasarela protegida por **Keycloak**, **Authentik** o **Wazo `wazo-auth`**), despliega la sección **Avanzado** del proveedor **Plantilla HTTP** y pon **Autenticación con token** (`tokenAuthMode`) en una de estas opciones:

- **Credenciales de cliente OAuth 2.0** (`oauth2-client-credentials`): intercambia `oauth2ClientId` y el `oauth2ClientSecret` cifrado (con `oauth2Scope` opcional) por un token en `tokenUrl` mediante `application/x-www-form-urlencoded` o `application/json`.
- **Endpoint de inicio de sesión personalizado** (`custom-login`): envía a `tokenUrl` un contenido propio en JSON o de formulario (`tokenBodyTemplate`), o credenciales HTTP Basic, y extrae el token de sesión de cualquier ruta JSON anidada (`tokenResponseJsonPath`, p. ej. `data.token`).

Los tokens se guardan en caché por cada configuración de proveedor y se renuevan 30 segundos antes de caducar. Cuando llegan muchas alertas a la vez, comparten una sola solicitud de token, y un HTTP `401` del endpoint de SMS o de llamadas descarta automáticamente el token guardado y se reintenta una vez. Todas las solicitudes de token respetan `customCaPem` y el `ssl.trustedCaBundle` del clúster, y tanto los secretos de cliente como los tokens emitidos se eliminan de los registros y de los mensajes de error.

```json title="Ejemplo de Keycloak OAuth 2.0 client_credentials (providerConfig)"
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

```json title="Ejemplo de Wazo wazo-auth custom-login (providerConfig)"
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

## Próximos pasos

:::cards
- [Proveedores de SMS y llamadas](/docs/self-hosted/sms-and-call-providers): Comparar los 13 proveedores en la nube y autoalojados y el enrutamiento combinado.
- [Instalación aislada (air-gapped)](/docs/installation/air-gapped): Empaquetar y replicar las imágenes de contenedor de OneUptime en un entorno sin conexión.
- [Acceso a red privada](/docs/self-hosted/private-network-access): Configurar listas de permitidos y CA personalizadas para endpoints internos.
- [Pasarela de SMS y llamadas](/docs/self-hosted/sms-and-call-gateway): Crear un adaptador webhook JSON personalizado cuando sea necesario.
:::
