# Docker Compose

Запустите полноценный бесплатный экземпляр OneUptime на одном Linux-сервере с помощью Docker Compose. Эта страница проведёт вас от чистого сервера до работающего экземпляра, а затем расскажет об HTTPS, подготовке к продакшену, резервных копиях, обновлениях и удалении. Чтобы работать с кодом самого OneUptime, см. [Локальная разработка](/docs/installation/local-development).

:::cards
- [Установка OneUptime](#установка-oneuptime): От чистого сервера до первой учётной записи за пять шагов.
- [Настройка HTTPS](#настройка-https): Пусть OneUptime получит сертификат сам, или поставьте перед ним свой прокси.
- [Чек-лист для продакшена](#чек-лист-для-продакшена): Что решить до прихода реального трафика.
- [Обновление OneUptime](#обновление-oneuptime): Переход на последний релиз.
:::

## Как это работает

Docker Compose запускает каждую часть OneUptime в виде контейнера на вашем сервере. Весь трафик входит через контейнер `ingress`, который направляет его в `app`. Приложение хранит данные в PostgreSQL, ClickHouse и Valkey. Встроенный зонд выполняет проверки ваших мониторов и отправляет результаты обратно через ingress.

```mermaid title="Развёртывание с Docker Compose"
flowchart TB
    Users["Пользователи<br/>и агенты"]
    Proxy["Ваш обратный<br/>прокси,<br/>необязательно"]
    Targets["Сайты, которые<br/>вы мониторите"]
    subgraph Server["Ваш сервер"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1"]
        Runner["global-runner"]
        subgraph Data["Хранилища данных"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
            VK[("valkey")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"без прокси"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    App --> VK
    Probe -->|результаты| Ingress
    Runner -->|задания| App
    Probe -->|проверки| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| Сервис | Образ | Что он делает |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | Принимает весь трафик на портах 80 и 443 и направляет его в приложение. Отдаёт HTTPS, когда OneUptime управляет сертификатом. |
| `app` | `oneuptime/app` | Панель, API, страницы статуса, приём телеметрии и фоновые обработчики. |
| `probe-1` | `oneuptime/probe` | Глобальный зонд, который выполняет проверки ваших мониторов. Использует сеть хоста. |
| `global-runner` | `oneuptime/runner` | Встроенный глобальный Runner, который выполняет шаги JavaScript runbook-ов и исправления кода от OneUptime AI для всех проектов. |
| `postgres` | `postgres:17` | Конфигурация и состояние: мониторы, инциденты, пользователи. Хранится в томе `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | Телеметрия: логи, метрики, трассировки и исключения. Хранится в томе `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | Кэш и очереди. Ничего не хранит на диске, если не задать `VALKEY_APPEND_ONLY=yes`: тогда задания в очереди и уже принятая телеметрия сохраняются в томе `valkey` и переживают перезапуск. |

A new install runs `postgres:17`: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION` runs `postgres:15` until `npm run upgrade-postgres` moves it to PostgreSQL 17 and the `postgres-17` volume, as [Move PostgreSQL to a newer major version](#move-postgresql-to-a-newer-major-version) describes. The standalone quickstart runs `postgres:15`.

> [!NOTE]
> Сервис `valkey` запускает [Valkey](https://valkey.io), форк Redis 7.2 под лицензией BSD, который настраивается параметрами `VALKEY_*` в `config.env`. Подойдёт любой сервер с протоколом Redis — при желании направьте `VALKEY_HOST` на управляемый Redis. До 13.0.0 эти параметры назывались `REDIS_*`; старые имена по-прежнему читаются, контейнер по-прежнему отвечает на имя хоста `redis`, а `npm run update` их не переписывает, поэтому старый `config.env` не требует правок.

Для продакшена большого масштаба или когда нужна высокая доступность используйте вместо этого [Helm-чарт](https://artifacthub.io/packages/helm/oneuptime/oneuptime) в Kubernetes: Docker Compose запускает по одной копии каждого сервиса на одном сервере. See [Move OneUptime](/docs/installation/move) to carry an installation over, with its data and its keys.

## Требования

Выбирайте размер сервера по тому, что вы будете на нём запускать. Память и диск определяет телеметрия (логи, метрики, трассировки); когда узнаете свои объёмы, загляните в [Подбор размеров и планирование ёмкости](/docs/installation/sizing).

| | Рекомендуется | Минимум для домашней лаборатории |
| --- | --- | --- |
| **Память** | 16 ГБ | 8 ГБ |
| **CPU** | 8 ядер | 4 ядра |
| **Диск** | 400 ГБ | 20 ГБ |
| **Система** | Ubuntu 22.04 или другой Linux на основе Debian, Ubuntu или RHEL | То же |
| **Архитектура** | x86-64 (`amd64`) или ARM (`arm64`) | То же |

Минимум для домашней лаборатории подходит для личного и экспериментального использования — некоторые запускают OneUptime на Raspberry Pi.

Docker keeps OneUptime's databases under its data root, `/var/lib/docker`, on the system disk unless you move it. When the server's large disk is another one, see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk) before the first start.

Также понадобятся:

- **Docker** с плагином **Docker Compose v2** (команда `docker compose`).
- **Git**, чтобы загрузить OneUptime.
- **Node.js и npm**, которые запускают скрипты `npm start` и `npm run update`, оборачивающие Docker Compose.
- **Свободные порты 80 и 443** на сервере. В таблице ниже перечислены все порты, которые OneUptime использует на хосте.

| Порт хоста | Кто использует | Параметр | Для чего |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | Панель, API, приём телеметрии и проверка Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS для вашего экземпляра, когда OneUptime управляет сертификатом, а также для страниц статуса и панелей на собственных доменах. |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Даёт `npm run backup` и `restore.sh` доступ к PostgreSQL с самого сервера. Опубликован только на `127.0.0.1`. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | Собственный сервер зонда. Ничему за пределами сервера он не нужен. |

Есть также [видео с пошаговой установкой](https://youtu.be/j1SWmMW2oL4).

## Установка OneUptime

На новом сервере с Ubuntu, Debian или дистрибутивом на базе RHEL шаги ниже может выполнить за вас одна команда. Она устанавливает Docker, Git и Node.js, если их нет, клонирует ветку release в папку `oneuptime`, спрашивает адрес, по которому люди будут открывать OneUptime, и запускает `npm start`:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

Она также спрашивает адрес электронной почты и пароль учётной записи администратора и ваш почтовый сервер; и то и другое можно пропустить клавишей Enter. Когда OneUptime запущен, она выполняет `npm run finish-setup`. Эта команда проверяет учётную запись администратора, HTTPS, почту с тестовым письмом администратору, зонд и резервные копии и несколько минут ждёт того, что появляется само, например сертификата от Let's Encrypt. В конце она выводит одну сводку, где для каждого незавершённого пункта сказано, что сделать. Чтобы проверить снова, выполните `npm run finish-setup` в папке `oneuptime`.

Чтобы установить без вопросов, например из cloud-init, передайте ответы как переменные окружения. Комментарии в начале скрипта установки перечисляют их все. Эта команда настраивает HTTPS с Let's Encrypt, учётную запись администратора и почту и отключает регистрацию:

```bash
curl -fsSL https://oneuptime.com/install.sh | \
  ONEUPTIME_HOST=oneuptime.example.com \
  ONEUPTIME_HTTPS_MODE=letsencrypt \
  ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com \
  ONEUPTIME_FIRST_ADMIN_PASSWORD='a passphrase of 15 characters or more' \
  ONEUPTIME_SMTP_HOST=smtp.example.com \
  ONEUPTIME_SMTP_USERNAME=alerts@example.com \
  ONEUPTIME_SMTP_PASSWORD='your mail password' \
  ONEUPTIME_DISABLE_SIGNUP=true \
  bash
```

On a server with systemd, the installer also has Docker start at every boot (`systemctl enable docker`), so OneUptime comes back after a reboot.

Так OneUptime запускают в продакшене: установщик разворачивает [полную установку из репозитория](#полная-установка-из-репозитория), описанную ниже, а `npm run update`, `npm run backup`, `npm run restore` и `npm run doctor` поддерживают её работу. [Автономный быстрый старт](#автономный-быстрый-старт-без-клонирования-и-без-nodejs) нужен, чтобы попробовать OneUptime.

### Автономный быстрый старт (без клонирования и без Node.js)

Быстрый старт запускает OneUptime из одного файла, чтобы его попробовать: для сервера, на который вы полагаетесь, используйте установщик выше. У быстрого старта нет ни одного из инструментов полной установки:

- `npm run update`, который добавляет новые настройки, применяет изменённые значения по умолчанию и останавливается, прежде чем обновление пропустит мажорную версию: вместо этого [Обновление быстрого старта](#обновление-быстрого-старта) заново скачивает файл.
- `npm run backup` и `npm run restore`, а также то, что Настройка сервера в Admin Dashboard показывает об их резервных копиях: [Резервное копирование быстрого старта](#резервное-копирование-быстрого-старта) делает это вручную.
- `npm run doctor` и проверки, которые `npm start` выполняет до и после запуска OneUptime.
- Ограничения памяти, рассчитанные под сервер: если памяти меньше 16 ГБ, задайте их сами в `.env`, как показано в заголовке файла.
- Оверлеи low-RAM и scale, встроенный ClamAV и файл append-only у Valkey (`VALKEY_APPEND_ONLY`).

Если на хосте уже установлен Docker с плагином Compose v2 и вы хотите запустить OneUptime без клонирования репозитория и без установки Node.js, скачайте автономный файл `compose.quickstart.yml` вместе с профилем seccomp для пробы и запустите его в этой папке:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

При первом запуске `init-secrets` создаёт случайные 256-битные секреты в постоянных томах Docker, поэтому перезапуски автоматически используют их повторно, а конфигурация ClickHouse встроена прямо в файл Compose. Проба запускает браузеры ваших синтетических мониторов в такой же изоляции, как в полной установке, с профилем seccomp из `compose.quickstart.seccomp.json`: держите его в той же папке, иначе запуск остановится, ничего не изменив.

Чтобы задать собственный `HOST`, HTTPS, порты, почту или свои секреты, поместите стандартный файл `.env` рядом с `compose.quickstart.yml` и снова выполните `docker compose -f compose.quickstart.yml up -d`. Любая настройка, которая есть в [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) для приложения, ingress, пробы и раннера, работает там с тем же значением по умолчанию, что и в полной установке. Заключайте значение, в котором есть `$` или `#`, в одинарные кавычки, например `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: без них Compose читает `$` как начало переменной, а `#` как начало комментария.

Then create the admin account with the sign-up link the app writes to its log once it is up: only that link, which holds the server's setup token, can create the first account. This finds it:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

### Полная установка из репозитория

:::steps
### Клонируйте ветку release

Ветка `release` содержит файлы последнего релиза.

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Создайте config.env

Все настройки OneUptime хранятся в `config.env`. Начните с примера:

```bash
cp config.example.env config.env
```

### Задайте имя хоста

Откройте `config.env` и укажите в `HOST` доменное имя или IP-адрес, по которому к OneUptime будут обращаться, без `http://`. Оставляйте `localhost`, только чтобы попробовать OneUptime на своём компьютере. IPv6-адрес, как и в веб-адресе, записывается в квадратных скобках, а порт, если он есть, — после них: `HOST=[2001:db8::1]:8080`.

```ini title="config.env"
HOST=oneuptime.example.com
```

### Запустите OneUptime

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
Перед первым запуском замените секреты-заглушки сами, как показано в разделе [Сгенерируйте случайные секреты](#сгенерируйте-случайные-секреты): за вас это делает только `npm start`.
:::

Сначала `npm start` проверяет сервер: Docker, память, место на диске, порты, которые использует OneUptime, и `HOST`. Он останавливается на всём, что помешало бы OneUptime работать, и говорит, что изменить. Затем он задаёт каждому секрету-заглушке в `config.env` собственное случайное значение, запускает OneUptime и ждёт, пока ответит каждая часть. Первый запуск занимает несколько минут, пока Docker скачивает образы, а OneUptime создаёт свои базы данных. В конце он выводит строку **OneUptime is up!** и адрес, который нужно открыть.

### Создайте первую учётную запись

Open the sign-up link `npm start` prints after **OneUptime is up!**, such as `http://localhost/accounts/register?setup=...`, and sign up. Первая учётная запись нового экземпляра становится его главным администратором, который может открыть Admin Dashboard по адресу `/admin`. Only a link that holds the server's setup token, `ONEUPTIME_SETUP_TOKEN` in `config.env`, can create that account: a sign-up without it is refused, so nobody who finds your server first can make themselves its admin. `npm run status-check` prints the link again. Once the server has an account, the token is not used.

To create the account without a browser, set `ONEUPTIME_FIRST_ADMIN_EMAIL` and `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 to 100 characters) in `config.env` before the first start: OneUptime creates the account as it starts, and you can then delete the password from `config.env`. The installer at `https://oneuptime.com/install.sh` asks for them.

Любой, кто может открыть страницу, сможет зарегистрироваться после вас. Чтобы запретить это, откройте Admin Dashboard, перейдите в **Настройки > Аутентификация** и выключите **Разрешить регистрацию**. Люди, которых вы приглашаете в проект, по-прежнему смогут создать учётную запись. To have sign-up off from the first start, set `DISABLE_SIGNUP=true` in `config.env` before it: OneUptime reads it once, while the server is new, and the switch decides from then on.

Затем завершите настройку сервера на `/admin/setup`, где настраиваются и проверяются почта, SMS и звонки: см. [Завершите настройку сервера](/docs/installation/self-hosting-guide#завершите-настройку-сервера).
:::

### Сгенерируйте случайные секреты

В `config.example.env` каждый секрет поставляется в виде заглушки, публично доступной на GitHub. `npm start` задаёт каждому собственное случайное значение, прежде чем что-либо запустить, и называет параметры, которые заполнил:

| Параметр | Что он защищает |
| --- | --- |
| `ONEUPTIME_SECRET` | Вызовы между собственными сервисами OneUptime. |
| `ENCRYPTION_SECRET` | Секреты, которые хранит OneUptime, например токены интеграций и пароли SMTP, и выдаваемые им токены входа. |
| `DATABASE_PASSWORD`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD` | Три хранилища данных. |
| `REGISTER_PROBE_KEY` | Регистрацию зондов в вашем экземпляре. |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` | Глобальные зонды, которые может запускать Docker Compose (`probe-1` работает по умолчанию). |
| `GLOBAL_RUNNER_KEY` | Встроенный глобальный Runner, который выполняет шаги JavaScript и исправления кода с помощью ИИ всех проектов. |
| `ONEUPTIME_SETUP_TOKEN` | Creating a new server's first account, its admin: only a sign-up link that holds it can. Not used once the server has an account. |

> [!IMPORTANT]
> Keep the secrets once OneUptime has started. PostgreSQL takes its password only when it creates its database, and changing `ENCRYPTION_SECRET` alone later makes every value encrypted with the old one unreadable: rotate it with `npm run rotate-encryption-secret` instead, which encrypts every stored value again with the new key. That is why `npm start` sets `DATABASE_PASSWORD` and `ENCRYPTION_SECRET` only on a new install, before PostgreSQL creates its database.

С Docker CLI замените заглушки сами перед первым запуском:

```bash
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

Последняя команда выводит `0`: заглушек не осталось. Цикл использует GNU `sed`, который есть на любом Linux-сервере.

## Настройка HTTPS

OneUptime отдаёт обычный HTTP, пока вы не выберете один из двух способов добавить HTTPS:

| | OneUptime получает сертификат сам | Ваш собственный обратный прокси |
| --- | --- | --- |
| **Где завершается TLS** | В `ingress` OneUptime, с бесплатным сертификатом Let's Encrypt, который он продлевает сам | В вашем прокси: Caddy, Nginx или балансировщике нагрузки |
| **Что нужно** | Публичное доменное имя, указывающее на сервер, и порты 80 и 443, доступные из интернета | Прокси и сертификат для вашего домена |
| **Параметры** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Страницы статуса на собственных доменах** | Работают без дополнительной настройки | Ваш прокси должен обслуживать и эти домены |

Если вы размещаете страницы статуса или панели на собственных доменах, проще доверить TLS самому OneUptime: ingress сам заказывает и отдаёт сертификаты этих доменов.

С `HTTP_PROTOCOL=https` OneUptime строит ссылки HTTPS, держит cookie входа на HTTPS и просит браузеры открывать ваш `HOST` только по HTTPS. Браузер соблюдает это год, на любом порту этого имени, поэтому если `HOST` когда-нибудь снова должен будет отвечать по обычному HTTP, задайте `HSTS_MAX_AGE_SECONDS=0` в `config.env` заранее: браузеры забудут правило при следующем посещении.

### OneUptime получает сертификат сам

:::steps
#### Направьте домен на сервер

Создайте для домена DNS-запись `A` (или `AAAA` для IPv6) со значением — публичным IP-адресом сервера. Если есть запись `AAAA`, включите также IPv6 для OneUptime: см. [Адреса посетителей](#адреса-посетителей).

#### Включите получение сертификатов

Задайте эти значения в `config.env`:

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` должен быть доменным именем: OneUptime не может получить сертификат для IP-адреса или для `localhost`. `npm start` автоматически создаёт `LETS_ENCRYPT_ACCOUNT_KEY`, если поле пустое, а на `LETS_ENCRYPT_NOTIFICATION_EMAIL` приходят уведомления о продлении от Let's Encrypt.

#### Перезапустите с новыми параметрами

```bash
npm start
```

#### Откройте экземпляр по HTTPS

Откройте `https://oneuptime.example.com`. OneUptime заказывает сертификат при запуске, затем проверяет его каждый час и продлевает, когда остаётся меньше 30 дней. Пока не придёт первый сертификат, обычно в течение нескольких минут, ingress отдаёт временный самоподписанный, и браузер вас предупреждает.
:::

### Order certificates from another ACME server, or over DNS

OneUptime orders `HOST`'s certificate and the custom domains' from Let's Encrypt, which checks each name by connecting to it on port 80 from the internet. Settings in `config.env` change that:

- **Another ACME server.** `ACME_DIRECTORY_URL` orders them from a certificate authority of your own that speaks ACME, such as step-ca, HashiCorp Vault or Active Directory Certificate Services, which a server without internet access can reach; or from a public one that asks for an external account binding, such as ZeroSSL or Sectigo.
- **`HOST`'s name over DNS (DNS-01).** `ACME_DNS_PROVIDER` proves `HOST`'s name with the TXT record `_acme-challenge.<HOST>`, which OneUptime adds through your DNS provider's API before the check and removes after it, so port 80 can stay closed to the internet. It works with Cloudflare and Amazon Route 53. Custom domains are their owners' names, in zones OneUptime cannot write to: they are still checked on port 80.

Set them besides the settings of [Let OneUptime get a certificate](#let-oneuptime-get-a-certificate), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

#### Your own ACME server

With step-ca, for example, on a network the internet does not reach:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime connects to the ACME server over HTTPS, so it has to trust the server's certificate: put your certificate authority's root in the file `TRUSTED_CA_CERTIFICATES_FILE` names (see [Trust your own certificate authority](#trust-your-own-certificate-authority)). Without it, the order fails and says so. The ACME server then checks `HOST`'s name on port 80 of the server, or over DNS with `ACME_DNS_PROVIDER`. Browsers trust the certificate when the devices they run on trust your certificate authority, and `npm run doctor` checks it against that file too.

For an ACME server that asks for an external account binding, set the key ID and the HMAC key it shows you, here ZeroSSL's:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime spaces its orders to stay within Let's Encrypt's rate limits only when it orders from Let's Encrypt. A certificate that lives less than 90 days, as step-ca's do (24 hours unless you change it), is renewed, and warned about by **OneUptime Health** and `npm run doctor`, in the same share of its life as a 90-day one: `HOST`'s is renewed in its last third, 8 hours before a 24-hour certificate expires.

#### Prove HOST's name over DNS

With Cloudflare, create an API token in **My Profile > API Tokens** with the **Zone > Zone > Read** and **Zone > DNS > Edit** permissions for the zone that holds `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

With Amazon Route 53, give the access key of an IAM user:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

On an EC2 instance, leave the access key empty to use the role of the instance's profile instead, and set the instance's metadata hop limit to 2, so that containers reach it. The IAM user or role needs these permissions:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "route53:ChangeResourceRecordSets",
      "Resource": "arn:aws:route53:::hostedzone/Z0123456789ABCDEFGHIJ"
    },
    {
      "Effect": "Allow",
      "Action": ["route53:GetChange", "route53:ListHostedZonesByName"],
      "Resource": "*"
    }
  ]
}
```

OneUptime waits until Route 53 serves the record on all of its name servers before the ACME server checks it. When an order fails, **OneUptime Health** in the Admin Dashboard says why, as the DNS provider answered: a token or key it does not take, a missing permission, or no zone that holds `HOST`. A record OneUptime cannot remove after an order does no harm: the log names it, and you can remove it by hand.

### Use your own certificate

OneUptime's ingress serves `HOST` over HTTPS with a certificate you already have: one your own certificate authority issued, a wildcard certificate, or one you bought. No proxy goes in front, and nothing is ordered from Let's Encrypt.

:::steps
#### Put the certificate in the certs folder

Copy the certificate, followed by its chain, and its private key into the `certs` folder of the OneUptime folder, and keep the key to its owner:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Both files are in PEM form. The certificate file starts with `-----BEGIN CERTIFICATE-----`: your domain's certificate first, then the certificates of the authorities that issued it, as `fullchain.pem` holds them. The key file starts with `-----BEGIN PRIVATE KEY-----`, or a line like it, and has no passphrase, which the ingress cannot type: `openssl pkey -in key.pem -out key-without-passphrase.pem` writes it without one. A `.pfx` or `.p12` file gives both with `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` and `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git leaves your files in the `certs` folder alone.

#### Name the files in config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

The certificate has to cover `HOST`: its name, or a wildcard such as `*.example.com`. Both paths start with `./certs/`: Docker Compose mounts that folder, read-only, in the ingress, and no other folder of this server. A `config.env` from before these settings does not have the lines: `npm run update` adds them.

#### Restart with the new settings

```bash
npm start
```

`npm start` checks the files first, as the ingress does. It stops when a file is missing, when the key is not the certificate's, when the certificate does not cover `HOST`, has expired or comes after its chain, and when `PROVISION_SSL=true` would order another certificate for `HOST` besides. It says what to change, and which certificate `HOST` is served with when nothing is wrong. `npm run doctor` says the same.

#### Open your instance over HTTPS

Open `https://oneuptime.example.com`. Your browser shows your certificate.
:::

To renew the certificate, copy the new files over the old ones, under the same names. The ingress reads them again every minute and serves the new certificate within a minute or two, with no restart. It serves only a pair that passes its checks: a renewed certificate with the old key, for example, is not served. The ingress then keeps the certificate it has and says why in its log, `docker compose logs ingress`.

**OneUptime Health** in the Admin Dashboard warns 14 days before the certificate `HOST` is served with expires, and emails the server admins. It also says when the ingress serves its temporary certificate instead, which happens when it has never been able to serve yours, and where to look.

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts no `certs` folder: to use your own certificate, run OneUptime with the installer.

### Ваш собственный обратный прокси

В этих шагах прокси работает на том же сервере, что и OneUptime. Если ваш прокси работает на другой машине, пропустите первый шаг, направьте прокси на порт 80 этого сервера и межсетевым экраном вашего облачного провайдера разрешите доступ к портам 80 и 443 только прокси: посетитель, который обращается к OneUptime в обход прокси, может выбрать адрес, по которому OneUptime его учитывает.

:::steps
#### Переведите ingress с портов 80 и 443

Прокси нужны порты 80 и 443, поэтому переведите ingress на другие порты, опубликованные только на loopback-адресе `127.0.0.1` этого сервера, чтобы посетители попадали в OneUptime только через ваш прокси:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
```

Зонд использует сеть хоста и обращается к OneUptime через `http://localhost`. `npm start` переводит его на новый порт ingress, `http://localhost:8080`, и сообщает об этом.

#### Сообщите OneUptime, что он за прокси

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` заставляет ссылки, которые строит OneUptime, использовать HTTPS. `TRUSTED_PROXY_HOPS=2` учитывает ваш прокси и ingress OneUptime, чтобы для списков разрешённых IP и ограничений частоты OneUptime читал настоящий адрес посетителя. Прибавляйте по единице за каждый следующий прокси, дописывающий в `X-Forwarded-For`, например CDN или балансировщик нагрузки.

#### Перезапустите OneUptime на новых портах

```bash
npm start
```

`npm start` проверяет OneUptime там, где теперь слушает ingress, на `127.0.0.1:8080`, и завершается строкой **OneUptime is up!**

Теперь до ingress добирается только этот сервер. Ingress направляет запросы по имени хоста: всё приложение доступно только по `HOST` и `localhost`, а любое другое имя, включая адрес `127.0.0.1`, считается доменом страницы статуса. Поэтому ваш прокси передаёт `HOST`, имя, которое запросил браузер, зонд обращается к `http://localhost:8080`, а проверка, которой завершается `npm start`, как и `npm run doctor`, подключается к `127.0.0.1:8080` с именем хоста `localhost:8080`.

#### Настройте прокси

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy сам получает и продлевает сертификат, перенаправляет HTTP на HTTPS и пропускает соединения WebSocket. После изменения файла перезагрузите Caddy, например командой `sudo systemctl reload caddy`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Caddy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl;
    server_name oneuptime.example.com;

    ssl_certificate     /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/oneuptime.example.com/privkey.pem;

    # The limits OneUptime's own ingress uses.
    client_max_body_size 50M;
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $oneuptime_connection_upgrade;

    location / {
        proxy_pass http://127.0.0.1:8080;
    }

    # MCP clients keep a stream open.
    location /mcp {
        proxy_pass http://127.0.0.1:8080;
        proxy_buffering off;
        proxy_read_timeout 120s;
        proxy_send_timeout 120s;
    }
}
```
Пути к сертификатам — это места, куда Certbot кладёт сертификат Let's Encrypt; если ваш сертификат получен иначе, укажите его пути. Проверьте файл и перезагрузите Nginx командой `sudo nginx -t && sudo systemctl reload nginx`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Nginx and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Run Traefik on this server as a service, or in a container with `network_mode: host`, so it reaches `127.0.0.1:8080`. Its static configuration names the entry points, a certificate resolver and a longer read timeout, and a file of dynamic configuration sends `HOST` to OneUptime:

```yaml title="/etc/traefik/traefik.yml"
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"
    transport:
      respondingTimeouts:
        readTimeout: 300s

certificatesResolvers:
  letsencrypt:
    acme:
      email: ops@example.com
      storage: /etc/traefik/acme.json
      httpChallenge:
        entryPoint: web

providers:
  file:
    directory: /etc/traefik/dynamic
```

```yaml title="/etc/traefik/dynamic/oneuptime.yml"
http:
  routers:
    oneuptime:
      rule: Host(`oneuptime.example.com`)
      entryPoints:
        - websecure
      service: oneuptime
      tls:
        certResolver: letsencrypt
  services:
    oneuptime:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```
Traefik gets and renews the certificate itself, passes on the host name, sets `X-Forwarded-Proto` and `X-Forwarded-For` in place of any a visitor sends, and passes WebSocket connections and MCP streams through. From Traefik 3 on, it ends a request it has not read within 60 seconds, such as a long upload: `readTimeout` gives it the 300 seconds of OneUptime's own ingress. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Restart Traefik after you change its static configuration; it reads the dynamic file again by itself.

With Cloudflare's proxy in front of Traefik too, list Cloudflare's addresses under the entry point's `forwardedHeaders.trustedIPs`, so that Traefik keeps the visitor's address Cloudflare sends, and set `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik and the ingress.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Traefik and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy reads the certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Keep the `global` section of `/etc/haproxy/haproxy.cfg`, and put these sections after it, in place of the rest:

```text title="/etc/haproxy/haproxy.cfg"
defaults
    mode http
    option forwardfor
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    # WebSocket connections stay open this long while quiet.
    timeout tunnel  1h

frontend oneuptime_http
    bind :80
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
HAProxy passes on the host name as the browser sent it, `option forwardfor` adds the visitor's address to `X-Forwarded-For`, and `timeout tunnel` keeps WebSocket connections open while they are quiet. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts HAProxy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
On Debian and Ubuntu, turn on the modules the site needs:

```bash
sudo a2enmod ssl proxy proxy_http proxy_wstunnel headers rewrite
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # WebSocket connections.
    RewriteEngine On
    RewriteCond %{HTTP:Upgrade} =websocket [NC]
    RewriteRule ^/(.*)$ ws://127.0.0.1:8080/$1 [P,L]

    # MCP clients keep a stream open.
    ProxyPass        /mcp http://127.0.0.1:8080/mcp flushpackets=on
    ProxyPassReverse /mcp http://127.0.0.1:8080/mcp

    ProxyPass        / http://127.0.0.1:8080/
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache adds the visitor's address to `X-Forwarded-For` itself. The certificate paths are where Certbot puts a Let's Encrypt certificate; use your own certificate's paths if it comes from elsewhere. Turn the site on and reload Apache with `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Apache and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare ends TLS at its edge, and `cloudflared` on this server brings each request to the ingress, so no port of this server has to be open to the internet. Create the tunnel with `cloudflared tunnel create oneuptime`, which writes its credentials file, and point `HOST` at it with `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Then move the credentials file to `/etc/cloudflared`, and send `HOST` to the ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Run `cloudflared` on this server as a service, or in a container with `network_mode: host`, so it reaches `localhost:8080`, and restart it after you change the file. In a tunnel you manage from Cloudflare's dashboard instead, route `HOST` to the service `http://localhost:8080` there.

Cloudflare passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It ends a request with error 524 when OneUptime takes more than 100 seconds to answer it, where OneUptime's own ingress waits 300 seconds. It takes request bodies of up to 100 MB on its Free and Pro plans, more than the 50 MB OneUptime's ingress takes.

Cloudflare passes on only the names it serves: status pages, dashboards and forms on their own domains reach the tunnel only as zones of your Cloudflare account, each routed to the tunnel with a rule of its own above the last one, or as custom hostnames of Cloudflare for SaaS.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Cloudflare and the ingress, as `cloudflared` adds no address to `X-Forwarded-For`. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
An Application Load Balancer ends TLS with a certificate from AWS Certificate Manager, and forwards each request to port 80 of this server. As with any proxy on another machine, skip the first step above: the ingress stays on ports 80 and 443, and only the load balancer's security group may reach them. Set up the load balancer with:

- A target group with the protocol `HTTP` and the port `80`, this server as its target, and health checks on the path `/status/live`, which OneUptime answers whatever the host name.
- A listener for `HTTPS` on port 443, with your certificate, that forwards to the target group, and one for `HTTP` on port 80 that redirects to HTTPS.
- An idle timeout of 300 seconds in the load balancer's attributes, in place of 60, as long as OneUptime's own ingress waits for its slowest answers.

The load balancer passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It limits no request body, and OneUptime's ingress refuses one over 50 MB.

`config.env` keeps the settings of the step that tells OneUptime it is behind a proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts the load balancer and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Each of them sends `X-Forwarded-Proto`, which tells OneUptime that a visitor came over HTTPS. Any other proxy has to send it too, or the sign-in cookies of status pages and dashboards on your custom domains are not kept on HTTPS.

#### Откройте экземпляр через прокси

Откройте `https://oneuptime.example.com`. Вы должны увидеть страницу входа OneUptime, отданную с сертификатом вашего прокси.
:::

> [!NOTE]
> За собственным прокси отправляйте телеметрию по OTLP/HTTP (`/otlp`). OTLP по gRPC доходит до OneUptime, только когда TLS завершает его собственный ingress (`PROVISION_SSL=true`).

### Custom domains behind your own proxy

Status pages, dashboards and forms on their own domains reach OneUptime through your proxy as well, so the proxy has to serve each of those domains over HTTPS. Two setups do that with no change to the proxy when someone adds a domain, and only for a domain whose CNAME record OneUptime has verified:

| | Caddy orders the certificates | HAProxy passes the domains on to OneUptime |
| --- | --- | --- |
| **Who orders a domain's certificate** | Caddy, the first time someone opens the domain | OneUptime, from Let's Encrypt, once the domain is verified |
| **HOST's certificate** | Caddy's | Your proxy's |
| **Settings** | Those of the steps above | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx does neither: it orders no certificates, and while it ends TLS for `HOST` it cannot also pass other names on whole and still name each visitor to OneUptime. Behind Nginx, upload a certificate for each domain under its **Дополнительные поля**, or put Caddy or HAProxy in front of OneUptime instead.

#### Let Caddy order the certificates

Before Caddy orders a certificate for a name it has none for, it asks OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` answers `200` for the domain of a status page, a dashboard or a form whose CNAME record OneUptime has verified, and `404` for any other name, so nobody can make Caddy order certificates for names of their own. Replace the Caddyfile of the steps above with:

```text title="Caddyfile"
{
	on_demand_tls {
		ask http://localhost:8080/status-page-api/custom-domain-allowed
	}
}

oneuptime.example.com {
	reverse_proxy localhost:8080
}

https:// {
	tls {
		on_demand
	}
	reverse_proxy localhost:8080
}
```

Reload Caddy, for example with `sudo systemctl reload caddy`. `config.env` keeps the settings of the steps above, `TRUSTED_PROXY_HOPS=2` included: Caddy replaces any `X-Forwarded-For` a visitor sends with the address it sees.

The first visit to a newly verified domain waits a few seconds while Caddy orders its certificate. A domain verified in the last minute may answer `404` until the minute is over, as OneUptime keeps each answer a minute. Caddy passes each name on as the browser sent it, so OneUptime serves that domain's status page, dashboard or form.

#### Pass the domains on to OneUptime with HAProxy

Here HAProxy ends TLS for `HOST` with its own certificate, and passes every other name on whole to OneUptime's ingress, which orders each domain's certificate from Let's Encrypt and serves it, as it does with no proxy in front. A connection passed on whole has no `X-Forwarded-For` for the proxy to add the visitor to, so HAProxy names each visitor with the PROXY protocol instead, on every connection it opens to the ingress, `HOST`'s included. The ingress then adds the only `X-Forwarded-For` entry OneUptime counts, so `TRUSTED_PROXY_HOPS` goes back to `1`.

The ingress sees HAProxy's connections come from the gateway of OneUptime's Docker network. Print its address:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Put it in `config.env`, in place of `172.18.0.1`, next to the settings of the steps above:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy reads `HOST`'s certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :80
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :443
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host 127.0.0.1:4443 send-proxy-v2

frontend oneuptime_host
    bind 127.0.0.1:4443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem accept-proxy
    mode http
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime_ingress_http

backend oneuptime_ingress_http
    mode http
    server ingress 127.0.0.1:8080 send-proxy-v2

backend oneuptime_ingress_tls
    mode tcp
    server ingress 127.0.0.1:8443 send-proxy-v2
```

Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, then run `npm start`. The ingress now takes only connections that open with the PROXY protocol on ports 8080 and 8443, and `npm start`, `npm run doctor` and the bundled probe reach it on `127.0.0.1:7848` instead (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)).

`npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` A custom domain is served with its own Let's Encrypt certificate within 15 minutes of being verified: its Status column says when.

## Send OTLP over gRPC

The ingress takes OTLP over gRPC without TLS on port 4317 of the server, the OpenTelemetry default, where `ONEUPTIME_OTLP_GRPC_PORT` in `config.env` publishes it. Point an exporter at `oneuptime.example.com:4317` with TLS off, and send your ingestion key in the `x-oneuptime-token` header. In an OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime gets its own certificate (`PROVISION_SSL=true`), or through your own proxy.

### Through your own proxy

Your proxy ends TLS and passes gRPC on to port 4317 as HTTP/2 without TLS. With the proxy on this server, publish the port on the loopback address only, as [Use your own reverse proxy](#use-your-own-reverse-proxy) does:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

Then have the proxy send the OTLP gRPC services there, next to what it sends to OneUptime already:

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	@otlpGrpc path /opentelemetry.proto.collector.*
	reverse_proxy @otlpGrpc h2c://localhost:4317
	reverse_proxy localhost:8080
}
```
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
server {
    listen 443 ssl;
    http2 on;
    server_name oneuptime.example.com;

    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
        # The limit OneUptime's own ingress uses for gRPC.
        client_max_body_size 4M;
    }

    location / {
        proxy_pass http://127.0.0.1:8080;
    }
}
```
Add the `location` and `http2 on;` to the server you already have, and keep its certificate and `proxy_set_header` lines. Nginx before 1.25.1 takes `listen 443 ssl http2;` instead of `http2 on;`.
@tab Traefik
```yaml title="traefik-dynamic.yaml"
http:
  routers:
    oneuptime-otlp-grpc:
      rule: Host(`oneuptime.example.com`) && PathPrefix(`/opentelemetry.proto.collector.`)
      service: oneuptime-otlp-grpc
      tls: {}
  services:
    oneuptime-otlp-grpc:
      loadBalancer:
        servers:
          - url: h2c://127.0.0.1:4317
```
:::

Exporters then send to `oneuptime.example.com:443` over TLS, without `insecure: true`. With the proxy on another machine, point it at port 4317 of this server rather than `127.0.0.1:4317`, and let only the proxy reach that port.

### Close the port

Leave the setting empty in `config.env`, and run `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP over HTTP keeps working on `ONEUPTIME_HTTP_PORT`. A `config.env` from before this setting has no line for it, so the port stays closed until `npm run update` adds the line. `NGINX_HTTP2=off` turns gRPC off on this port too.

`npm run doctor` sends the port a call with no key, as an exporter would, and says whether OneUptime answers it.

## Адреса посетителей

OneUptime учитывает каждого посетителя по адресу, с которого тот подключается: его читают ограничения входа, другие ограничения по адресу и списки разрешённых IP страниц статуса и панелей. Двум конфигурациям нужна настройка, чтобы этот адрес был собственным адресом посетителя:

| Конфигурация | Настройка |
| --- | --- |
| Люди обращаются к OneUptime по IPv6, например через запись `AAAA` | IPv6 в сети OneUptime, в `docker-compose.override.yml` |
| Перед OneUptime стоит ваш собственный обратный прокси | `TRUSTED_PROXY_HOPS=2`, а ingress опубликован на `127.0.0.1` (см. [Ваш собственный обратный прокси](#ваш-собственный-обратный-прокси)) |

Без IPv6 в сети OneUptime Docker передаёт ему каждого посетителя, пришедшего по IPv6, с одного своего адреса, и OneUptime считает их всех одним посетителем: неудачные попытки входа одного человека могут заблокировать остальных. Для IPv6 нужен Docker Engine 27 или новее (вашу версию показывает `docker version`).

:::steps
### Включите IPv6

Создайте `docker-compose.override.yml` рядом с `docker-compose.yml` или добавьте это в уже существующий файл; `npm start` и `npm run update` читают его:

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### Перезапустите OneUptime

```bash
npm stop
npm start
```

OneUptime останавливается и запускается снова, уже с IPv6 в своей сети. Ваши данные сохраняются. Docker не может удалить сеть, к которой ещё подключён ваш собственный контейнер, например обратный прокси: сначала отключите его от сети OneUptime, а потом подключите снова. Если `npm start` останавливается с `has active endpoints`, отключите его и снова выполните `npm stop` и `npm start`.

### Проверьте сеть

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

Команда выводит `"EnableIPv6": true,`.
:::

Когда несколько человек входят с одного адреса частной сети, страница **Состояние OneUptime** в Admin Dashboard сообщает об этом и называет настройку, которая это меняет.

### Behind a load balancer that sends the PROXY protocol

A load balancer that ends each connection itself passes every visitor on to OneUptime from its own address, so OneUptime counts all of them as one visitor. Most such load balancers can send the PROXY protocol, which names the visitor at the start of each connection: in DigitalOcean's and Hetzner's load balancer settings it is a switch called **Proxy Protocol**, and on a Linode NodeBalancer the **Proxy Protocol** of each port's configuration.

Turn it on at the load balancer and in `config.env` at the same time. With it on, the ingress takes only connections that open with the PROXY protocol where `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` and `ONEUPTIME_OTLP_GRPC_PORT` publish it, and drops any other:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` are the addresses the load balancer connects to this server from, separated by commas: the range of its private network, or its own addresses. OneUptime takes the visitor's address from the PROXY protocol only on connections from them, and a connection from anywhere else keeps its own. Then run `npm start`, which stops if the switch is on without an address.

Let nothing but the load balancer reach those ports, with your cloud provider's firewall: whoever reaches them from an address you trust can name any address as theirs.

This server's own requests, from the bundled probes, the check that ends `npm start` and `npm run doctor`, go to `127.0.0.1:7848`, where the ingress takes them without the PROXY protocol while it is on; `npm start` points the probes there, and says so. Keep `TRUSTED_PROXY_HOPS` as it is: a load balancer that sends the PROXY protocol adds no `X-Forwarded-For`.

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) takes both settings in its `.env`. Its probe reaches the ingress by its name on the quickstart's own network, so point it at the port that takes requests without the PROXY protocol there too, with `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` in the same `.env`: otherwise it shows Disconnected and runs no monitor.

To turn it off, empty `INGRESS_PROXY_PROTOCOL` in `config.env`, turn it off at the load balancer, and run `npm start`.

When several people sign in from one private network address, the **OneUptime Health** page of the Admin Dashboard says so, with the setting that changes it.

## Behind an outbound proxy

When this server reaches the internet only through a proxy, three parts of OneUptime need it. Each takes it from a place of its own:

| What reaches the internet | Where its proxy is set |
| --- | --- |
| OneUptime's app and global Runner, and the worker, critical worker and telemetry writer of the scale overlay: email and SMS providers, Slack, Microsoft Teams, webhooks, AI providers and Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` in `config.env` |
| The probe, for the sites it monitors | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` and `GLOBAL_PROBE_1_NO_PROXY` in `config.env` |
| Docker, as it pulls OneUptime's images | The Docker daemon's own proxy |

Before it pulls anything, `npm start` warns when a proxy is set but the Docker daemon has none, and when your shell has a proxy that `config.env` does not name.

:::steps
### Set the proxy in config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

A user name and password go in the URL, percent-encoded: `http://user:p%40ss@proxy.corp.example:3128` for the password `p@ss`. Name the proxy by an address the containers reach. Inside a container, `127.0.0.1` and `localhost` are the container itself, not this server.

OneUptime's own services are always reached directly. `NO_PROXY` names the other hosts to reach directly, separated by commas: a name, a suffix such as `.corp.example`, or a range such as `10.0.0.0/8`. A `config.env` from before these lines does not have them: `npm run update` adds them.

### Give the Docker daemon the proxy

On Linux, open a drop-in for Docker's service:

```bash
sudo systemctl edit docker
```

Add these lines and save:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Restart Docker. OneUptime's containers stop while it restarts:

```bash
sudo systemctl restart docker
```

`docker info` now shows the proxy as `HTTP Proxy` and `HTTPS Proxy`. On Docker Desktop, set it in Docker Desktop's own settings instead, under Resources, then Proxies.

### Start OneUptime

```bash
npm start
```

The containers are created again with the proxy. `docker compose restart` does not read `config.env` again.
:::

To see what the server uses, open the Support Bundle in the Admin Dashboard. Its `outboundProxy` names the proxy by host and port, never its user name or password, and lists the hosts reached directly whatever `NO_PROXY` says. See [Private Network Access](/docs/self-hosted/private-network-access#behind-an-outbound-proxy) for which connections use the proxy.

## Trust your own certificate authority

OneUptime trusts the public certificate authorities. A server whose certificate your own certificate authority signed is refused until OneUptime trusts that authority too: an SMTP relay, an SSO provider, a webhook, a site you monitor, or a proxy that inspects TLS. One setting makes every part of OneUptime trust it.

:::steps
### Put the certificates on the server

Copy the certificate of your certificate authority into the `certs` folder of the OneUptime folder, and let every user of the server read it:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

The file is in PEM form: it starts with `-----BEGIN CERTIFICATE-----`. To trust several authorities, put their certificates one after another in the file. A certificate in DER form converts with `openssl x509 -inform der -in ca.crt -out ca.pem`. Git leaves your files in the `certs` folder alone.

### Name the file in config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

A path that does not start with `/` is read from the OneUptime folder. A `config.env` from before this setting does not have the line: `npm run update` adds it.

### Start OneUptime

```bash
npm start
```

`npm start` checks the file first. It stops when the file is missing or holds no certificate, and says how many certificate authorities OneUptime trusts.
:::

Docker Compose mounts the file, read-only, in the app, the ingress, the probes and the global Runner, and in the worker, the critical worker and the telemetry writer of the scale overlay. Each of them trusts it besides the public certificate authorities: for email, single sign-on, webhooks, AI providers, Let's Encrypt and every monitor. As they start, the probes also give it to the browsers of synthetic monitors. The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts no such file: to trust a certificate authority of your own, run OneUptime with the installer.

Each container reads the file as it starts. After you change what the file holds, restart OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` and `NODE_TLS_REJECT_UNAUTHORIZED` in `config.env` reach no container, so they change nothing: `npm run doctor` says so when it finds them. Do not turn certificate checks off to reach such a server. Anyone on the network could then read and change what OneUptime sends.

`TWILIO_CA_BUNDLE`, when set, names the only certificate authorities that OneUptime's requests to Twilio trust: not the public ones, and not yours. Leave it empty, and those requests trust both.

**OneUptime Health** in the Admin Dashboard warns 30 days before one of your certificate authorities expires, and says when one has expired or the file cannot be read. The Support Bundle lists them in `trustedCaCertificates`: the name, issuer, expiry date and fingerprint of each one, never the file itself.

## Чек-лист для продакшена

Docker Compose запускает по одной копии каждого сервиса на одном сервере, что подходит небольшим командам и домашним лабораториям. Прежде чем на него полагаться, пройдитесь по этому списку.

| Область | Что сделать |
| --- | --- |
| **Секреты** | Ни одно значение в `config.env` больше не является заглушкой `please-change-this-to-random-value`. См. [Сгенерируйте случайные секреты](#сгенерируйте-случайные-секреты), а для установки, запущенной с заглушкой в `DATABASE_PASSWORD`, — [Смените пароль базы данных](#смените-пароль-базы-данных). |
| **HTTPS** | К OneUptime обращаются по HTTPS, и задан `HTTP_PROTOCOL=https`. См. [Настройка HTTPS](#настройка-https). |
| **Регистрации** | Когда у команды появятся учётные записи, выключите **Разрешить регистрацию** в **Настройки > Аутентификация** в Admin Dashboard. |
| **Ссылки для входа** | Страница входа предлагает отправить на почту ссылку, по которой человек входит в систему, и для этого нужен почтовый сервер. Если вам это не нужно, выключите **Разрешить вход по ссылке из письма** в **Настройки > Аутентификация** в Admin Dashboard. См. [Войдите по ссылке из письма](/docs/introduction/your-account#войдите-по-ссылке-из-письма). |
| **Межсетевой экран** | В интернет открыты только порты 80 и 443 (и SSH). OneUptime публикует порт 5400 PostgreSQL только на `127.0.0.1`. Любой другой порт, который вы публикуете, закройте межсетевым экраном облачного провайдера: правила `ufw` не действуют на порты, которые публикует Docker. |
| **Start at boot** | Docker starts at every boot, so OneUptime comes back after a reboot. On a server with systemd, `systemctl is-enabled docker` prints `enabled`; if it does not, run `sudo systemctl enable docker`. The installer turns this on, and `npm start` and `npm run doctor` say when it is off. |
| **Адреса посетителей** | Страница **Состояние OneUptime** в Admin Dashboard не сообщает, что несколько человек входят с одного адреса. См. [Адреса посетителей](#адреса-посетителей). |
| **Резервные копии** | PostgreSQL копируется каждый день, и копии уходят с сервера. См. [Резервное копирование и восстановление](#резервное-копирование-и-восстановление). A restore has been rehearsed: see [Disaster Recovery](/docs/installation/disaster-recovery#rehearse-a-restore). |
| **Почта** | В Admin Dashboard в **Настройки > Уведомления > Email** настроен почтовый сервер, чтобы OneUptime мог отправлять приглашения и уведомления. См. [SMTP](/docs/emails/smtp). |
| **Диск** | За свободным местом следят. ClickHouse растёт вместе с хранимой телеметрией (см. [Подбор размеров и планирование ёмкости](/docs/installation/sizing)); лог каждого контейнера ограничен 50 МБ (3 ротируемых файла). Docker's data root is on a disk with room to grow: see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk). |
| **Обновления** | OneUptime обновляется не реже раза в неделю. Релизы выходят часто. См. [Обновление OneUptime](#обновление-oneuptime). |
| **Высокая доступность** | Если она нужна, переходите на [Helm-чарт](https://artifacthub.io/packages/helm/oneuptime/oneuptime) в Kubernetes. See [Move OneUptime](/docs/installation/move). |

### Смените пароль базы данных

PostgreSQL сохраняет пароль, с которым была создана база, поэтому если сменить только `DATABASE_PASSWORD` в `config.env`, OneUptime потеряет доступ к своей базе данных. Чтобы дать установке, запущенной с заглушкой, собственный пароль, смените его одновременно в PostgreSQL и в `config.env`, а затем снова запустите OneUptime:

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

Если вы задали `DATABASE_BACKUP_PASSWORD` и `DATABASE_RESTORE_PASSWORD`, дайте им тоже новое значение.

## Резервное копирование и восстановление

PostgreSQL holds everything you configure: monitors, incidents, status pages, users. `npm run backup` dumps it to a file in the `Backups` folder, and `npm start` schedules it every night. The Enterprise Edition can also back up PostgreSQL and ClickHouse on a schedule, to storage you own, from the Admin Dashboard: see [Backups](/docs/installation/backups). [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way of backing up can lose, and how to rehearse a restore.

:::steps
### Передайте скрипту резервного копирования пароль базы данных

Оставьте `DATABASE_BACKUP_PASSWORD` пустым в `config.env`, чтобы автоматически использовать `DATABASE_PASSWORD` (или задайте отдельный пароль для внешнего PostgreSQL).

### Запустите резервное копирование

```bash
npm run backup
```

It runs Docker directly without `sudo` and writes `Backups/db-<date>T<time>Z-v<version>.backup`, named for when it started, in UTC, and the OneUptime version that made it. After a good backup it deletes the ones made more than `BACKUP_KEEP_DAYS` days before it (14 by default; 0 keeps them all), and it refuses to start when the folder has less room than the last backup's size and a fifth more, rather than fill the disk the database lives on. Back up `config.env` (especially `ENCRYPTION_SECRET`) separately.

Каждый запуск сообщает OneUptime, как он прошёл, поэтому «Настройка сервера» в Admin Dashboard показывает, когда завершилась последняя резервная копия, и предупреждает, если копия не удалась или последней больше недели. Запуск, чей дамп не удался, сообщает об этом и завершается с ошибкой, чтобы задание cron это заметило.

### Check the nightly backup

`npm start` schedules `npm run backup` every day at 03:00, this server's time: with a systemd timer, `oneuptime-backup.timer`, when it runs as root, else in `/etc/cron.d/oneuptime-backup`, else in your crontab. Each scheduled run writes what it did to `Backups/backup.log`, and leaves 2 GB free on the disk besides its dump (a tenth of a disk smaller than 20 GB): when there is less room, it makes no dump, and Server Setup says the backup failed for lack of disk space. Where it is a systemd timer, this says when it runs next:

```bash
systemctl list-timers oneuptime-backup.timer
```

In a crontab, `crontab -l` shows it. To back up at another time, set `BACKUP_AT` in `config.env` (such as `BACKUP_AT=01:30`) and run `npm start`. To turn the schedule off, set `BACKUP_SCHEDULE=off` and run `npm start`. `npm run doctor` says when the schedule is missing or out of date, and `npm run doctor -- --fix` puts it back. `npm start` schedules nothing while the Enterprise Edition's scheduled backups are on, or while a cron job of your own runs `npm run backup`. `backup.sh` and `restore.sh` run from their own folder, so `bash /opt/oneuptime/backup.sh` works from any folder.

### Check that a backup restores

A backup that was written is not yet a backup that restores. To check one, run:

```bash
npm run backup -- --verify
```

After the backup, it restores the dump into a scratch PostgreSQL in Docker, with `pg_restore --exit-on-error`, counts its projects, and removes the scratch PostgreSQL. Nothing OneUptime uses changes. When the dump does not restore, the run says why and ends with an error, and the dump is kept. Set `BACKUP_VERIFY=weekly` in `config.env`, and the nightly backup checks its dump once a week, and every night after a check that did not pass.

The check needs free disk space where Docker keeps its data, for a second copy of the database. When there is not enough, or Docker cannot start the scratch PostgreSQL, the check does not run: the run says why and ends with an error, and the backup is kept. Each check tells OneUptime how it went, so Server Setup shows when a backup last restored and how long the restore took. With `BACKUP_VERIFY=weekly` and no check passed in 30 days, Server Setup says the backups are not proven restorable.

### Скопируйте резервные копии за пределы сервера

Копия на том же диске, что и база данных, не переживёт потерю этого диска.

Set `BACKUP_OFFSITE_DESTINATION` in `config.env`, and `npm run backup` copies each backup it makes there, checks that the copy is the backup's size, and deletes the copies there made more than `BACKUP_KEEP_DAYS` days before it, never the one it just made. It copies with rclone, in the `rclone/rclone` Docker image, so there is nothing to install. Left empty, as it ships, the backups stay on this server only. `BACKUP_OFFSITE_DESTINATION` is one of:

- `s3://my-bucket/oneuptime`: a folder in an Amazon S3 bucket. Put the bucket's region in `BACKUP_OFFSITE_REGION` (`us-east-1` when empty), and an access key in `BACKUP_OFFSITE_ACCESS_KEY_ID` and `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, or neither on a server whose instance role may use the bucket.
- The same in storage that speaks S3, such as MinIO, Cloudflare R2, Backblaze B2 or Wasabi, with its address in `BACKUP_OFFSITE_ENDPOINT`, such as `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: a folder on a server you reach over SSH. The path is from the root of that server, so `sftp://backup@nas.example.com/~/oneuptime` is a folder in the home folder of `backup`, and `nas.example.com:2222` connects to port 2222. It signs in with the private key `BACKUP_OFFSITE_SSH_KEY` names, else `~/.ssh/id_ed25519`, `id_ecdsa` or `id_rsa`, and only to a server whose key is in `~/.ssh/known_hosts`: connect to it once with `ssh` to put it there. These are the files of the user that runs the backup; the nightly backup runs as the user that ran `npm start`.
- `/mnt/nas/oneuptime`: a folder on this server, such as a network share mounted there.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

The key, or the SSH account, needs to write, read, list and delete files there. `npm run doctor` does each of these with a test file, and says which failed, so a mistake shows before the night's backup. The keys and the passphrase are never shown, or written to `Backups/backup.log`. Only the PostgreSQL backup is copied: the ClickHouse backups described below are not.

When a copy fails, the backup stays in the `Backups` folder, the run says why and ends with an error, and Server Setup shows the backup as failing: it says the last backup was not copied off the server. Otherwise Server Setup says whether the last backup was copied off the server, or is on this server only.

To copy `config.env` too, with the `ENCRYPTION_SECRET` a restore needs, set `BACKUP_OFFSITE_INCLUDE_CONFIG=true` and a long passphrase in `BACKUP_OFFSITE_PASSPHRASE`. Beside each backup, `config.env` is copied encrypted with that passphrase, as `config-<date>T<time>Z-v<version>.env.enc`. To read it, with OpenSSL 1.1.1 or later, which asks for the passphrase:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Keep the passphrase somewhere other than this server, such as a password manager: without it, the copy of `config.env` cannot be read.
:::

PostgreSQL доступен только с самого сервера: он отвечает на порту 5400 адреса `127.0.0.1`. Чтобы делать резервные копии с другой машины, откройте с неё SSH-туннель, а затем подключитесь к её собственному порту 5400:

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details Опубликовать PostgreSQL на адресе частной сети
Если инструменту в вашей частной сети нужен доступ к PostgreSQL без туннеля, опубликуйте его также на адресе сервера в этой сети, на отдельном порту. Создайте `docker-compose.override.yml` рядом с `docker-compose.yml`; `npm start` и `npm run update` читают его:

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

Укажите собственный частный адрес сервера вместо `10.0.0.5`, никогда не публичный, и сначала задайте PostgreSQL собственный пароль (см. [Смените пароль базы данных](#смените-пароль-базы-данных)). Затем выполните `npm start`, и PostgreSQL будет отвечать и на порту 5401 этого адреса.
:::

ClickHouse хранит телеметрию в томе Docker `oneuptime_clickhouse`. Чтобы создавать резервные копии ClickHouse вместе с PostgreSQL:

- **Небольшие инсталляции**: передайте `--with-clickhouse` (`npm run backup -- --with-clickhouse` или задайте `BACKUP_CLICKHOUSE=true` в `config.env`), чтобы экспортировать каждую таблицу ClickHouse в `Backups/clickhouse-<date>T<time>Z-v<version>/`.
- **Большие объёмы телеметрии (встроенный `BACKUP DATABASE`)**: укажите в `CLICKHOUSE_BACKUP_DESTINATION` в `config.env`, куда ClickHouse записывает резервную копию, и выполните `npm run backup -- --clickhouse-native-backup` (или задайте `CLICKHOUSE_NATIVE_BACKUP=true`). `File('clickhouse-{BACKUP}/')` хранит её в томе `oneuptime_clickhouse` и не требует настройки; `S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` хранит её вне сервера. ClickHouse записывает её в сжатом виде, не пропуская строки через скрипт.

`--with-clickhouse` сохраняет каждую таблицу, в которой есть строки, ровно один раз, без таблиц и представлений поверх неё: OneUptime создаёт их заново сам. Строки записываются без сжатия, и запуск отклоняется, если в папке нет для них места. Ни один из способов не сохраняет хранилища адресов и пользователей Security Events, которые помнят, кем был адрес или пользователь, только 30 дней.

В назначении встроенной резервной копии `{BACKUP}` заменяется именем дампа, поэтому у каждой копии своё место: ClickHouse не перезаписывает ни одну резервную копию, так что назначение с `{DAY}` через месяц завершится ошибкой, когда копия за этот день уже будет там. Копии `File(...)` нужно место на диске ClickHouse, и запуск отклоняется, когда его слишком мало; она удаляется вместе со своим дампом. Копия в S3 хранится, пока её не удалят правила жизненного цикла самого бакета. Ключи никогда не появляются в командной строке или в том, что выводит резервное копирование.

When the ClickHouse part of a run fails, the run ends with an error, and Server Setup shows the backup as failing: it says PostgreSQL was backed up but the ClickHouse backup failed.

Чтобы восстановить ClickHouse вместе с PostgreSQL, выполните `npm run restore -- --with-clickhouse`. Экспорт восстанавливается в новую базу данных ClickHouse, и только потом она занимает место базы OneUptime, которая сохраняется как `oneuptime_old_<time>` без своих материализованных представлений. Если какой-то шаг завершится ошибкой, база данных ClickHouse останется прежней. Когда убедитесь, что восстановленные данные в порядке, удалите старую базу командой, которую восстановление выводит в конце.

Чтобы вместо этого восстановить встроенную резервную копию, выполните `npm run restore -- --clickhouse-native-restore`: она восстанавливается так же. Резервное копирование записывает, куда легла копия, без её ключей, рядом с дампом в `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`, поэтому копия в S3 восстанавливается с ключами из `CLICKHOUSE_BACKUP_DESTINATION`. `--with-clickhouse` тоже восстанавливает её, если у резервной копии нет экспорта. Чтобы восстановить копию из другого места, укажите его: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

To restore PostgreSQL, keep PostgreSQL running and set `DATABASE_RESTORE_*` in `config.env` (leaving `DATABASE_RESTORE_PASSWORD` empty reuses `DATABASE_PASSWORD`). Then run `npm run restore` (or `bash restore.sh`): it restores the newest backup in the `Backups` folder, and before it asks, it shows when that backup was made, how old it is, its size and the version that made it, and lists the five newest. To restore another one, name it: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, or set `DATABASE_RESTORE_FILENAME` to its name. Backups an older release named `db-<day of the month>.backup` restore the same way. Before it asks, it also checks that `ENCRYPTION_SECRET` is the key the backup was encrypted with, and stops when it is not: set `ENCRYPTION_SECRET` to the value it had on the installation that made the backup, then run it again.

The restore stops OneUptime itself, and starts it again at the end, so leave it running. Before it changes anything, it saves the database as it is to `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` skips this). It restores the backup into a new database, brings that up to the version of OneUptime installed, and only then puts it in the place of OneUptime's database, which it keeps as `oneuptimedb_old_<time>`. If a step fails, it says which, and OneUptime's database stays as it was. Once you are happy with the restored data, drop the old database with the command the restore prints at the end.

A backup restores onto the version of OneUptime that made it, or a newer one. To go back to an older version, set `APP_TAG` in `config.env` to it and run `npm run update` first, then restore a backup that version made. With PostgreSQL of your own (`DATABASE_RESTORE_HOST`), its user needs the right to create databases (`ALTER USER <user> CREATEDB;`), and has to own OneUptime's database or be a superuser.

> [!CAUTION]
> `restore.sh` replaces the whole database with the backup: whatever changed since the backup was made is gone from OneUptime. It asks before it starts; check the backup and the database name it shows.

## Запускайте только то, что нужно

Многие серверы запускают OneUptime для одной задачи, например чтобы следить за сайтами и публиковать страницу статуса. Главный администратор может отключить продукты, которыми никто не пользуется, сразу для всех проектов на сервере в разделе **Настройки > Продукты** в Admin Dashboard.

- **Пресеты** задают все переключатели одним щелчком: **Мониторинг и страницы статуса** оставляет Мониторы, Инциденты, Дежурство, Страницы статуса и Плановое обслуживание; **Реагирование на инциденты** добавляет Оповещения, SLOs, Рабочие процессы и Сборники инструкций; **Всё** оставляет все продукты. **Выбрать продукты по одному** переключает отдельный продукт. Пользователи, Команды и Настройки проекта включены всегда.
- Отключённый продукт пропадает из меню **Продукты** каждого проекта, с главной страницы и из поиска, а **Настройки проекта > Продукты** показывает его как отключённый. Ссылка на одну из его страниц сообщает, что продукт отключён на этом сервере и кто может его включить.
- API, рабочие процессы и приложения Slack, Microsoft Teams и Mattermost отказываются создавать, изменять или удалять записи продукта, а Спросить ИИ его не учитывает. Чтение по-прежнему работает, потому что продукты, которые остаются включёнными, показывают записи других: инцидент называет свои мониторы.
- OneUptime AI не начинает над продуктом никакой работы: ни расследования, ни черновика постмортема, ни исправления, ни исправления кода, ни инсайта. Пока «Сборники инструкций» выключены, сборник инструкций по-прежнему запускается по своему расписанию, вебхуку и правилам, и ничто другое его не запускает: ни человек, ни автоматическое исправление, ни OneUptime AI, ни плейбук безопасности.
- Ничего не удаляется, а то, что уже работает, продолжает работать: мониторы продолжают проверки, опубликованные страницы статуса остаются доступными, а телеметрия продолжает поступать, если вы не остановите и её приём. Снова включённый продукт возвращается таким, каким был.

Чтобы задать продукты в виде кода, задайте `SERVER_PRODUCTS` в `config.env` (Helm: `products.onThisServer`): `everything`, `monitoring-and-status-pages`, `incident-response` или ключи продуктов, которые должны остаться включёнными, например `monitors,incidents,on-call,status-pages`. Это начальное значение: как только администратор сохранит **Настройки > Продукты**, действует то, что он сохранил.

### Профиль «Мониторинг и страницы статуса»

Для сервера, который только следит за сайтами и API и публикует страницы статуса, задайте эти значения в `config.env`, а затем выполните `npm start`:

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| Параметр | Что он делает |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | Каждый проект предлагает Мониторы, Инциденты, Дежурство, Страницы статуса и Плановое обслуживание. |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime не сохраняет ни логи, ни метрики, ни трассировки, ни профили, которые ему отправляют. SNMP-трапы, которые пересылают зонды, тоже не сохраняются как логи, но по-прежнему создают инциденты и оповещения через мониторы, которые их отслеживают. Журналы, Метрики, Трассировки, Профили производительности и Исключения показаны как отключённые. |
| `GLOBAL_RUNNER_REPLICAS=0` | Сервис `global-runner` не запускается. Его используют только runbook-и и исправления кода от OneUptime AI. |
| `MQTT_INGEST_ENABLED=false` | Слушатели MQTT, на которые отправляют данные IoT-устройства, отключены. |

По-прежнему работают шесть сервисов: `ingress`, `app`, `probe-1`, `postgres`, `clickhouse` и `valkey`. ClickHouse остаётся, потому что мониторы хранят в нём свои результаты и логи. В Kubernetes задайте `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` и `globalRunner.enabled: false` в значениях Helm.

**Что ему нужно.** Измерено на релизе 18.3.0 с Docker Compose, каждому сервису доступны одни и те же 4 ядра процессора, как на сервере с 4 ядрами. Память — это то, что показывает `docker stats`, среднее пяти замеров с интервалом 30 секунд:

| Сервис | В покое | Со 100 мониторами |
| --- | --- | --- |
| `ingress` | 397 МиБ | 389 МиБ |
| `app` | 623 МиБ | 659 МиБ |
| `probe-1` | 196 МиБ | 173 МиБ |
| `postgres` | 186 МиБ | 198 МиБ |
| `clickhouse` | 550 МиБ | 574 МиБ |
| `valkey` | 12 МиБ | 13 МиБ |
| Всего | 1964 МиБ | 2006 МиБ |

В покое — через 10 минут после того, как OneUptime готов, без мониторов. Со 100 мониторами — через 30 минут после добавления 100 мониторов Website, которые проверяют каждую минуту, и публичной страницы статуса, которая их показывает. Пока OneUptime запускается, сервисы минуту-другую используют больше: вместе до 3639 МиБ. В покое ни один не использовал больше десятой части ядра процессора.

Через эти 30 минут данные PostgreSQL занимали 189 МиБ, а ClickHouse — 322 МиБ, почти всё — собственные журналы ClickHouse: проверки мониторов занимали меньше 2 МиБ.

Значит, этот профиль работает на сервере с 4 ядрами процессора и 6 ГБ памяти, с запасом для системы, Docker и обновления. nginx в `ingress` запускает по одному worker на ядро, поэтому на сервере с большим числом ядер он использует больше: около 655 МиБ на 32 ядрах.

Один зонд с настройками по умолчанию проверяет до 50 мониторов одновременно: 5 worker (`GLOBAL_PROBE_1_MONITORING_WORKERS`) по 10 мониторов (`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`). Он просит ещё, как только у него есть место, поэтому не ограничен 50 мониторами в минуту: при измерении с 252 мониторами веб-сайтов, API и портов, которые проверяются каждую минуту, он проверял каждый из них каждую минуту. При измерении выше эти настройки остались по умолчанию: зонд проверял каждый из 100 мониторов каждую минуту. Зонд, который отстаёт, сообщает об этом в разделе Состояние OneUptime панели администратора: увеличьте любую из двух настроек в `config.env`, чтобы он проверял больше одновременно.

## Лимиты памяти

На сервере, где у Docker меньше 16 ГБ памяти, `npm start` даёт каждому сервису собственный лимит памяти и записывает его в `config.env`. Тогда в момент нагрузки сервис работает в пределах своего лимита, а не оставляет без памяти весь сервер. Вместе с общими буферами PostgreSQL лимиты в сумме составляют около четырёх пятых памяти, а `npm start` выводит то, что установил.

| Параметр | Что ограничивает | Доля памяти | Не меньше |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | Кучу Node.js в `app`, в МБ | 1/4 | 1536 МБ |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, в байтах | 1/3 | 1024 МБ |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 МБ |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | Кучу Node.js в `probe-1`, в МБ | 1/16 | 384 МБ |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | Весь `probe-1`: его процесс Node.js и браузеры его синтетических запусков | — | 2048 МБ |
| `INGRESS_NODE_MAX_HEAP_MB` | Кучу Node.js в `ingress`, в МБ | 1/20 | 384 МБ |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | Кучу Node.js в `global-runner`, в МБ | 1/20 | 384 МБ |

`GLOBAL_PROBE_1_MEMORY_LIMIT` равен 2048 МБ на каждом сервере, где он задаётся: место для зонда и одного синтетического запуска до 1,5 ГиБ, поэтому `probe-1` выполняет синтетические запуски по одному, о чём сообщает его журнал при старте. Этот лимит не входит в четыре пятых: браузер запуска, обычно от 600 до 900 МиБ, занимает память, только пока идёт запуск. Пока `config.env` задаёт `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` или `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`, `npm start` не даёт `probe-1` никакого лимита и сообщает об этом при каждом запуске: `config.env` из выпуска 18.3.0 или раньше задаёт им `4` и `1610612736`, то есть четыре запуска одновременно до 1,5 ГиБ каждый, которые не помещаются в 2048 МБ. Очистите оба, чтобы лимит был задан.

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. При 16 ГБ и больше он не задаёт ни одного, и каждый сервис сохраняет своё значение по умолчанию. Не задаёт он их и с оверлеем для малого объёма RAM, который сам ограничивает каждый контейнер. В установке, сделанной до появления этих параметров, есть `VALKEY_MAX_MEMORY=2gb` в `config.env`, и `npm start` его сохраняет: если он сообщит, что лимиты в сумме занимают слишком большую часть памяти, очистите этот параметр.

`npm start` also writes the memory it sized the limits for into `config.env`, as `ONEUPTIME_MEMORY_SIZED_FOR`. When Docker's memory moves by more than 5%, as when you resize the server, it sizes again each limit that still has the value it wrote. With 16 GB or more, and without the scale overlay, it empties them, so each service takes its own default again. It prints each limit it changed. A limit you changed stays as you set it; when it is less than half of what `npm start` would give it, `npm start` says so at every start.

Сервис Node.js, которому нужно больше его лимита, останавливается с `JavaScript heap out of memory` в логах и перезапускается. Если он перезапускается снова и снова, `npm run doctor` назовёт параметр, который нужно увеличить. ClickHouse отклоняет запрос, который вывел бы его за лимит, а заполненный Valkey отклоняет записи, которые отправители телеметрии повторяют. `probe-2` takes `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, which `npm start` leaves to you.

With the scale overlay, `npm start` sizes the limits on every server, 16 GB or more too, and the heaps of the overlay's `worker` and `telemetry-writer` services with them. Its Valkey takes `SCALE_VALKEY_MAX_MEMORY`, 4 GB when empty, instead of `VALKEY_MAX_MEMORY`, and PostgreSQL 1 GB of shared buffers. So the others take smaller shares, a heap once for each replica, and ClickHouse takes what is left of 85% of the memory. No heap gets more than 8096 MB, the images' own default.

| Setting | What it limits | Share of the memory | At least |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | The Node.js heap of `app`, in MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `worker`, in MB | 1/28 | 512 MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `critical-worker`, in MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | The Node.js heap of each `telemetry-writer`, in MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | The rest of 85% | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | The Node.js heap of `probe-1`, in MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | All of `probe-1`: its Node.js process and its synthetic checks' browsers | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | The Node.js heap of `ingress`, in MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | The Node.js heap of each `global-runner`, in MB | 1/40 | 384 MB |

On a 16 GB server with both tiers at their two replicas, the limits come to 85% of the memory. `probe-1` runs one synthetic check at a time on a 16 GB server, two at once on 32 GB, and four on 64 GB. When `WORKER_REPLICAS` or `TELEMETRY_WRITER_REPLICAS` runs more replicas and takes the limits past nine tenths of the memory, `npm start` names the setting to lower. Take the overlay out on a server of 16 GB or more, and `npm start` empties the limits it wrote.

## Профили малого объёма RAM и масштабирования

Вместе с `docker-compose.yml` поставляются два оверлей-файла Compose, позволяющие настроить OneUptime под ограниченные хосты или многоядерные серверы без правки базового файла.

### Оверлей для малого объёма RAM (серверы 4–8 ГБ)

Подключите `docker-compose.low-ram.yml`, чтобы ограничить память контейнеров, настроить PostgreSQL (`shared_buffers=128MB`, `effective_cache_size=384MB`, `max_connections=100`), ограничить Valkey (`VALKEY_MAX_MEMORY=256mb`) и кэши засечек ClickHouse (`64 MiB` / `32 MiB`), отключить приём телеметрии и пропустить `global-runner`:

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

Оверлей ограничивает `ingress` 512 МиБ, а nginx в нём — двумя worker вместо одного на ядро, поэтому на сервере с большим числом ядер ему не нужно больше памяти. Чтобы задать другое число, укажите `NGINX_WORKER_PROCESSES` в `config.env` и снова выполните команду выше: каждый worker занимает около 7 МиБ, а с четырьмя `ingress` на релизе 18.3.0 использовал 359 МиБ.

`npm start`, `npm run update` and the other npm scripts add the overlay while `config.env` names it, with a `docker-compose.override.yml` after it when you keep one. `SERVER_PRODUCTS=monitoring-and-status-pages` gives every project the products the overlay is sized for: monitoring, status pages, incidents and on-call. Telemetry ingestion stays off with the overlay, whatever `SERVER_PRODUCTS` says.

Where Docker has less than 8 GB, the installer asks whether to run this profile, and so does `npm start` in a terminal: the answer goes in `config.env`, and `ONEUPTIME_COMPOSE_OVERLAY=none` keeps a no, so neither asks again. To run the full stack, set `ONEUPTIME_COMPOSE_OVERLAY=none`, and `SERVER_PRODUCTS` to the products you want, then run `npm start`. A `config.env` that names the overlay in `COMPOSE_FILE`, as this guide used to say, keeps working.

### Оверлей масштабирования и дополнительные профили (серверы 16+ ГБ)

Подключите `docker-compose.scale.yml`, чтобы увеличить лимиты памяти для PostgreSQL, ClickHouse и Valkey и при необходимости выделить отдельные уровни `worker`, `telemetry-writer` и `pgbouncer` через профили Docker Compose:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Put these in `config.env`, keeping only the profiles you use and their settings from the table below, then run `npm start`. `npm start` and `npm run update` run Compose with `config.env`, so both keep the overlay and its profiles. `COMPOSE_PROFILES` lists every profile you use: with the bundled ClamAV, `COMPOSE_PROFILES=clamav,worker`. They keep a `docker-compose.override.yml` too: Compose reads it by itself only while `COMPOSE_FILE` is unset, so they add it after the files `COMPOSE_FILE` names.

| Профиль | Что добавляет | Соответствующие настройки в `config.env` |
| --- | --- | --- |
| `worker` | Выделенные обработчики очередей BullMQ (`WORKER_REPLICAS`, по умолчанию `2`). | Задайте `DISABLE_QUEUE_WORKERS=true`, чтобы `app` обслуживал только API/UI/приём данных. |
| `telemetry-writer` | Уровень пакетной записи в ClickHouse фиксированного размера (`TELEMETRY_WRITER_REPLICAS`, по умолчанию `2`). | Задайте `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | Транзакционный пулер соединений PgBouncer на внутреннем порту `6432`. | Задайте `DATABASE_HOST=pgbouncer` и `DATABASE_PORT=6432`. |

`npm start` stops before it starts anything while `config.env` hands work to a tier that would not run, and says what to add: `DISABLE_QUEUE_WORKERS=true` with no `worker` service would leave the queues to nobody, so no notification would be sent and no scheduled job run. When a tier runs on another server, such as workers that share this server's Valkey, name it in `config.env`, as in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

Контейнеры `worker` запускают только обработчики очередей (`APP_ROLE=worker`), а контейнеры `telemetry-writer` — только эндпоинты телеметрии (`APP_ROLE=telemetry-writer`): ни те, ни другие не обслуживают API, интерфейс или документацию и не принимают OTLP по gRPC или MQTT. Чтобы один из них запускал также API, интерфейс и документацию, задайте `WORKER_APP_ROLE=all` или `TELEMETRY_WRITER_APP_ROLE=all` в `config.env`.

With the overlay, `npm start` sizes each service's memory limit to the server, the heaps of `worker` and `telemetry-writer` included, as the memory limits section above says.

You can also fine-tune datastore limits directly in `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE`, and Valkey's memory: under this overlay that is `SCALE_VALKEY_MAX_MEMORY` (`4gb` when empty), not `VALKEY_MAX_MEMORY`.

To keep the overlay and its profiles on through `npm start` and `npm run update`, set them in `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, and `COMPOSE_PROFILES` with the profiles you run, such as `worker,pgbouncer`. `config.example.env` lists every setting the overlay reads.

## Put OneUptime's data on its own disk

PostgreSQL, ClickHouse, Valkey and ClamAV keep their data in Docker volumes, under Docker's data root: `/var/lib/docker` unless you moved it. On most cloud servers that is on the small system disk, even when a larger disk is attached for data, so OneUptime fills the system disk and leaves the larger one empty. `npm start` warns when Docker's data root is on a disk under 100 GB while a larger one is mounted, and `npm start` and `npm run doctor` warn when less than a fifth of its disk is free. To see where Docker keeps its data, and how much room that disk has:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

These steps move Docker's data root, and OneUptime's data with it, to a disk mounted at `/data`: put your disk's mount point in its place. OneUptime is down from the first step until it starts again, and the copy takes longer the more data there is. If Docker uses the containerd image store, images stay in `/var/lib/containerd`, on the system disk: OneUptime's data moves all the same. On a new server there is nothing to copy: before the first `npm start`, set `data-root` as the third step says, then run `sudo systemctl restart docker`.

:::steps
### Stop OneUptime and Docker

In the `oneuptime` folder:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Copy Docker's data to the disk

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` keeps each file's owner and permissions: install it first if the server lacks it. The old data root stays, renamed, until OneUptime runs from the new one.

### Point Docker at it

Set `data-root` in `/etc/docker/daemon.json`. If the file is not there, create it with this:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

If it is, add the `data-root` line inside its braces, with a comma between it and the line before it.

### Start Docker and OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

The second command prints `/data/docker`. If Docker or OneUptime does not start, put things back as they were: run `sudo systemctl stop docker docker.socket`, take the `data-root` line out of `/etc/docker/daemon.json`, run `sudo mv /var/lib/docker.old /var/lib/docker` and `sudo systemctl start docker`, then `npm start`.

### Delete the old copy

Once OneUptime shows your monitors, incidents and telemetry as before:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Grow the disk

When the disk Docker keeps its data on fills, a cloud server can grow it in place while OneUptime runs. Enlarge the disk in your provider's console, then grow its partition and its file system on the server. To see which they are:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

For an ext4 file system on partition 1 of `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

For XFS, grow the file system with `sudo xfs_growfs` and its mount point instead, such as `sudo xfs_growfs /`. A disk with no partitions needs only its file system grown. With LVM, grow the partition, then the physical volume and the logical volume with its file system, such as `sudo pvresize /dev/sda2` and `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` comes with the `cloud-guest-utils` package (`cloud-utils-growpart` on RHEL-based systems).

## Обновление OneUptime

Сначала сделайте резервную копию, затем выполните:

```bash
git checkout release
npm run update
```

`npm run update` добавляет в ваш `config.env` новые параметры из `config.example.env` (ваши значения сохраняются), скачивает новые образы и перезапускает OneUptime. Как и `npm start`, он завершается строкой **OneUptime is up!**

При перезапуске Docker даёт приложению минуту на остановку. Приложение использует её, чтобы завершить выполняемые фоновые задания и сохранить данные, которые оно держит в памяти. Задание, которое всё ещё выполняется к концу этой минуты, останавливается, и очередь запускает его снова через несколько минут.

Перед скачиванием `npm run update` проверяет, что на диске, где Docker хранит образы, есть место для новых: примерно столько, сколько занимают образы OneUptime, которые работают сейчас, и ещё 2 ГБ для баз данных. Если места меньше, он останавливается, ничего не меняя, и говорит, сколько нужно освободить; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` обновляет всё равно. Когда новый релиз запущен, он удаляет образы прежних релизов, которые не использует ни один контейнер, чтобы они не заполняли диск от обновления к обновлению. Он удаляет только образы OneUptime и те, что запускала эта установка, никогда — образ, который использует контейнер, и никогда — том. Чтобы сохранить их, выполните `npm run update -- --keep-old-images` или задайте `ONEUPTIME_KEEP_OLD_IMAGES=true` в `config.env`. `npm run cleanup` удаляет их всякий раз, когда вы его запускаете.

Переход на новую основную версию (например, с 13 на 14) может потребовать большего: прочитайте [Обновление OneUptime до новой версии](/docs/installation/upgrading), прежде чем начинать.

`APP_TAG=release` в `config.env` всегда скачивает последний релиз Community Edition. Чтобы остаться на одной версии, укажите в `APP_TAG` её номер, например `14.0.22`. Для Enterprise Edition теги — `enterprise-release` и `enterprise-14.0.22`.

To follow the stable channel instead, set `APP_TAG=stable` (`enterprise-stable` for the Enterprise Edition) and run `npm run update`: this folder then follows the `stable` branch, which holds the newest release that has been out for a week with no fix release. [Release channels](/docs/installation/upgrading#release-channels) says more.

To move to one release and stay on it, run `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: it checks out that release's files and sets `APP_TAG` to it, so the release's images run with its own files. `npm run update` stops before it changes anything when the update would skip a major version, and prints this command for each major version in turn.

A setting still at a default a later release changed on purpose is no value of yours: `npm run update` sets the new default, or says what changed where the new default changes what OneUptime does, as [Settings whose default changed](/docs/installation/upgrading#settings-whose-default-changed) lists. `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` keeps the settings it names.

Before it backs anything up or pulls an image, `npm run update` lists the breaking changes between the release that runs and the one it moves to, with the title each release's notes give them, and at a terminal asks whether to go on, as [Breaking changes between releases](/docs/installation/upgrading#breaking-changes-between-releases) says.

### Move PostgreSQL to a newer major version

A new install runs PostgreSQL 17: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION`, as every install made before it, runs PostgreSQL 15, which reaches its end of life on 11 November 2027: OneUptime Health warns from six months before that day. PostgreSQL does not start on data another major version made, so a new image is not enough: the data moves with a dump and a restore, which `npm run upgrade-postgres` does. Back up first, then run it in the `oneuptime` folder:

```bash
npm run backup
npm run upgrade-postgres
```

It stops OneUptime, dumps the database with PostgreSQL 15 into the backups folder, starts PostgreSQL 17 on a new volume, `oneuptime_postgres-17`, restores the dump into it and counts the rows of every table on both sides. When they match, it sets `POSTGRES_VERSION=17` and `POSTGRES_VOLUME=postgres-17` in `config.env` and starts OneUptime on PostgreSQL 17. When a step fails, it removes the new volume and starts OneUptime again on PostgreSQL 15 and the `oneuptime_postgres` volume, which hold your data as they did.

- OneUptime is down while it runs, for as long as the dump and the restore take.
- The disk needs room for the dump and for a second copy of the database.
- On a server with no way to Docker Hub, load the `postgres:17` image with `docker load` first.
- With a PostgreSQL of your own (`DATABASE_HOST`), it changes nothing: upgrade yours as its provider describes.
- The standalone quickstart has no `npm run upgrade-postgres`: `compose.quickstart.yml` runs PostgreSQL 15.

The `oneuptime_postgres` volume and the dump stay. Once OneUptime works on PostgreSQL 17, remove the volume with `docker volume rm oneuptime_postgres`. After the move, going back to a release from before `POSTGRES_VERSION`, with `npm run rollback` or `ONEUPTIME_UPDATE_TO`, stops with nothing changed: that release would start PostgreSQL 15 on the old volume, without what was written since.

## Удаление OneUptime

Остановите OneUptime и удалите его контейнеры и сеть:

```bash
npm run down
```

Ваши данные остаются в томах `oneuptime_postgres` и `oneuptime_clickhouse`, а папка `oneuptime` сохраняет `config.env` и резервные копии. Чтобы удалить и данные:

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

Затем удалите папку `oneuptime`.

> [!CAUTION]
> `--volumes` навсегда удаляет все мониторы, инциденты, пользователей и всю телеметрию. Если что-то из этого может понадобиться, сначала сделайте резервную копию.

After `npm run upgrade-postgres`, PostgreSQL's data is in the `oneuptime_postgres-17` volume, and `oneuptime_postgres` keeps the data from before the move until you remove it.

## Работа с автономным быстрым стартом

Эти шаги относятся к [автономному быстрому старту](#автономный-быстрый-старт-без-клонирования-и-без-nodejs). Выполняйте их в папке, где лежит `compose.quickstart.yml`. Чтобы остановить его, выполните `docker compose -f compose.quickstart.yml down`: его данные остаются в его томах, если только вы не добавите `--volumes`, что удалит их навсегда.

### Обновление быстрого старта

Сначала сделайте резервную копию. Затем снова скачайте оба файла в ту же папку, где остаётся ваш `.env`, загрузите новые образы и запустите их:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

Скачивайте файл каждый раз: в нём настройки каждого релиза и их значения по умолчанию, которые нужны новым образам. Перед переходом на новую мажорную версию прочитайте раздел [Обновление](/docs/installation/upgrading).

### Резервное копирование быстрого старта

PostgreSQL хранит всё, что вы настраиваете. Ключи к нему быстрый старт держит в своих томах `server-secrets` и `agent-secrets`: `ENCRYPTION_SECRET`, которым шифруются пароли, хранимые OneUptime, например пароль вашего SMTP-сервера, пароль базы данных и ключ пробы. Делайте резервную копию базы данных и ключей одновременно, а также вашего `.env`:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

Любой, у кого есть `oneuptime-secrets.tar`, может прочитать содержимое дампа: храните оба файла вне сервера, там, где прочитать их можете только вы. Телеметрии из ClickHouse в них нет. Делайте резервную копию каждый день, например через cron, а затем подтвердите **Для этого сервера есть резервные копии** в разделе Настройка сервера в Admin Dashboard.

### Восстановление быстрого старта

Восстанавливайте в быстрый старт, который ещё ни разу не запускался: в папку на другом сервере или в папку с другим именем на этом, потому что Docker Compose называет тома по имени папки. Положите туда оба файла, как в разделе [Автономный быстрый старт](#автономный-быстрый-старт-без-клонирования-и-без-nodejs), вместе с вашим `.env`, `oneuptime.dump` и `oneuptime-secrets.tar`, затем выполните:

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

Ключи возвращаются до создания PostgreSQL, поэтому он создаётся со старым паролем базы данных, а OneUptime читает то, что зашифровал старый сервер, включая ваш пароль SMTP. Резервная копия восстанавливается на ту версию OneUptime, которая её сделала, или на более новую. Чтобы восстановить в уже запускавшийся быстрый старт, сначала удалите его данные командой `docker compose -f compose.quickstart.yml down --volumes`.

## Проверка установки

Если что-то не работает, запустите doctor в папке `oneuptime`:

```bash
npm run doctor
```

Он перечисляет, что не так, начиная с самого важного, и для каждой строки даёт точное исправление, а в конце пишет **Everything looks right.** или число того, что нужно исправить. Он проверяет каждый контейнер и показывает последние строки журнала тех, что не работают, `config.env`, доходит ли `HOST` до этого сервера и передаёт ли прокси перед ним имя хоста и `X-Forwarded-Proto`, сертификат, когда включён `PROVISION_SSL`, и свободное место на диске. Ещё он спрашивает OneUptime, что тот видит о себе: PostgreSQL, ClickHouse и Valkey, миграции, очереди, версию и шаги настройки сервера, например почту и зонда. Строки, отмеченные •, полезно знать, но это не ошибки, и они не учитываются в итоге: какие продукты выключены на этом сервере и где это задано. Имя в `SERVER_PRODUCTS`, которого OneUptime не знает, отмечается ! как то, на что стоит взглянуть. `npm start` заканчивается теми же проверками и называет только то, что требует внимания. The doctor also warns when Docker does not start at boot, so OneUptime would not come back after a reboot, and marks with • a server where it cannot tell.

When a start fails, because Docker Compose could not start a container or OneUptime did not answer in time, `npm start` runs the doctor before it stops: the last thing on screen is what is wrong, with the fix. It still ends with an error, so a script that runs `npm start` stops too. `npm run update` ends with `npm start`, so the same goes for an update.

When OneUptime is not ready, the doctor asks the app what it sees of itself from inside its container, so the answer does not depend on the ingress. When the app is not running, it checks each database from its own container instead: whether PostgreSQL accepts the `DATABASE_PASSWORD` in `config.env`, and if not why, whether Valkey answers and how full it is, and whether ClickHouse answers.

Free disk is checked where Docker keeps its images and, from inside each database's container, on the disk its volume is on, so a volume on another disk and Docker Desktop's virtual machine are checked too. When a disk is nearly full, the fix is `npm run cleanup`, which removes the images of earlier OneUptime releases that no container uses, and never a volume.

Чтобы увидеть ещё и последние ошибки каждого сервиса, с названием сервиса:

```bash
npm run doctor -- --logs
```

It shows the errors of the last hour, each with its time. To read further back, add how far, such as `--since 6h` or `--since 2d`, or a date, such as `--since 2026-12-01`. An error message in OneUptime that gives a reference names the command that finds it, with the reference filled in. It prints each line that names the reference, with the lines its service logged just before and after, from the last 24 hours unless `--since` says otherwise:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

To let the doctor make the fixes it safely can, run it with `--fix`:

```bash
npm run doctor -- --fix
```

It first fixes `config.env` as `npm start` would: a key or datastore password still at the placeholder from `config.example.env` gets a random value of its own. It keeps the old file as `config.env.bak-<date>-<time>` and writes the new one whole or not at all, so a full disk never leaves it half written. After its checks it names each other fix it can make, with its command, and makes it only when you answer yes:

- start a service that stopped, or has no container;
- recreate the services that use a value it changed in `config.env`;
- point the bundled probes at the ingress, when they call a port it is not published on;
- when a disk is nearly full, remove the images of earlier OneUptime versions that no container uses.

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM override. For those it says what to do.

Он завершается с кодом `1`, когда нужно исправить что-то отмеченное ✗, поэтому его можно запускать из скрипта. Admin Dashboard показывает, что OneUptime видит о себе, вверху страницы **Состояние OneUptime**, а в Kubernetes это выводит `HelmChart/Public/diagnose.sh`, который затем проверяет адрес, который открывают пользователи, и его сертификат.

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **Состояние OneUptime** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

При запуске приложение ждёт PostgreSQL, Valkey и ClickHouse, пока каждый из них не ответит, а не перезапускается. При каждой новой попытке оно пишет в лог, кого ждёт, почему и что проверить. doctor показывает ту же причину:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Исправьте то, что указано в строке, затем запустите `npm start`. Чтобы приложение вместо этого останавливалось через какое-то время, задайте `DATASTORE_BOOT_WAIT_TIMEOUT_MS` в `config.env` равным этому времени в миллисекундах.

Ошибка, которую код приложения не перехватил, останавливает приложение, и Docker запускает его снова: приложение не может знать, что эта ошибка оставила недоделанным. Перед остановкой оно тратит до 10 секунд, чтобы завершить то, что может. Тогда в его журнале есть строка, которая начинается с `Uncaught exception` и говорит, где в коде произошла ошибка. `npm run doctor -- --logs` показывает её. Чтобы приложение после такой ошибки продолжало работать, задайте `EXIT_ON_UNCAUGHT_EXCEPTION=false` в `config.env`.

### Read it from a script

For a script, a scheduled check or a support ticket, the doctor prints its run as one JSON document, and exits with the code it exits with without it:

```bash
npm run --silent doctor -- --json
```

`--silent` keeps npm's own first lines out of the output. The document follows `Scripts/Install/DoctorReport.schema.json` in the `oneuptime` folder:

| Field | What it holds |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` for `diagnose.sh` on Kubernetes, or `quickstart-doctor` for the standalone quickstart's doctor. |
| `version` | The version OneUptime said it runs, or `null` when it did not answer. |
| `checkedAt` | When the doctor ran, in UTC. |
| `target` | What it checked: `kind` (`docker-compose`, `docker-compose-quickstart` or `kubernetes`), with the folder and `HOST`, or the context, namespace, release and host. |
| `findings` | Each finding: its `id`, its `level` (`fix`, `warn`, `note` or `ok`), its `source` (`server` for what OneUptime found of itself, `host` for the doctor's own checks), its `component`, its `title`, its `fix` (or `null`) and its `details`. |
| `skipped` | Each check that could not run, with why: its `id`, `source`, `component`, `title` and `fix`. |
| `summary` | The line the doctor ends with. |
| `exitCode` | `0`, `1` or `2`: the code it exits with. |

Each finding's `id`, such as `disk-low` or `setup-email`, stays the same from version to version, whatever its words say, so match on it, never on `title`. OneUptime's own findings keep the id OneUptime gives them. While `schemaVersion` is `1`, fields and ids may be added, and none is renamed or removed.

For a cron job that should mail only when something is wrong:

```bash
npm run --silent doctor -- --quiet
```

It prints nothing when all is well, and otherwise what needs attention, worst first, each with its fix. `--fix` does not run with `--json` or `--quiet`, as it asks before each fix. On Kubernetes, `diagnose.sh --json` and `diagnose.sh --quiet` do the same, and on the standalone quickstart its doctor does, with `-T` so Docker Compose gives it no terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Watch OneUptime from outside

OneUptime tells its master admins when its email, its probes or its databases fail, but it tells them from inside. When the server stops, or PostgreSQL, Valkey or the background workers do, nothing inside it can tell anyone. So watch it from somewhere else too: from OneUptime Cloud, from a second OneUptime, or from any uptime service.

### Send a heartbeat

A heartbeat is a request OneUptime sends every minute while it is well: PostgreSQL, ClickHouse and Valkey answer, and a server takes its background jobs. When any of them stops, so do the requests, and whoever watches them is told.

1. On OneUptime Cloud or another OneUptime, [create an Incoming Request monitor](/docs/monitor/incoming-request-monitor#creating-an-incoming-request-monitor) that goes offline when no request comes in, as in [Alert when pings stop](/docs/monitor/incoming-request-monitor#mark-as-offline-if-no-heartbeat-in-10-minutes-a-dead-mans-switch). Copy its heartbeat URL.
2. Put the URL in `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Run `npm start`.

On the standalone quickstart, put the same line in the `.env` file beside `compose.quickstart.yml`, and run `docker compose -f compose.quickstart.yml up -d` again.

Each request is a POST of the OneUptime version the server runs, and nothing else. The top of **OneUptime Health** in the Admin Dashboard shows when the last one was sent and what the URL answered. With `SELF_HEARTBEAT_URL` empty, OneUptime sends none.

The requests carry no secret header, so create the monitor in a project that does not [require a secret on every request](/docs/monitor/incoming-request-monitor#require-a-secret-on-every-request): one that does answers them `401`.

### Check its address

`https://<HOST>/status/health` answers `200` while nothing on **OneUptime Health** needs fixing, and `503` while something does, or while OneUptime cannot tell. It needs no sign-in, so it says no more than `ok`, `degraded` or `unknown`. Point an HTTP monitor at it. To watch one part at a time:

| Address | Answers `200` while |
| --- | --- |
| `/status/health` | Nothing on **OneUptime Health** needs fixing. |
| `/status/ready` | The app is ready, and reaches PostgreSQL and Valkey. |
| `/status/database` | PostgreSQL answers. |
| `/status/global-cache` | Valkey answers. |
| `/status/analytics-database` | ClickHouse answers. |

An address answers only while the server does: when the whole server is down, only the heartbeat's silence says so. Use both.

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **OneUptime Health** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

As it starts, the app waits for PostgreSQL, Valkey and ClickHouse until each one answers, instead of restarting. Each time it tries again, its log says which one it waits for, why, and what to check. The doctor shows the same cause:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Fix what the line names, then run `npm start`. To have the app stop after a time instead, set `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` to that time in milliseconds.

An error that the app's code does not catch stops the app, and Docker starts it again: the app cannot know what the error left half done. Before it stops, it takes up to 10 seconds to finish what it can. Its log then has a line that starts with `Uncaught exception` and says where in the code the error happened. `npm run doctor -- --logs` shows it. To keep the app running after such an error instead, set `EXIT_ON_UNCAUGHT_EXCEPTION=false` in `config.env`.

## Устранение неполадок

Начните с `npm run doctor`: он называет большинство проблем ниже вместе с исправлением.

:::details npm start останавливается, не запустив OneUptime
Сначала `npm start` проверяет сервер и останавливается на всём, что помешало бы OneUptime работать: нет Docker или его плагина Compose, Docker не запущен или недоступен вашему пользователю, порт занят другой программой, или в `HOST` указан адрес, который не откроет ни один браузер. Каждая строка, отмеченная ✗, говорит, что изменить. Исправьте это и снова выполните `npm start`. Если проверка ошибается насчёт вашего сервера, запустите без проверок:

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details Docker пишет "permission denied" при запуске npm start
Ваш пользователь не может обратиться к демону Docker. Добавьте его в группу `docker`, затем выйдите из системы и войдите снова:

```bash
sudo usermod -aG docker $USER
```
:::

:::details Ingress не запускается, потому что порт 80 или 443 занят
Порт занимает другая программа на сервере, часто веб-сервер. `npm start` проверяет порты, прежде чем что-либо запустить, и называет контейнер, который занимает порт, если его запускает Docker. Остановите эту программу или переведите ingress на другие порты и поставьте программу перед OneUptime, как описано в разделе [Ваш собственный обратный прокси](#ваш-собственный-обратный-прокси).
:::

:::details npm start завершается с "Maximum retries reached"
`npm start` runs the doctor when it ends this way, and prints what it finds below the message: the service that is not ready, the last lines of its log, and the fix. To run it again, in the `oneuptime` folder:

```bash
npm run doctor
```

Проверка в конце `npm start` сдалась раньше, чем OneUptime ответил. Первый запуск может длиться дольше, чем ждёт проверка, пока скачиваются образы и создаются базы данных. Посмотрите, что запущено, и прочитайте логи:

```bash
npm run ps
npm run logs
```

Когда все контейнеры запущены, повторите проверку командой `npm run status-check`. Она проверяет ingress там, где его публикует `ONEUPTIME_HTTP_PORT`, по адресу и порту, например `127.0.0.1:8080`, с именем хоста `localhost`, как это сделал бы браузер на сервере. С `PROVISION_SSL=true` она также проверяет `HOST` по HTTPS там, где ingress публикует `STATUS_PAGE_HTTPS_PORT`.
:::

:::details Браузер показывает "OneUptime не настроен для этого адреса"
Вы открыли OneUptime по адресу, отличному от его `HOST`, например по IP-адресу сервера, когда в `HOST` всё ещё `localhost`. Страница показывает строку `HOST` для открытого адреса и кнопку, которая её копирует: добавьте эту строку в `config.env`, затем выполните `npm start`. Если вы открыли адрес из `HOST`, а страница говорит, что ваш прокси его не передал, настройте прокси так, чтобы он передавал имя хоста, которое запросил браузер: Caddy делает это по умолчанию, Nginx — с помощью `proxy_set_header Host $host;`, а Apache — с помощью `ProxyPreserveHost On`.
:::

:::details Часть страниц загружается, но живые обновления или загрузки файлов не работают
Открывайте OneUptime по адресу из `HOST`. Ingress направляет запросы по имени хоста: всё приложение доступно только по `HOST` и `localhost`, а любое другое имя, например IP-адрес сервера, считается доменом страницы статуса. Укажите в `HOST` имя, которым пользуются люди, и выполните `npm start`.
:::

:::details Регистрация или вход завершается ошибкой "Page not found"
Страница регистрации загружается, но регистрация завершается ошибкой `Page not found - /identity/signup`, а вход — `Page not found - /identity/login`. Запрос дошёл до OneUptime под именем хоста, отличным от `HOST`, поэтому ingress направил его как собственный домен страницы статуса, где собственные регистрация и вход OneUptime не обслуживаются. Проверьте оба пункта:

- `HOST` — это адрес, который открывают люди, вместе с портом, если он используется, например `oneuptime.example.com:8080`. После изменения выполните `npm start`.
- Прокси перед OneUptime передаёт имя хоста, которое запросил браузер. Caddy делает это по умолчанию, Nginx — с помощью `proxy_set_header Host $host;`, как в разделе [Ваш собственный обратный прокси](#ваш-собственный-обратный-прокси), а Apache — с помощью `ProxyPreserveHost On`.
:::

:::details Браузер предупреждает о сертификате после того, как вы задали PROVISION_SSL
Пока Let's Encrypt не выпустит сертификат, ingress отдаёт временный самоподписанный. Если предупреждение держится дольше нескольких минут, проверьте, что:

- `HOST` — доменное имя, а не IP-адрес и не `localhost`.
- DNS-запись домена указывает на этот сервер.
- Порт 80 доступен из интернета, чтобы Let's Encrypt мог проверить домен.

Когда заказ не удаётся, приложение пишет в лог ошибку, которая начинается с `CoreSSL:EnsurePrimaryHostCertificate`, а за ней следует причина:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details Встроенный зонд показывает Отключено после смены порта ingress
Admin Dashboard показывает зонд в **Настройки > Общие для всех проектов > Глобальные зонды**. Он обращается к OneUptime по `GLOBAL_PROBE_1_ONEUPTIME_URL`, где по умолчанию указан `http://localhost` (порт 80). `npm start` переводит этот адрес на порт ingress, пока он указывает на `localhost`. Если вы задали ему другой адрес или запустили OneUptime через Docker CLI, укажите в нём новый порт ingress, например `http://localhost:8080`, и перезапустите OneUptime.
:::

:::details You need one service's DEBUG lines
In the Admin Dashboard, open **Состояние OneUptime > Журналы диагностики** and raise the log level of one service: the app, the worker, the telemetry writer, the global probes or the global Runner. Choose a level and for how long: 15 minutes, 1 hour or 4 hours. Nothing restarts, so what you are debugging stays as it is. The app, the worker and the telemetry writer log at that level within 10 seconds; the bundled probes and the global Runner do from their next check-in, within a minute. Each goes back to `LOG_LEVEL` by itself when the time is up, or when you choose **Back to LOG_LEVEL now**. **Журналы экземпляра** records who raised which level, and when it went back. DEBUG lines can hold sensitive data, so raise the level only as long as you need it.

To keep one service at a level of its own, set its variable in `config.env` and run `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` or `GLOBAL_RUNNER_LOG_LEVEL`, and with `docker-compose.scale.yml`, `WORKER_LOG_LEVEL` and `TELEMETRY_WRITER_LOG_LEVEL`. Empty, each follows `LOG_LEVEL`.
:::

:::details An error message gives a reference
The reference, such as `1a2b3c4d`, is the start of the id of the request that failed, and OneUptime's answer to that request names the whole id in its `X-Request-Id` header. The ingress and the app both write the id on their lines of the request: the ingress at the end of its access line, as `req=` and the id, and the app after the time and level of each line it writes while answering, as `[ref 1a2b3c4d]`. The app writes an error with its stack, on a line of its own that names the reference, so a search of both logs for the reference shows what failed and where:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
```

With `LOG_FORMAT=json`, each of the app's lines holds the reference in its `reference` field, and the whole id in `requestId`.

A proxy in front of OneUptime can send an id of its own in `X-Request-Id`, so that its logs name the same request. OneUptime keeps an id that starts with eight hexadecimal digits and goes on with up to 120 letters, digits, dots, dashes, underscores or colons, such as a UUID, and replaces any other id with one of its own.
:::

## Следующие шаги

:::cards
- [Завершите настройку сервера](/docs/installation/self-hosting-guide#завершите-настройку-сервера): Почта, затем SMS и звонки, каждый с проверкой.
- [Быстрый старт](/docs/introduction/quickstart): Ваш первый монитор, первая политика дежурств и первая страница статуса.
- [Обновление OneUptime до новой версии](/docs/installation/upgrading): Что требует от вас каждая основная версия.
- [Архитектура самостоятельного размещения](/docs/self-hosted/architecture): Как устроены компоненты.
:::
