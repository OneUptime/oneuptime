# Провайдеры SMS и звонков

OneUptime поддерживает 13 встроенных провайдеров SMS и голосовых звонков — от публичных облачных платформ CPaaS и гиперскейлеров до изолированной локальной инфраструктуры. Вы можете настроить отдельные провайдеры для SMS и для голосовых звонков как глобально на уровне сервера, так и для каждого проекта.

:::cards
- [Поддерживаемые провайдеры](#поддерживаемые-провайдеры): Сравните каналы, интерактивный DTMF, политики входящих звонков и готовность к изолированной сети.
- [Комбинированная маршрутизация](#комбинированная-маршрутизация): Сочетайте любого провайдера SMS с любым голосовым провайдером глобально или в рамках проекта.
- [Настройка в панели управления](#настройка-в-панели-управления): Задайте параметры сервера по умолчанию или учётные данные провайдера для проекта.
- [Переопределения через переменные окружения и Helm](#переопределения-через-переменные-окружения-и-helm): Управляйте маршрутизацией провайдеров как кодом с помощью Docker Compose или Helm.
- [SMS и звонки в изолированной сети](/docs/self-hosted/air-gapped-sms-and-calls): Организуйте оповещения без доступа в интернет с помощью SMPP, SNPP, сотовых модемов или SIP.
:::

## Комбинированная маршрутизация

Доставка SMS и доставка голосовых звонков определяются независимо для каждого оповещения, вызова дежурного, подтверждения телефона и уведомления страницы статуса. Например, развёртывание может отправлять SMS через внутренний SMPP SMSC или Amazon SNS, одновременно совершая интерактивные голосовые звонки через Telnyx, AWS End User Messaging или локальный SIP Voice Gateway.

```mermaid title="Независимая маршрутизация провайдеров SMS и звонков"
flowchart TB
    Alert["Уведомление OneUptime"]
    SmsPath["Канал SMS"]
    CallPath["Голосовой канал"]
    SmsProv["Провайдер SMS<br/>Twilio, AWS<br/>SMPP, SNPP"]
    CallProv["Провайдер звонков<br/>Twilio, Telnyx<br/>SIP-шлюз"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

Порядок определения провайдера для каждого канала:

1. Переопределение проекта в разделе **Настройки проекта > Уведомления > Каналы уведомлений**, соответствующее каналу (**Звонки и SMS**, **Только SMS** или **Только звонки**).
2. Глобальное переопределение через переменные окружения (`GLOBAL_SMS_PROVIDER` или `GLOBAL_CALL_PROVIDER`).
3. Глобальная конфигурация сервера, сохранённая в разделе **Admin Dashboard > Настройки > Звонок и SMS**.

## Поддерживаемые провайдеры

| Провайдер | SMS | Голосовые звонки | Интерактивный DTMF | Входящие звонки | Готовность к изолированной сети |
| --- | --- | --- | --- | --- | --- |
| Twilio | Да | Да | Да | Да | Нет |
| AWS End User Messaging | Да | Да | Нет | Нет | GovCloud / VPC |
| Amazon SNS | Да | Нет | Нет | Нет | GovCloud / VPC |
| Telnyx | Да | Да | Да | Да | Нет |
| Vonage | Да | Да | Да | Да | Нет |
| Plivo | Да | Да | Да | Да | Нет |
| Azure Communication Services | Да | Да | Да | Нет | Azure Gov |
| Sinch | Да | Да | Да | Нет | Регионально EU/US/AU/BR/CA |
| HTTP-шаблон (SMSEagle / Teltonika / пользовательский) | Да | Да | Настраивается | Нет | Да |
| Встроенный SMPP v3.4 | Да | Нет | Нет | Нет | Да |
| Встроенный SNPP (RFC 1861) | Да | Нет | Нет | Нет | Да |
| SIP Voice Gateway | Нет | Да | Да | Да | Да |
| Пользовательский шлюз SMS и звонков | Да | Да | Через URL действий | Нет | Да |

## Настройка в панели управления

:::steps
### Откройте глобальные настройки
В Admin Dashboard откройте **Настройки > Звонок и SMS**.

### Выберите провайдера SMS
Выберите карточку **SMS-провайдер**, укажите нужного провайдера, введите параметры подключения и учётные данные и нажмите **Сохранить**. Секретные поля шифруются при хранении и никогда не возвращаются в ответах API.

### Выберите провайдера голосовых звонков
Выберите карточку **Провайдер звонков** и укажите того же или другого голосового провайдера, введите его учётные данные и нажмите **Сохранить**.

### Проверьте доставку
Используйте кнопки **Отправить тестовое SMS** и **Совершить тестовый звонок** на странице, чтобы проверить сквозную доставку перед подключением рабочих расписаний дежурств.
:::

### Переопределения на уровне проекта

Проекты могут использовать собственные учётные данные провайдеров SMS или голосовой связи, не затрагивая другие проекты на том же сервере. Откройте **Настройки проекта > Уведомления > Каналы уведомлений**, добавьте конфигурацию провайдера и задайте в поле **Использовать для** значение **Только SMS**, **Только звонки** или **Звонки и SMS**. Сохранённые учётные данные отправляются только по тому адресу, для которого были введены: при изменении адреса они запрашиваются снова.

## Переопределения через переменные окружения и Helm

Для развёртываний через GitOps, Terraform или Kubernetes, где учётные данные хранятся в Secrets, а не в PostgreSQL, задайте `GLOBAL_SMS_PROVIDER` и `GLOBAL_CALL_PROVIDER` независимо друг от друга. Пока одна из них задана, Admin Dashboard показывает указанного в ней провайдера и ошибки в его настройках. Там он не меняется: измените переменную и перезапустите OneUptime.

:::tabs
@tab Docker Compose
```bash title="config.env"
GLOBAL_SMS_PROVIDER=aws-sns
GLOBAL_SMS_PROVIDER_CONFIG_JSON='{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

GLOBAL_CALL_PROVIDER=telnyx
GLOBAL_CALL_PROVIDER_CONFIG_JSON='{"fromNumber":"+14155550100","connectionId":"123456789"}'
GLOBAL_CALL_PROVIDER_SECRETS_JSON='{"apiKey":"KEY...","publicKey":"..."}'
```
@tab Kubernetes
```yaml title="values.yaml"
smsProvider:
  provider: "aws-sns"
  configJson: '{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

callProvider:
  provider: "telnyx"
  configJson: '{"fromNumber":"+14155550100","connectionId":"123456789"}'
  existingSecret:
    name: oneuptime-call-provider-secret
    secretsKey: secretsJson
```
:::

Допустимые значения `GLOBAL_SMS_PROVIDER`: `twilio`, `gateway`, `http-template`, `smpp`, `snpp`, `aws-end-user-messaging`, `aws-sns`, `telnyx`, `vonage`, `plivo`, `azure-acs` и `sinch`.

Допустимые значения `GLOBAL_CALL_PROVIDER`: `twilio`, `gateway`, `http-template`, `aws-end-user-messaging`, `telnyx`, `vonage`, `plivo`, `azure-acs`, `sinch` и `sip-voice-gateway`.

> [!NOTE]
> В Helm-чарте встроенные значения `smsProvider.secretsJson` и `callProvider.secretsJson` сохраняются в Secret `<release>-integrations` и передаются через `secretKeyRef`, а не в виде открытых переменных окружения пода. Для промышленных кластеров передавайте внешне управляемый Secret через `existingSecret.name`.

### Аутентификация через OAuth 2.0 и обмен токенами для HTTP-шаблонов

Для суверенных или регулируемых REST-шлюзов SMS и голосовой связи, которым нужны краткосрочные токены (например, токены OAuth 2.0 `client_credentials` из **Keycloak** или токены входа **Wazo `wazo-auth`**), настройте `tokenAuthMode` (`oauth2-client-credentials` или `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath` и `tokenHeaderName` в разделе **Расширенный** провайдера **HTTP-шаблон**. Полные примеры JSON см. на странице [SMS и звонки в изолированной сети](/docs/self-hosted/air-gapped-sms-and-calls#аутентификация-через-oauth2-и-обмен-токенами-http-шаблон).

## Обратные вызовы доставки

Облачные и локальные провайдеры асинхронно передают в OneUptime статусы доставки и интерактивные нажатия клавиш с помощью подписанных конечных точек вебхуков:

| Провайдер | Путь обратного вызова SMS | Путь обратного вызова звонков |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | Настраивается через Event Destination |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP Voice Gateway | Не применимо | `/notification/call/sip-status-callback/<id>/<token>` |

Для **AWS End User Messaging / SNS** и **Azure Communication Services** OneUptime сам создаёт секрет отчётов о доставке (`<token>`), когда вы сохраняете провайдера (или можно задать собственный **Секрет отчётов о доставке** в разделе **Расширенный**). Откройте настройки сохранённого провайдера, чтобы скопировать готовый URL обратного вызова, или передайте `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) в `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

Admin Dashboard читает эти отчёты для собственного провайдера сервера. Когда в течение часа пять SMS на три или больше номеров не доставлены, хотя провайдер их принял, Admin Dashboard сообщает, что SMS не работают, пока SMS с того же номера не будет доставлено. Звонки, которые не удалось соединить, считаются так же. Для Twilio учитывается и код ошибки: см. [Проверяйте доставку и обратные вызовы отдельно](/docs/self-hosted/twilio-integration#4-проверяйте-доставку-и-обратные-вызовы-отдельно).

## Следующие шаги

:::cards
- [SMS и звонки в изолированной сети](/docs/self-hosted/air-gapped-sms-and-calls): Разверните SMS, пейджеры и локальные голосовые SIP-звонки без доступа в интернет.
- [Интеграция с Twilio](/docs/self-hosted/twilio-integration): Настройте учётные записи Twilio, голоса и телефонные номера.
- [Шлюз SMS и звонков](/docs/self-hosted/sms-and-call-gateway): Подключите пользовательский JSON-шлюз на базе вебхуков.
- [Метрики доставки уведомлений](/docs/self-hosted/notification-delivery-metrics): Отслеживайте задержку и успешность доставки по каждому провайдеру.
:::
