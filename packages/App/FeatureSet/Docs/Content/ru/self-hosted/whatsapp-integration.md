# Интеграция с WhatsApp

Подключите учётную запись [Meta WhatsApp Business Platform](https://business.facebook.com/) к самостоятельно размещённому серверу OneUptime, чтобы дежурные получали оповещения, инциденты и коды подтверждения в WhatsApp. Для отправки нужны только два параметра — постоянный **Access Token** и числовой **Phone Number ID** — через исходящий HTTPS без входящего порта.

:::cards
- [Подключение Meta WhatsApp](#подключение-meta-whatsapp): Создайте токен System User и проверьте учётные данные за один шаг.
- [Одобрение шаблонов сообщений](#одобрение-шаблонов-сообщений): Начните с двух основных шаблонов и проверяйте статус одобрения в реальном времени.
- [Отправка тестового сообщения](#отправка-тестового-сообщения): Подтвердите доставку с помощью `oneuptime_test_notification`.
- [Включение WhatsApp для проектов](#включение-whatsapp-для-проектов): Включите WhatsApp в нужных проектах, чтобы участники смогли подтвердить номера.
- [Вебхуки статусов доставки (необязательно)](#вебхуки-статусов-доставки-необязательно): Отслеживайте уведомления Delivered, Read и Failed от Meta.
- [Устранение неполадок](#устранение-неполадок): Частые ошибки Meta WhatsApp и способы их исправления.
:::

## Как это работает

```mermaid title="Отправка оповещений и опциональных статусов доставки через Meta WhatsApp"
flowchart TB
    oneuptime["OneUptime"] -->|"Исходящий HTTPS<br/>(шаблонное сообщение)"| meta["Meta Graph API"]
    meta --> responder["WhatsApp дежурного"]
    meta -.->|"Необязательный подписанный вебхук<br/>(Delivered / Read / Failed)"| oneuptime
```

Все исходящие оповещения и коды подтверждения отправляются по исходящему HTTPS из OneUptime на `graph.facebook.com`. Meta требует одобренный шаблон для любого бизнес-сообщения WhatsApp. Вебхуки статусов доставки необязательны: без них оповещения отправляются как обычно, а с ними OneUptime записывает `Delivered`, `Read` и `Failed` в журналы WhatsApp и ленты дежурств.

## Подключение Meta WhatsApp

:::steps
### Создайте токен System User в Meta Business Manager

Войдите в [Meta Business Manager](https://business.facebook.com/), откройте **Business Settings → Accounts → WhatsApp Accounts** и выберите учётную запись с одобренным номером отправителя. В разделе **Business Settings → Users → System Users** создайте системного пользователя с ролью **Admin**, назначьте его на эту учётную запись WhatsApp Business и сгенерируйте постоянный токен с правами `whatsapp_business_messaging` и `whatsapp_business_management`.

### Скопируйте Access Token и Phone Number ID

Скопируйте постоянный **Access Token** и числовой **Phone Number ID** номера отправителя из Meta WhatsApp Manager. Убедитесь, что копируете числовой **Phone Number ID**, а не сам форматированный номер телефона.

### Подключите в панели администратора

В панели администратора откройте **Настройки → WhatsApp**, вставьте **Access Token** и **Phone Number ID** и нажмите **Connect WhatsApp**.

OneUptime проверяет оба параметра напрямую в Meta Graph API перед сохранением. Если сервер не имеет доступа к `graph.facebook.com` при сохранении, нажмите **Save credentials without verifying** под кнопкой **Connect WhatsApp**.
:::

## Одобрение шаблонов сообщений

Meta блокирует отправку любого шаблонного сообщения WhatsApp, пока в [Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/) не будет одобрен шаблон с точным именем, языком (`en`) и переменными.

Начните с двух основных шаблонов:

| Имя шаблона | Категория | Назначение |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **Send Test Message** в **Панель администратора → Настройки → WhatsApp** |
| `oneuptime_verification_code` | Authentication | 6-значные коды подтверждения при добавлении номера WhatsApp |

На странице **Панель администратора → Настройки → WhatsApp** оба основных шаблона показаны в карточке **Message Templates** с кнопками копирования имени и текста в один клик. Нажмите **Browse All Templates**, чтобы найти и скопировать все шаблоны для дежурств и владельцев.

### Проверка статуса одобрения в реальном времени

Раскройте **More settings**, нажмите **Edit Meta IDs** и сохраните числовой **Business Account ID** (WABA ID) из **Business Settings → Business Info** (или **Business Settings → WhatsApp Accounts → Settings**). Затем нажмите **Check Approval Status** в **Message Templates**, чтобы получить счётчики Approved, Pending, Missing и Rejected напрямую из Meta Graph API.

## Отправка тестового сообщения

:::steps
### Убедитесь, что тестовый шаблон одобрен

Проверьте, что `oneuptime_test_notification` одобрен в Meta WhatsApp Manager.

### Отправьте тест

В блоке **Send Test Message** введите номер получателя в полном международном формате E.164 (например, `+11234567890`) и нажмите **Send Test Message**. Убедитесь, что сообщение пришло в WhatsApp.
:::

## Включение WhatsApp для проектов

:::steps
### Включите WhatsApp в каждом проекте

В каждом новом проекте WhatsApp изначально выключен. Владелец проекта, **Billing Admin** или пользователь с правом **Manage Billing** включает **WhatsApp** в **Настройки проекта → Уведомления → Каналы уведомлений**. Администратор проекта не может менять этот переключатель.

### Дежурные добавляют и подтверждают номера

Участники открывают **Настройки пользователя → Способы уведомления → WhatsApp**, нажимают **Add WhatsApp Number** и вводят 6-значный код, отправленный через `oneuptime_verification_code`.

### Выберите события и правила дежурств

После подтверждения номера сразу добавляются правила дежурств по умолчанию. Дежурные могут выбрать, какие события приходят в WhatsApp, в **Настройки пользователя → Настройки уведомлений** и настроить эскалацию в **Настройки пользователя → Как со мной связаться**.
:::

## Вебхуки статусов доставки (необязательно)

Оповещения и коды подтверждения работают без вебхуков. Если сервер доступен по публичному HTTPS и вы хотите получать статусы `Delivered`, `Read` и `Failed` от Meta:

:::steps
### Сгенерируйте Verify Token и сохраните App Secret

В **Панель администратора → Настройки → WhatsApp** раскройте **More settings** внизу страницы. Нажмите **Generate Verify Token**, чтобы OneUptime создал и сохранил надёжный **Webhook Verify Token**. Затем откройте [Meta for Developers](https://developers.facebook.com/apps/), скопируйте **App Secret** из **Settings → Basic** и сохраните его через **Edit Webhook Settings**.

### Настройте подписку в Meta for Developers

В приложении Meta откройте **WhatsApp → Configuration → Webhooks** и нажмите **Configure**. Вставьте **Webhook Callback URL** (`https://<your-host>/api/notification/whatsapp/webhook`) и **Webhook Verify Token**, подтвердите подписку и выберите поле `messages`.
:::

OneUptime проверяет заголовок `X-Hub-Signature-256` каждого входящего запроса `POST /api/notification/whatsapp/webhook` с помощью **App Secret** и отклоняет неподписанные или неверные запросы. Подробнее о межсетевом экране см. [За VPN или межсетевым экраном](/docs/self-hosted/behind-a-firewall#whatsapp).

## Устранение неполадок

:::details «Meta rejected this access token» или истёкший токен
Временные токены со страницы API Setup в Meta действуют 24 часа. Создайте постоянный токен для системного пользователя **Admin** в Meta Business Manager с правами `whatsapp_business_messaging` и `whatsapp_business_management`, затем обновите его через **Edit Credentials**.
:::

:::details «Template name does not exist in the translation» при отправке теста
Создайте шаблон `oneuptime_test_notification` (язык `en`) в Meta WhatsApp Manager и дождитесь одобрения Meta. Сохраните **Business Account ID** и нажмите **Check Approval Status**, чтобы убедиться, что статус — **Approved**.
:::

:::details Участники не могут добавить номер WhatsApp в проекте
WhatsApp изначально выключен в каждом проекте. Попросите Владельца проекта, **Billing Admin** или пользователя с правом **Manage Billing** включить **WhatsApp** в **Настройки проекта → Уведомления → Каналы уведомлений**.
:::

:::details Статусы доставки остаются на «Sent» вместо «Delivered» или «Read»
Раскройте **More settings** в **Панель администратора → Настройки → WhatsApp** и проверьте, что заданы и **Webhook Verify Token**, и **App Secret**, сервер доступен по публичному HTTPS на `/api/notification/whatsapp/webhook`, а приложение Meta подписано на поле вебхука `messages`.
:::

## Дальнейшие шаги

:::cards
- [Способы уведомления](/docs/notifications/notification-methods): Как дежурные добавляют и подтверждают номера WhatsApp.
- [За VPN или межсетевым экраном](/docs/self-hosted/behind-a-firewall#whatsapp): Отправляйте оповещения WhatsApp, не публикуя OneUptime в интернете.
- [Метрики доставки уведомлений](/docs/self-hosted/notification-delivery-metrics): Измеряйте доставляемость и ошибки WhatsApp.
- [Интеграция с Telegram](/docs/self-hosted/telegram-integration): Подключите Telegram-бота вместе с WhatsApp.
:::
