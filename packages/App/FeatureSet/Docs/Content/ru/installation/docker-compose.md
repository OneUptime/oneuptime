# Docker Compose

Запустите полноценный бесплатный экземпляр OneUptime на одном Linux-сервере с помощью Docker Compose. Эта страница проведёт вас от чистого сервера до работающего экземпляра, а затем расскажет об HTTPS, подготовке к продакшену, резервных копиях, обновлениях и удалении. Чтобы работать с кодом самого OneUptime, см. [Локальная разработка](/docs/installation/local-development).

:::cards
- [Установка OneUptime](#установка-oneuptime): От чистого сервера до первой учётной записи за пять шагов.
- [Настройка HTTPS](#настройка-https): Пусть OneUptime получит сертификат сам, или поставьте перед ним свой прокси.
- [Чек-лист для продакшена](#чек-лист-для-продакшена): Что решить до прихода реального трафика.
- [Обновление OneUptime](#обновление-oneuptime): Переход на последний выпуск.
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

Новая установка запускает `postgres:17`: `npm start` задаёт `POSTGRES_VERSION=17` в `config.env` до первого запуска PostgreSQL. Установка, в `config.env` которой нет `POSTGRES_VERSION`, запускает `postgres:15`, пока `npm run upgrade-postgres` не переведёт её на PostgreSQL 17 и том `postgres-17`, как описано в разделе [Перенесите PostgreSQL на новую основную версию](#перенесите-postgresql-на-новую-основную-версию). Автономный быстрый старт запускает `postgres:15`.

> [!NOTE]
> Сервис `valkey` запускает [Valkey](https://valkey.io), форк Redis 7.2 под лицензией BSD, который настраивается параметрами `VALKEY_*` в `config.env`. Подойдёт любой сервер с протоколом Redis — при желании направьте `VALKEY_HOST` на управляемый Redis. До 13.0.0 эти параметры назывались `REDIS_*`; старые имена по-прежнему читаются, контейнер по-прежнему отвечает на имя хоста `redis`, а `npm run update` их не переписывает, поэтому старый `config.env` не требует правок.

Для продакшена большого масштаба или когда нужна высокая доступность используйте вместо этого [Helm-чарт](https://artifacthub.io/packages/helm/oneuptime/oneuptime) в Kubernetes: Docker Compose запускает по одной копии каждого сервиса на одном сервере. Как перенести установку вместе с её данными и ключами, описано на странице [Перенос OneUptime](/docs/installation/move).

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

Docker хранит базы данных OneUptime в своём корневом каталоге данных, `/var/lib/docker`, на системном диске, если вы его не перенесёте. Если большой диск сервера — другой, до первого запуска прочитайте раздел [Перенос данных OneUptime на отдельный диск](#перенос-данных-oneuptime-на-отдельный-диск).

Также понадобятся:

- **Docker** с плагином **Docker Compose v2** (команда `docker compose`).
- **Git**, чтобы загрузить OneUptime.
- **Node.js и npm**, которые запускают скрипты `npm start` и `npm run update`, оборачивающие Docker Compose.
- **Свободные порты 80, 443 и 4317** на сервере. В таблице ниже перечислены все порты, которые OneUptime использует на хосте.

| Порт хоста | Кто использует | Параметр | Для чего |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | Панель, API, приём телеметрии и проверка Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS для вашего экземпляра, когда OneUptime управляет сертификатом, а также для страниц статуса и панелей на собственных доменах. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP по gRPC без TLS от экспортёров OpenTelemetry и от вашего собственного прокси. Оставьте параметр пустым, чтобы закрыть порт. См. [Отправка OTLP по gRPC](#отправка-otlp-по-grpc). |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Даёт `npm run backup` и `restore.sh` доступ к PostgreSQL с самого сервера. Опубликован только на `127.0.0.1`. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | Собственный сервер зонда. Ничему за пределами сервера он не нужен. |
| 5140, UDP и TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Syslog от ваших сетевых устройств. См. [Сетевые события](/docs/monitor/network-events). |
| 2055, 4739 и 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX и sFlow от ваших сетевых устройств. См. [Сетевой трафик](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP-трапы. У зонда нет привилегий для порта ниже 1024, поэтому на большинстве серверов он не может открыть этот порт: задайте порт выше 1024, например `1162`, и отправляйте трапы своих устройств туда. См. [Мониторинг сетевых устройств](/docs/monitor/network-device-monitor). |

`probe-1` uses the host's network, so it listens for syslog, flow records and SNMP traps on every address of the server. Let only your network devices reach those ports through your firewall. To close a receiver, set its setting to `false` in `config.env` and run `npm start`: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (all three flow ports) or `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. A flow port set to `0` closes that port alone. The low-RAM overlay, `docker-compose.low-ram.yml`, keeps the syslog receiver and the flow collector off.

Эти порты не обязаны быть свободны. Если один из них занят другой программой, этот приёмник остаётся выключенным, а всё остальное в OneUptime работает. Журнал зонда сообщает, какой порт он не смог открыть, а `npm run doctor` называет параметр, который его переносит.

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

На сервере с systemd установщик также настраивает запуск Docker при каждой загрузке (`systemctl enable docker`), поэтому OneUptime возвращается после перезагрузки.

Так OneUptime запускают в продакшене: установщик разворачивает [полную установку из репозитория](#полная-установка-из-репозитория), описанную ниже, а `npm run update`, `npm run backup`, `npm run restore` и `npm run doctor` поддерживают её работу. [Автономный быстрый старт](#автономный-быстрый-старт-без-клонирования-и-без-nodejs) нужен, чтобы попробовать OneUptime.

### Автономный быстрый старт (без клонирования и без Node.js)

Быстрый старт запускает OneUptime из одного файла, чтобы его попробовать: для сервера, на который вы полагаетесь, используйте установщик выше. У быстрого старта нет ни одного из инструментов полной установки:

- `npm run update`, который добавляет новые настройки, применяет изменённые значения по умолчанию и останавливается, прежде чем обновление пропустит мажорную версию: вместо этого [Обновление быстрого старта](#обновление-быстрого-старта) заново скачивает файл.
- `npm run backup` и `npm run restore`, а также то, что Настройка сервера в Admin Dashboard показывает об их резервных копиях: [Резервное копирование быстрого старта](#резервное-копирование-быстрого-старта) делает это вручную.
- `npm run doctor` и проверки, которые `npm start` выполняет до и после запуска OneUptime: у быстрого старта есть собственный doctor, о нём ниже.
- Ограничения памяти, рассчитанные под сервер: если памяти меньше 16 ГБ, задайте их сами в `.env`, как показано в заголовке файла.
- Оверлеи low-RAM и scale, встроенный ClamAV и файл append-only у Valkey (`VALKEY_APPEND_ONLY`).
- OTLP по gRPC на порту 4317, который открывает полная установка: быстрый старт открывает его, только пока `.env` задаёт `ONEUPTIME_OTLP_GRPC_PORT`, как показано в заголовке файла.
- Собственный центр сертификации (`TRUSTED_CA_CERTIFICATES_FILE`): быстрый старт не монтирует такой файл.

Если на хосте уже установлен Docker с плагином Compose v2 и вы хотите запустить OneUptime без клонирования репозитория и без установки Node.js, скачайте автономный файл `compose.quickstart.yml` вместе с профилем seccomp для зонда и запустите его в этой папке:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

При первом запуске `init-secrets` создаёт случайные 256-битные секреты в постоянных томах Docker, поэтому перезапуски автоматически используют их повторно, а конфигурация ClickHouse встроена прямо в файл Compose. Зонд запускает браузеры ваших синтетических мониторов в такой же изоляции, как в полной установке, с профилем seccomp из `compose.quickstart.seccomp.json`: держите его в той же папке, иначе запуск остановится, ничего не изменив.

Чтобы задать собственный `HOST`, HTTPS, порты, почту или свои секреты, поместите стандартный файл `.env` рядом с `compose.quickstart.yml` и снова выполните `docker compose -f compose.quickstart.yml up -d`. Любая настройка, которая есть в [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) для приложения, ingress, зонда и Runner, работает там с тем же значением по умолчанию, что и в полной установке. Заключайте значение, в котором есть `$` или `#`, в одинарные кавычки, например `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: без них Compose читает `$` как начало переменной, а `#` как начало комментария.

Затем создайте учётную запись администратора по ссылке для регистрации, которую приложение записывает в свой журнал после запуска: создать первую учётную запись может только эта ссылка, в которой есть токен настройки сервера. Найти её можно так:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

Если что-то не работает, запустите doctor быстрого старта рядом с `compose.quickstart.yml`. Он работает на собственном образе OneUptime в сети быстрого старта, поэтому ему не нужны ни репозиторий, ни Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

It checks that PostgreSQL, Valkey and ClickHouse answer and that the app is ready, asks OneUptime what it sees of itself, as `npm run doctor` does, and lists what is wrong, worst first, each with its fix, then what is worth knowing but no fault, marked •, such as which products are switched off. It exits with `1` when something marked ✗ needs fixing, and takes `--json` and `--quiet` as `npm run doctor` does. It does not see the containers themselves, and says to run `docker compose -f compose.quickstart.yml ps` for them, unless you hand it the Docker socket, read-only, for that run:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

### Полная установка из репозитория

:::steps
### Клонируйте ветку release

Ветка `release` содержит файлы последнего выпуска.

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Создайте config.env

Все настройки OneUptime хранятся в `config.env`. Начните с примера:

```bash
cp config.example.env config.env
```

`config.env` будет хранить все пароли и ключи вашей установки. `npm start` делает его доступным для чтения и записи только вам (режим `600`), прежде чем записать их, и предупреждает, если `config.env` могут прочитать другие пользователи сервера. См. [Храните секреты в своём хранилище секретов](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store).

`config.example.env` перечисляет настройки, которые меняют в большинстве установок. Любая другая настройка, которую читает сервер OneUptime, тоже работает в `config.env`, например `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` для ограничения частоты входа: `npm start` передаёт её OneUptime, а настройка, которую вы не задали, сохраняет значение по умолчанию.

[Справочник настроек](/docs/self-hosted/settings-reference) перечисляет все настройки с их значениями по умолчанию и значениями Helm-чарта, которые их задают.

`npm start` предупреждает об имени в `config.env`, которое не читает ни одна часть OneUptime, и называет настройку, которую вы, вероятно, имели в виду:

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

Это только предупреждение: OneUptime запускается. `npm run doctor` говорит то же самое и подсказывает исправление. Зонды и Runner, которые запускает Docker Compose, читают собственные настройки `GLOBAL_PROBE_1_...`, `GLOBAL_PROBE_2_...` и `GLOBAL_RUNNER_...`; чтобы передать одному из них другую настройку, добавьте её в `environment` этого сервиса в `docker-compose.override.yml`.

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

Откройте ссылку для регистрации, которую `npm start` выводит после **OneUptime is up!**, например `http://localhost/accounts/register?setup=...`, и зарегистрируйтесь. Первая учётная запись нового экземпляра становится его главным администратором, который может открыть Admin Dashboard по адресу `/admin`. Создать эту учётную запись может только ссылка, в которой есть токен настройки сервера — `ONEUPTIME_SETUP_TOKEN` из `config.env`: регистрация без него отклоняется, поэтому никто, кто первым найдёт ваш сервер, не сможет сделать себя его администратором. `npm run status-check` выводит ссылку снова. Когда на сервере уже есть учётная запись, токен больше не используется.

Чтобы создать учётную запись без браузера, задайте `ONEUPTIME_FIRST_ADMIN_EMAIL` и `ONEUPTIME_FIRST_ADMIN_PASSWORD` (от 15 до 100 символов) в `config.env` до первого запуска: OneUptime создаёт учётную запись при запуске, после чего пароль можно удалить из `config.env`. Установщик по адресу `https://oneuptime.com/install.sh` запрашивает их.

Любой, кто может открыть страницу, сможет зарегистрироваться после вас. Чтобы запретить это, откройте Admin Dashboard, перейдите в **Настройки > Аутентификация** и выключите **Разрешить регистрацию**. Люди, которых вы приглашаете в проект, по-прежнему смогут создать учётную запись. Чтобы регистрация была выключена с первого запуска, задайте `DISABLE_SIGNUP=true` в `config.env` до него: OneUptime читает эту настройку один раз, пока сервер новый, а дальше всё решает переключатель.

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
| `ONEUPTIME_SETUP_TOKEN` | Создание первой учётной записи нового сервера, учётной записи его администратора: это может только ссылка для регистрации, в которой он есть. Не используется, когда на сервере уже есть учётная запись. |

> [!IMPORTANT]
> Не меняйте секреты после того, как OneUptime запустился. PostgreSQL принимает свой пароль, только когда создаёт свою базу данных, а если позже изменить один лишь `ENCRYPTION_SECRET`, все значения, зашифрованные старым, станут нечитаемыми: вместо этого меняйте его командой `npm run rotate-encryption-secret`, которая заново шифрует каждое сохранённое значение новым ключом. Поэтому `npm start` задаёт `DATABASE_PASSWORD` и `ENCRYPTION_SECRET` только при новой установке, до того как PostgreSQL создаст свою базу данных.

С Docker CLI сделайте `config.env` доступным только вам и сами замените заглушки перед первым запуском:

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

Последняя команда выводит `0`: заглушек не осталось. Цикл использует GNU `sed`, который есть на любом Linux-сервере и который сохраняет режим файла.

## Настройка HTTPS

OneUptime serves plain HTTP until you choose one of three ways to add HTTPS:

| | Let OneUptime get a certificate | Use your own certificate | Use your own reverse proxy |
| --- | --- | --- | --- |
| **TLS ends at** | OneUptime's `ingress`, with a free Let's Encrypt certificate it renews itself | OneUptime's `ingress`, with a certificate you give it: from your own certificate authority, a wildcard, or one you bought | Your proxy: Caddy, Nginx or a load balancer |
| **You need** | A public domain name pointing at the server, and ports 80 and 443 reachable from the internet | A certificate for your domain and its private key | A proxy, and a certificate for your domain |
| **Settings** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Status pages on custom domains** | Work with no extra setup | Free certificates with `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, or one you upload for each domain | Your proxy has to serve those domains too: see [Custom domains behind your own proxy](#custom-domains-behind-your-own-proxy) |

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

Set them besides the settings of [Let OneUptime get a certificate](#oneuptime-получает-сертификат-сам), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

#### Your own ACME server

With step-ca, for example, on a network the internet does not reach:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime connects to the ACME server over HTTPS, so it has to trust the server's certificate: put your certificate authority's root in the file `TRUSTED_CA_CERTIFICATES_FILE` names (see [Trust your own certificate authority](#доверие-собственному-центру-сертификации)). Without it, the order fails and says so. The ACME server then checks `HOST`'s name on port 80 of the server, or over DNS with `ACME_DNS_PROVIDER`. Browsers trust the certificate when the devices they run on trust your certificate authority, and `npm run doctor` checks it against that file too.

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

The [standalone quickstart](#автономный-быстрый-старт-без-клонирования-и-без-nodejs) mounts no `certs` folder: to use your own certificate, run OneUptime with the installer.

### Ваш собственный обратный прокси

В этих шагах прокси работает на том же сервере, что и OneUptime. Если ваш прокси работает на другой машине, пропустите первый шаг, направьте прокси на порт 80 этого сервера и межсетевым экраном вашего облачного провайдера разрешите доступ к портам 80 и 443 только прокси: посетитель, который обращается к OneUptime в обход прокси, может выбрать адрес, по которому OneUptime его учитывает.

:::steps
#### Переведите ingress с портов 80 и 443

Прокси нужны порты 80 и 443, поэтому переведите ingress на другие порты, опубликованные только на loopback-адресе `127.0.0.1` этого сервера, чтобы посетители попадали в OneUptime только через ваш прокси:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

Последняя строка тоже оставляет OTLP по gRPC только на loopback-адресе. Как передать его дальше от вашего прокси, описано в разделе [Через собственный прокси](#через-собственный-прокси).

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
> OTLP по HTTP (`/otlp`) доходит до OneUptime через ваш прокси как есть. Для OTLP по gRPC настройте прокси так, чтобы он передавал его на порт 4317: см. [Через собственный прокси](#через-собственный-прокси).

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

Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, then run `npm start`. The ingress now takes only connections that open with the PROXY protocol on ports 8080 and 8443, and `npm start`, `npm run doctor` and the bundled probe reach it on `127.0.0.1:7848` instead (see [Behind a load balancer that sends the PROXY protocol](#за-балансировщиком-нагрузки-который-отправляет-протокол-proxy)).

`npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` A custom domain is served with its own Let's Encrypt certificate within 15 minutes of being verified: its Status column says when.

## Отправка OTLP по gRPC

Ingress принимает OTLP по gRPC без TLS на порту 4317 сервера — порту OpenTelemetry по умолчанию, — где его публикует `ONEUPTIME_OTLP_GRPC_PORT` в `config.env`. Направьте экспортёр на `oneuptime.example.com:4317` с выключенным TLS и отправляйте ключ приёма в заголовке `x-oneuptime-token`. В OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime serves its address over HTTPS itself, with a Let's Encrypt certificate (`PROVISION_SSL=true`) or [your own](#use-your-own-certificate) (`SSL_CERTIFICATE_FILE`), or through your own proxy.

### Через собственный прокси

Ваш прокси завершает TLS и передаёт gRPC на порт 4317 как HTTP/2 без TLS. Если прокси работает на этом сервере, опубликуйте порт только на loopback-адресе, как в разделе [Ваш собственный обратный прокси](#ваш-собственный-обратный-прокси):

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

Затем настройте прокси так, чтобы он отправлял туда сервисы OTLP gRPC — рядом с тем, что он уже отправляет в OneUptime:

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
Добавьте `location` и `http2 on;` в уже настроенный у вас блок server и сохраните в нём строки сертификата и `proxy_set_header`. Nginx до версии 1.25.1 принимает `listen 443 ssl http2;` вместо `http2 on;`.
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

Затем экспортёры отправляют данные на `oneuptime.example.com:443` по TLS, без `insecure: true`. Если прокси работает на другой машине, направьте его на порт 4317 этого сервера, а не на `127.0.0.1:4317`, и разрешите доступ к этому порту только прокси.

### Закрытие порта

Оставьте настройку пустой в `config.env` и выполните `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP по HTTP продолжает работать на `ONEUPTIME_HTTP_PORT`. В `config.env`, созданном до появления этой настройки, нет строки для неё, поэтому порт остаётся закрытым, пока `npm run update` не добавит эту строку. `NGINX_HTTP2=off` выключает gRPC и на этом порту.

`npm run doctor` отправляет на порт вызов без ключа, как это сделал бы экспортёр, и сообщает, отвечает ли на него OneUptime.

## Адреса посетителей

OneUptime учитывает каждого посетителя по адресу, с которого тот подключается: его читают ограничения входа, другие ограничения по адресу и списки разрешённых IP страниц статуса и панелей. Трём конфигурациям нужна настройка, чтобы этот адрес был собственным адресом посетителя:

| Конфигурация | Настройка |
| --- | --- |
| Люди обращаются к OneUptime по IPv6, например через запись `AAAA` | IPv6 в сети OneUptime, в `docker-compose.override.yml` |
| Перед OneUptime стоит ваш собственный обратный прокси | `TRUSTED_PROXY_HOPS=2`, а ingress опубликован на `127.0.0.1` (см. [Ваш собственный обратный прокси](#ваш-собственный-обратный-прокси)) |
| Перед OneUptime стоит балансировщик нагрузки, который сам завершает каждое подключение: балансировщик DigitalOcean или Hetzner, Linode NodeBalancer, AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true` и адреса балансировщика нагрузки (см. [За балансировщиком нагрузки, который отправляет протокол PROXY](#за-балансировщиком-нагрузки-который-отправляет-протокол-proxy)) |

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

### За балансировщиком нагрузки, который отправляет протокол PROXY

Балансировщик нагрузки, который сам завершает каждое подключение, передаёт OneUptime каждого посетителя со своего адреса, поэтому OneUptime считает их всех одним посетителем. Большинство таких балансировщиков умеют отправлять протокол PROXY, который называет посетителя в начале каждого подключения: в настройках балансировщиков нагрузки DigitalOcean и Hetzner это переключатель **Proxy Protocol**, а у Linode NodeBalancer — параметр **Proxy Protocol** в конфигурации каждого порта.

Включите его на балансировщике нагрузки и в `config.env` одновременно. Когда он включён, ingress принимает там, где его публикуют `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` и `ONEUPTIME_OTLP_GRPC_PORT`, только подключения, которые начинаются с протокола PROXY, и сбрасывает все остальные:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` — адреса, с которых балансировщик нагрузки подключается к этому серверу, через запятую: диапазон его частной сети или его собственные адреса. OneUptime берёт адрес посетителя из протокола PROXY только у подключений с этих адресов, а подключение откуда-либо ещё сохраняет собственный адрес. Затем выполните `npm start`: он останавливается, если переключатель включён, а адреса не заданы.

Не пускайте к этим портам никого, кроме балансировщика нагрузки, с помощью межсетевого экрана вашего облачного провайдера: любой, кто доберётся до них с адреса, которому вы доверяете, может выдать любой адрес за свой.

Собственные запросы этого сервера — от встроенных зондов, от проверки в конце `npm start` и от `npm run doctor` — идут на `127.0.0.1:7848`, где ingress, пока протокол включён, принимает их без протокола PROXY; `npm start` направляет туда зонды и сообщает об этом. Оставьте `TRUSTED_PROXY_HOPS` как есть: балансировщик нагрузки, который отправляет протокол PROXY, не добавляет `X-Forwarded-For`.

[Автономный быстрый старт](#автономный-быстрый-старт-без-клонирования-и-без-nodejs) принимает обе настройки в своём `.env`. Его зонд обращается к ingress по имени в собственной сети быстрого старта, поэтому и там направьте его на порт, который принимает запросы без протокола PROXY, с помощью `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` в том же `.env`: иначе он показывает «Отключено» и не выполняет ни одного монитора.

Чтобы выключить его, очистите `INGRESS_PROXY_PROTOCOL` в `config.env`, выключите его на балансировщике нагрузки и выполните `npm start`.

Когда несколько человек входят с одного адреса частной сети, страница **Состояние OneUptime** в Admin Dashboard сообщает об этом и называет настройку, которая это меняет.

## За исходящим прокси

Когда этот сервер выходит в интернет только через прокси, он нужен трём частям OneUptime. Каждая берёт его из своего места:

| Что выходит в интернет | Где задаётся его прокси |
| --- | --- |
| Приложение OneUptime и глобальный Runner, а также воркер, критический воркер и обработчик записи телеметрии оверлея масштабирования: почтовые и SMS-провайдеры, Slack, Microsoft Teams, вебхуки, провайдеры LLM и Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` и `NO_PROXY` в `config.env` |
| Зонд — для сайтов, которые он отслеживает | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` и `GLOBAL_PROBE_1_NO_PROXY` в `config.env` |
| Docker — когда скачивает образы OneUptime | Собственный прокси демона Docker |

Прежде чем что-либо скачивать, `npm start` предупреждает, когда прокси задан, а у демона Docker его нет, и когда в вашей оболочке задан прокси, которого нет в `config.env`.

:::steps
### Задайте прокси в config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

Имя пользователя и пароль указываются в URL в процентной кодировке: `http://user:p%40ss@proxy.corp.example:3128` для пароля `p@ss`. Указывайте прокси по адресу, доступному из контейнеров. Внутри контейнера `127.0.0.1` и `localhost` — это сам контейнер, а не этот сервер.

К собственным сервисам OneUptime всегда обращаются напрямую. `NO_PROXY` перечисляет через запятую другие хосты, к которым нужно обращаться напрямую: имя, суффикс, например `.corp.example`, или диапазон, например `10.0.0.0/8`. В `config.env`, созданном до появления этих строк, их нет: `npm run update` добавляет их.

### Передайте прокси демону Docker

В Linux откройте drop-in-файл для службы Docker:

```bash
sudo systemctl edit docker
```

Добавьте эти строки и сохраните:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Перезапустите Docker. Контейнеры OneUptime останавливаются, пока он перезапускается:

```bash
sudo systemctl restart docker
```

Теперь `docker info` показывает прокси как `HTTP Proxy` и `HTTPS Proxy`. В Docker Desktop вместо этого задайте его в собственных настройках Docker Desktop: Resources, затем Proxies.

### Запустите OneUptime с прокси

```bash
npm start
```

Контейнеры создаются заново с прокси. `docker compose restart` не перечитывает `config.env`.
:::

Чтобы увидеть, что использует сервер, откройте «Пакет поддержки» в Admin Dashboard. Его `outboundProxy` называет прокси по хосту и порту, но никогда — его имя пользователя или пароль, и перечисляет хосты, к которым сервер обращается напрямую, что бы ни говорил `NO_PROXY`. Какие подключения идут через прокси, описано на странице [Доступ к частной сети](/docs/self-hosted/private-network-access#за-исходящим-прокси).

## Доверие собственному центру сертификации

OneUptime доверяет публичным центрам сертификации. Сервер, сертификат которого подписал ваш собственный центр сертификации, отклоняется, пока OneUptime не начнёт доверять и этому центру: SMTP-ретранслятор, провайдер SSO, вебхук, отслеживаемый сайт или прокси, который инспектирует TLS. Одна настройка заставляет все части OneUptime доверять ему.

:::steps
### Положите сертификаты на сервер

Скопируйте сертификат вашего центра сертификации в папку `certs` в папке OneUptime и дайте всем пользователям сервера право читать его:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

Файл в формате PEM: он начинается с `-----BEGIN CERTIFICATE-----`. Чтобы доверять нескольким центрам, поместите их сертификаты в файл один за другим. Сертификат в формате DER преобразуется командой `openssl x509 -inform der -in ca.crt -out ca.pem`. Git не трогает ваши файлы в папке `certs`.

### Укажите файл в config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

Путь, который не начинается с `/`, отсчитывается от папки OneUptime. В `config.env`, созданном до появления этой настройки, этой строки нет: `npm run update` добавляет её.

### Запустите OneUptime с вашим центром сертификации

```bash
npm start
```

Сначала `npm start` проверяет файл. Он останавливается, если файла нет или в нём нет ни одного сертификата, и сообщает, скольким центрам сертификации доверяет OneUptime.
:::

Docker Compose монтирует файл только для чтения в приложение, ingress, зонды и глобальный Runner, а также в воркер, критический воркер и обработчик записи телеметрии оверлея масштабирования. Каждый из них доверяет ему наряду с публичными центрами сертификации: для почты, единого входа, вебхуков, провайдеров LLM, Let's Encrypt или [собственного ACME-сервера](#order-certificates-from-another-acme-server-or-over-dns), а также каждого монитора. При запуске зонды также передают его браузерам синтетических мониторов. [Автономный быстрый старт](#автономный-быстрый-старт-без-клонирования-и-без-nodejs) не монтирует такой файл: чтобы доверять собственному центру сертификации, запускайте OneUptime через установщик.

Каждый контейнер читает файл при запуске. После изменения содержимого файла перезапустите OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` и `NODE_TLS_REJECT_UNAUTHORIZED` в `config.env` не доходят ни до одного контейнера, поэтому ничего не меняют: `npm run doctor` сообщает об этом, когда находит их. Не выключайте проверку сертификатов, чтобы достучаться до такого сервера. Тогда любой в сети сможет читать и изменять то, что отправляет OneUptime.

`TWILIO_CA_BUNDLE`, если он задан, называет единственные центры сертификации, которым доверяют запросы OneUptime к Twilio: не публичные и не ваши. Оставьте его пустым, и эти запросы будут доверять и тем, и другим.

**Состояние OneUptime** в Admin Dashboard предупреждает за 30 дней до истечения срока действия одного из ваших центров сертификации и сообщает, когда срок одного из них истёк или файл не удаётся прочитать. «Пакет поддержки» перечисляет их в `trustedCaCertificates`: имя, издателя, дату истечения срока и отпечаток каждого, но никогда — сам файл.

## Чек-лист для продакшена

Docker Compose запускает по одной копии каждого сервиса на одном сервере, что подходит небольшим командам и домашним лабораториям. Прежде чем на него полагаться, пройдитесь по этому списку.

| Область | Что сделать |
| --- | --- |
| **Секреты** | Ни одно значение в `config.env` больше не является заглушкой `please-change-this-to-random-value`. См. [Сгенерируйте случайные секреты](#сгенерируйте-случайные-секреты), а для установки, запущенной с заглушкой в `DATABASE_PASSWORD`, — [Смените пароль базы данных](#смените-пароль-базы-данных). Читать `config.env` можете только вы: `npm run doctor` сообщает, когда его могут читать другие пользователи сервера, а `npm run doctor -- --fix` это исправляет. См. [Храните секреты в своём хранилище секретов](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store). |
| **HTTPS** | К OneUptime обращаются по HTTPS, и задан `HTTP_PROTOCOL=https`. См. [Настройка HTTPS](#настройка-https). |
| **Регистрации** | Когда у команды появятся учётные записи, выключите **Разрешить регистрацию** в **Настройки > Аутентификация** в Admin Dashboard. |
| **Ссылки для входа** | Страница входа предлагает отправить на почту ссылку, по которой человек входит в систему, и для этого нужен почтовый сервер. Если вам это не нужно, выключите **Разрешить вход по ссылке из письма** в **Настройки > Аутентификация** в Admin Dashboard. См. [Войдите по ссылке из письма](/docs/introduction/your-account#войдите-по-ссылке-из-письма). |
| **Межсетевой экран** | В интернет открыты только порты 80 и 443 (и SSH). OneUptime публикует порт 5400 PostgreSQL только на `127.0.0.1`. Любой другой порт, который вы публикуете, закройте межсетевым экраном облачного провайдера: правила `ufw` не действуют на порты, которые публикует Docker. |
| **Запуск при загрузке** | Docker запускается при каждой загрузке, поэтому OneUptime возвращается после перезагрузки. На сервере с systemd `systemctl is-enabled docker` выводит `enabled`; если нет, выполните `sudo systemctl enable docker`. Установщик включает это, а `npm start` и `npm run doctor` сообщают, когда это выключено. |
| **Адреса посетителей** | Страница **Состояние OneUptime** в Admin Dashboard не сообщает, что несколько человек входят с одного адреса. См. [Адреса посетителей](#адреса-посетителей). |
| **Резервные копии** | PostgreSQL копируется каждый день, и копии уходят с сервера. См. [Резервное копирование и восстановление](#резервное-копирование-и-восстановление). Восстановление отрепетировано: см. [Аварийное восстановление](/docs/installation/disaster-recovery#проверочное-восстановление). |
| **Почта** | В Admin Dashboard в **Настройки > Уведомления > Email** настроен почтовый сервер, чтобы OneUptime мог отправлять приглашения и уведомления. См. [SMTP](/docs/emails/smtp). |
| **Диск** | За свободным местом следят. ClickHouse растёт вместе с хранимой телеметрией (см. [Подбор размеров и планирование ёмкости](/docs/installation/sizing)); лог каждого контейнера ограничен 50 МБ (3 ротируемых файла). Корневой каталог данных Docker находится на диске, где есть место для роста: см. [Перенос данных OneUptime на отдельный диск](#перенос-данных-oneuptime-на-отдельный-диск). |
| **Обновления** | OneUptime обновляется не реже раза в неделю. Релизы выходят часто. См. [Обновление OneUptime](#обновление-oneuptime). |
| **Наблюдение извне** | Кто-то за пределами OneUptime узнаёт, когда он останавливается. См. [Наблюдение за OneUptime извне](#наблюдение-за-oneuptime-извне). |
| **Собственные метрики** | OneUptime отправляет свои метрики, трассировки и логи во внешнюю систему, которая оповещает по ним. См. [Мониторинг OneUptime](/docs/self-hosted/monitor-oneuptime). |
| **Высокая доступность** | Если она нужна, переходите на [Helm-чарт](https://artifacthub.io/packages/helm/oneuptime/oneuptime) в Kubernetes. См. [Перенос OneUptime](/docs/installation/move). |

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

PostgreSQL хранит всё, что вы настраиваете: мониторы, инциденты, страницы статуса, пользователей. `npm run backup` сохраняет его дамп в файл в папке `Backups`, а `npm start` планирует его запуск каждую ночь. Enterprise Edition также может по расписанию создавать резервные копии PostgreSQL и ClickHouse в принадлежащем вам хранилище из Admin Dashboard: см. [Резервные копии](/docs/installation/backups). [Аварийное восстановление](/docs/installation/disaster-recovery) говорит, сколько данных может потерять каждый способ резервного копирования и как отрепетировать восстановление.

:::steps
### Передайте скрипту резервного копирования пароль базы данных

Оставьте `DATABASE_BACKUP_PASSWORD` пустым в `config.env`, чтобы автоматически использовать `DATABASE_PASSWORD` (или задайте отдельный пароль для внешнего PostgreSQL).

### Запустите резервное копирование

```bash
npm run backup
```

Команда запускает Docker напрямую, без `sudo`, и записывает файл `Backups/db-<date>T<time>Z-v<version>.backup`, названный по времени своего начала в UTC и по версии OneUptime, которая его создала. После удачного резервного копирования она удаляет копии, сделанные раньше него более чем на `BACKUP_KEEP_DAYS` дней (по умолчанию 14; 0 сохраняет все), и отказывается запускаться, если в папке меньше места, чем размер последней копии плюс пятая часть, чтобы не заполнить диск, на котором живёт база данных. Отдельно сохраните резервную копию `config.env` (особенно `ENCRYPTION_SECRET` или файла, который указывает `ENCRYPTION_SECRET_FILE`). Запускайте её от имени пользователя, которому принадлежит `config.env`, или от root: никто другой не может прочитать закрытый `config.env`.

Каждый запуск сообщает OneUptime, как он прошёл, поэтому «Настройка сервера» в Admin Dashboard показывает, когда завершилась последняя резервная копия, и предупреждает, если копия не удалась или последней больше недели. Запуск, чей дамп не удался, сообщает об этом и завершается с ошибкой, чтобы задание cron это заметило.

Неудачное резервное копирование или неделя без резервных копий — находка «Состояния OneUptime», которую нужно исправить. Главные администраторы узнают об этом из своих [уведомлений о сбоях](/docs/emails/email-providers#узнавать-когда-почта-или-зонды-перестают-работать) и ещё раз — когда резервное копирование снова заработает.

### Проверьте ночную резервную копию

`npm start` планирует `npm run backup` на каждый день в 03:00 по времени этого сервера: таймером systemd `oneuptime-backup.timer`, когда он работает от root, иначе в `/etc/cron.d/oneuptime-backup`, иначе в вашем crontab. Каждый запуск по расписанию записывает, что он сделал, в `Backups/backup.log` и оставляет на диске 2 ГБ свободного места сверх своего дампа (десятую часть диска, если он меньше 20 ГБ): когда места меньше, он не делает дамп, и «Настройка сервера» сообщает, что резервное копирование не удалось из-за нехватки места на диске. Если это таймер systemd, эта команда показывает, когда он сработает в следующий раз:

```bash
systemctl list-timers oneuptime-backup.timer
```

В crontab его показывает `crontab -l`. Чтобы делать резервную копию в другое время, задайте `BACKUP_AT` в `config.env` (например `BACKUP_AT=01:30`) и выполните `npm start`. Чтобы выключить расписание, задайте `BACKUP_SCHEDULE=off` и выполните `npm start`. `npm run doctor` сообщает, когда расписания нет или оно устарело, а `npm run doctor -- --fix` возвращает его. `npm start` ничего не планирует, пока включены резервные копии по расписанию Enterprise Edition или пока ваше собственное задание cron запускает `npm run backup`. `backup.sh` и `restore.sh` работают из своей папки, поэтому `bash /opt/oneuptime/backup.sh` работает из любой папки.

### Проверьте, что резервная копия восстанавливается

Записанная резервная копия — это ещё не резервная копия, которая восстанавливается. Чтобы проверить её, выполните:

```bash
npm run backup -- --verify
```

После резервного копирования команда восстанавливает дамп во временный PostgreSQL в Docker с `pg_restore --exit-on-error`, подсчитывает его проекты и удаляет временный PostgreSQL. Ничего из того, что использует OneUptime, не меняется. Когда дамп не восстанавливается, запуск сообщает почему и завершается с ошибкой, а дамп сохраняется. Задайте `BACKUP_VERIFY=weekly` в `config.env`, и ночное резервное копирование будет проверять свой дамп раз в неделю, а также каждую ночь после проверки, которая не прошла.

Проверке нужно свободное место там, где Docker хранит свои данные, — для второй копии базы данных. Когда места недостаточно или Docker не может запустить временный PostgreSQL, проверка не выполняется: запуск сообщает почему и завершается с ошибкой, а резервная копия сохраняется. Каждая проверка сообщает OneUptime, как она прошла, поэтому «Настройка сервера» показывает, когда резервная копия последний раз восстановилась и сколько длилось восстановление. С `BACKUP_VERIFY=weekly` и без пройденной проверки за 30 дней «Настройка сервера» сообщает, что восстанавливаемость резервных копий не подтверждена.

### Скопируйте резервные копии за пределы сервера

Копия на том же диске, что и база данных, не переживёт потерю этого диска.

Задайте `BACKUP_OFFSITE_DESTINATION` в `config.env`, и `npm run backup` будет копировать туда каждую сделанную резервную копию, проверять, что размер копии равен размеру резервной копии, и удалять там копии, сделанные раньше неё более чем на `BACKUP_KEEP_DAYS` дней, но никогда — только что сделанную. Копирует он с помощью rclone в образе Docker `rclone/rclone`, поэтому устанавливать ничего не нужно. Если оставить настройку пустой, как она поставляется, резервные копии остаются только на этом сервере. `BACKUP_OFFSITE_DESTINATION` — одно из следующего:

- `s3://my-bucket/oneuptime`: папка в бакете Amazon S3. Укажите регион бакета в `BACKUP_OFFSITE_REGION` (`us-east-1`, если пусто) и ключ доступа в `BACKUP_OFFSITE_ACCESS_KEY_ID` и `BACKUP_OFFSITE_SECRET_ACCESS_KEY` или не указывайте ни того, ни другого на сервере, роль экземпляра которого может использовать бакет.
- То же самое в хранилище, совместимом с S3, например MinIO, Cloudflare R2, Backblaze B2 или Wasabi, с его адресом в `BACKUP_OFFSITE_ENDPOINT`, например `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: папка на сервере, к которому вы подключаетесь по SSH. Путь отсчитывается от корня этого сервера, поэтому `sftp://backup@nas.example.com/~/oneuptime` — это папка в домашней папке `backup`, а `nas.example.com:2222` подключается к порту 2222. Вход выполняется с закрытым ключом, который указывает `BACKUP_OFFSITE_SSH_KEY`, иначе с `~/.ssh/id_ed25519`, `id_ecdsa` или `id_rsa`, и только на сервер, ключ которого есть в `~/.ssh/known_hosts`: подключитесь к нему один раз через `ssh`, чтобы добавить его туда. Это файлы пользователя, который запускает резервное копирование; ночное резервное копирование выполняется от имени пользователя, который запускал `npm start`.
- `/mnt/nas/oneuptime`: папка на этом сервере, например смонтированный туда сетевой ресурс.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

Ключу или учётной записи SSH нужно право записывать, читать, перечислять и удалять там файлы. `npm run doctor` делает каждое из этого с тестовым файлом и сообщает, что не удалось, поэтому ошибка обнаруживается до ночного резервного копирования. Ключи и парольная фраза никогда не показываются и не записываются в `Backups/backup.log`. Копируется только резервная копия PostgreSQL: резервные копии ClickHouse, описанные ниже, — нет.

Когда копирование не удаётся, резервная копия остаётся в папке `Backups`, запуск сообщает почему и завершается с ошибкой, а «Настройка сервера» показывает резервное копирование как неудачное: она сообщает, что последняя резервная копия не была скопирована с сервера. Иначе «Настройка сервера» сообщает, скопирована ли последняя резервная копия с сервера или находится только на этом сервере.

Чтобы копировать и `config.env` с `ENCRYPTION_SECRET`, который нужен для восстановления, задайте `BACKUP_OFFSITE_INCLUDE_CONFIG=true` и длинную парольную фразу в `BACKUP_OFFSITE_PASSPHRASE`. Рядом с каждой резервной копией копируется `config.env`, зашифрованный этой парольной фразой, как `config-<date>T<time>Z-v<version>.env.enc`. Чтобы прочитать его, выполните с OpenSSL 1.1.1 или новее, который запросит парольную фразу:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Храните парольную фразу не на этом сервере, например в менеджере паролей: без неё копию `config.env` прочитать нельзя.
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

`--with-clickhouse` сохраняет каждую таблицу, в которой есть строки, ровно один раз, без таблиц и представлений поверх неё: OneUptime создаёт их заново сам. Строки записываются без сжатия, и запуск отклоняется, если в папке нет для них места. Ни один из способов не сохраняет хранилища адресов и пользователей Событий безопасности, которые помнят, кем был адрес или пользователь, только 30 дней.

В назначении встроенной резервной копии `{BACKUP}` заменяется именем дампа, поэтому у каждой копии своё место: ClickHouse не перезаписывает ни одну резервную копию, так что назначение с `{DAY}` через месяц завершится ошибкой, когда копия за этот день уже будет там. Копии `File(...)` нужно место на диске ClickHouse, и запуск отклоняется, когда его слишком мало; она удаляется вместе со своим дампом. Копия в S3 хранится, пока её не удалят правила жизненного цикла самого бакета. Ключи никогда не появляются в командной строке или в том, что выводит резервное копирование.

Когда часть запуска, отвечающая за ClickHouse, не удаётся, запуск завершается с ошибкой, а «Настройка сервера» показывает резервное копирование как неудачное: она сообщает, что резервная копия PostgreSQL создана, а резервное копирование ClickHouse не удалось.

Чтобы восстановить ClickHouse вместе с PostgreSQL, выполните `npm run restore -- --with-clickhouse`. Экспорт восстанавливается в новую базу данных ClickHouse, и только потом она занимает место базы OneUptime, которая сохраняется как `oneuptime_old_<time>` без своих материализованных представлений. Если какой-то шаг завершится ошибкой, база данных ClickHouse останется прежней. Когда убедитесь, что восстановленные данные в порядке, удалите старую базу командой, которую восстановление выводит в конце.

Чтобы вместо этого восстановить встроенную резервную копию, выполните `npm run restore -- --clickhouse-native-restore`: она восстанавливается так же. Резервное копирование записывает, куда легла копия, без её ключей, рядом с дампом в `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`, поэтому копия в S3 восстанавливается с ключами из `CLICKHOUSE_BACKUP_DESTINATION`. `--with-clickhouse` тоже восстанавливает её, если у резервной копии нет экспорта. Чтобы восстановить копию из другого места, укажите его: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

Чтобы восстановить PostgreSQL, оставьте PostgreSQL работающим и задайте `DATABASE_RESTORE_*` в `config.env` (если оставить `DATABASE_RESTORE_PASSWORD` пустым, используется `DATABASE_PASSWORD`). Затем выполните `npm run restore` (или `bash restore.sh`): команда восстанавливает самую новую резервную копию из папки `Backups`, а прежде чем спросить подтверждение, показывает, когда эта копия была сделана, её возраст, размер и версию, которая её сделала, и перечисляет пять самых новых. Чтобы восстановить другую, назовите её: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, или задайте её имя в `DATABASE_RESTORE_FILENAME`. Резервные копии, которые более старый выпуск называл `db-<day of the month>.backup`, восстанавливаются так же. Прежде чем спросить подтверждение, команда также проверяет, что `ENCRYPTION_SECRET` — тот ключ, которым была зашифрована резервная копия, и останавливается, если это не так: задайте `ENCRYPTION_SECRET` равным значению, которое он имел в установке, сделавшей резервную копию, затем запустите её снова.

Восстановление само останавливает OneUptime и снова запускает его в конце, поэтому оставьте его работающим. Прежде чем что-либо менять, оно сохраняет базу данных в текущем виде в `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` пропускает этот шаг). Оно восстанавливает резервную копию в новую базу данных, обновляет её до установленной версии OneUptime и только затем ставит её на место базы данных OneUptime, которую сохраняет как `oneuptimedb_old_<time>`. Если какой-то шаг не удаётся, оно сообщает какой, и база данных OneUptime остаётся как была. Когда восстановленные данные вас устроят, удалите старую базу данных командой, которую восстановление выводит в конце.

Резервная копия восстанавливается на ту версию OneUptime, которая её сделала, или на более новую. Чтобы вернуться на более старую версию, сначала задайте её в `APP_TAG` в `config.env` и выполните `npm run update`, затем восстановите резервную копию, сделанную этой версией. С собственным PostgreSQL (`DATABASE_RESTORE_HOST`) его пользователю нужно право создавать базы данных (`ALTER USER <user> CREATEDB;`), и он должен быть владельцем базы данных OneUptime или суперпользователем.

> [!CAUTION]
> `restore.sh` заменяет всю базу данных резервной копией: всё, что изменилось после создания резервной копии, пропадает из OneUptime. Перед запуском он спрашивает подтверждение; проверьте резервную копию и имя базы данных, которые он показывает.

## Запускайте только то, что нужно

Многие серверы запускают OneUptime для одной задачи, например чтобы следить за сайтами и публиковать страницу статуса. Главный администратор может отключить продукты, которыми никто не пользуется, сразу для всех проектов на сервере в разделе **Настройки > Продукты** в Admin Dashboard.

- **Пресеты** задают все переключатели одним щелчком: **Мониторинг и страницы статуса** оставляет Мониторы, Инциденты, Дежурство, Страницы статуса и Плановое обслуживание; **Реагирование на инциденты** добавляет Оповещения, SLOs, Рабочие процессы и Сборники инструкций; **Всё** оставляет все продукты. **Выбрать продукты по одному** переключает отдельный продукт. Пользователи, Команды и Настройки проекта включены всегда.
- Отключённый продукт пропадает из меню **Продукты** каждого проекта, с главной страницы и из поиска, а **Настройки проекта > Продукты** показывает его как отключённый. Ссылка на одну из его страниц сообщает, что продукт отключён на этом сервере и кто может его включить.
- API, рабочие процессы и приложения Slack, Microsoft Teams и Mattermost отказываются создавать, изменять или удалять записи продукта, а Спросить ИИ его не учитывает. Чтение по-прежнему работает, потому что продукты, которые остаются включёнными, показывают записи других: инцидент называет свои мониторы.
- OneUptime AI не начинает над продуктом никакой работы: ни расследования, ни черновика постмортема, ни исправления, ни исправления кода, ни инсайта. Пока «Сборники инструкций» выключены, сборник инструкций по-прежнему запускается по своему расписанию, вебхуку и правилам, и ничто другое его не запускает: ни человек, ни автоматическое исправление, ни OneUptime AI, ни плейбук безопасности, ни рабочий процесс.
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

**Что ему нужно.** Измерено на выпуске 18.3.0 с Docker Compose, каждому сервису доступны одни и те же 4 ядра процессора, как на сервере с 4 ядрами. Память — это то, что показывает `docker stats`, среднее пяти замеров с интервалом 30 секунд:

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

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. With 16 GB or more it sets none, and each service keeps its own default. It sets none with the low-RAM overlay either, which limits every container itself. An install from before these settings has `VALKEY_MAX_MEMORY=2gb` in `config.env`, which `npm start` keeps: when it says the limits come to too much of the memory, empty that setting.

`npm start` также записывает в `config.env` объём памяти, под который он рассчитал лимиты, как `ONEUPTIME_MEMORY_SIZED_FOR`. Когда память Docker меняется больше чем на 5%, например когда вы меняете размер сервера, он заново рассчитывает каждый лимит, у которого всё ещё записанное им значение. С 16 ГБ и больше и без оверлея масштабирования он очищает их, поэтому каждый сервис снова берёт собственное значение по умолчанию. Он выводит каждый изменённый им лимит. Лимит, который вы изменили, остаётся таким, как вы его задали; если он меньше половины того, что дал бы ему `npm start`, `npm start` сообщает об этом при каждом запуске.

Сервис Node.js, которому нужно больше его лимита, останавливается с `JavaScript heap out of memory` в логах и перезапускается. Если он перезапускается снова и снова, `npm run doctor` назовёт параметр, который нужно увеличить. ClickHouse отклоняет запрос, который вывел бы его за лимит, а заполненный Valkey отклоняет записи, которые отправители телеметрии повторяют. `probe-2` берёт `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, значение которого `npm start` оставляет на ваше усмотрение.

С оверлеем масштабирования `npm start` рассчитывает лимиты на любом сервере, в том числе с 16 ГБ и больше, а вместе с ними и кучи сервисов `worker`, `critical-worker` и `telemetry-writer` оверлея. Его Valkey берёт `SCALE_VALKEY_MAX_MEMORY` (4 ГБ, если пусто) вместо `VALKEY_MAX_MEMORY`, а PostgreSQL — 1 ГБ общих буферов. Поэтому остальные получают меньшие доли, куча — по одной на каждую реплику, а ClickHouse берёт то, что остаётся от 85% памяти. Ни одна куча не получает больше 8096 МБ — собственного значения по умолчанию образов.

| Настройка | Что она ограничивает | Доля памяти | Не меньше |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | Куча Node.js у `app`, в МБ | 1/8 | 1536 МБ |
| `WORKER_NODE_MAX_HEAP_MB` | Куча Node.js каждого `worker`, в МБ | 1/28 | 512 МБ |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | Куча Node.js каждого `critical-worker`, в МБ | 1/28 | 512 МБ |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | Куча Node.js каждого `telemetry-writer`, в МБ | 1/40 | 384 МБ |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, в байтах | Остаток от 85% | 1024 МБ |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | Куча Node.js у `probe-1`, в МБ | 1/32 | 384 МБ |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | Весь `probe-1`: его процесс Node.js и браузеры его синтетических проверок | 1/8 | 2048 МБ |
| `INGRESS_NODE_MAX_HEAP_MB` | Куча Node.js у `ingress`, в МБ | 1/40 | 384 МБ |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | Куча Node.js каждого `global-runner`, в МБ | 1/40 | 384 МБ |

На сервере с 16 ГБ, где каждый уровень работает со своими двумя репликами, лимиты составляют 85% памяти. `probe-1` выполняет одну синтетическую проверку за раз на сервере с 16 ГБ, две одновременно — с 32 ГБ и четыре — с 64 ГБ. Когда `WORKER_REPLICAS`, `CRITICAL_WORKER_REPLICAS` или `TELEMETRY_WRITER_REPLICAS` запускает больше реплик и доводит лимиты до более чем девяти десятых памяти, `npm start` называет настройку, которую нужно уменьшить. Уберите оверлей на сервере с 16 ГБ и больше, и `npm start` очистит записанные им лимиты.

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

Оверлей ограничивает `ingress` 512 МиБ, а nginx в нём — двумя worker вместо одного на ядро, поэтому на сервере с большим числом ядер ему не нужно больше памяти. Чтобы задать другое число, укажите `NGINX_WORKER_PROCESSES` в `config.env` и снова выполните команду выше: каждый worker занимает около 7 МиБ, а с четырьмя `ingress` на выпуске 18.3.0 использовал 359 МиБ.

`npm start`, `npm run update` и другие скрипты npm добавляют оверлей, пока `config.env` называет его, а после него — `docker-compose.override.yml`, если он у вас есть. `SERVER_PRODUCTS=monitoring-and-status-pages` даёт каждому проекту продукты, под которые рассчитан оверлей: мониторинг, страницы статуса, инциденты и дежурства. Приём телеметрии с оверлеем остаётся выключенным, что бы ни говорил `SERVER_PRODUCTS`.

Если у Docker меньше 8 ГБ, установщик спрашивает, запускать ли этот профиль, и так же делает `npm start` в терминале: ответ записывается в `config.env`, а `ONEUPTIME_COMPOSE_OVERLAY=none` сохраняет отказ, чтобы ни тот, ни другой больше не спрашивали. Чтобы запустить полный стек, задайте `ONEUPTIME_COMPOSE_OVERLAY=none`, а в `SERVER_PRODUCTS` — нужные продукты, затем выполните `npm start`. `config.env`, который называет оверлей в `COMPOSE_FILE`, как раньше советовало это руководство, продолжает работать.

### Оверлей масштабирования и дополнительные профили (серверы 16+ ГБ)

Подключите `docker-compose.scale.yml`, чтобы увеличить лимиты памяти для PostgreSQL, ClickHouse и Valkey и при необходимости выделить отдельные уровни `worker`, `critical-worker`, `telemetry-writer` и `pgbouncer` через профили Docker Compose:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Поместите эти строки в `config.env`, оставив только профили, которые вы используете, и их настройки из таблицы ниже, затем выполните `npm start`. `npm start` и `npm run update` запускают Compose с `config.env`, поэтому обе команды сохраняют оверлей и его профили. `COMPOSE_PROFILES` перечисляет все профили, которые вы используете: со встроенным ClamAV — `COMPOSE_PROFILES=clamav,worker`. Они сохраняют и `docker-compose.override.yml`: Compose сам читает его, только пока `COMPOSE_FILE` не задан, поэтому они добавляют его после файлов, которые называет `COMPOSE_FILE`.

| Профиль | Что добавляет | Соответствующие настройки в `config.env` |
| --- | --- | --- |
| `worker` | Выделенные воркеры очередей BullMQ (`WORKER_REPLICAS`, по умолчанию `2`). | Задайте `DISABLE_QUEUE_WORKERS=true`, чтобы `app` обслуживал только API/UI/приём данных. |
| `critical-worker` | Воркеры, которые одни берут на себя вызовы дежурных и эскалации, результаты зондов, проверки мониторов телеметрии и последующие действия по новым инцидентам, чтобы поток телеметрии не мог их замедлить (`CRITICAL_WORKER_REPLICAS`, по умолчанию `2`). | Задайте `WORKER_QUEUES=-critical`, чтобы `app` и `worker` оставили эти очереди им. |
| `telemetry-writer` | Уровень пакетной записи в ClickHouse фиксированного размера (`TELEMETRY_WRITER_REPLICAS`, по умолчанию `2`). | Задайте `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | Транзакционный пулер соединений PgBouncer на внутреннем порту `6432`. | Задайте `DATABASE_HOST=pgbouncer` и `DATABASE_PORT=6432`. |

`npm start` останавливается, ничего не запустив, пока `config.env` передаёт работу уровню, который не будет запущен, и говорит, что добавить: `DISABLE_QUEUE_WORKERS=true` без сервиса `worker` оставил бы очереди без исполнителя, поэтому ни одно уведомление не было бы отправлено и ни одно запланированное задание не выполнилось бы, а `WORKER_QUEUES=-critical` без сервиса `critical-worker` оставил бы без исполнителя вызовы дежурных. Если уровень работает на другом сервере, например воркеры, которые используют Valkey этого сервера, назовите его в `config.env`, например `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

Контейнеры `worker` запускают только воркеры очередей (`APP_ROLE=worker`), а контейнеры `telemetry-writer` — только конечные точки телеметрии (`APP_ROLE=telemetry-writer`): ни те, ни другие не обслуживают API, интерфейс или документацию и не принимают OTLP по gRPC или MQTT. Чтобы один из них запускал также API, интерфейс и документацию, задайте `WORKER_APP_ROLE=all` или `TELEMETRY_WRITER_APP_ROLE=all` в `config.env`. Контейнеры `critical-worker` запускают только воркеры критических очередей (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), что бы `WORKER_QUEUES` в `config.env` ни задавал остальным.

С оверлеем `npm start` подбирает лимит памяти каждого сервиса под сервер, включая кучи `worker` и `telemetry-writer`, как сказано в разделе о лимитах памяти выше.

Лимиты хранилищ данных можно также точно настроить прямо в `config.env` через `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` и память Valkey: с этим оверлеем это `SCALE_VALKEY_MAX_MEMORY` (`4gb`, если пусто), а не `VALKEY_MAX_MEMORY`.

С профилем `pgbouncer` PostgreSQL видит только подключения, которые открывает пул PgBouncer: не больше `PGBOUNCER_DEFAULT_POOL_SIZE` (по умолчанию 200), с ограничением `PGBOUNCER_MAX_DB_CONNECTIONS`. Когда все они заняты, запросы ждут в PgBouncer и через `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 секунд) отклоняются. **Состояние > Ёмкость** читает пул PgBouncer: как только запрос прождал в нём секунду или запросы ждут при двух чтениях с интервалом в секунду, **Подключения PostgreSQL** близки к пределу, и главные администраторы получают письмо. Заполненный пул, в котором никто не ждёт, исправен. Увеличьте `PGBOUNCER_DEFAULT_POOL_SIZE` в `config.env` в пределах `PGBOUNCER_MAX_DB_CONNECTIONS` (по умолчанию 450) и `POSTGRES_MAX_CONNECTIONS` (по умолчанию 500), увеличив при необходимости и их, и выполните `npm start`. Или дайте PostgreSQL больше CPU, чтобы каждый запрос держал своё подключение меньше времени.

Чтобы оверлей и его профили сохранялись при `npm start` и `npm run update`, задайте их в `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` и `COMPOSE_PROFILES` с профилями, которые вы запускаете, например `worker,pgbouncer`. `config.example.env` перечисляет все настройки, которые читает оверлей.

Чтобы узнать, нужен ли серверу оверлей, откройте **Admin Dashboard → Состояние OneUptime → Ёмкость**. В разделе **План ёмкости** она сопоставляет телеметрию, которую сервер принял за последние 30 дней, с [начальными уровнями](/docs/installation/sizing#начальные-уровни) и выводит строки `config.env`, которые запускают уровни профиля `medium`, вместе с файлами и профилями, которые `config.env` уже называет, а затем `npm start`.

## Перенос данных OneUptime на отдельный диск

PostgreSQL, ClickHouse, Valkey и ClamAV хранят свои данные в томах Docker, в корневом каталоге данных Docker: `/var/lib/docker`, если вы его не перенесли. На большинстве облачных серверов он находится на маленьком системном диске, даже когда для данных подключён диск побольше, поэтому OneUptime заполняет системный диск, а больший оставляет пустым. `npm start` предупреждает, когда корневой каталог данных Docker находится на диске меньше 100 ГБ, а смонтирован диск побольше, а `npm start` и `npm run doctor` предупреждают, когда на его диске свободно меньше пятой части. Чтобы увидеть, где Docker хранит свои данные и сколько места на этом диске:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

Эти шаги переносят корневой каталог данных Docker, а вместе с ним и данные OneUptime, на диск, смонтированный в `/data`: подставьте вместо него точку монтирования вашего диска. OneUptime не работает с первого шага до своего нового запуска, и копирование длится тем дольше, чем больше данных. Если Docker использует хранилище образов containerd, образы остаются в `/var/lib/containerd` на системном диске: данные OneUptime переносятся всё равно. На новом сервере копировать нечего: до первого `npm start` задайте `data-root`, как сказано в третьем шаге, затем выполните `sudo systemctl restart docker`.

:::steps
### Остановите OneUptime и Docker

В папке `oneuptime`:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Скопируйте данные Docker на диск

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` сохраняет владельца и права каждого файла: если на сервере его нет, сначала установите его. Старый корневой каталог данных остаётся, переименованный, пока OneUptime не заработает из нового.

### Направьте Docker на него

Задайте `data-root` в `/etc/docker/daemon.json`. Если файла нет, создайте его с таким содержимым:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

Если он есть, добавьте строку `data-root` внутрь его фигурных скобок, поставив запятую между ней и предыдущей строкой.

### Запустите Docker и OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

Вторая команда выводит `/data/docker`. Если Docker или OneUptime не запускается, верните всё как было: выполните `sudo systemctl stop docker docker.socket`, уберите строку `data-root` из `/etc/docker/daemon.json`, выполните `sudo mv /var/lib/docker.old /var/lib/docker` и `sudo systemctl start docker`, затем `npm start`.

### Удалите старую копию

Когда OneUptime покажет ваши мониторы, инциденты и телеметрию, как раньше:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Увеличьте диск

Когда диск, на котором Docker хранит свои данные, заполняется, облачный сервер может увеличить его на месте, пока OneUptime работает. Увеличьте диск в консоли провайдера, затем расширьте его раздел и файловую систему на сервере. Чтобы увидеть, какие это:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

Для файловой системы ext4 на разделе 1 диска `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

Для XFS вместо этого расширьте файловую систему командой `sudo xfs_growfs` с её точкой монтирования, например `sudo xfs_growfs /`. У диска без разделов нужно расширить только файловую систему. С LVM расширьте раздел, затем физический том и логический том с его файловой системой, например `sudo pvresize /dev/sda2` и `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` входит в пакет `cloud-guest-utils` (`cloud-utils-growpart` в системах на основе RHEL).

## Run everyday operations

`./oneuptime`, in the folder OneUptime is installed in, runs the everyday operations of a Docker Compose installation. Each one acts on this installation's Compose project only: no command stops or removes the containers, images or volumes of anything else on the server.

```bash
./oneuptime start              # start OneUptime with config.env
./oneuptime stop               # stop it, and keep its data
./oneuptime restart worker     # restart one service
./oneuptime status             # its containers, then what needs attention
./oneuptime logs app           # the last 100 lines of the app's log
./oneuptime logs app -f        # and follow it
./oneuptime doctor             # check the installation
./oneuptime update             # update to the latest release
./oneuptime backup             # back up its data
./oneuptime help               # every command
```

`logs`, `ps`, `stop` and `restart` need only Docker, so they work on a server without Node.js or npm. The other commands run the same scripts as `npm start`, `npm run update` and the rest, with Node.js and without npm, except `upgrade`, which needs npm as `npm run upgrade` does. The npm scripts still work. Give `npm run logs` the service after `--`, as in `npm run logs -- app`: npm warns that `--services=app` will stop working. When `./oneuptime doctor` runs the doctor, its fixes name `./oneuptime` commands.

### Change the address, HTTPS or products

The installer asks for the address people open OneUptime at, how they connect over HTTPS and which products it runs, but only on a new server. `./oneuptime configure` asks the same questions on an installation you already have. Each question shows the current value from `config.env`, which you keep by pressing Enter. It changes only the settings you changed, then starts OneUptime with them. Docker Compose recreates only the containers whose settings changed.

```bash
./oneuptime configure
```

To give the answers without being asked, as in a script:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` takes `http`, `letsencrypt` or `proxy` (your own reverse proxy). `--products` takes `everything`, `monitoring-and-status-pages` or `incident-response`. Add `--no-restart` to change `config.env` without starting OneUptime.

To read or change one setting, then start OneUptime with it:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` says which services read the setting, which `./oneuptime start` recreates with it. It refuses a name that no part of OneUptime reads, and names the setting you probably meant.

### Start OneUptime when the server boots

```bash
./oneuptime enable-boot
```

This makes systemd start Docker when the server boots. Docker then starts OneUptime's containers again.

## Обновление OneUptime

Сначала сделайте резервную копию, затем выполните:

```bash
git checkout release
npm run update
```

`npm run update` добавляет в ваш `config.env` новые параметры из `config.example.env` (ваши значения сохраняются), скачивает новые образы и перезапускает OneUptime. Как и `npm start`, он завершается строкой **OneUptime is up!**

Новые настройки добавляются в конец `config.env` под строкой с названием выпуска, каждая с комментарием из `config.example.env`, который её объясняет, и `npm run update` выводит их имена. Настройка, которую больше не читает ни один выпуск, остаётся на месте: `npm run update` называет её, чтобы вы могли удалить её строку.

При перезапуске Docker даёт приложению минуту на остановку. Приложение использует её, чтобы завершить выполняемые фоновые задания и сохранить данные, которые оно держит в памяти. Задание, которое всё ещё выполняется к концу этой минуты, останавливается, и очередь запускает его снова через несколько минут.

Миграции базы данных нового выпуска выполняются при запуске приложения, до того как оно начнёт отвечать. Большинство из них занимает секунды. Миграция, которая строит индекс на большой таблице или ждёт блокировку, может занять много минут. Docker даёт приложению 20 минут, чтобы стать готовым, и запускает `ingress`, `probe-1` и `global-runner`, как только оно готово. Тем временем `npm run doctor` называет выполняемую миграцию вместе с последними строками приложения, а `/status/ready` приложения отвечает `503` с её именем и временем начала. Дайте ей завершиться: перезапуск приложения откатывает миграцию, и при следующем запуске она выполняется заново. Если миграции идут дольше 20 минут, `npm run update` останавливается с `dependency failed to start`, а doctor говорит, какая из них ещё выполняется. Когда она завершится, выполните `npm start`, чтобы запустить остальное.

Перед скачиванием `npm run update` проверяет, что на диске, где Docker хранит образы, есть место для новых: примерно столько, сколько занимают образы OneUptime, которые работают сейчас, и ещё 2 ГБ для баз данных. Если места меньше, он останавливается, ничего не меняя, и говорит, сколько нужно освободить; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` обновляет всё равно. Когда новый выпуск запущен, он удаляет образы прежних выпусков, которые не использует ни один контейнер, чтобы они не заполняли диск от обновления к обновлению. Он удаляет только образы OneUptime и те, что запускала эта установка, никогда — образ, который использует контейнер, и никогда — том. Чтобы сохранить их, выполните `npm run update -- --keep-old-images` или задайте `ONEUPTIME_KEEP_OLD_IMAGES=true` в `config.env`. `npm run cleanup` удаляет их всякий раз, когда вы его запускаете.

Before it changes anything, `npm run update` asks whether to run `npm run backup`. With the Enterprise Edition's backups set up and scheduled backups on, it has the app that runs back PostgreSQL up instead, when the new release has database migrations to run, and waits for that backup: when it fails, the update stops with its error and changes nothing. With `npm run backup` scheduled every night and nobody at the terminal to answer, as in a cron job, it runs `npm run backup` first, unless the new release has no migration to run. `ONEUPTIME_SKIP_BACKUP=true npm run update` takes no backup at all, and `SKIP_PRE_UPGRADE_BACKUP=true npm run update` none of the Enterprise Edition's.

`npm run upgrade` does all of this, and more: it stops before it changes anything when `npm run doctor` finds something to fix, applies the new release's migrations while the release that runs still serves, so status pages keep answering, and says afterwards what came and what went. See [Upgrade with one command](/docs/installation/upgrading#upgrade-with-one-command).

Переход на новую основную версию (например, с 13 на 14) может потребовать большего: прочитайте [Обновление OneUptime до новой версии](/docs/installation/upgrading), прежде чем начинать.

`APP_TAG=release` в `config.env` всегда скачивает последний выпуск Community Edition. Чтобы остаться на одной версии, укажите в `APP_TAG` её номер, например `14.0.22`. Для Enterprise Edition теги — `enterprise-release` и `enterprise-14.0.22`.

Чтобы вместо этого следовать стабильному каналу, задайте `APP_TAG=stable` (`enterprise-stable` для Enterprise Edition) и выполните `npm run update`: тогда эта папка следует ветке `stable`, в которой находится новейший выпуск, вышедший не меньше недели назад и не получивший исправляющего выпуска. Подробнее — в разделе [Каналы выпусков](/docs/installation/upgrading#каналы-выпусков).

Чтобы перейти на один выпуск и остаться на нём, выполните `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: команда переключает файлы на этот выпуск и задаёт `APP_TAG` равным его номеру, чтобы образы выпуска работали с его собственными файлами. `npm run update` останавливается, ничего не меняя, если обновление пропустило бы основную версию, и выводит эту команду для каждой основной версии по очереди.

На сервере без доступа к интернету `npm run update` берёт выпуск из пакета, который `air-gap.sh` сохранил на машине с доступом к GitHub и Docker Hub: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` проверяет его, загружает его образы и переводит файлы на него без `docker compose pull`. Если `npm run update` не может связаться с GitHub и пакета у него нет, он сообщает об этом и ничего не меняет. `IMAGE_REGISTRY` в `config.env` скачивает все образы из вашего собственного реестра вместо Docker Hub. См. [Docker Compose без доступа к интернету](/docs/installation/air-gapped#docker-compose).

Настройка, которая всё ещё имеет значение по умолчанию, намеренно изменённое более поздним выпуском, — не ваше значение: `npm run update` задаёт новое значение по умолчанию или, если новое значение меняет поведение OneUptime, говорит, что изменилось, как перечислено в разделе [Настройки, у которых изменилось значение по умолчанию](/docs/installation/upgrading#настройки-у-которых-изменилось-значение-по-умолчанию). `ONEUPTIME_KEEP_OLD_DEFAULTS` в `config.env` сохраняет настройки, которые в нём перечислены.

Прежде чем делать резервную копию или скачивать образ, `npm run update` перечисляет несовместимые изменения между работающим выпуском и тем, на который он переходит, с заголовками, которые дают им примечания к каждому выпуску, и в терминале спрашивает, продолжать ли, как сказано в разделе [Несовместимые изменения между выпусками](/docs/installation/upgrading#несовместимые-изменения-между-выпусками).

### Перенесите PostgreSQL на новую основную версию

Новая установка запускает PostgreSQL 17: `npm start` задаёт `POSTGRES_VERSION=17` в `config.env` до первого запуска PostgreSQL. Установка, в `config.env` которой нет `POSTGRES_VERSION`, как у всех установок, сделанных до её появления, запускает PostgreSQL 15, поддержка которого заканчивается 11 ноября 2027 года: «Состояние OneUptime» предупреждает об этом за шесть месяцев до этой даты. PostgreSQL не запускается на данных, созданных другой основной версией, поэтому нового образа недостаточно: данные переносятся через дамп и восстановление, что и делает `npm run upgrade-postgres`. Сначала сделайте резервную копию, затем выполните эту команду в папке `oneuptime`:

```bash
npm run backup
npm run upgrade-postgres
```

Она останавливает OneUptime, делает дамп базы данных с PostgreSQL 15 в папку резервных копий, запускает PostgreSQL 17 на новом томе `oneuptime_postgres-17`, восстанавливает в него дамп и подсчитывает строки каждой таблицы с обеих сторон. Когда они совпадают, она задаёт `POSTGRES_VERSION=17` и `POSTGRES_VOLUME=postgres-17` в `config.env` и запускает OneUptime на PostgreSQL 17. Когда какой-то шаг не удаётся, она удаляет новый том и снова запускает OneUptime на PostgreSQL 15 и томе `oneuptime_postgres`, где ваши данные остаются как были.

- OneUptime не работает, пока она выполняется, — столько, сколько длятся дамп и восстановление.
- На диске нужно место для дампа и для второй копии базы данных.
- На сервере без доступа к Docker Hub сначала загрузите образ `postgres:17` командой `docker load`.
- С собственным PostgreSQL (`DATABASE_HOST`) она ничего не меняет: обновите свой PostgreSQL так, как описывает его провайдер.
- В автономном быстром старте нет `npm run upgrade-postgres`: `compose.quickstart.yml` запускает PostgreSQL 15.

Том `oneuptime_postgres` и дамп остаются. Когда OneUptime заработает на PostgreSQL 17, удалите том командой `docker volume rm oneuptime_postgres`. После переноса возврат на выпуск, вышедший до `POSTGRES_VERSION`, через `npm run rollback` или `ONEUPTIME_UPDATE_TO` останавливается, ничего не изменив: такой выпуск запустил бы PostgreSQL 15 на старом томе, без того, что было записано с тех пор.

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

После `npm run upgrade-postgres` данные PostgreSQL находятся в томе `oneuptime_postgres-17`, а `oneuptime_postgres` хранит данные, какими они были до переноса, пока вы его не удалите.

## Работа с автономным быстрым стартом

Эти шаги относятся к [автономному быстрому старту](#автономный-быстрый-старт-без-клонирования-и-без-nodejs). Выполняйте их в папке, где лежит `compose.quickstart.yml`. Чтобы остановить его, выполните `docker compose -f compose.quickstart.yml down`: его данные остаются в его томах, если только вы не добавите `--volumes`, что удалит их навсегда.

### Обновление быстрого старта

Сначала сделайте резервную копию. Затем снова скачайте оба файла в ту же папку, где остаётся ваш `.env`, загрузите новые образы и запустите их:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

Скачивайте файл каждый раз: в нём настройки каждого выпуска и их значения по умолчанию, которые нужны новым образам. Перед переходом на новую мажорную версию прочитайте раздел [Обновление](/docs/installation/upgrading).

Как и при `npm run update`, миграции базы данных нового выпуска выполняются при запуске приложения: `up -d` ждёт их до 20 минут и запускает `ingress`, `probe-1` и `global-runner`, как только приложение готово. Если команда останавливается с `dependency failed to start`, а `docker compose -f compose.quickstart.yml logs app` всё ещё пишет `Still applying`, дайте миграции завершиться, затем снова выполните `docker compose -f compose.quickstart.yml up -d`.

### Резервное копирование быстрого старта

PostgreSQL хранит всё, что вы настраиваете. Ключи к нему быстрый старт держит в своих томах `server-secrets` и `agent-secrets`: `ENCRYPTION_SECRET`, которым шифруются пароли, хранимые OneUptime, например пароль вашего SMTP-сервера, пароль базы данных и ключ зонда. Делайте резервную копию базы данных и ключей одновременно, а также вашего `.env`:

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

Он перечисляет, что не так, начиная с самого серьёзного, и для каждой строки даёт точное исправление, а в конце пишет **Everything looks right.** или число того, что нужно исправить. Он проверяет каждый контейнер и показывает последние строки журнала тех, что не работают, `config.env`, доходит ли `HOST` до этого сервера и передаёт ли прокси перед ним имя хоста и `X-Forwarded-Proto`, сертификат, когда включён `PROVISION_SSL`, и свободное место на диске. Ещё он спрашивает OneUptime, что тот видит о себе: PostgreSQL, ClickHouse и Valkey, миграции, очереди, телеметрию, которую он принял, а затем потерял, и периоды за последние сутки, когда он её не принимал, телеметрию, которую он сейчас отклоняет, потому что в его очереди ждёт слишком много, совпадают ли часы PostgreSQL, ClickHouse и Valkey с его собственными, версию и шаги настройки сервера, например почту и зонды. Проверка OneUptime, которая не смогла выполниться, никогда не считается пройденной: проверка, у которой не удалось собственное чтение, например запрос, которому не хватило времени, отмечается ! с причиной, и пока хотя бы одна проверка не смогла выполниться, doctor заканчивает числом проверок сервера, которые ничего не нашли, и числом тех, что не смогли выполниться, и никогда — **Everything looks right.** Каждой из этих проверок даётся несколько секунд, чтобы OneUptime ответил за те 10, что ждёт doctor: база данных, которая принимает подключения, но не отвечает вовремя, отмечается ✗ как слишком медленная, а проверка, у которой кончилось время, отмечается ! как не сумевшая выполниться. Когда OneUptime вообще не отвечает doctor, например когда зависла база данных, это тоже отмечается ✗ вместе с командой, которая показывает журнал приложения. Строки, отмеченные •, полезно знать, но это не ошибки, и они не учитываются в итоге: какие продукты выключены на этом сервере и где это задано, а также проверки, которые не смогли выполниться, потому что не отвечает нужная им база данных. Имя в `SERVER_PRODUCTS`, которого OneUptime не знает, отмечается ! как то, на что стоит взглянуть. `npm start` заканчивается теми же проверками и называет только то, что требует внимания. Ещё doctor предупреждает, когда Docker не запускается при загрузке, — тогда OneUptime не вернётся после перезагрузки, — и отмечает • сервер, где он не может это определить.

Когда запуск не удаётся, потому что Docker Compose не смог запустить контейнер или OneUptime не ответил вовремя, `npm start` перед остановкой запускает doctor: последнее, что видно на экране, — что не так и как это исправить. Он всё равно завершается с ошибкой, поэтому скрипт, который запускает `npm start`, тоже останавливается. `npm run update` заканчивается `npm start`, так что то же относится и к обновлению.

Когда OneUptime не готов, doctor спрашивает приложение, что оно видит о себе, изнутри его контейнера, поэтому ответ не зависит от ingress. Когда приложение не работает, он вместо этого проверяет каждую базу данных из её собственного контейнера: принимает ли PostgreSQL `DATABASE_PASSWORD` из `config.env` и если нет, то почему, отвечает ли Valkey и насколько он заполнен, и отвечает ли ClickHouse.

Свободное место проверяется там, где Docker хранит свои образы, и, изнутри контейнера каждой базы данных, на диске, где находится её том, поэтому проверяются и том на другом диске, и виртуальная машина Docker Desktop. Когда диск почти заполнен, исправление — `npm run cleanup`, который удаляет образы прежних выпусков OneUptime, не используемые ни одним контейнером, и никогда — том.

Сервис, который сейчас работает, мог ночью остановиться и запуститься снова. Когда контейнер перезапускался за последние 24 часа, doctor говорит, сколько раз, когда он запустился в последний раз и чем закончился его последний запуск, вместе со строками, которые он вывел за минуту до этого. Когда его принудительно остановили из-за нехватки памяти, doctor называет настройку в `config.env`, которая задаёт его память. На сервис, который использует больше 90% лимита памяти своего контейнера, тоже стоит взглянуть, пока его не остановили принудительно.

Собственные сервисы OneUptime — приложение, зонды, Runner и ingress — должны работать на одном выпуске. Когда это не так, например зонд остался на образе, который был до `npm run pull`, или `docker-compose.override.yml` даёт одному сервису собственный образ, doctor перечисляет образ, выпуск и ID образа каждого из них и говорит, исправит ли это `npm start`. Он сообщает и о том, что Docker Compose запустил бы один из них на другом образе, чем тот, на котором он работает: на образе, скачанном после его запуска, или из-за другого `APP_TAG` в `config.env`.

Чтобы увидеть ещё и последние ошибки каждого сервиса, с названием сервиса:

```bash
npm run doctor -- --logs
```

Он показывает ошибки за последний час, каждую с её временем. Чтобы заглянуть дальше в прошлое, добавьте, насколько, например `--since 6h` или `--since 2d`, или дату, например `--since 2026-12-01`. Сообщение об ошибке в OneUptime, которое даёт идентификатор, называет команду, которая его находит, с уже подставленным идентификатором. Она выводит каждую строку, где он назван, вместе со строками, которые её сервис записал непосредственно до и после неё, за последние 24 часа, если `--since` не задаёт иного:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

Чтобы doctor сам внёс исправления, которые может сделать безопасно, запустите его с `--fix`:

```bash
npm run doctor -- --fix
```

Сначала он исправляет `config.env` так же, как `npm start`: ключ или пароль хранилища данных, всё ещё равный заглушке из `config.example.env`, получает собственное случайное значение. Старый файл он сохраняет как `config.env.bak-<date>-<time>` и записывает новый целиком или не записывает вовсе, поэтому заполненный диск никогда не оставит его записанным наполовину. После проверок он называет каждое другое исправление, которое может сделать, с его командой и делает его, только если вы ответите «да»:

- запустить сервис, который остановился или у которого нет контейнера;
- пересоздать сервисы, которые используют значение, изменённое им в `config.env`;
- направить встроенные зонды на ingress, когда они обращаются к порту, на котором он не опубликован;
- когда диск почти заполнен, удалить образы прежних версий OneUptime, которые не использует ни один контейнер.

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM profile. For those it says what to do.

Он завершается с кодом `1`, когда нужно исправить что-то отмеченное ✗, поэтому его можно запускать из скрипта. Admin Dashboard показывает, что OneUptime видит о себе, вверху страницы **Состояние OneUptime**, а в Kubernetes это выводит `HelmChart/Public/diagnose.sh`, который затем проверяет адрес, который открывают пользователи, и его сертификат. Каждая строка, которую OneUptime пишет в свои журналы, начинается со времени её записи в UTC и с её уровня. Строка, записанная во время ответа на запрос, несёт ещё и идентификатор этого запроса — тот, который сообщение об ошибке показывает человеку, чей запрос не удался: найдите его в журналах, чтобы найти все строки этого запроса.

### Чтение результата из скрипта

Для скрипта, плановой проверки или обращения в поддержку doctor выводит результат запуска одним документом JSON и завершается с тем же кодом, с каким завершился бы без этого флага:

```bash
npm run --silent doctor -- --json
```

`--silent` убирает из вывода первые строки самого npm. Документ следует схеме `Scripts/Install/DoctorReport.schema.json` из папки `oneuptime`:

| Поле | Что в нём |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` для `diagnose.sh` в Kubernetes или `quickstart-doctor` для doctor автономного быстрого старта. |
| `version` | Версия, на которой, по словам OneUptime, он работает, или `null`, если он не ответил. |
| `checkedAt` | Когда был запущен doctor, в UTC. |
| `target` | Что он проверял: `kind` (`docker-compose`, `docker-compose-quickstart` или `kubernetes`) вместе с папкой и `HOST` либо с контекстом, пространством имён, релизом и хостом. |
| `findings` | Каждая находка: её `id`, её `level` (`fix`, `warn`, `note` или `ok`), её `source` (`server` для того, что OneUptime нашёл о себе, `host` для собственных проверок doctor), её `component`, её `title`, её `fix` (или `null`) и её `details`. |
| `skipped` | Каждая проверка, которая не смогла выполниться, с причиной: её `id`, `source`, `component`, `title` и `fix`. |
| `summary` | Строка, которой заканчивается doctor. |
| `exitCode` | `0`, `1` или `2`: код, с которым он завершается. |

`id` каждой находки, например `disk-low` или `setup-email`, остаётся одним и тем же от версии к версии, как бы ни менялся её текст, поэтому сопоставляйте по нему, а не по `title`. Собственные находки OneUptime сохраняют id, который им даёт OneUptime. Пока `schemaVersion` равен `1`, поля и id могут добавляться, но ни один не переименовывается и не удаляется.

Для задания cron, которое должно присылать письмо, только когда что-то не так:

```bash
npm run --silent doctor -- --quiet
```

Он ничего не выводит, когда всё в порядке, а иначе выводит то, что требует внимания, начиная с самого серьёзного, каждое со своим исправлением. `--fix` не работает вместе с `--json` или `--quiet`, так как спрашивает перед каждым исправлением; `--bundle` тоже, потому что его архив содержит отчёт, которого они не выводят. В Kubernetes то же делают `diagnose.sh --json` и `diagnose.sh --quiet`, а в автономном быстром старте — его doctor, с `-T`, чтобы Docker Compose не выделял ему терминал: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Наблюдение за OneUptime извне

OneUptime сообщает своим главным администраторам, когда отказывают его почта, его зонды или его базы данных, но сообщает изнутри. Когда останавливается сервер или PostgreSQL, Valkey либо фоновые воркеры, ничто внутри него не может никому об этом сказать. Поэтому наблюдайте за ним ещё и откуда-нибудь извне: из OneUptime Cloud, из второго OneUptime или из любого сервиса мониторинга доступности.

### Отправка heartbeat

Heartbeat — это запрос, который OneUptime отправляет каждую минуту, пока он исправен: PostgreSQL, ClickHouse и Valkey отвечают, а сервер берёт свои фоновые задания. Когда что-то из этого прекращается, прекращаются и запросы, и тот, кто за ними следит, получает оповещение.

1. В OneUptime Cloud или другом OneUptime [создайте монитор входящих запросов](/docs/monitor/incoming-request-monitor#создание-монитора-входящих-запросов), который переходит в офлайн, когда запросы не приходят, как в разделе [Оповещайте, когда сигналы пропадают](/docs/monitor/incoming-request-monitor#пометить-как-офлайн-если-heartbeat-не-приходил-10-минут-выключатель-мертвеца). Скопируйте его URL для heartbeat.
2. Поместите URL в `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Выполните `npm start`.

В автономном быстром старте поместите ту же строку в файл `.env` рядом с `compose.quickstart.yml` и снова выполните `docker compose -f compose.quickstart.yml up -d`.

Каждый запрос — это POST с версией OneUptime, на которой работает сервер, и больше ничего. Вверху страницы **Состояние OneUptime** в Admin Dashboard показано, когда был отправлен последний запрос и что ответил URL. Если `SELF_HEARTBEAT_URL` пуст, OneUptime их не отправляет.

Запросы не несут секретного заголовка, поэтому создайте монитор в проекте, который не [требует секрет в каждом запросе](/docs/monitor/incoming-request-monitor#требовать-секрет-в-каждом-запросе): такой проект отвечает на них `401`.

### Проверка его адреса

`https://<HOST>/status/health` отвечает `200`, пока на странице **Состояние OneUptime** нечего исправлять, и `503`, пока есть что исправить или пока OneUptime не может этого определить. Входа он не требует, поэтому сообщает не больше чем `ok`, `degraded` или `unknown`. Направьте на него HTTP-монитор. Чтобы следить за частями по отдельности:

| Адрес | Отвечает `200`, пока |
| --- | --- |
| `/status/health` | На странице **Состояние OneUptime** нечего исправлять. |
| `/status/ready` | Приложение готово и достаёт до PostgreSQL и Valkey. |
| `/status/database` | PostgreSQL отвечает. |
| `/status/global-cache` | Valkey отвечает. |
| `/status/analytics-database` | ClickHouse отвечает. |

Адрес отвечает, только пока работает сервер: когда не работает весь сервер, об этом говорит только молчание heartbeat. Используйте и то, и другое.

Фоновые задания OneUptime каждые 5 минут проверяют, что он видит о себе, и хранят найденное 90 дней. **Состояние OneUptime** показывает последнюю проверку — с какого момента есть каждая проблема и что исчезло за последние 24 часа, — а его страница «История» показывает последние 30 дней: когда началась каждая проблема, когда она исчезла и долю проверок за каждый день, которые не нашли ничего, что нужно исправить. «История» показывает и то, что изменилось на сервере: каждый запущенный процесс `app` или `worker` с версией, на которой он работает, каждую смену версии, каждый запуск миграций и каждое сохранение настроек сервера с именами настроек и тем, кто их сохранил, но никогда — их значения. Проблема, которая началась в течение 2 часов после смены версии, изменения настроек или запуска миграций, показывается вместе с ним. Если последней проверке больше 15 минут, обе страницы сообщают об этом: проверьте, что работает сервис `app` или сервис `worker` оверлея масштабирования. «Проверить снова» на странице, `npm run doctor` и `diagnose.sh` всегда проверяют сразу.

При запуске приложение ждёт PostgreSQL, Valkey и ClickHouse, пока каждый из них не ответит, а не перезапускается. При каждой новой попытке оно пишет в журнал, кого ждёт, почему и что проверить. doctor показывает ту же причину:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Исправьте то, что указано в строке, затем выполните `npm start`. Чтобы приложение вместо этого останавливалось через какое-то время, задайте `DATASTORE_BOOT_WAIT_TIMEOUT_MS` в `config.env` равным этому времени в миллисекундах.

Ошибка, которую код приложения не перехватил, останавливает приложение, и Docker запускает его снова: приложение не может знать, что эта ошибка оставила недоделанным. Перед остановкой оно тратит до 10 секунд, чтобы завершить то, что может. Тогда в его журнале есть строка, которая начинается с `Uncaught exception` и говорит, где в коде произошла ошибка. `npm run doctor -- --logs` показывает её. Чтобы приложение после такой ошибки продолжало работать, задайте `EXIT_ON_UNCAUGHT_EXCEPTION=false` в `config.env`.

## Устранение неполадок

Начните с `npm run doctor`: он называет большинство проблем ниже вместе с исправлением.

Когда вы просите о помощи в issue на GitHub или на [oneuptime.com/support](https://oneuptime.com/support), приложите единственный архив, который `npm run doctor -- --bundle` записывает в папку `oneuptime`, — `oneuptime-support-<host>-<UTC time>.tar.gz`. В нём то, что говорит doctor, `docker compose ps`, состояние каждого контейнера из `docker inspect`, последние 1000 строк журнала каждого сервиса, `config.env`, в котором значение каждого секрета заменено на `[redacted]`, и версии OneUptime, Docker и образов; а если OneUptime отвечает, то и его собственный пакет поддержки и проверки. Архив записывается и тогда, когда OneUptime не работает, прочитать его можете только вы, и он никуда не отправляется: вы прикладываете его сами. Журналы всё же могут называть ваших пользователей и то, что они отслеживают, поэтому прочитайте архив, прежде чем им делиться.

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
Когда `npm start` завершается так, он запускает doctor и выводит под сообщением то, что тот нашёл: сервис, который не готов, последние строки его журнала и исправление. Чтобы запустить doctor снова, в папке `oneuptime` выполните:

```bash
npm run doctor
```

Проверка в конце `npm start` сдалась раньше, чем OneUptime ответил. Первый запуск может длиться дольше, чем ждёт проверка, пока скачиваются образы и создаются базы данных. Так же может затянуться обновление, пока выполняются миграции базы данных: журнал приложения говорит, какая из них выполняется, — каждые 30 секунд, пока она идёт долго, — и ждёт ли она блокировку. Дайте ей завершиться: перезапуск OneUptime откатывает выполняемую миграцию, и при следующем запуске она выполняется заново. Посмотрите, что запущено, и прочитайте журналы:

```bash
npm run ps
npm run logs
```

Когда все контейнеры запущены, повторите проверку командой `npm run status-check`. Она проверяет ingress там, где его публикует `ONEUPTIME_HTTP_PORT`, по адресу и порту, например `127.0.0.1:8080`, с именем хоста `localhost`, как это сделал бы браузер на сервере. С `PROVISION_SSL=true` она также проверяет `HOST` по HTTPS там, где ingress опубликован через `STATUS_PAGE_HTTPS_PORT`.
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

Когда заказ не удаётся, приложение пишет в журнал ошибку, которая начинается с `CoreSSL:EnsurePrimaryHostCertificate`, а за ней в той же строке следуют причина от самого Let's Encrypt и что делать:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details Встроенный зонд показывает Отключено после смены порта ingress
Admin Dashboard показывает зонд в **Настройки > Общие для всех проектов > Глобальные зонды**. Он обращается к OneUptime по `GLOBAL_PROBE_1_ONEUPTIME_URL`, где по умолчанию указан `http://localhost` (порт 80). `npm start` переводит этот адрес на порт ingress, пока он указывает на `localhost`. Если вы задали ему другой адрес или запустили OneUptime через Docker CLI, укажите в нём новый порт ingress, например `http://localhost:8080`, и перезапустите OneUptime.
:::

:::details Состояние OneUptime сообщает, что запросы PostgreSQL ждут блокировку
**Состояние OneUptime** считает запросы, которые ждали блокировку больше 30 секунд, и называет сеанс, который её удерживает: его идентификатор процесса, приложение, пользователя, адрес и состояние, например `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`. Пять таких ожиданий — это то, что нужно исправить, а одно ожидание дольше 5 минут — то, на что стоит взглянуть. Ожидание одной из собственных рекомендательных блокировок OneUptime никогда не учитывается: реплика ждёт такую блокировку, пока другая выполняет миграции, а записи, подчинённые лимитам проекта, намеренно выполняются по очереди.

Обычная причина — сеанс, оставленный в транзакции, например `psql`, оставленный открытым после `BEGIN`. Завершите его по идентификатору процесса, который называет находка. Его открытая транзакция откатывается:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Никогда не завершайте сеанс, который выполняет миграцию: находка сообщает, когда сеанс, удерживающий блокировку, выполняет одну из миграций OneUptime, и запросы продолжатся, как только она завершится.
:::

:::details Состояние OneUptime сообщает, что транзакция PostgreSQL открыта уже несколько часов
Собственные сеансы OneUptime не могут долго держать транзакцию открытой. Другой клиент его базы данных может: `psql`, оставленный открытым после `BEGIN`, долгий `pg_dump`, инструмент отчётности, подготовленная транзакция, которую никто не зафиксировал, или слот репликации, чей резервный сервер или потребитель отстал. Vacuum не может удалить строку, которую такая транзакция ещё может видеть, поэтому таблицы и их индексы растут, а запросы замедляются.

**Состояние OneUptime** называет то, что держит транзакцию открытой больше часа: сеанс с его идентификатором процесса, приложением, пользователем, адресом и состоянием; подготовленную транзакцию с её gid; или слот репликации. После 6 часов или когда это задерживает vacuum более чем на 100 миллионов ID транзакций, это нужно исправлять. Резервное копирование или восстановление, например `npm run backup` с его `pg_dump`, находка так и называет: дайте ему завершиться, если оно не зависло. Никогда не завершайте сеанс, который выполняет миграцию OneUptime.

Завершите сеанс по идентификатору процесса, который называет находка. Его открытая транзакция откатывается:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Ещё «Состояние OneUptime» называет таблицу, в которой больше миллиона мёртвых строк — больше пятой части её живых строк — и которую vacuum не очищал сутки. Когда vacuum уже ничто не задерживает, выполните vacuum таблицы, которую называет находка:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Если это повторится, проверьте, что autovacuum включён — для PostgreSQL и для этой таблицы.
:::

:::details Состояние OneUptime сообщает, что PostgreSQL, ClickHouse или Valkey не отвечает
**Состояние OneUptime** говорит почему, с первой строкой ошибки: подключение отклонено, имя хоста не разрешается, не удалось установить TLS, не удалась аутентификация, база данных не существует, у хранилища данных уже столько клиентов, сколько оно допускает, оно ещё запускается или не может писать на свой диск. Исправление называет настройки в `config.env`, которые нужно изменить, например `DATABASE_PASSWORD` при неверном пароле PostgreSQL, а затем `npm start`. Пароль или строка подключения из ошибки никогда не показываются.

PostgreSQL может отвечать, а запросы OneUptime при этом не выполняются: все подключения собственного пула OneUptime заняты медленными или заблокированными запросами, поэтому каждый запрос ждёт подключения и завершается ошибкой. Тогда «Состояние OneUptime» открывает одно собственное подключение вне пула и сообщает, что пул заполнен, хотя PostgreSQL отвечает. Его ожидания блокировок и долгие транзакции PostgreSQL называют мешающие сеансы: сначала завершите их. На пул, который был заполнен и в начале, и в конце проверки, с ожидающими запросами, стоит взглянуть, даже пока его запросы ещё проходят.

Пул каждого контейнера содержит `DATABASE_MAX_OPEN_CONNECTIONS` подключений, по умолчанию 50. Если OneUptime нужно больше, увеличьте его в `config.env` в пределах `max_connections` PostgreSQL (`POSTGRES_MAX_CONNECTIONS`, по умолчанию 500), оставив место для пула каждого контейнера, затем выполните `npm start`.
:::

:::details Диск PostgreSQL заполняется
Встроенный PostgreSQL хранит данные в томе `postgres`, на собственном диске сервера, за которым уже следит проверка диска ClickHouse. Когда у PostgreSQL есть собственный диск, задайте `POSTGRES_VOLUME_SIZE_BYTES` в `config.env` равным его размеру (`500G`, `500Gi` или в байтах) и выполните `npm start`: тогда **Состояние OneUptime** показывает, насколько он заполнен, учитывая все базы данных и WAL, — при заполнении от 80% стоит взглянуть, от 90% нужно исправлять, — а **Состояние > Ёмкость** также отправляет письмо главным администраторам. Задайте его снова, когда увеличите диск.

Слот репликации, который ничто не использует, — резервный сервер, который удалили, или инструмент резервного копирования или захвата изменений данных, который остановился, — хранит все сегменты WAL с момента своего последнего использования. «Состояние OneUptime» называет слот, который хранит больше 1 ГБ, вместе с командой, которая его удаляет. Удаляйте его, только когда он больше никому не нужен:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Когда PostgreSQL отклоняет запись, потому что его диск заполнен, «Состояние OneUptime» сообщает об этом в течение 10 минут после последнего такого отказа, задан размер или нет, а когда PostgreSQL перестаёт отвечать, сообщает, что его остановил диск.
:::

:::details Нужны строки DEBUG одного сервиса
В Admin Dashboard откройте **Состояние OneUptime > Журналы диагностики** и повысьте уровень журнала одного сервиса: приложения, воркера (вместе с ним — критических воркеров), обработчика записи телеметрии, глобальных зондов или глобального Runner. Выберите уровень и срок: 15 минут, 1 час или 4 часа. Ничего не перезапускается, поэтому то, что вы отлаживаете, остаётся как есть. Приложение, воркер и обработчик записи телеметрии начинают писать журнал на этом уровне в течение 10 секунд; встроенные зонды и глобальный Runner — со следующего обращения к серверу, в течение минуты. Каждый сам возвращается к `LOG_LEVEL`, когда время выходит или когда вы выбираете **Вернуть к LOG_LEVEL сейчас**. **Журналы экземпляра** записывают, кто какой уровень повысил и когда он вернулся. Строки DEBUG могут содержать конфиденциальные данные, поэтому повышайте уровень только на то время, пока он нужен.

Чтобы держать один сервис на собственном уровне, задайте его переменную в `config.env` и выполните `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` или `GLOBAL_RUNNER_LOG_LEVEL`, а с `docker-compose.scale.yml` — `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` и `TELEMETRY_WRITER_LOG_LEVEL`. Если переменная пуста, сервис следует `LOG_LEVEL`.
:::

:::details Сообщение об ошибке даёт идентификатор
Идентификатор, например `1a2b3c4d`, — это начало ID запроса, который не удался, а ответ OneUptime на этот запрос называет весь ID в своём заголовке `X-Request-Id`. И ingress, и приложение пишут ID в своих строках этого запроса: ingress — в конце строки журнала доступа, как `req=` и ID, а приложение — после времени и уровня каждой строки, которую оно пишет во время ответа, как `[ref 1a2b3c4d]`. Ошибку приложение пишет вместе со стеком вызовов отдельной строкой, в которой назван идентификатор, поэтому поиск идентификатора в обоих журналах показывает, что не удалось и где:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
```

С `LOG_FORMAT=json` каждая строка приложения содержит идентификатор в поле `reference`, а весь ID — в `requestId`.

Прокси перед OneUptime может отправлять собственный ID в `X-Request-Id`, чтобы его журналы называли тот же запрос. OneUptime сохраняет ID, который начинается с восьми шестнадцатеричных цифр и продолжается не более чем 120 буквами, цифрами, точками, дефисами, подчёркиваниями или двоеточиями, например UUID, а любой другой ID заменяет собственным.
:::

## Следующие шаги

:::cards
- [Завершите настройку сервера](/docs/installation/self-hosting-guide#завершите-настройку-сервера): Почта, затем SMS и звонки, каждый с проверкой.
- [Быстрый старт](/docs/introduction/quickstart): Ваш первый монитор, первая политика дежурств и первая страница статуса.
- [Обновление OneUptime до новой версии](/docs/installation/upgrading): Что требует от вас каждая основная версия.
- [Архитектура самостоятельного размещения](/docs/self-hosted/architecture): Как устроены компоненты.
:::
