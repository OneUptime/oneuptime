# Доступ к частной сети

OneUptime отказывается отправлять некоторые исходящие запросы на хосты, которые разрешаются в частный диапазон, диапазон loopback или link-local. Если вы пробовали направить рабочий процесс на внутренний инструмент, вы видели сообщение:

> Webhook URL resolves to a private, loopback, or link-local address and is not allowed

Для облачного продукта такое поведение по умолчанию правильно: там зарегистрироваться может кто угодно, а цель вебхука — недоверенный ввод. В самостоятельно размещённом экземпляре оно мешает самому обычному делу: отправить оповещение в самостоятельно размещённый Mattermost, Jira или систему заявок, которая существует только в вашей собственной сети.

Эта страница объясняет, как разрешить это — осознанно и узко. Решают три переключателя, каждый для своего вида соединений, и настраиваются они на разных машинах:

| Что вы хотите достигать внутри сети | Где находится настройка | По умолчанию при самостоятельном размещении |
| --- | --- | --- |
| Рабочие процессы, вебхуки проекта, пользовательские вебхуки дежурств | Окружение **API-сервера** | Частные адреса запрещены |
| Источники данных, поставщики LLM, SMTP-серверы, обнаружение OIDC и другие соединения | Окружение **API-сервера** | Частные адреса разрешены |
| **Мониторы** API, Website, Внешняя страница статуса и Пользовательский код JavaScript | Собственное окружение **зонда** | Частные адреса запрещены |

```mermaid title="Три переключателя, каждый для своего вида соединений"
flowchart LR
    subgraph Server["Сервер OneUptime"]
        direction TB
        Webhooks["Рабочие процессы<br/>и вебхуки"]
        Outbound["Источники данных,<br/>поставщики LLM,<br/>SMTP и другие<br/>соединения"]
    end
    subgraph Probe["Каждый зонд"]
        Monitors["Мониторы API, Website,<br/>External Status Page и<br/>Custom JavaScript Code"]
    end
    Private["Ваша частная сеть"]
    Webhooks -->|"по умолчанию<br/>выключено"| Private
    Outbound -->|"по умолчанию<br/>включено"| Private
    Monitors -->|"по умолчанию<br/>выключено"| Private
```

Сетевые типы мониторов, такие как Ping, Port, SSL-сертификат, DNS, DNSSEC, SNMP / Сетевое устройство, SQL-запрос, Состояние базы данных, Synthetic и Network Path, используют собственные транспорты. Настройка на этой странице управляет HTTP-транспортами, которые возвращают проекту произвольное содержимое ответа: мониторами API, Website, Внешняя страница статуса и Пользовательский код JavaScript.

