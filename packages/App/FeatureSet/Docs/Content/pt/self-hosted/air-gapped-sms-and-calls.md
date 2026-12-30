# SMS e chamadas em rede isolada

Execute alertas de plantão por SMS, pager e chamadas de voz interativas em redes privadas isoladas, classificadas ou restritas, sem nenhuma conectividade de saída com a internet. O OneUptime inclui protocolos nativos para modems celulares locais, SMSCs de telecomunicações, pagers hospitalares e PBXs SIP locais.

:::cards
- [Arquitetura](#arquitetura): Como o SMS e a voz offline chegam aos plantonistas sem APIs em nuvem.
- [Gateways de SMS em hardware](#gateways-de-sms-em-hardware): Envie SMS e chamadas por meio de roteadores celulares SMSEagle ou Teltonika RUTOS.
- [SMPP v3.4 nativo](#smpp-v34-nativo): Conecte-se diretamente a um SMSC interno ou de operadora por TCP ou TLS.
- [Pagers SNPP nativos](#pagers-snpp-nativos): Acione plantonistas por terminais de paging locais RFC 1861.
- [SIP Voice Gateway offline](#sip-voice-gateway-offline): Realize chamadas DTMF interativas via Wazo Platform, Asterisk, FreePBX, Cisco CUCM ou Avaya.
:::

## Arquitetura

Em uma rede isolada, o OneUptime combina um transporte offline de SMS ou pager com o contêiner independente **SIP Voice Gateway** (`oneuptime/sip-voice-gateway`). Cada salto de rede permanece dentro da sua LAN ou VPC privada, e toda a síntese de voz é executada localmente com Piper ONNX ou eSpeak-NG.

```mermaid title="Alertas de SMS e voz em rede isolada"
flowchart TB
    App["App OneUptime"]
    Smpp["SMSC SMPP ou<br/>Modem SMSEagle"]
    SipGw["SIP Voice Gateway<br/>Piper TTS offline"]
    Pbx["PBX SIP local<br/>Asterisk ou CUCM"]
    Phone["Telefone de plantão<br/>SMS e voz"]
    App -->|"SMPP ou HTTP"| Smpp
    App -->|"HTTP assinado"| SipGw
    SipGw -->|"SIP e RTP G.711"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## Gateways de SMS em hardware

Use o provedor **Modelo HTTP** para se comunicar diretamente com gateways celulares de hardware locais via HTTP ou HTTPS com CA privada:

- **SMSEagle** (dispositivos NXS, MHD e LXS): Selecione a predefinição `SMSEagle`, informe a URL do dispositivo (como `https://10.0.0.25`) e insira o seu token de acesso à API. Suporta SMS (`api/v2/messages/sms`) e chamadas de voz com TTS/toque (`api/v2/calls/tts`).
- **Teltonika RUTOS** (roteadores celulares RUT241, RUT956 e RUTX11): Selecione a predefinição `Teltonika`, informe o endereço do roteador e forneça as credenciais dele.
- **Dispositivos HTTP / REST personalizados**: Defina sua própria URL, cabeçalhos, método e modelos de corpo em JSON ou formulário com as variáveis `{{to}}`, `{{message}}`, `{{from}}`, `{{acknowledgeUrl}}`, `{{escalateUrl}}` e `{{resolveUrl}}`.

Para certificados internos autoassinados, cole o certificado da sua CA interna em **Certificado CA personalizado** (`customCaPem`). Todas as solicitações permanecem na sua rede privada por meio do cliente HTTP privado com fixação de DNS do OneUptime.

## SMPP v3.4 nativo

Conecte-se diretamente a um SMSC corporativo interno, núcleo LTE/5G privado ou link MPLS de operadora usando o cliente transceptor SMPP v3.4 do OneUptime:

- Oferece suporte a TCP e TLS, com verificação de PEM de CA interna personalizada. Sem `port`, o OneUptime se conecta à `2775`, também com TLS: informe `port` quando o seu SMSC receber TLS em outra, como `2776`.
- Negocia automaticamente a codificação GSM-7 e Unicode UCS-2 e divide alertas longos em segmentos concatenados UDH de várias partes.
- Mantém conexões persistentes em pool com keep-alives `enquire_link` e interpreta recibos de entrega (DLRs) `deliver_sm` em tempo real para atualizar `SmsLog` e as linhas do tempo de plantão.

Configure em **Admin Dashboard > Configurações > Chamadas e SMS** selecionando **SMPP** e fornecendo `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber` e, opcionalmente, `customCaPem`.

## Pagers SNPP nativos

Para hospitais, chãos de fábrica e usinas de serviços públicos que operam terminais de paging locais (Spok, Amcom, PageGate), selecione **SNPP (Pager)** no cartão **Provedor de SMS**:

- Implementa RFC 1861 Nível 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT`, além de autenticação opcional `LOGI` e prioridade `LEVE`) sobre TCP (porta `444`) ou TLS.
- Direciona para IDs de pager numéricos ou alfanuméricos configurados no número de telefone de notificação de cada plantonista.

## SIP Voice Gateway offline

O **SIP Voice Gateway** independente (`rust/crates/ou-sip-gateway`) transforma qualquer PBX SIP local (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) em um provedor de voz totalmente interativo do OneUptime, sem nenhuma chamada de TTS em nuvem ou CPaaS:

- **Sinalização:** SIP RFC 3261 sobre UDP, TCP ou TLS com autenticação Digest MD5 RFC 2617 e SHA-256 RFC 7616.
- **Mídia:** Streaming RTP RFC 3550 de 8 kHz G.711 PCMU (`PT 0`) e PCMA (`PT 8`). O gateway fala apenas G.711, portanto o seu PBX precisa oferecer um dos dois formatos. Ele recusa uma chamada que não tem nenhum deles, e o seu log informa os formatos oferecidos.
- **Tempo de toque:** O telefone da pessoa acionada toca por 30 segundos. Se ninguém atender nesse tempo, o gateway interrompe o toque e informa ao OneUptime que ninguém atendeu.
- **DTMF interativo:** Captura tanto pacotes `telephone-event` RFC 4733 quanto tons de áudio Goertzel em banda com interrupção imediata da reprodução (`1` Confirmar, `2` Escalonar, `3` Resolver). A chamada diz o que a tecla fez, por exemplo que o incidente está confirmado ou que você não pode resolvê-lo, e então termina. Se uma tecla não faz nada, ela diz isso e pergunta de novo, no máximo duas vezes. Se ninguém pressiona uma tecla, ela diz tudo uma segunda vez.
- **Síntese de voz offline:** Usa modelos de voz neurais Piper ONNX locais montados em `/voices` para os idiomas que eles falam, e o eSpeak-NG integrado para todos os outros. Quando nenhum dos dois consegue ler o idioma de uma pessoa, a chamada fala em inglês.
- **Autenticação:** Todas as solicitações para `/call`, `/test`, links de ação e webhooks de status de chamada são assinadas com HMAC-SHA256 (`X-OneUptime-Signature`).

### Implantar o SIP Voice Gateway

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
> Se o seu PBX SIP for executado fora do cluster Kubernetes e exigir mídia RTP UDP bidirecional direta sem NAT, defina `sipVoiceGateway.rtp.hostNetwork: true` e defina `sipVoiceGateway.sip.localIp` como o IP do nó acessível pelo PBX.

> [!NOTE]
> Cada chamada usa duas portas do intervalo de áudio, portanto o intervalo padrão (10000 a 10200) basta para 101 chamadas ao mesmo tempo. Quando mais pessoas são chamadas de uma vez, a próxima chamada espera até um minuto por uma porta. Depois disso, ela usa qualquer outra porta livre, e um firewall que só deixa passar o intervalo pode deixar a chamada sem som. Para ampliar o intervalo, defina `sipVoiceGateway.rtp.portMin` e `sipVoiceGateway.rtp.portMax`, ou `SIP_RTP_PORT_MIN` e `SIP_RTP_PORT_MAX` em `config.env`.

> [!IMPORTANT]
> Só o seu PBX precisa alcançar as portas de áudio (10000 a 10200). No firewall, libere-as apenas para o endereço dele, e para os dos seus telefones se o PBX fizer com que enviem o som diretamente (direct media). O gateway só aceita som e teclas do endereço que o PBX indica para uma chamada. Atrás de uma tradução de endereços (NAT), ele aprende o endereço real uma única vez, no início da chamada. Quando descarta qualquer outra coisa, registra isso no log, uma vez por chamada. Se o seu PBX puder criptografar o som, defina `SIP_SRTP_MODE=required` em `config.env`, ou `sipVoiceGateway.sip.srtpMode: required`.

### Instalar vozes neurais Piper offline

A imagem do contêiner traz tanto o binário neural **Piper ONNX** (`piper`) quanto o **eSpeak-NG** sem downloads em tempo de execução, garantindo que as chamadas de voz funcionem offline imediatamente. Para mudar do eSpeak-NG para vozes neurais multilíngues naturais (por exemplo francês `fr_FR`, alemão `de_DE` ou inglês `en_US`), coloque pares de arquivos `.onnx` e `.onnx.json` em `/voices`:

1. Baixe os pares de pacotes de voz em um host de preparação com acesso à internet (cada modelo `.onnx` exige o arquivo complementar `.onnx.json` correspondente):

```bash title="Preparar vozes multilíngues do Piper"
mkdir -p ./piper-voices
# French (fr_FR), German (de_DE), and English (en_US) medium neural voices
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx.json
```

2. Transfira `./piper-voices` para o ambiente isolado e preencha um PersistentVolumeClaim do Kubernetes referenciado por `sipVoiceGateway.tts.voicesPvcName` (ou copie os arquivos para o volume `sip-voice-gateway-voices` do Docker Compose; pacotes pequenos também podem ser montados via ConfigMap):

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. Verifique se `GET /voices` no contêiner do gateway retorna `"activeEngine": "piper"`, `"piperBinaryAvailable": true`, seus modelos em `piperVoices` e uma lista `orphanedPiperVoices` vazia sem `warning`. O OneUptime direciona automaticamente o idioma de cada chamada (como `fr-FR`, `de-DE` ou `en-US`) para o arquivo de voz correspondente.

### Idiomas de uma chamada

O OneUptime diz ao gateway o que falar no idioma da pessoa chamada, e também em inglês. O gateway nunca faz um idioma ser lido pela voz de outro. Estes são os idiomas do OneUptime que cada mecanismo fala:

- **Piper** fala um idioma assim que você instala uma voz para ele. Há vozes para Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`).
- **eSpeak-NG** não precisa de arquivos de voz. Ele fala todos os idiomas do OneUptime, exceto 日本語, cujos kanji ele não lê.
- Para **日本語**, a chamada fala em inglês. Há vozes japonesas para o Piper, mas elas precisam de um Piper mais novo que o da imagem.

Quando nenhum dos mecanismos consegue falar, por exemplo porque um arquivo de voz está danificado ou o disco está cheio, o gateway não liga. O registro do aviso diz o motivo, e a política de plantão continua. `GET /voices` informa o motivo em `warning`, e `GET /healthz` em `ttsWarning`, até a voz voltar a funcionar.

### Registro de tronco SIP REGISTER

Por padrão (`SIP_REGISTER_ENABLED=false`), o SIP Voice Gateway opera como um tronco IP estático. Para centrais PBX como **Wazo Platform**, **Asterisk / FreePBX**, **3CX**, **Cisco CUCM** ou **FreeSWITCH** que exigem um vínculo ativo RFC 3261 `REGISTER` (ou roteiam DIDs de entrada para uma conta SIP registrada atrás de NAT), ative o registro de tronco:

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

No Docker Compose, defina `SIP_REGISTER_ENABLED=true`, `SIP_REGISTER_EXPIRES=300` e opcionalmente `SIP_AUTH_USERNAME` e `SIP_PUBLIC_HOST` em `config.env`. O status de registro em tempo real (`disabled`, `registering`, `registered`, `failed`), a expiração e a saúde degradada são informados em `GET /healthz` e `POST /test`, e o gateway envia o cancelamento ordenado `Expires: 0` no desligamento.

### Quando o OneUptime não responde ao gateway

Enquanto o OneUptime reinicia, por exemplo durante uma atualização, o gateway pergunta de novo a ele por meio minuto. Quem liga ouve que deve permanecer na linha, e a chamada é transferida assim que o OneUptime responde.

Quando ele não responde nesse tempo, quem liga ouve que a chamada não pode ser completada e que deve tentar de novo mais tarde. O gateway comunica a chamada assim que o OneUptime volta a responder, por até um dia, e os responsáveis pela política são avisados da chamada perdida. Um gateway que é ele mesmo reiniciado antes disso perde esse aviso: nesse caso, só o log dele registra a chamada.

Um gateway que está sendo parado não aceita chamadas novas e deixa as que estão em andamento continuarem por até um minuto. O Docker Compose e o chart do Helm dão a ele 90 segundos. No Kubernetes, `sipVoiceGateway.terminationGracePeriodSeconds` altera esse tempo.

### Mídia de voz criptografada (SDES-SRTP)

Junto com SIP sobre TLS (`transport: tls`), o SIP Voice Gateway suporta **RFC 3711 / RFC 4568 SDES-SRTP** (`AES_CM_128_HMAC_SHA1_80` e `AES_CM_128_HMAC_SHA1_32`) para criptografar de ponta a ponta áudio G.711 e dígitos DTMF RFC 4733 em chamadas de saída e pontes B2BUA de entrada:

- `off` (padrão): `RTP/AVP` sem criptografia para máxima compatibilidade retroativa.
- `optional`: oferece SDES-SRTP oportunisticamente e recua para `RTP/AVP` caso o par remoto não suporte SRTP.
- `required`: oferece apenas `RTP/SAVP` e rejeita pares sem criptografia com `488 Not Acceptable Here`.

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

No Docker Compose, defina `SIP_SRTP_MODE=required` (ou `optional`) em `config.env`. Chaves mestras inline `a=crypto` são ocultadas automaticamente de logs e mensagens de erro.

## Autenticação com OAuth2 e troca de tokens (Modelo HTTP)

Quando um gateway interno de SMS ou de voz não permite chaves de API estáticas de longa duração (por exemplo, um gateway atrás do **Keycloak**, do **Authentik** ou do **Wazo `wazo-auth`**), expanda a seção **Avançado** do provedor **Modelo HTTP** e defina **Autenticação por token** (`tokenAuthMode`) como uma destas opções:

- **Credenciais de cliente OAuth 2.0** (`oauth2-client-credentials`): troca `oauth2ClientId` e o `oauth2ClientSecret` criptografado (com `oauth2Scope` opcional) por um token em `tokenUrl`, via `application/x-www-form-urlencoded` ou `application/json`.
- **Endpoint de login personalizado** (`custom-login`): envia a `tokenUrl` um conteúdo próprio em JSON ou formulário (`tokenBodyTemplate`), ou credenciais HTTP Basic, e extrai o token de sessão de qualquer caminho JSON aninhado (`tokenResponseJsonPath`, por exemplo `data.token`).

Os tokens ficam em cache por configuração de provedor e são renovados 30 segundos antes de expirar. Quando muitos alertas chegam ao mesmo tempo, eles compartilham uma única solicitação de token, e se o endpoint de SMS ou de chamadas responder com HTTP `401`, o token em cache é descartado automaticamente e há uma nova tentativa, uma única vez. Todas as solicitações de token respeitam `customCaPem` e o `ssl.trustedCaBundle` do cluster, e tanto os segredos de cliente quanto os tokens emitidos são removidos dos logs e das mensagens de erro.

```json title="Exemplo de Keycloak OAuth 2.0 client_credentials (providerConfig)"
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

```json title="Exemplo de Wazo wazo-auth custom-login (providerConfig)"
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

## Próximos passos

:::cards
- [Provedores de SMS e chamadas](/docs/self-hosted/sms-and-call-providers): Compare todos os 13 provedores em nuvem e auto-hospedados e o roteamento combinado.
- [Instalação air-gapped](/docs/installation/air-gapped): Empacote e espelhe imagens de contêiner do OneUptime para um ambiente offline.
- [Acesso à rede privada](/docs/self-hosted/private-network-access): Configure listas de permissões e CAs personalizadas para endpoints internos.
- [Gateway de SMS e chamadas](/docs/self-hosted/sms-and-call-gateway): Crie um adaptador de webhook JSON personalizado quando necessário.
:::
