# Почтовые провайдеры

Отправляйте почту OneUptime через HTTPS API почтового провайдера, а не через SMTP-сервер: Amazon SES, SendGrid, Mailgun, Postmark или Resend. Проект выбирает провайдера для конфигурации SMTP, а самостоятельно размещённая установка может отправлять через него всю свою почту. API доступен по HTTPS через порт 443, поэтому почта уходит даже из сетей, где порты SMTP заблокированы, а ключ каждого провайдера хранится в зашифрованном виде.

:::cards
- [Amazon SES](#amazon-ses): Ключ доступа IAM, роль IAM в вашем аккаунте AWS или собственная роль IAM сервера, а также регион, в котором подтверждён ваш отправитель.
- [SendGrid](#sendgrid): API-ключ с доступом Mail Send.
- [Mailgun](#mailgun): API-ключ, домен отправки и его регион.
- [Postmark](#postmark): API-токен сервера.
- [Resend](#resend): API-ключ с правом отправки.
- [Переменные окружения](#задать-почту-сервера-через-переменные-окружения): Задайте почту самостоятельно размещённого сервера из values Helm или `config.env`.
- [Устранение неполадок](#устранение-неполадок): Что означает отказ каждого провайдера.
:::

## Выбор провайдера

:::tabs
@tab Проект
В **Настройки проекта > Уведомления > Каналы уведомлений** откройте **Дополнительные настройки** и нажмите **Создать: Конфигурация SMTP** в карточке **Пользовательские конфигурации SMTP**. На шаге **Провайдер** введите **Имя** и выберите провайдера. Следующий шаг запрашивает настройки этого провайдера, а шаг **Отправитель** — **Email отправителя** и **Имя отправителя**. После сохранения кнопка **Отправить тестовое письмо** в строке конфигурации проверяет, что она работает.
@tab Самостоятельно размещённый экземпляр
В Admin Dashboard откройте **Настройки**, затем **Уведомления > Email**. В карточке **Настройки email-сервера** нажмите **Изменить сервер** и выберите для **Тип почтового сервера** нужного провайдера. Ниже появится карточка провайдера, например **Настройки Amazon SES**: нажмите её кнопку изменения, например **Изменить Amazon SES**, и заполните настройки провайдера и шаг **Отправитель**. Пока заполнено не всё необходимое, карточка сообщает, чего не хватает, а каждое письмо отклоняется с указанием настройки, которую нужно заполнить. Сервер, который развёртывается из кода, может вместо этого задать их через переменные окружения: см. [Задать почту сервера через переменные окружения](#задать-почту-сервера-через-переменные-окружения).
:::

| Провайдер | Что нужно указать | Куда отправляет OneUptime |
| --- | --- | --- |
| Amazon SES | Идентификатор ключа доступа, Секретный ключ доступа, Регион | `https://email.<region>.amazonaws.com` (SES API v2) |
| SendGrid | API-ключ | `https://api.sendgrid.com/v3/mail/send` |
| Mailgun | API-ключ, Домен, Регион | `https://api.mailgun.net` или `https://api.eu.mailgun.net` |
| Postmark | API-токен сервера | `https://api.postmarkapp.com/email` |
| Resend | API-ключ | `https://api.resend.com/emails` |

Каждое письмо уходит вместе с текстовой частью, а его изображения (логотип OneUptime, снимки экрана) — в виде встроенных вложений. Если провайдер ограничивает скорость отправки или на его стороне происходит сбой, OneUptime повторяет попытку через то время, которое указывает провайдер; любой другой отказ сохраняется в журналах уведомлений вместе с ответом провайдера.

## Amazon SES

:::steps
### Подтвердите отправителя

В [консоли Amazon SES](https://console.aws.amazon.com/ses/), в регионе, из которого вы будете отправлять почту, подтвердите в разделе **Identities** адрес, с которого отправляете, или его домен. Пока ваша учётная запись находится в песочнице SES, подтвердите также каждого получателя или запросите производственный доступ.

### Создайте ключ доступа

Создайте для OneUptime пользователя IAM с политикой, разрешающей `ses:SendEmail` для вашего удостоверения, а затем создайте для него ключ доступа:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "ses:SendEmail",
      "Resource": "arn:aws:ses:us-east-1:123456789012:identity/example.com"
    }
  ]
}
```

Самостоятельно размещённая установка в AWS может обойтись без ключа и вместо этого [входить с ролью IAM сервера](#вход-с-ролью-iam-сервера) с той же политикой. Конфигурация проекта тоже может обойтись без него и [входить с ролью IAM в вашем аккаунте AWS](#вход-с-ролью-iam-в-вашем-аккаунте-aws).

### Заполните шаг «Amazon SES»

Оставьте **Ключ доступа** в поле **Тип аутентификации** и введите **Идентификатор ключа доступа**, **Секретный ключ доступа** и **Регион**, в котором подтверждено ваше удостоверение, например `us-east-1`.
:::

### Вход с ролью IAM сервера

Самостоятельно размещённая установка может отправлять собственную почту от имени роли IAM, без ключа доступа, хранимого в OneUptime: в AWS — роли, которую AWS выдаёт серверу, а в любом другом месте — роли, в которую сервер входит через IAM Roles Anywhere. Учётные данные истекают в течение нескольких часов, и OneUptime получает новые до того, как это произойдёт. Это касается только собственной почты сервера: роль сервера — это собственное удостоверение AWS сервера, а не проекта. Конфигурация Amazon SES проекта входит с ключом доступа или с [ролью IAM в вашем аккаунте AWS](#вход-с-ролью-iam-в-вашем-аккаунте-aws).

Дайте роли политику, приведённую выше, а затем запустите OneUptime от её имени:

:::tabs
@tab Amazon EKS
С ролями IAM для сервисных аккаунтов создайте роль с политикой доверия для OIDC-провайдера вашего кластера и поручите Helm-чарту создать сервисный аккаунт с ARN роли. Поды app и worker OneUptime работают от его имени:

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

С EKS Pod Identity вместо этого создайте связь Pod Identity между ролью и этим сервисным аккаунтом и не добавляйте аннотацию.
@tab Amazon ECS
Укажите роль как **Task role** в определении задачи OneUptime.
@tab Amazon EC2
Прикрепите роль к инстансу как его профиль инстанса. Если OneUptime работает в Docker на инстансе, увеличьте ограничение переходов (hop limit) метаданных инстанса до 2, чтобы контейнеры могли до них достучаться:

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
Вне AWS, на собственных серверах или в другом облаке, сервер входит от имени роли через IAM Roles Anywhere, который обменивает сертификат X.509 на учётные данные роли. Создайте в IAM Roles Anywhere trust anchor для своего центра сертификации и профиль для роли. Затем положите помощник AWS для учётных данных, `aws_signing_helper`, в одну папку с сертификатом, его закрытым ключом и файлом конфигурации AWS, профиль которого запускает помощник как свой `credential_process`:

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

С Docker Compose подключите папку только для чтения и укажите файл и профиль в `docker-compose.override.yml` рядом с `docker-compose.yml`:

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

С Helm-чартом подключите конфигурацию, сертификат и его ключ из Secret через `extraVolumes` и `extraVolumeMounts`, задайте `AWS_CONFIG_FILE` и `AWS_PROFILE` через `extraEnv` и положите помощник в образ, собранный на основе образа OneUptime: Secret вмещает не больше 1 МБ. OneUptime запускает помощник без оболочки, по полному пути, не дольше 30 секунд и только из файла конфигурации, который сам не может изменить: файл, в который он мог бы писать, отклоняется.
:::

Затем в Admin Dashboard нажмите **Изменить Amazon SES**, выберите **Роль IAM этого сервера** как **Тип аутентификации** и введите **Регион**. При сохранении удаляется ключ доступа, сохранённый ранее.

OneUptime ищет учётные данные сервера там же, где их ищут AWS SDK, в таком порядке: `AWS_ACCESS_KEY_ID` и `AWS_SECRET_ACCESS_KEY` в его окружении, профиль AWS, который называет `AWS_PROFILE`, `AWS_CONFIG_FILE` или `AWS_SHARED_CREDENTIALS_FILE` (его ключи или его `credential_process`), токен веб-удостоверения (`AWS_ROLE_ARN` и `AWS_WEB_IDENTITY_TOKEN_FILE`), конечная точка учётных данных контейнера Amazon ECS и EKS Pod Identity, затем служба метаданных инстанса EC2 (IMDSv2). Если ни одна из трёх переменных не задана, OneUptime не читает файлы конфигурации AWS.

### Вход с ролью IAM в вашем аккаунте AWS

Конфигурация Amazon SES проекта может входить с ролью IAM в вашем собственном аккаунте AWS, и тогда в OneUptime не хранится никакой ключ. OneUptime входит в роль со своим собственным удостоверением AWS и внешним ID, который использует только почта вашего проекта, и каждая сессия длится час. Дайте роли политику выше и политику доверия, которая пускает аккаунт AWS OneUptime с этим внешним ID:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Principal": { "AWS": "arn:aws:iam::123456789012:root" },
      "Action": "sts:AssumeRole",
      "Condition": {
        "StringEquals": {
          "sts:ExternalId": "oneuptime-0123456789abcdef0123456789abcdef"
        }
      }
    }
  ]
}
```

На шаге **Amazon SES** конфигурации выберите **Роль IAM в вашем аккаунте AWS** в поле **Тип аутентификации**. Под полем **ARN роли** блок **Настроить роль в AWS** показывает **Внешний ID** вашего проекта и эту политику доверия с аккаунтом OneUptime и вашим ID, готовую к копированию. Создайте с ней роль, введите её **ARN роли** и **Регион**, затем нажмите **Отправить тестовое письмо** в строке конфигурации. При сохранении роли ранее сохранённый ключ доступа удаляется.

OneUptime проверяет роль, прежде чем отправлять через неё, и никогда не входит в:

- Роль, политика доверия которой не требует внешний ID вашего проекта: любой проект, знающий её ARN, мог бы отправлять письма через ваш аккаунт. Добавьте условие `sts:ExternalId` и отправьте тестовое письмо, которое сразу проверит роль ещё раз. Проверка выполняется примерно раз в день и видна в CloudTrail роли как `AccessDenied` для `sts:AssumeRole`.
- Роль в собственном аккаунте AWS OneUptime, что бы ни говорила её политика доверия. Чтобы отправлять собственную почту сервера через аккаунт, в котором он работает, используйте вместо этого [роль IAM сервера](#вход-с-ролью-iam-сервера).

Внешний ID принадлежит вашему проекту и не является секретом. Роли IAM Cloud Connect используют другой, поэтому роль, созданная для одного, никогда не используется другим. Сервер без собственного удостоверения AWS, то есть без ключа доступа Cloud Connect и без учётных данных AWS, не может войти ни в какую роль, и шаг сообщает об этом.

## SendGrid

В SendGrid откройте **Settings > API Keys** и создайте ключ с доступом **Mail Send**, а также подтвердите адрес, с которого отправляете почту (Single Sender Verification), или его домен (Domain Authentication). Введите ключ в поле **API-ключ** на шаге **SendGrid**.

## Mailgun

В Mailgun добавьте и подтвердите домен отправки, например `mg.example.com`, затем создайте для него ключ отправки или используйте API-ключ своей учётной записи. На шаге **Mailgun** введите **API-ключ** и **Домен** и выберите **Регион**, в котором создан домен: `EU` — для домена в европейском регионе Mailgun, `US` — для остальных. **Email отправителя** должен быть адресом в этом домене. Sandbox-домен отправляет почту только своим авторизованным получателям.

## Postmark

В Postmark откройте сервер, который отправляет почту, затем его вкладку **API Tokens** и скопируйте API-токен сервера: с токеном учётной записи отправка не работает. Введите его в поле **API-токен сервера** на шаге **Postmark**. **Email отправителя** должен быть подтверждённой подписью отправителя или адресом в подтверждённом домене. Пока Postmark не одобрит вашу учётную запись, почта отправляется только на адреса в вашем собственном домене.

## Resend

В Resend добавьте и подтвердите свой домен в разделе **Domains**, затем создайте API-ключ с правом отправки в разделе **API Keys**. Введите его в поле **API-ключ** на шаге **Resend**, а в **Email отправителя** укажите адрес в своём подтверждённом домене. Собственный тестовый домен Resend отправляет почту только на ваш адрес.

## Задать почту сервера через переменные окружения

Самостоятельно размещённый сервер, который развёртывается из кода, может сразу после запуска отправлять письма, без ручной настройки: задайте его настройки почты через переменные окружения, из Terraform или того, чем вы развёртываете OneUptime. Как только задана `GLOBAL_EMAIL_SERVER_TYPE`, сервер отправляет свои письма так, как описывают переменные. Настройки, сохранённые в Admin Dashboard в разделе **Настройки**, затем **Уведомления > Email**, не используются, а эта страница показывает новые только для чтения, каждое поле вместе с переменной, которая его задаёт. Оставьте `GLOBAL_EMAIL_SERVER_TYPE` пустой, чтобы вместо этого настроить почту в Admin Dashboard. Конфигурации SMTP проектов это не затрагивает.

| Переменная | Значение Helm | Что в ней |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`, `sendgrid`, `amazon-ses`, `mailgun`, `postmark` или `resend`. Только когда она задана, OneUptime читает остальные переменные |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | Адрес, с которого приходит каждое письмо |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | Имя, от которого приходит каждое письмо. Обязательно для `custom-smtp` и `sendgrid` |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp` (и когда она пуста) или `microsoft-graph`, чтобы отправлять через Microsoft Graph с приложением OAuth |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | Почтовый сервер, например `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | Его порт, например `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | `true`, чтобы отправлять только по зашифрованному соединению с действительным сертификатом, или `false` (и когда она пуста) |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password` (и когда она пуста), `oauth` или `none` |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | Почтовый ящик, под которым выполняется вход, в том числе для `oauth`. Оставьте его и пароль пустыми, чтобы отправлять без входа |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password` или Secret, указанный в `email.existingSecret.name` | Его пароль |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials` (и когда она пуста) или `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | Идентификатор клиента приложения OAuth |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret` или Secret, указанный в `email.existingSecret.name` | Его секрет клиента; для `jwt-bearer` — его закрытый ключ в формате PEM |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | Его URL токена |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | Его scope |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey` или Secret, указанный в `email.existingSecret.name` | API-ключ SendGrid |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key` (и когда она пуста) или `server-iam-role`, чтобы входить с ролью IAM сервера |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | Идентификатор ключа доступа |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey` или Secret, указанный в `email.existingSecret.name` | Его секретный ключ доступа |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | Регион, в котором подтверждён ваш отправитель, например `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey` или Secret, указанный в `email.existingSecret.name` | API-ключ Mailgun |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | Домен отправки, например `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us` (и когда она пуста) или `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken` или Secret, указанный в `email.existingSecret.name` | Серверный API-токен Postmark |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey` или Secret, указанный в `email.existingSecret.name` | API-ключ Resend |

Используются только те переменные, которые читает тип сервера: переменные `GLOBAL_EMAIL_SMTP_` для `custom-smtp` и собственные переменные провайдера для этого провайдера. Журнал сервера и Admin Dashboard называют любую другую заданную переменную неиспользуемой.

В Helm задайте их в разделе `email` ваших values. Чтобы пароль или ключ не попал в values, которые Helm сохраняет с каждым релизом, положите его в свой Secret и укажите этот Secret в `email.existingSecret.name`. Чарт читает его из ключа, указанного в `email.existingSecret.key`, а иначе из ключа, названного по нему: `smtpPassword`, `smtpOAuthClientSecret`, `sendgridApiKey`, `amazonSesSecretAccessKey`, `mailgunApiKey`, `postmarkServerToken` или `resendApiKey`.

```bash
kubectl create secret generic oneuptime-email --namespace oneuptime \
  --from-literal=smtpPassword=YOUR_SMTP_PASSWORD
```

```yaml
email:
  serverType: custom-smtp
  fromEmail: alerts@example.com
  fromName: OneUptime
  smtp:
    host: smtp.example.com
    port: 587
    requireTls: true
    username: alerts@example.com
  existingSecret:
    name: oneuptime-email
```

Чарт отклоняет другие значения `email` без `email.serverType`, настройки без пароля или ключа, который они читают, пароль или ключ, заданный и в values, и в Secret, а также Secret, из которого настройки ничего не читают. В Terraform задайте те же значения в `helm_release`, а пароль или ключ передайте как секретное значение.

В Docker Compose задайте параметры `GLOBAL_EMAIL_` в `config.env`, затем выполните `npm run start`, чтобы пересоздать контейнеры.

OneUptime читает переменные при запуске. Если какая-то из них неверна, например порт, который не является числом, или отсутствующий пароль, сервер не отправляет писем, пока это не исправлено; журнал сервера, настройки почты в Admin Dashboard и контрольный список на `/admin/setup` называют переменную. Пароли и ключи никогда не показываются. Чтобы изменить настройки, измените переменные и перезапустите OneUptime: Admin Dashboard их не меняет.

## Посмотреть, что отправил сервер

На самостоятельно размещённом сервере раздел **Настройки > Уведомления > Email** в Admin Dashboard заканчивается карточкой **Журнал писем**. В ней видно каждое письмо, которое сервер отправил через свои настройки вне проектов, например для сброса пароля, со ссылкой для входа или с приглашением, и каждое письмо, которое он не смог отправить, в том числе письма проектов: кому, когда, что это было и что ответил почтовый сервис.

- Включите **Только неотправленные письма**, чтобы видеть только письма, которые не ушли.
- Отправленное письмо проекта находится в журналах самого проекта, а не здесь. Письмо, отправленное через собственный почтовый сервер проекта, здесь не появляется никогда.
- Журнал никогда не хранит само письмо: сброс пароля или ссылка для входа впускает любого, у кого она есть. Ссылка в теме сохраняется как `[link]`.
- Читать его могут только главные администраторы. Каждое письмо хранится 30 дней.

## Read bounces and spam complaints

A mail service taking an email is not the email arriving: a mailbox deleted after its owner left bounces it later, and a subscriber who no longer wants status page emails marks one as spam. Point the server's mail service at OneUptime and it reads both:

- The email's row in its project's **Email Log** moves from **Success** to **Delivered**, **Bounced**, with what the recipient's mail server answered, or **Marked as Spam**.
- A bounced address joins **Addresses the mail server refused** on **Settings > Notifications > Emails**, and leaves it once an email to it is delivered.
- **OneUptime Health > Delivery** counts each bounce as an email that was not delivered, with its SMTP reply code.
- The **Bounces and Spam Complaints** card on **Settings > Notifications > Emails** shows the last 24 hours' bounce and complaint rates. OneUptime Health warns when the complaint rate passes 0.1% or the bounce rate reaches 5% (at least five bounces), the rates Amazon SES reviews an account at, and says to fix it at 0.5% and 10%, where SES may pause the account and every email fails.

Only the server's own mail service is read. An email sent through a project's own mail server, through Microsoft Graph, or before this was set up keeps **Success**. A soft bounce, such as a full mailbox, is not read: the mail service tries again.

To set it up, copy the mail service's address from **Event URLs** on the card, such as `https://oneuptime.example.com/api/notification/email/events/sendgrid`, then:

| Mail service | In the mail service | Save under **Edit Email Events** |
| --- | --- | --- |
| Amazon SES | Create an SNS topic, and send the identity's or configuration set's bounce, complaint and delivery notifications to it. Save its ARN here first, then subscribe the address to the topic over HTTPS: OneUptime confirms the subscription. | The topic's ARN, in **Amazon SNS Topic ARNs**. |
| SendGrid | **Settings > Mail Settings > Event Webhook**: the address as the Post URL, with Delivered, Bounced and Spam Reports, and **Signed Event Webhook Requests** on. | The **Verification Key** SendGrid shows. |
| Mailgun | **Sending > Webhooks**: the address for Delivered Messages, Permanent Failure and Spam Complaints. | The **HTTP webhook signing key**. |
| Postmark | The server's **Webhooks**: the address with a username and password of your own in it, such as `https://name:password@oneuptime.example.com/...`, for Delivery, Bounce and Spam Complaint. | The same username and password. |
| Resend | **Webhooks**: the address, for `email.delivered`, `email.bounced` and `email.complained`. | The webhook's **Signing Secret**, starting with `whsec_`. |

An event that is not signed with what you saved is refused, and so is every event of a mail service with nothing saved: the server's log says why, once a minute. Mailgun's signing key, Resend's signing secret and the Postmark password are stored encrypted. SendGrid's verification key is a public key, and a topic's ARN is not a secret.

## Узнавать, когда почта или зонды перестают работать

Когда почта сервера перестаёт работать, ни один глобальный зонд не присылает отчёты, глобальный зонд начинает отставать (его мониторы проверяются, а сетевые устройства опрашиваются реже, чем задано) или App-реплики перестают передавать зондам их работу (несколько минут подряд отвечают «занято» на большинство их запросов на работу), OneUptime уведомляет главных администраторов, а когда всё снова в порядке, — ещё раз. Сервер, у которого все зонды пользовательские, тоже получает уведомления об App-репликах. Куда, выберите в карточке **Уведомления о сбоях** на той же странице:

- **Push на устройства главных администраторов** отправляет push-уведомление на каждое устройство, на котором главный администратор вошёл в приложение OneUptime. Оно включено, пока вы его не выключите.
- **Отправлять SMS на этот номер** отправляет SMS через собственные настройки SMS сервера.
- The **Admin Notification Email** hears about everything but email itself.
- When none of these takes a message, such as on a new server whose push reaches no device yet, each master admin's own email address gets it, unless it is about email.

A message never goes through the channel that stopped, so a message about email never goes by email, and never through a channel the server can't send through right now. A change is told at most once an hour for each, and a thing that stays broken once a day, with for how long. Project members are never told.

Сообщение об App-репликах называет их, говорит, как долго они отказывают зондам в работе и скольким зондам. О том, что работа снова раздаётся, сообщается только тогда, когда полчаса ни одна реплика не отказывала, поэтому о реплике, которая то останавливается, то снова работает, сообщается один раз. Состояние OneUptime в панели администратора показывает их в разделе **Раздача работы зондам** с временем начала в вашем часовом поясе и в вашем формате времени.

A [custom notification channel](/docs/self-hosted/custom-notification-channels#when-a-channel-stops-delivering) that is on and stops delivering pages is told of too, the **Email уведомлений администратора** included, and once more when the channels deliver again. The message names the channel and why, such as HTTP 503, never its URL.

OneUptime tells them too, the same way, when a global Runner stops heartbeating. The message names the one that went offline, or says how many did, and whether runbook steps still run on another global Runner. A global Runner counts as offline once it has not heartbeated for 5 minutes, never for the minutes OneUptime itself was down, and as back once it heartbeats again, 6 minutes after it went offline at the soonest, so one that keeps stopping and starting is told of once. See [When a global Runner stops heartbeating](/docs/runbooks/agents#when-a-global-runner-stops-heartbeating).

OneUptime tells them too, the same way, when a global probe stops reporting while another still reports, and once more when they all report again. The message names the probe, says for how long it has not reported, and how many of its monitors no other probe checks. A global probe counts as stopped once it has not reported for 3 minutes, never for the minutes OneUptime itself was down, and each one is named once when it stops, then once a day while it stays stopped. One that no monitor uses and that stopped more than 30 days ago is not told of at all. OneUptime Health in the Admin Dashboard names each one, with when it last reported, in your time zone and on your clock. See [Diagnosing a Disconnected Probe](/docs/probe/custom-probe#диагностика-отключённого-зонда).

The server's own SMS, phone calls, push notifications, WhatsApp and Telegram are told of too when they stop going out, never through the one that stopped. A message about SMS or calls gives Twilio's error code and what it means.

A backup that fails, or none made for a week, is told of too, as **Server Setup** in the Admin Dashboard says it, and so is anything else OneUptime Health finds to fix: once two checks have seen it, once a day while it stays, and once it is fixed, with how long it lasted. What a capacity email already told every master admin is not emailed to them again.

Under its choices, the card lists everything it tells, when it last did, and where its next message goes. It says how many devices push reaches, and warns when nobody would be told that email stopped. **Send Test** sends a test through every way chosen, and says what each did.

### A weekly summary

On Monday mornings, between 08:00 and 09:00 server time, each master admin and the **Admin Notification Email** get one email that sums up the week of OneUptime Health:

- each day's health score: the share of its checks with nothing to fix;
- what is still open, and what opened and cleared in the week, what needs fixing first and then the longest: five of them, each with a link to the page it is fixed on, and a link to OneUptime Health for the rest;
- what runs out within 30 days at its rate, such as a ClickHouse disk or Valkey's memory;
- a newer release of OneUptime, when one is out.

It is sent only when there is something to say: a week with nothing open, nothing that opened or cleared and nothing running out sends nothing. To stop it, turn **Weekly Health Digest** off on the **Outage Notifications** card. Until a master admin chooses, it is on for a self-hosted server and off on OneUptime Cloud.

### Send them somewhere else too

Under **Alert Destinations**, below the **Outage Notifications** card, add up to 10 places every outage notification also goes, so the people who look after OneUptime hear of it where they already work:

- **Webhook**: each event is posted as JSON to the URL, signed with a shared secret. See [A webhook's events](#a-webhooks-events).
- **Slack** and **Microsoft Teams**: a channel's incoming webhook, or the URL of a Teams workflow that posts to one. The message says what the email says, with links to OneUptime Health and to the guide.
- **PagerDuty**: the Events API v2 integration key of a service, in the US or EU region. Each thing opens one incident, resolved when it is over.
- **Opsgenie**: the key of a team's API integration, in the US or EU region. Each thing opens one alert, closed when it is over.
- **Another OneUptime or OneUptime Cloud**: its URL and an API key of the project to open alerts in.
- **A project on this server**.

Prefer another OneUptime or OneUptime Cloud to a project on this server. When this server is down, a project on it is down too, and it pages its on-call through this server's own email, SMS, calls and push. So a project on this server is never sent a message about what would stop it paging: this server's email, SMS, calls, push, WhatsApp, Telegram, custom notification channels, background work, Valkey or PostgreSQL connections.

A OneUptime project gets an alert for each thing, at the project's most severe alert severity, labelled `oneuptime-server`, so the project's alert on-call rules can page whoever they name for that label. Give an on-call policy's ID to page that policy too. The alert is resolved when the thing is over.

A destination that does not take a message keeps no other from getting it. When one destination took it, the master admins' own email does not get it. A resolve that a destination does not take is sent again 5 minutes later. **Send Test** on a destination's row sends it a test, resolved at once where it opens an incident or an alert, and says whether it arrived and, if not, what the receiver answered.

#### A webhook's events

Each event is a `POST` of JSON:

```json
{
  "event": "opened",
  "findingKey": "clickhouse-disk-default",
  "level": "fix",
  "title": "ClickHouse disk",
  "words": "The disk default is 93% full.",
  "fix": "Give the disk more space, or turn on automatic pruning.",
  "adminUrl": "https://oneuptime.example.com/admin/health/clickhouse",
  "guideUrl": null,
  "server": "oneuptime.example.com",
  "at": "2026-12-05T10:00:00.000Z",
  "openedAt": "2026-12-05T09:50:00.000Z"
}
```

- `event` is `opened`, `reminder` (once a day while the thing lasts), `cleared` or `test`.
- `findingKey` names the thing: a finding of OneUptime Health, or `outage:` and what stopped, such as `outage:email`.
- `level` is `fix` or `warn`. `fix` says what to do, and is empty when `words` says it.
- `adminUrl` opens the page where the thing is fixed, or OneUptime Health. `guideUrl` opens its guide, or is `null`.
- The `X-OneUptime-Event` header names the event too, such as `server-alert.opened`.
- The `X-OneUptime-Signature` header is `sha256=` and the HMAC-SHA256 of the body, in hex, keyed with the shared secret. Check it against the body as it arrived before you act on the event:

```javascript
const crypto = require("crypto");

function isFromOneUptime(rawBody, signatureHeader, secret) {
  const expected =
    "sha256=" +
    crypto.createHmac("sha256", secret).update(rawBody).digest("hex");

  return (
    typeof signatureHeader === "string" &&
    signatureHeader.length === expected.length &&
    crypto.timingSafeEqual(Buffer.from(signatureHeader), Buffer.from(expected))
  );
}
```

Answer with a 2xx once you have the event. A receiver that answers 429 or a 5xx is sent it again, at most twice, after 1 second and then 2, or after its `Retry-After` when it gives one, up to 5 seconds.

## Устранение неполадок

Если тестовое письмо не отправлено, вы сразу увидите причину. Для любого другого письма откройте вкладку **Электронная почта** в **Настройки проекта > Уведомления > Журналы уведомлений** и выберите **Просмотреть сообщение о статусе** в его строке.

:::details "Amazon SES needs a verified identity in …"
**Email отправителя** или его домен не подтверждён в регионе, указанном в конфигурации, либо учётная запись находится в песочнице SES, а получатель не подтверждён. Подтвердите адрес в этом регионе или запросите производственный доступ.
:::

:::details "Amazon SES does not recognize the access key" или "did not accept the request's signature"
Проверьте **Идентификатор ключа доступа**, что ключ активен в IAM и что **Секретный ключ доступа** — тот, что был создан вместе с ним. Подпись также отклоняется, если часы сервера идут неправильно.
:::

:::details "The access key may not send with Amazon SES"
Политика пользователя IAM не разрешает `ses:SendEmail` для вашего удостоверения. Добавьте политику, приведённую выше.
:::

:::details "This server has no AWS credentials"
Сервер входит со своей ролью IAM, но AWS не выдаёт ему учётных данных. Запустите его от имени роли, как показывает [Вход с ролью IAM сервера](#вход-с-ролью-iam-сервера), а затем перезапустите поды или задачи OneUptime: под получает настройки своей роли при запуске. В Docker на Amazon EC2 сообщение также говорит, когда ограничение переходов метаданных инстанса слишком низкое.
:::

:::details "This server's IAM role may not send with Amazon SES" или "did not let this server assume the role"
Политика роли не разрешает `ses:SendEmail` для вашего удостоверения: добавьте политику, приведённую выше. Или в Amazon EKS политика доверия роли не разрешает `sts:AssumeRoleWithWebIdentity` для OIDC-провайдера вашего кластера и сервисного аккаунта OneUptime.
:::

:::details "This role lets OneUptime sign in without this config's external ID" или "This role is in this OneUptime's own AWS account"
OneUptime не отправляет через эту роль, как описано в разделе [Вход с ролью IAM в вашем аккаунте AWS](#вход-с-ролью-iam-в-вашем-аккаунте-aws). Добавьте в политику доверия роли условие `sts:ExternalId`, которое показывает блок **Настроить роль в AWS** конфигурации, или создайте роль в своём аккаунте AWS, затем отправьте тестовое письмо.
:::

:::details "Mailgun has no domain … in its US region"
Домен находится не в том регионе, куда отправляет конфигурация. Проверьте **Домен** и выберите для **Регион** значение `EU`, если домен был создан там.
:::

:::details "is not a confirmed sender signature in Postmark" или "is not a verified domain in Resend"
Подтвердите **Email отправителя** как отправителя или подтвердите его домен в панели управления провайдера.
:::

:::details "did not accept the API key" или "did not accept the server API token"
Проверьте ключ в конфигурации: ключу SendGrid нужен доступ Mail Send, ключ отправки Mailgun работает только для своего домена, Postmark нужен токен сервера, а ключу Resend — право отправки.
:::

## Дальнейшие шаги

:::cards
- [SMTP](/docs/emails/smtp): Отправлять почту через собственный почтовый сервер или Microsoft 365 вместо провайдера.
- [Подписчики и объявления](/docs/status-pages/subscribers): Отправлять письма подписчикам страницы статуса через конфигурацию SMTP проекта.
:::
