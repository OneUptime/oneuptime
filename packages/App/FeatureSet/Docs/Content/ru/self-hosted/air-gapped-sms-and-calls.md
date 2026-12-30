# SMS и звонки в изолированной сети

Запускайте оповещения дежурных по SMS, пейджерам и интерактивным голосовым звонкам в изолированных, закрытых или ограниченных частных сетях без исходящего доступа в интернет. OneUptime включает встроенные протоколы для локальных сотовых модемов, операторских SMSC, больничных пейджеров и локальных SIP-АТС.

:::cards
- [Архитектура](#архитектура): Как автономные SMS и звонки доходят до дежурных без облачных API.
- [Аппаратные SMS-шлюзы](#аппаратные-sms-шлюзы): Отправляйте SMS и совершайте звонки через сотовые устройства SMSEagle или Teltonika RUTOS.
- [Встроенный SMPP v3.4](#встроенный-smpp-v34): Подключайтесь напрямую к внутреннему или операторскому SMSC по TCP или TLS.
- [Встроенные пейджеры SNPP](#встроенные-пейджеры-snpp): Вызывайте дежурных через локальные пейджинговые терминалы RFC 1861.
- [Локальный SIP Voice Gateway](#локальный-sip-voice-gateway): Совершайте интерактивные DTMF-звонки через Wazo Platform, Asterisk, FreePBX, Cisco CUCM или Avaya.
:::

## Архитектура

В изолированной сети OneUptime сочетает автономный транспорт SMS или пейджеров с отдельным контейнером **SIP Voice Gateway** (`oneuptime/sip-voice-gateway`). Каждый сетевой переход остаётся внутри вашей частной LAN или VPC, а весь синтез речи выполняется локально с помощью Piper ONNX или eSpeak-NG.

```mermaid title="Оповещения по SMS и голосом в изолированной сети"
flowchart TB
    App["Приложение OneUptime"]
    Smpp["SMPP SMSC или<br/>модем SMSEagle"]
    SipGw["Голосовой SIP-шлюз<br/>Локальный Piper TTS"]
    Pbx["Локальная SIP-АТС<br/>Asterisk или CUCM"]
    Phone["Телефон дежурного<br/>SMS и голос"]
    App -->|"SMPP или HTTP"| Smpp
    App -->|"Подписанный HTTP"| SipGw
    SipGw -->|"SIP и G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## Аппаратные SMS-шлюзы

Используйте провайдер **HTTP-шаблон** для прямого взаимодействия с локальными аппаратными сотовыми шлюзами по HTTP или HTTPS с частным ЦС:

- **SMSEagle** (устройства NXS, MHD и LXS): выберите пресет `SMSEagle`, введите URL устройства (например, `https://10.0.0.25`) и токен доступа API. Поддерживаются и SMS (`api/v2/messages/sms`), и голосовые звонки с TTS или дозвоном (`api/v2/calls/tts`).
- **Teltonika RUTOS** (сотовые маршрутизаторы RUT241, RUT956, RUTX11): выберите пресет `Teltonika`, укажите адрес маршрутизатора и его учётные данные.
- **Пользовательские устройства HTTP / REST**: задайте собственные URL, заголовки, метод и шаблоны тела JSON или формы с переменными `{{to}}`, `{{message}}`, `{{from}}`, `{{acknowledgeUrl}}`, `{{escalateUrl}}` и `{{resolveUrl}}`.

Для внутренних самоподписанных сертификатов вставьте сертификат вашего внутреннего ЦС в поле **Пользовательский сертификат ЦС** (`customCaPem`). Все запросы остаются в вашей частной сети благодаря приватному HTTP-клиенту OneUptime с привязкой DNS.

## Встроенный SMPP v3.4

Подключайтесь напрямую к внутреннему корпоративному SMSC, частному ядру LTE/5G или операторскому MPLS-подключению с помощью встроенного в OneUptime клиента-трансивера SMPP v3.4:

- Поддерживает TCP и TLS с проверкой по пользовательскому внутреннему сертификату ЦС в формате PEM. Без `port` OneUptime подключается к `2775`, в том числе по TLS: укажите `port`, если ваш SMSC принимает TLS на другом, например `2776`.
- Автоматически согласует кодировки GSM-7 и UCS-2 Unicode и разбивает длинные оповещения на составные сегменты с UDH-склейкой.
- Поддерживает постоянные пулы подключений с проверками активности `enquire_link` и разбирает отчёты о доставке `deliver_sm` (DLR) в реальном времени для обновления `SmsLog` и лент дежурств.

Настройте его в разделе **Admin Dashboard > Настройки > Звонок и SMS**, выбрав **SMPP** и указав `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber` и при необходимости `customCaPem`.

## Встроенные пейджеры SNPP

Для больниц, производственных цехов и энергетических объектов, использующих локальные пейджинговые терминалы (Spok, Amcom, PageGate), выберите **SNPP (Пейджер)** в карточке **SMS-провайдер**:

- Реализует RFC 1861 Level 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT`, а также необязательную аутентификацию `LOGI` и приоритет `LEVE`) по TCP (порт `444`) или TLS.
- Маршрутизирует вызовы на числовые или буквенно-цифровые идентификаторы пейджеров, указанные в номере телефона для уведомлений каждого дежурного.

## Локальный SIP Voice Gateway

Отдельный **SIP Voice Gateway** (`rust/crates/ou-sip-gateway`) превращает любую локальную SIP-АТС (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) в полностью интерактивного голосового провайдера OneUptime без облачного TTS и обращений к CPaaS:

- **Сигнализация:** RFC 3261 SIP по UDP, TCP или TLS с дайджест-аутентификацией RFC 2617 MD5 и RFC 7616 SHA-256.
- **Медиапоток:** потоковая передача RTP по RFC 3550 с кодеками 8 кГц G.711 PCMU (`PT 0`) и PCMA (`PT 8`). Шлюз поддерживает только G.711, поэтому ваша PBX должна предлагать один из двух форматов. Вызов без них он отклоняет, а в его журнале указаны предложенные форматы.
- **Время вызова:** телефон человека, которого вызывают, звонит 30 секунд. Если за это время никто не ответит, шлюз прекращает вызов и сообщает OneUptime, что никто не ответил.
- **Интерактивный DTMF:** принимает как пакеты RFC 4733 `telephone-event`, так и внутриполосные тональные сигналы по алгоритму Гёрцеля с мгновенным прерыванием воспроизведения (`1` — подтвердить, `2` — эскалировать, `3` — устранить). Звонок говорит, что сделала клавиша, например что инцидент подтверждён или что вам нельзя его устранить, и завершается. Если клавиша ничего не делает, он говорит об этом и спрашивает снова, не больше двух раз. Если никто не нажимает клавишу, он говорит всё ещё раз.
- **Автономный синтез речи:** использует локальные нейронные голосовые модели Piper ONNX, смонтированные в `/voices`, для языков, на которых они говорят, а для всех остальных языков встроенный eSpeak-NG. Если ни один из них не может прочитать язык человека, звонок говорит по-английски.
- **Аутентификация:** все запросы `/call`, `/test`, ссылки действий и вебхуки статуса звонков подписываются с помощью HMAC-SHA256 (`X-OneUptime-Signature`).

### Разверните SIP Voice Gateway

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
> Если ваша SIP-АТС работает за пределами кластера Kubernetes и требует прямого двустороннего UDP RTP-трафика без NAT, установите `sipVoiceGateway.rtp.hostNetwork: true` и задайте в `sipVoiceGateway.sip.localIp` IP-адрес узла, доступный для АТС.

> [!NOTE]
> Каждый звонок занимает два порта аудиодиапазона, поэтому диапазона по умолчанию (от 10000 до 10200) хватает на 101 одновременный звонок. Если звонить большему числу людей сразу, следующий звонок ждёт свободного порта до минуты. После этого он использует любой другой свободный порт, и межсетевой экран, который пропускает только этот диапазон, может оставить звонок без звука. Чтобы расширить диапазон, задайте `sipVoiceGateway.rtp.portMin` и `sipVoiceGateway.rtp.portMax` либо `SIP_RTP_PORT_MIN` и `SIP_RTP_PORT_MAX` в `config.env`.

> [!IMPORTANT]
> К аудиопортам (от 10000 до 10200) нужен доступ только вашей АТС. Разрешите их в межсетевом экране только для её адреса, а также для адресов ваших телефонов, если АТС направляет их звук напрямую (direct media). Шлюз принимает звук и нажатия клавиш только с того адреса, который АТС называет для звонка. За трансляцией адресов (NAT) он узнаёт настоящий адрес один раз, в начале звонка. Если он отбрасывает что-то другое, это записывается в его журнал один раз за звонок. Если ваша АТС умеет шифровать звук, задайте `SIP_SRTP_MODE=required` в `config.env` или `sipVoiceGateway.sip.srtpMode: required`.

### Установите локальные нейронные голоса Piper

Образ контейнера включает как нейронный TTS-бинарник **Piper ONNX** (`piper`), так и **eSpeak-NG** без загрузок во время работы, поэтому голосовые звонки работают офлайн сразу из коробки. Чтобы перейти с eSpeak-NG на естественные многоязычные нейронные голоса (например, французский `fr_FR`, немецкий `de_DE` или английский `en_US`), разместите пары файлов `.onnx` и `.onnx.json` в `/voices`:

1. Скачайте пары голосовых пакетов на промежуточном хосте с доступом в интернет (для каждой модели `.onnx` требуется парный файл метаданных `.onnx.json`):

```bash title="Подготовка многоязычных голосов Piper"
mkdir -p ./piper-voices
# French (fr_FR), German (de_DE), and English (en_US) medium neural voices
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx.json
```

2. Перенесите `./piper-voices` в изолированную сеть и загрузите в Kubernetes PersistentVolumeClaim, указанный в `sipVoiceGateway.tts.voicesPvcName` (или скопируйте файлы в том Docker Compose `sip-voice-gateway-voices`; небольшие голосовые пакеты также можно примонтировать через ConfigMap):

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. Убедитесь, что `GET /voices` на контейнере шлюза возвращает `"activeEngine": "piper"`, `"piperBinaryAvailable": true`, ваши модели в `piperVoices` и пустой список `orphanedPiperVoices` без `warning`. OneUptime автоматически сопоставляет язык каждого вызова (например, `fr-FR`, `de-DE` или `en-US`) с подходящим голосовым файлом.

### Языки звонка

OneUptime сообщает шлюзу, что сказать, на языке того, кому он звонит, а также на английском. Шлюз никогда не читает текст на одном языке голосом другого. На этих языках OneUptime говорит каждый движок:

- **Piper** говорит на языке, как только вы установили для него голос. Есть голоса для Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`).
- **eSpeak-NG** не нуждается в файлах голосов. Он говорит на всех языках OneUptime, кроме 日本語: кандзи он не читает.
- Для **日本語** звонок говорит по-английски. Японские голоса для Piper есть, но им нужен более новый Piper, чем в образе.

Если ни один движок не может говорить, например потому что файл голоса повреждён или диск заполнен, шлюз не звонит. В журнале вызова указана причина, и политика дежурств продолжается. Пока речь снова не заработает, `GET /voices` называет причину в `warning`, а `GET /healthz` в `ttsWarning`.

### Регистрация транка SIP REGISTER

По умолчанию (`SIP_REGISTER_ENABLED=false`) SIP Voice Gateway работает как статический IP-транк. Для АТС вроде **Wazo Platform**, **Asterisk / FreePBX**, **3CX**, **Cisco CUCM** или **FreeSWITCH**, которым требуется активная регистрация RFC 3261 `REGISTER` (или маршрутизация входящих DID на зарегистрированную учётную запись SIP за NAT), включите регистрацию транка:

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

В Docker Compose задайте `SIP_REGISTER_ENABLED=true`, `SIP_REGISTER_EXPIRES=300`, а при необходимости `SIP_AUTH_USERNAME` и `SIP_PUBLIC_HOST` в `config.env`. Текущее состояние регистрации (`disabled`, `registering`, `registered`, `failed`), срок действия и признак деградации отображаются в `GET /healthz` и `POST /test`, а при завершении работы шлюз корректно снимает регистрацию с `Expires: 0`.

### Когда OneUptime не отвечает шлюзу

Пока OneUptime перезапускается, например при обновлении, шлюз полминуты повторяет ему запрос. Звонящий слышит, что нужно оставаться на линии, и его соединяют, как только OneUptime ответит.

Если за это время ответа нет, звонящий слышит, что соединить его нельзя и что нужно попробовать позже. Шлюз сообщает о звонке, как только OneUptime снова отвечает, в течение суток, и владельцы политики узнают о пропущенном звонке. Шлюз, который до этого перезапустили сам, теряет это сообщение: тогда звонок назван только в его журнале.

Шлюз, который останавливают, не принимает новых звонков и даёт текущим продолжаться до минуты. Docker Compose и Helm-чарт дают ему 90 секунд. В Kubernetes это время меняет `sipVoiceGateway.terminationGracePeriodSeconds`.

### Шифрование голосового трафика (SDES-SRTP)

Наряду с SIP по TLS (`transport: tls`), SIP Voice Gateway поддерживает **RFC 3711 / RFC 4568 SDES-SRTP** (`AES_CM_128_HMAC_SHA1_80` и `AES_CM_128_HMAC_SHA1_32`) для сквозного шифрования аудио G.711 и сигналов DTMF RFC 4733 как для исходящих звонков, так и для входящих мостов B2BUA:

- `off` (по умолчанию): обычный `RTP/AVP` для максимальной обратной совместимости.
- `optional`: предлагает SDES-SRTP оппортунистически и откатывается к `RTP/AVP`, если удалённая сторона не поддерживает SRTP.
- `required`: предлагает только `RTP/SAVP` и отклоняет незашифрованных пиров с `488 Not Acceptable Here`.

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

Для Docker Compose задайте `SIP_SRTP_MODE=required` (или `optional`) в `config.env`. Встроенные мастер-ключи `a=crypto` автоматически скрываются в журналах и сообщениях об ошибках.

## Аутентификация через OAuth2 и обмен токенами (HTTP-шаблон)

Если внутренний шлюз SMS или голосовой связи не допускает постоянных долгоживущих API-ключей (например, шлюз за **Keycloak**, **Authentik** или **Wazo `wazo-auth`**), разверните раздел **Расширенный** у провайдера **HTTP-шаблон** и выберите для параметра **Аутентификация по токену** (`tokenAuthMode`) один из вариантов:

- **Учетные данные клиента OAuth 2.0** (`oauth2-client-credentials`): обменивает `oauth2ClientId` и зашифрованный `oauth2ClientSecret` (при желании с `oauth2Scope`) на токен по адресу `tokenUrl` через `application/x-www-form-urlencoded` или `application/json`.
- **Пользовательский эндпоинт входа** (`custom-login`): отправляет на `tokenUrl` собственное содержимое в виде JSON или формы (`tokenBodyTemplate`) или учётные данные HTTP Basic и извлекает токен сеанса из любого вложенного пути JSON (`tokenResponseJsonPath`, например `data.token`).

Токены кэшируются для каждой конфигурации провайдера и обновляются за 30 секунд до истечения срока. Когда одновременно приходит много оповещений, они используют один общий запрос токена, а если эндпоинт SMS или звонков отвечает HTTP `401`, сохранённый токен автоматически сбрасывается и попытка повторяется один раз. Все запросы токена учитывают `customCaPem` и `ssl.trustedCaBundle` кластера, а секреты клиента и выданные токены удаляются из журналов и сообщений об ошибках.

```json title="Пример Keycloak OAuth 2.0 client_credentials (providerConfig)"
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

```json title="Пример Wazo wazo-auth custom-login (providerConfig)"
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

## Следующие шаги

:::cards
- [Провайдеры SMS и звонков](/docs/self-hosted/sms-and-call-providers): Сравните все 13 облачных и локальных провайдеров и комбинированную маршрутизацию.
- [Установка в изолированной сети](/docs/installation/air-gapped): Соберите и перенесите образы контейнеров OneUptime в автономную среду.
- [Доступ к частной сети](/docs/self-hosted/private-network-access): Настройте списки разрешений и пользовательские ЦС для внутренних конечных точек.
- [Шлюз SMS и звонков](/docs/self-hosted/sms-and-call-gateway): При необходимости создайте собственный JSON-адаптер на базе вебхуков.
:::