:::cards
- [Вебхуки и рабочие процессы](#вебхуки-и-рабочие-процессы): Разрешите вебхуку отправлять запросы в вашу сеть.
- [Другие исходящие соединения](#другие-исходящие-соединения): Источники данных, поставщики LLM и почтовые серверы.
- [Зонда и мониторы](#зонда-и-мониторы): Позвольте зонде проверять частные сайты.
- [Проверка работы](#проверка-работы): Прочитайте, какой переключатель называет отказ.
:::

## Что заблокировано и что можно разблокировать

Заблокированные цели делятся на два уровня.

| Уровень | Диапазоны | Можно ли разрешить? |
| --- | --- | --- |
| **Частный** | RFC-1918 (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), CGNAT (`100.64.0.0/10`), IPv6 unique-local (`fc00::/7`) и site-local (`fec0::/10`) | Да |
| **Запрещённый** | Loopback (`127.0.0.0/8`, `::1`), неуказанный адрес, link-local (`169.254.0.0/16`, `fe80::/10`), multicast, зарезервированные, broadcast, а также имена `localhost` и `metadata.google.internal` | Только если указать точный хост или CIDR в списке разрешённых для вебхуков. Для мониторов — никогда. |

Эндпоинт облачных метаданных `169.254.169.254` находится на запрещённом уровне не случайно. На облачной виртуальной машине он выдаёт IAM-учётные данные экземпляра всему, что может выполнить HTTP-запрос с этой машины, поэтому никакая общая настройка его никогда не откроет.

Записи IPv6, внутри которых содержится цель IPv4, — IPv4-mapped (`::ffff:10.0.0.5`), IPv4-compatible (`::10.0.0.5`), NAT64, 6to4, Teredo, — классифицируются по адресу IPv4, к которому они ведут, как бы они ни были записаны, поэтому с их помощью нельзя протащить запрещённый адрес через разрешение для частного уровня.

## Вебхуки и рабочие процессы

Эти назначения охвачены, потому что цель — URL, который написал аутентифицированный участник вашего проекта:

- Компоненты **API** в рабочих процессах (GET / POST / PUT / PATCH / DELETE)
- Компонент **Mattermost** в рабочих процессах
- HTTP-запросы, которые выполняет компонент рабочего процесса **Custom JavaScript**
- Уведомления вебхуков проекта (инциденты, оповещения, мониторы, дежурства, плановое обслуживание, события страниц статуса)
- **Пользовательские вебхуки** дежурств
- Подписчики-вебхуки страниц статуса, которых ваша команда добавляет из панели управления, с ключом API или рабочим процессом

**Не** охвачены и никогда не будут: **подписчики-вебхуки, подписавшиеся на странице статуса**. Любой посетитель публичной страницы статуса может оформить такую подписку, поэтому ослабление этого назначения позволило бы кому угодно в интернете заставить ваш сервер отправлять POST-запросы в вашу частную сеть. Их вебхуки отправляются только на публичные адреса, даже после того как кто-то из вашей команды отредактирует такого подписчика. Это не настраивается.

Исходящие соединения, которые не являются вебхуками, — внешние источники данных, поставщики LLM, SMTP-серверы (настройки SMTP проекта и компонент рабочего процесса **Email**), эндпоинты токенов SMTP OAuth, обнаружение OIDC и HTTP-шаги runbook-ов, — управляются отдельно, через `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, и при самостоятельном размещении уже разрешают частные диапазоны. См. [Другие исходящие соединения](#другие-исходящие-соединения).

### Настройка API-сервера

Задайте одну или обе переменные на API-сервере и перезапустите его. По умолчанию они выключены, поэтому экземпляр, где не задана ни одна из них, ведёт себя ровно так же, как раньше.

| Переменная | Значение Helm | Что разрешает |
| --- | --- | --- |
| `ALLOW_PRIVATE_NETWORK_WEBHOOKS` | `webhooks.allowPrivateNetwork` | Весь частный уровень, если задано `true`. |
| `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` | `webhooks.privateNetworkAllowlist` | Перечисленные в ней хосты и CIDR, на каком бы уровне они ни были. |

:::tabs
@tab Docker Compose
```bash title="config.env"
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
PRIVATE_NETWORK_WEBHOOK_ALLOWLIST=mattermost.internal,*.svc.cluster.local,10.20.0.0/16
```
@tab Kubernetes
```yaml title="values.yaml"
webhooks:
  allowPrivateNetwork: true
  privateNetworkAllowlist: "mattermost.internal,10.20.0.0/16"
```
:::

В Docker Compose в `config.env` есть строка `ALLOW_PRIVATE_NETWORK_WEBHOOKS=false`: измените её, а не добавляйте вторую, затем выполните `npm run start`. В Kubernetes обновите релиз.

Записи списка разрешённых можно разделять запятыми, пробелами или переводами строк, и каждая может быть:

- именем хоста — `mattermost.internal`
- шаблоном — `*.svc.cluster.local` (совпадает с поддоменами, но не с самим суффиксом)
- адресом IPv4 или IPv6 — `10.20.30.40`, `fd00::1`
- CIDR — `10.20.0.0/16`, `fd12:3456::/32`

Схема, порт, путь или данные пользователя в записи отбрасываются, поэтому можно просто вставить URL вебхука, который у вас уже есть.

Имени хоста из списка разрешённых доверяют **без проверки DNS** — в этом и смысл его указания, ведь ожидается, что оно разрешится в то, что список блокировки отклонил бы. Запись с адресом сравнивается с литералом в URL и с каждым адресом, который для него возвращает DNS.

> [!CAUTION]
> **Никогда не добавляйте в список разрешённых `169.254.169.254` или любой диапазон, который его содержит.** На облачной виртуальной машине это даёт каждому участнику проекта IAM-учётные данные вашего экземпляра.

## Другие исходящие соединения

Вторая защита охватывает исходящие соединения, цель которых выбирает участник проекта, но которые не являются вебхуками:

- внешние источники данных (соединения PostgreSQL, MySQL, SQL Server, ClickHouse, Elasticsearch и REST API), соединения событий безопасности, например Splunk, и потоки threat intel
- поставщики LLM, в том числе самостоятельно размещённые Ollama или vLLM
- SMTP-серверы — настройки SMTP проекта и компонент рабочего процесса **Email**, — а также URL токенов OAuth для SMTP и рабочих процессов
- обнаружение OIDC для единого входа
- проверка собственных доменов страниц статуса и панелей
- HTTP-шаги runbook-ов
- URL API Grafana OnCall, из которого читает импорт (**Настройки проекта** > **Расширенный** > **Импорт из другого инструмента**)

Эта защита работает наоборот по сравнению с настройками вебхуков. При самостоятельном размещении она по умолчанию **разрешает** частный уровень, потому что база данных, почтовый сервер или сервер моделей, к которым подключаются эти соединения, обычно находятся в вашей собственной сети. Запрещённый уровень — loopback, link-local и эндпоинт облачных метаданных — запрещён в любом случае, и списка разрешённых для него нет.

`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` делает её строже. Задайте `true`, чтобы запретить частный уровень и для этих соединений, например когда проекты в вашем экземпляре принадлежат людям, которые не должны достигать вашей внутренней сети:

:::tabs
@tab Docker Compose
```bash title="config.env"
DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true
```
@tab Kubernetes
```yaml title="values.yaml"
outboundConnections:
  blockPrivateNetwork: true
```
:::

Эта настройка не применяется к глобальному поставщику LLM, которого настраивает администратор, а не проект (переменными `GLOBAL_LLM_PROVIDER_*`, значением `vllm.globalProvider` в чарте Helm или в приложении «Панель администратора» в разделе **Настройки** > **Глобальные LLM-провайдеры**): такой поставщик по-прежнему может достигать частных адресов, хотя loopback и link-local для него тоже остаются запрещёнными.

Включает её значение `true`, написанное в любом регистре; любое другое значение оставляет её выключенной, и OneUptime записывает в журнал предупреждение с этим значением. В экземпляре с `BILLING_ENABLED=true` она включена всегда, что бы вы ни задали. Она не меняет, какие цели разрешают настройки вебхуков выше или настройка зондов ниже; каждый барьер настраивается сам по себе. Зато она меняет формулировку отказов, в том числе для вебхуков и запросов рабочих процессов: когда она включена, о запрещённом имени хоста сообщается без указания того, во что оно разрешилось (см. [Проверка работы](#проверка-работы)).

В Docker Compose в `config.env` есть строка `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=false` (добавьте её, если ваш `config.env` старше). Измените эту строку на `true`, а не добавляйте вторую, затем выполните `npm run start`, чтобы контейнеры пересоздались с новым значением; `docker compose restart` не перечитывает `config.env`. В Kubernetes задайте её в файле values и обновите релиз; чарт передаёт её подам приложения и воркера.

Когда она включена, о запрещённом имени хоста сообщается без указания того, во что оно разрешилось, например _"LLM provider host ollama.internal could not be reached."_ Имя, которое не разрешается вовсе, получает то же сообщение, поэтому участники проекта не могут с помощью этих полей выяснить, какие внутренние имена существуют. Адрес, введённый как IP, по-прежнему называется вместе с причиной, например _"LLM provider host 10.0.4.12 is not allowed: private network address."_ При `LOG_LEVEL=DEBUG` приложение записывает в лог адрес, в который разрешилось каждое запрещённое имя.

За исходящим прокси соединения по HTTP идут через него, как и вебхуки: источники данных и соединения событий безопасности, которые читаются по HTTP, потоки threat intel, поставщики LLM, URL токенов OAuth, единый вход через OIDC, внешние календари, MCP-серверы, резервные копии, проверка собственных доменов, HTTP-шаги runbook-ов и импорт из Grafana OnCall используют прокси из `HTTPS_PROXY`, `HTTP_PROXY` или `ALL_PROXY`, задан ли он адресом или именем хоста. Имя пользователя или пароль с символом, который зарезервирован в URL, например `@`, `:` или `%`, записываются в процентной кодировке, как в `http://user:p%40ss@proxy.internal:3128` для пароля `p@ss`, а OneUptime выполняет вход с раскодированным значением. OneUptime всё так же сначала проверяет адрес и никогда не выполняет перенаправления, но имя разрешает и соединение устанавливает прокси, поэтому запретите link-local адреса назначения на самом прокси, прежде всего `169.254.169.254`. Собственные запросы сервера к сервисам, с которыми он работает, тоже идут через прокси: почта через Amazon SES, Mailgun, Postmark, Resend, SendGrid и Microsoft Graph, SMS и звонки через Twilio, push-уведомления в мобильное приложение и в браузеры, вход через Google и Microsoft, встречи в Zoom, Google Meet и Microsoft Teams, Google SecOps, облачные маркетплейсы и AWS STS для собственной роли AWS сервера. Бот Microsoft Teams тоже ходит через прокси: когда получает ключи, которыми проверяет каждое сообщение из Teams, когда получает свои токены от Microsoft и когда отвечает. Когда прокси отклоняет запрос, ошибка говорит об этом и приводит ответ прокси (`407`, если он не принял имя пользователя и пароль), но никогда не называет сам прокси. К хосту из `NO_PROXY` OneUptime подключается напрямую, а там, где он проверяет адрес, по проверенному адресу: перечислите там свои внутренние хосты по имени, по суффиксу вроде `.corp.example` или по диапазону адресов вроде `10.0.0.0/8`. Собственный клиент Twilio читал только `HTTP_PROXY`: если задан только он, SMS и звонки по-прежнему идут через него, а сервер один раз пишет в журнал, что остальные его HTTPS-запросы идут напрямую. Служба метаданных экземпляра EC2 и агенты ECS и EKS Pod Identity, которые выдают серверу его собственные учётные данные AWS, отвечают только этой машине, поэтому к ним всегда обращаются напрямую. Соединения с базами данных и SMTP, а также Git-серверы всегда подключаются напрямую, без прокси.

## Behind an outbound proxy

Set the proxy in one place:

:::tabs
@tab Docker Compose
```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```
@tab Kubernetes
```yaml title="values.yaml"
outboundProxy:
  httpsProxy: http://proxy.corp.example:3128
  httpProxy: http://proxy.corp.example:3128
  noProxy: .corp.example,10.0.0.0/8
```
:::

On Docker Compose, the app and the global Runner take them, and so do the worker, the critical worker and the telemetry writer of the scale overlay. The probe takes `GLOBAL_PROBE_1_HTTPS_PROXY_URL` and the settings beside it, and the Docker daemon a proxy of its own: see [Behind an outbound proxy](/docs/installation/docker-compose#behind-an-outbound-proxy). Run `npm start` after you change them. On Kubernetes, the chart sets them on every pod that runs OneUptime's code, the global Runner and the probes included: see [Behind an outbound proxy](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#behind-an-outbound-proxy) in the chart's reference.

OneUptime's own services are always reached directly, whatever `NO_PROXY` says, so you do not list them there. They are the hosts that `SERVER_APP_HOSTNAME`, `SERVER_HOME_HOSTNAME`, `DATABASE_HOST`, `CLICKHOUSE_HOST`, `VALKEY_HOST` and `TELEMETRY_WRITER_URL` name, and every Kubernetes Service: a name that ends in `.svc`, or in `.svc.cluster.local` (`.svc.` and your cluster's domain, when it has another). This machine (`localhost`, `127.0.0.1` and `::1`) is reached directly too, unless the proxy runs on it. List your other internal hosts in `NO_PROXY`, such as an API that a webhook or a Runbook HTTP step calls.

To see what the server uses, open the Support Bundle in the Admin Dashboard. Its `outboundProxy` names the proxy by host and port, never its user name or password, and lists the hosts reached directly whatever `NO_PROXY` says.

To see what gets through, open **Network & domains** under **Состояние OneUptime** in the Admin Dashboard and choose **Run again**. Its **Outbound** card connects to each service your settings use, the way OneUptime's own requests do, and says for each whether it went directly or through the proxy, and what stopped it: a name that does not resolve, a firewall that refuses or drops the connection, the proxy refusing the tunnel (`407` when it did not take the user name and password), or a certificate signed by an authority the server does not trust.

## Trust your own certificate authority

OneUptime refuses a server whose certificate your own certificate authority signed until it trusts that authority: an internal webhook, an SMTP relay, an SSO provider, a site a probe monitors, or a proxy that inspects TLS. Give it the authority's certificate, in PEM form, with one setting:

:::tabs
@tab Docker Compose
```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```
@tab Kubernetes
```yaml title="values.yaml"
ssl:
  trustedCaBundle:
    existingConfigMap: corp-ca
    key: ca.crt
```
:::

On Docker Compose, the file is on the server, and Docker Compose mounts it in every container that runs OneUptime's code: see [Trust your own certificate authority](/docs/installation/docker-compose#trust-your-own-certificate-authority). Run `npm start` after you set it. On Kubernetes, the chart mounts the ConfigMap, or the Secret that `existingSecret` names, in every pod that runs OneUptime's code, the global Runner and the probes included. `pem` takes the certificates themselves instead: see [Trust your own certificate authority](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#trust-your-own-certificate-authority) in the chart's reference. Either way, OneUptime trusts your certificate authorities besides the public ones, and so do the browsers of synthetic monitors.

`NODE_EXTRA_CA_CERTS` in `config.env` reaches no container. Turning certificate checks off, with `NODE_TLS_REJECT_UNAUTHORIZED=0` or the chart's `ssl.skipVerification`, lets anyone on the network read and change what OneUptime sends. **OneUptime Health** in the Admin Dashboard flags it, and names the setting above for your installation.

## Зонда и мониторы

Затронуты четыре типа мониторов: **API**, **Веб-сайт**, **Внешняя страница статуса** и **Пользовательский код JavaScript**. На стандартном зонде они могут достигать публичных HTTP(S)-целей, но отклоняют частное адресное пространство. Мониторы API, Website и Внешняя страница статуса проверяют и закрепляют результаты DNS для каждого соединения и заново проверяют каждое перенаправление; Пользовательский код JavaScript применяет ту же политику адресов в мосте своей песочницы.

Переключатель читает **процесс зонда из собственного окружения**, а не из окружения API-сервера, и его читает каждый зонд: поставляемые с Docker Compose, развёртываемые чартом Helm и любой [собственный зонд](/docs/probe/custom-probe), который вы запускаете сами. Тот, кто развёртывает зонд, управляет его окружением и знает, какую сеть этот зонд видит: собственный зонд — обычно другая машина, часто под управлением другого человека, и она никогда не читает конфигурацию API-сервера.

:::tabs
@tab Docker Compose
В `config.env` уже есть строка `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false`: измените эту строку на `true`, а не добавляйте вторую, потому что, когда переменная встречается дважды, побеждает более поздняя строка. Затем выполните `npm run start`, который пересоздаёт контейнеры с новым значением; `docker compose restart` не перечитывает `config.env`. Эту одну строку читает каждый поставляемый зонд, поэтому она относится к `probe-1` и, если ваш стек запускает вторый зонд, к `probe-2`.

```bash title="config.env"
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
```
@tab Kubernetes
Задайте его для каждого зонда в файле values и обновите релиз. Каждая запись в `probes:` — отдельный зонд, поэтому задайте его на каждой, которая должна достигать частных адресов:

```yaml title="values.yaml"
probes:
  one:
    allowPrivateNetworkMonitors: true
```
:::

На собственном зонде задайте `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` в собственном окружении этого зонда и перезапустите его. Значение должно быть ровно `true`; любое другое, например `TRUE` или `1`, оставляет переключатель выключенным, и зонд сообщает об этом предупреждением при запуске, какое бы значение ни имел `LOG_LEVEL`.

Поставляемые зонды — **глобальные зонды**: они регистрируются с `REGISTER_PROBE_KEY` экземпляра, и их может выбрать любой проект экземпляра. Поэтому включение переключателя на поставляемом зонде позволяет мониторам **каждого проекта экземпляра** достигать через него частных адресов. Обычно именно этого и хочет установка для одной команды. Там, где проекты не должны делить такой доступ, — отдельные команды или клиенты, которых вы размещаете, — оставьте его выключенным на поставляемых зондах и вместо этого разверните частную (собственную) зонд внутри каждой сети, включённую только там.

Есть одно исключение. Зонд, который регистрируется с `REGISTER_PROBE_KEY` и имеет `BILLING_ENABLED=true` в собственном окружении, — глобальный зонд облачного продукта с открытой регистрацией, где зарегистрироваться может кто угодно и все проекты делят глобальные зонды, — остаётся только публичной даже с включённым переключателем и при запуске пишет в лог предупреждение, что не учитывает его. Зонды, поставляемые с Docker Compose и чартом Helm, получают `BILLING_ENABLED` экземпляра автоматически; передайте его и любому другому зонду с `REGISTER_PROBE_KEY`, который вы запускаете для такого экземпляра. Иначе зонд не может узнать, что он глобальный, поэтому глобальный зонд, созданный в приложении «Панель администратора» и запущенный с `PROBE_ID` и `PROBE_KEY`, учитывает переключатель как частный: не включайте его там, если проекты не должны делить сеть этого зонда. Частный зонд учитывает переключатель в любом экземпляре.

Каждый зонд при запуске пишет в лог свою действующую политику частных сетей: включён ли мониторинг частных сетей или выключен, и почему. Значение, которое не учитывается, и глобальный зонд, который переключатель открывает для всех проектов, записываются как предупреждения на любом `LOG_LEVEL`. Обычная строка «включено» или «выключено» и JSON «Probe environment», который фиксирует то же решение в `privateNetworkMonitors`, записываются при `LOG_LEVEL=INFO` — значении по умолчанию в чарте Helm; Docker Compose поставляется с `LOG_LEVEL=ERROR`, поэтому, чтобы увидеть их там, задайте `LOG_LEVEL=INFO`. Сначала проверьте этот лог, если монитор на только что изменённом зонде по-прежнему отклоняется.

Включение **не** открывает loopback, link-local и эндпоинт облачных метаданных. Они остаются запрещёнными на каждом зонде, что важнее всего для зондов, работающих в сети, которая не принадлежит автору монитора.

> [!WARNING]
> Оставьте его выключенным на зондах, которые вы обслуживаете от имени других людей.

Behind an outbound proxy (`HTTPS_PROXY_URL`, `HTTP_PROXY_URL`), a probe sends its monitors' HTTP requests through it, apart from the hosts its `NO_PROXY` names, and a proxy outside your network usually cannot reach a private address. List those hosts in the probe's `NO_PROXY` as you list them for the server: by name, by a suffix such as `.corp.example` or by an address range such as `10.0.0.0/8`. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it. Every monitor on the probe reads the list the same way: see [Connecting through a proxy](/docs/probe/custom-probe#подключение-через-прокси).

## Проверка работы

Запустите рабочий процесс или монитор снова. Если он по-прежнему отклоняется, сообщение об ошибке называет, какой барьер закрыт:

- _"...points to a private network address and is not allowed. Self-hosted instances can allow this by setting `ALLOW_PRIVATE_NETWORK_WEBHOOKS`..."_ — не задана настройка API-сервера.
- _"...is not allowed. This subscriber signed up on the status page, so its webhook must be on the public internet."_ или _"...is not allowed. Use a webhook URL on the public internet."_ на самой странице статуса — вебхук принадлежит подписчику, который подписался на странице статуса, а на такие вебхуки не распространяется ни одна настройка. Вместо этого пусть ваша команда добавит его как подписчика-вебхук: из панели управления, с ключом API или рабочим процессом.
- _"...private network address... Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it."_ — монитор запустил частный (собственный) зонд, и его переключатель выключен. Обратите внимание: он задаётся на зонде, а не на API-сервере.
- _"...private network address... Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it (probes.<name>.allowPrivateNetworkMonitors in the Helm chart). This is a global probe, so that allows it for every project on this instance; otherwise, select a private probe deployed on that network."_ — монитор запустил поставляемый (глобальный) зонд, и его переключатель выключен. Включите его для этого зонда, как описано выше, если каждому проекту экземпляра можно достигать этой сети; иначе выберите для монитора частный зонд.
- _"...Global probes cannot monitor private network addresses. Deploy and select a private probe for this target."_ — монитор запустил глобальный зонд с `BILLING_ENABLED=true` в окружении. Автоматически зарегистрированные глобальные зонды остаются там только публичными, что бы ни говорил их переключатель; разверните частный зонд внутри сети цели и выберите его для монитора.
- _"Monitor target host ... could not be reached."_ — монитор API, Website или Внешняя страница статуса, цель которого — **имя хоста**, сообщает это и когда имя разрешается в запрещённый адрес, и когда не срабатывает DNS, чтобы с помощью монитора нельзя было выяснить, какие внутренние имена существуют. Подробности ошибки, показанные вместе с ним, в обоих случаях упоминают `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS`; какой случай произошёл, они не говорят. Если имя указывает на частный адрес, проверьте в стартовом логе зонда его политику частных сетей; если она выключена, решение то же, что и для сообщений выше. При `LOG_LEVEL=DEBUG` зонд также пишет в лог точную причину для каждого запрещённого имени.
- _"Request URL could not be reached."_ — то же правило для монитора **Пользовательский код JavaScript**: скрипт, который обращается к **имени хоста**, получает это и когда имя разрешается в запрещённый адрес, и когда не срабатывает DNS. При `LOG_LEVEL=DEBUG` зонд пишет в лог точную причину.
- _"Webhook URL could not be reached."_ или, из рабочего процесса, _"Request URL could not be reached."_ — экземпляр работает с `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true` (или `BILLING_ENABLED=true`), поэтому запрещённое **имя хоста** не объясняется: оно либо разрешилось в запрещённый адрес, либо не разрешилось вовсе. При `LOG_LEVEL=DEBUG` приложение или воркер пишут в лог, что именно, и адрес.
- _"...points to a private, loopback, or link-local address and is not allowed."_ — цель находится на запрещённом уровне. Для вебхука укажите точный хост или CIDR в `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`, если это действительно нужно. Для монитора исключений нет.
- _"...hostname could not be resolved via DNS."_ — контейнер не может разрешить имя. Проверьте, что он находится в одной сети с целью.

## Заметки о безопасности

Открытие этого доступа действительно меняет то, к чему можно заставить обращаться ваш экземпляр OneUptime, поэтому стоит подходить к нему осознанно:

- **Предпочитайте список разрешённых общему переключателю.** Указать `mattermost.internal` — гораздо меньшее разрешение, чем открыть все адреса RFC-1918.
- **Любой, кто может создать рабочий процесс или монитор API, Website, External Status Page или Custom JavaScript Code либо добавить подписчика страницы статуса, может достичь всего, что вы разрешили.** Относитесь к членству в этих проектах соответственно.
- **Тело ответа возвращается.** Компонент API в рабочем процессе возвращает статус, заголовки и тело в лог рабочего процесса, поэтому разрешённый хост можно читать, а не только отправлять на него данные.
- **Перенаправления никогда не выполняются** для запросов вебхуков, поэтому разрешённый публичный хост не может перебросить сервер на внутренний хост вторым прыжком.
- **OneUptime подключается к тому адресу, который проверил.** Имя хоста вебхука разрешается один раз, при проверке его URL, и запрос уходит на адрес, одобренный этим разрешением, поэтому имя, которое мгновение спустя отвечает иначе (перепривязка DNS), никогда не получает соединение. TLS по-прежнему проверяет сертификат по имени из URL.
- **Через исходящий прокси подключается сам прокси.** Если API-сервер отправляет запросы через прокси из `HTTPS_PROXY`, `HTTP_PROXY` или `ALL_PROXY` (кроме хостов из `NO_PROXY`), вебхуки по-прежнему идут через него: OneUptime всё так же сначала проверяет адрес и никогда не выполняет перенаправления, но имя разрешает и соединение устанавливает прокси. Запретите частные и link-local адреса назначения на самом прокси, прежде всего `169.254.169.254`.
- **По возможности ограничивайте доступ отдельными зондами, а не всем экземпляром.** Зонд, развёрнутая внутри одной сети, — более узкое разрешение, чем открытие исходящего трафика API-сервера.

## Дальнейшие шаги

:::cards
- [Собственные зонды](/docs/probe/custom-probe): Запустите зонд внутри сети, которую он должен проверять.
- [Настройка рабочих процессов](/docs/workflows/configuration): Что могут достигать и делать шаги рабочих процессов.
- [Поставщики LLM](/docs/ai/llm-provider): Подключите OneUptime AI к модели в вашей сети.
- [Архитектура](/docs/self-hosted/architecture): Какая часть самостоятельно размещённой установки устанавливает каждое соединение.
- [За VPN или брандмауэром](/docs/self-hosted/behind-a-firewall): В обратную сторону: что приходит на ваш сервер извне.
:::
