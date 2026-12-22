# Аварийное восстановление

Что вы теряете вместе с диском, томом или целым сервером, сколько данных может потерять каждый способ резервного копирования, сколько длится восстановление и как проверить, что ваши резервные копии восстанавливаются, до того как они понадобятся. Команды приведены для OneUptime 18.4, его скриптов и его Helm-чарта.

:::cards
- [Что хранит каждый том](#что-хранит-каждый-том): Чего стоит его потеря, как восстановиться и сообщает ли об этом OneUptime.
- [Сколько может потерять резервная копия](#сколько-может-потерять-резервная-копия): Точка восстановления и ориентировочное время восстановления для каждого способа резервного копирования.
- [Проверочное восстановление](#проверочное-восстановление): Восстановите резервную копию туда, где она ничего не заменит, проверьте её и засеките время.
- [Храните это вне сервера](#храните-это-вне-сервера): Резервные копии, ключи и лицензия.
- [Когда включать VALKEY_APPEND_ONLY](#когда-включать-valkey_append_only): Редко: перезапуск Valkey не теряет работу из очередей.
:::

## Что хранит каждый том

OneUptime хранит данные в трёх хранилищах данных. PostgreSQL хранит всё, что вы настроили: потеряв его без резервной копии, вы начнёте с нуля. ClickHouse хранит телеметрию, без которой OneUptime может работать. Valkey хранит незавершённую работу.

### Тома в Docker Compose

Docker Compose держит каждое хранилище данных в томе Docker, названном по имени проекта: `oneuptime_` и имя тома, если вы не меняли `COMPOSE_PROJECT_NAME`. `docker volume ls` выводит их список.

| Том | Что хранит | Чего стоит потеря | Как восстановить | Сообщает ли OneUptime? |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | Всё, что вы настроили: проекты, мониторы, инциденты, политики дежурств, страницы статуса, пользователей, загруженные файлы и собственные настройки сервера. | Всё. OneUptime запускается заново как новый сервер, без учётных записей. | Восстановите последнюю резервную копию командой `npm run restore` (см. [Резервное копирование и восстановление](/docs/installation/docker-compose#резервное-копирование-и-восстановление)) или резервную копию Enterprise Edition (см. [Восстановить резервную копию](/docs/installation/backups#восстановить-резервную-копию)). | Нет: он показывает страницу регистрации, как новый сервер. Пока PostgreSQL не отвечает, **Состояние OneUptime** показывает находку **PostgreSQL** (`postgres`). |
| `oneuptime_postgres-17` | Данные PostgreSQL 17, после того как `npm run upgrade-postgres` перенёс туда всё, что хранил `oneuptime_postgres`: тогда в `config.env` указано `POSTGRES_VOLUME=postgres-17`. | Всё, как потеря `oneuptime_postgres` до переноса. Пока вы не удалите `oneuptime_postgres`, он хранит данные на момент до переноса, без того, что было записано после. | Восстановите последнюю резервную копию командой `npm run restore`, как для `oneuptime_postgres`. | Нет, как и для `oneuptime_postgres`. |
| `oneuptime_clickhouse` | Журналы, метрики, трассировки, исключения и журналы мониторов, а также записи ClickHouse Keeper о таблицах, без которых ClickHouse не может в них писать. | История телеметрии. OneUptime создаёт пустые таблицы при запуске и с этого момента хранит новую телеметрию. | Восстановите резервную копию ClickHouse (см. [Восстановите ClickHouse на новом сервере](/docs/installation/move#восстановите-clickhouse-на-новом-сервере)) или начните с пустых таблиц. | Нет. Пока ClickHouse не отвечает: **ClickHouse** (`clickhouse`). Когда его диск заполняется: **Диск ClickHouse** (`clickhouse-disk`). |
| `oneuptime_valkey` | Ничего, если не задано `VALKEY_APPEND_ONLY=yes`: тогда кэш OneUptime. | Ничего, что нужно сохранять: задания, ожидающие выполнения, находятся в PostgreSQL. | Восстанавливать нечего. OneUptime снова заполнит свой кэш. | Нет. Пока Valkey не отвечает: **Valkey** (`valkey`). Когда он не может писать в том: **Сохранение на диск Valkey** (`valkey-persistence-failed`). |
| `oneuptime_clamav` | Сигнатуры вредоносного ПО ClamAV, когда его запускает `COMPOSE_PROFILES=clamav`. | Повторная загрузка сигнатур. Пока ClamAV не отвечает, загрузки файлов отклоняются. | Восстанавливать нечего: ClamAV загружает их при запуске. | Нет. |
| `oneuptime_sip-voice-gateway-voices` | Голоса Piper, положенные в него для SIP Voice Gateway, когда его запускает `COMPOSE_PROFILES=sip-voice-gateway`. | Эти голоса. Пока их не положат обратно, шлюз озвучивает звонки с помощью eSpeak-NG из своего образа. | Положите в него снова файлы Piper `.onnx` и их файлы `.onnx.json` (см. [SMS и звонки в изолированной сети](/docs/self-hosted/air-gapped-sms-and-calls)). | Нет. |
| `oneuptime_telemetry-wal` | The logs, metrics and traces the app accepted and has not yet written to ClickHouse, each app container's in a folder of its own. It is empty but for the time ClickHouse is away or busy. | That telemetry, though its senders were told it was received. While ClickHouse answers, nothing: the app writes what it accepts to ClickHouse within seconds. | Nothing to restore: Docker makes the volume again at the next `npm start`. A container that starts writes to ClickHouse what the containers that stopped left in it. | No. While ClickHouse does not answer: **ClickHouse** (`clickhouse`). |

Две вещи в папке `oneuptime` так же важны:

- **`config.env`** хранит `ENCRYPTION_SECRET` и другие ключи, если OneUptime не читает какой-то из них из файла, например из того, что указан в `ENCRYPTION_SECRET_FILE`: такой файл так же важен. OneUptime не запускается на базе данных, зашифрованной другим `ENCRYPTION_SECRET`, а его журнал и `npm run doctor` сообщают почему. На базе данных из времени до того, как OneUptime стал проверять свой ключ, он запускается, сохранённые учётные данные читаются как пустые, вход по паролю не удаётся, а **Состояние OneUptime** показывает находку **Секрет шифрования** (`encryption-secret-mismatch`). См. [Секреты](/docs/self-hosted/secrets).
- **`Backups`** хранит резервные копии, которые создаёт `npm run backup`. Отказавший диск уносит их с собой, если их не скопировали за пределы сервера.

### Тома в Kubernetes

Чарт держит каждое хранилище данных на PersistentVolumeClaim, где `<release>` — имя вашего релиза. `kubectl get pvc -n <namespace>` выводит их список.

| Том | Что хранит | Чего стоит потеря | Как восстановить | Сообщает ли OneUptime? |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | Встроенный PostgreSQL: всё, что вы настроили, как и в Docker Compose. | Всё. OneUptime запускается заново как новый сервер, без учётных записей. | Восстановите последнюю резервную копию: снимок тома в вашем облаке, дамп (см. [Восстановление встроенного PostgreSQL из дампа](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump)) или резервную копию Enterprise Edition (см. [Восстановить резервную копию](/docs/installation/backups#восстановить-резервную-копию)). | Нет, как и в Docker Compose. Пока PostgreSQL не отвечает: **PostgreSQL** (`postgres`). |
| `data-<release>-clickhouse-shard0-0` | Встроенный ClickHouse: телеметрия и записи его Keeper о таблицах. | История телеметрии. | Восстановите резервную копию ClickHouse: резервную копию Enterprise Edition или собственную резервную копию ClickHouse (см. [Восстановите ClickHouse в Kubernetes](/docs/installation/move#восстановите-clickhouse-в-kubernetes)). Или начните с пустых таблиц, которые Job миграции создаст при следующем `helm upgrade`. | Нет. Пока ClickHouse не отвечает: **ClickHouse** (`clickhouse`). Когда его диск заполняется: **Диск ClickHouse** (`clickhouse-disk`). |
| `data-<release>-valkey-0` | Только с `valkey.master.persistence.enabled`: кэш OneUptime. | Ничего, что нужно сохранять: задания, ожидающие выполнения, находятся в PostgreSQL. | Восстанавливать нечего. | Нет. Пока он не отвечает: **Valkey** (`valkey`). |
| `<release>-postgresql-cnpg-1`, `-2`, `-3` | С CloudNativePG: по одной копии PostgreSQL на каждый экземпляр. | Один том: ничего, так как остальные хранят те же данные. Потеря тома основного экземпляра может унести последние записи, которые резервные экземпляры ещё не получили. Все тома: всё. | Один том: CloudNativePG заново строит экземпляр из остальных. Все тома: восстановите снимок тома (см. [Восстановление кластера CloudNativePG из снимка тома](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot)). | Нет. Пока PostgreSQL не отвечает: **PostgreSQL** (`postgres`). |
| `data-volume-template-chi-…`, по одному на каждую реплику ClickHouse | С оператором Altinity: по одной копии телеметрии на каждую реплику. | Один том: ничего, пока другая реплика хранит те же данные. Все тома: история телеметрии. | Один том: когда реплика заработает на новом томе, проверьте на странице **Состояние OneUptime > ClickHouse**, что она догнала остальные. Все тома: как для встроенного ClickHouse. | **Состояние OneUptime > ClickHouse** показывает реплику, которая отстаёт или отсутствует (Enterprise Edition). |
| `data-<release>-clickhouse-keeper-0`, `-1`, `-2` | С оператором Altinity: ClickHouse Keeper, который хранит записи о реплицируемых таблицах. | Один том: ничего, так как два других по-прежнему согласны между собой. Больше одного: таблицы ClickHouse могут перейти в режим только для чтения, и новая телеметрия не сохраняется. | Один том: новый догоняет два других. Больше одного: когда Keeper заработает, выполните [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica) для каждой таблицы в режиме только для чтения. | **Состояние OneUptime > ClickHouse** показывает реплики в режиме только для чтения и подключение к Keeper (Enterprise Edition). |

Ключи хранятся не на томе: чарт держит их в Secret `<release>-secrets`, если вы не задали их в значениях Helm. `helm uninstall` оставляет этот Secret и тома на месте, а удаление пространства имён удаляет и то и другое. Храните копию ключей за пределами кластера: см. [Сохраните ключи](/docs/installation/kubernetes#сохраните-ключи).

The telemetry the app's and the ingest's pods accepted and have not yet written to ClickHouse is on no volume either: a Deployment's pods keep no disk. As a pod stops while ClickHouse is away, it hands those rows to another pod of its Deployment, which keeps them in its own log and writes them to ClickHouse once it can. A pod that stops with no other running, or that is stopped before it is done, loses them.

## Сколько может потерять резервная копия

Восстановление возвращает момент, когда была сделана резервная копия, и теряет всё, что записано после него: время между двумя резервными копиями — это то, сколько вы можете потерять, ваша точка восстановления. Сколько длится восстановление — ваше время восстановления — зависит от объёма данных и от ваших дисков.

| Как вы создаёте резервные копии | Точка восстановления: что может потерять восстановление | Время восстановления, ориентировочно |
| --- | --- | --- |
| `npm run backup`, каждую ночь (Docker Compose) | До суток: он запускается в 03:00 по времени этого сервера (`BACKUP_AT`). Только PostgreSQL, если вы не создаёте резервные копии ещё и ClickHouse. Когда сервер потерян, остаются только резервные копии, скопированные с него. | Копирование обратно, восстановление PostgreSQL (ниже) и несколько минут, чтобы остановить OneUptime и снова запустить его. |
| Резервные копии Enterprise Edition | До времени между двумя резервными копиями, от часа до недели (**Как часто**), плюс время создания резервной копии. | Загрузка резервной копии из вашего хранилища, восстановление PostgreSQL (ниже) и восстановление ClickHouse, которое копирует его резервную копию обратно. |
| Снимки томов CloudNativePG (Kubernetes) | До времени между двумя снимками: сутки с расписанием из раздела [Сделайте резервную копию данных](/docs/installation/kubernetes#сделайте-резервную-копию-данных). Только PostgreSQL. | Обычно минуты, независимо от объёма: том нового кластера создаётся из снимка. |
| Снимки томов в вашем облаке | До времени между двумя снимками. | Обычно минуты, независимо от объёма: каждый том создаётся из своего снимка. |
| Дамп встроенного PostgreSQL чарта, снятый вручную | Всё с момента, когда вы последний раз его сняли. | Копирование обратно, восстановление PostgreSQL (ниже) и время, чтобы остановить OneUptime и снова запустить его. |

Для масштаба: на загруженном облачном сервере с SSD-хранилищем и PostgreSQL 15, с `pg_restore` в одно задание, как его запускает `npm run restore`, восстановление 1200 таблиц OneUptime и их 4900 индексов без строк заняло полторы минуты, а таблицы в 2,5 ГБ с тремя индексами (дамп в 370 МБ) — одну минуту. Поэтому рассчитывайте на несколько минут плюс примерно полминуты на каждый ГБ базы данных. Таблицы со множеством индексов и более медленные диски восстанавливаются дольше. В некоторых облаках том, созданный из снимка, поначалу читается медленно, пока его данные не будут получены из снимка. Ваши собственные цифры даст проверка: см. [Проверочное восстановление](#проверочное-восстановление).

### Нет восстановления на момент времени

Ни в одной редакции OneUptime нет восстановления на момент времени. Каждый способ выше возвращает момент, когда была сделана его резервная копия или снимок, и никогда — момент между ними. Чтобы восстановить PostgreSQL на любой момент, его журнал предзаписи нужно архивировать по мере записи, а OneUptime этого не настраивает:

- **Собственный PostgreSQL**, где [pgBackRest](https://pgbackrest.org) или [WAL-G](https://github.com/wal-g/wal-g) архивирует его журнал предзаписи в хранилище за пределами его сервера.
- **Управляемый PostgreSQL**, например Amazon RDS, Google Cloud SQL или Azure Database for PostgreSQL, который поддерживает восстановление на момент времени за столько дней, сколько вы выберете. См. [На управляемый PostgreSQL](/docs/installation/move#на-управляемый-postgresql).
- **CloudNativePG с [плагином Barman Cloud](https://cloudnative-pg.io/plugin-barman-cloud/)**, который архивирует журнал предзаписи в объектное хранилище. Чарт его не настраивает.

У ClickHouse тоже нет восстановления на момент времени: резервная копия ClickHouse — это момент, когда она была сделана.

### PostgreSQL и ClickHouse копируются в разные моменты

`npm run backup` и Enterprise Edition сначала создают резервную копию PostgreSQL, затем ClickHouse. Резервная копия PostgreSQL — это момент, когда начался её дамп. Резервное копирование ClickHouse начинается после завершения дампа, и в копию попадает каждая таблица такой, какой она была, когда ClickHouse её прочитал. Поэтому ClickHouse хранит чуть больше: телеметрию и журналы мониторов за те минуты, что занял дамп, — полминуты для таблицы в 2,5 ГБ выше. Снимки двух томов разнесены во времени так же, как моменты, когда они были сделаны, если только ваше хранилище не делает их одновременно. Docker Compose обычно держит оба тома на одном диске, и снимок этого диска захватывает оба в один момент.

Восстановленные вместе, они по-прежнему работают вместе: телеметрия тех минут может упоминать мониторы, инциденты или сервисы, которых нет в восстановленном PostgreSQL. Если восстановить только PostgreSQL, в ClickHouse останется телеметрия, записанная после резервной копии, для мониторов и сервисов, которых может уже не быть.

## Проверочное восстановление

Пока резервная копия не восстановлена, вы не знаете, восстанавливается ли она. Восстановите её туда, где она ничего не заменит, проверьте, что в ней, и засеките время: это время — большая часть вашего времени восстановления. Делайте это, как только заработает резервное копирование, после каждого крупного обновления и раз в несколько месяцев.

### Проверочное восстановление в Docker Compose

`npm run restore` восстанавливает в базу данных с другим именем, пока OneUptime продолжает работать со своей. Запускайте его без `--with-clickhouse`, который заменил бы таблицы ClickHouse. Между вашими проверками `npm run backup -- --verify` или `BACKUP_VERIFY=weekly` в `config.env` восстанавливает дамп во временный PostgreSQL и сообщает, восстанавливается ли он: см. [Проверьте, что резервная копия восстанавливается](/docs/installation/docker-compose#проверьте-что-резервная-копия-восстанавливается).

:::steps
#### Направьте восстановление во временную базу данных

В `config.env` задайте в `DATABASE_RESTORE_NAME` имя базы данных, которой не существует:

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### Восстановите в неё самую новую резервную копию

```bash
time npm run restore
```

Прежде чем подтвердить, проверьте, что целевой базой данных он называет `oneuptimedb_rehearsal`. Он проверяет, что `ENCRYPTION_SECRET` в `config.env` — тот ключ, с которым была сделана резервная копия (если задан `ENCRYPTION_SECRET_FILE`, проверить он не может и сообщает об этом), восстанавливает резервную копию в `oneuptimedb_rehearsal` и оставляет OneUptime работающим. Чтобы проверить копию, которая ушла с сервера, сначала положите её в папку `Backups` и укажите её имя: `npm run restore -- db-<date>T<time>Z-v<version>.backup`.

#### Проверьте, что хранит временная база данных

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

Это числа на день, когда была сделана резервная копия.

#### Удалите временную базу данных

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

Затем верните `DATABASE_RESTORE_NAME` в `config.env` значение `oneuptimedb` или ваш `DATABASE_NAME`, если вы его меняли.
:::

Раз в год проверяйте восстановление после потери всего сервера: на другом сервере пройдите раздел [Из Docker Compose в Docker Compose](/docs/installation/move#из-docker-compose-в-docker-compose), используя только то, что вы храните вне сервера.

### Проверочное восстановление резервных копий Enterprise Edition

Проводите его на тестовой установке, никогда не на рабочей: восстановление заменяет данные той установки, на которой выполняется. Тестовая установка восстанавливает резервную копию из собственного хранилища, поэтому сохраняет свои настройки резервного копирования и никогда не создаёт резервные копии в вашем рабочем хранилище. Между вашими проверками еженедельное [проверочное восстановление](/docs/installation/backups#проверочные-восстановления) восстанавливает самую новую резервную копию во временные базы данных рядом с рабочими, а «Настройка сервера» показывает, когда оно последний раз прошло успешно.

:::steps
#### Скопируйте резервную копию в отдельное хранилище

Выберите резервную копию на рабочей установке, например самую новую в разделе **Настройки → Резервные копии**, и скопируйте её папку, `oneuptime/backups/<backup>/` со всем содержимым, из вашего места назначения в бакет или контейнер, который больше ни для чего не используется, по тому же пути. Тогда тестовая установка читает и пишет там, а не в ваших рабочих резервных копиях.

#### Установите тестовый OneUptime

Установите Enterprise Edition на другой сервер или кластер, в версии, которая создала резервную копию, или более новой, с `ENCRYPTION_SECRET` рабочей установки (см. [Перенос OneUptime](/docs/installation/move)). Для восстановления лицензия не нужна, поэтому новая установка в пробном периоде может восстанавливать.

#### Восстановите резервную копию на тестовой установке

В разделе **Настройки → Резервные копии** на тестовой установке задайте её отдельный бакет как место назначения. Резервная копия появится в списке: восстановите её, как описано в разделе [Восстановить резервную копию](/docs/installation/backups#восстановить-резервную-копию), и запишите, сколько это заняло.

#### Проверьте тестовую установку, затем удалите её

Войдите с учётной записью из рабочей установки, найдите свои мониторы и откройте **Состояние OneUptime**: в нём нет находки **Секрет шифрования**. Восстановление сохранило собственные настройки резервного копирования тестовой установки, поэтому она ни разу не создала резервную копию в вашем рабочем хранилище. Удалите установку и её бакет.
:::

### Проверочное восстановление в Kubernetes

- **Встроенный PostgreSQL:** восстановите дамп в новую базу данных рядом с базой OneUptime, которая продолжает работать: выполните шаги 2 и 3 из раздела [Восстановление встроенного PostgreSQL из дампа](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump), проверьте строки, затем удалите новую базу данных.
- **CloudNativePG:** восстановите снимок тома в отдельный кластер рядом с кластером OneUptime: выполните шаги 1 и 2 из раздела [Восстановление кластера CloudNativePG из снимка тома](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot), сравните его данные с данными OneUptime, затем удалите этот кластер: `kubectl delete cluster <release>-postgresql-check -n <namespace>`.

## Храните это вне сервера

Копия на собственном диске сервера теряется вместе с этим диском. Храните следующее в другом месте, например в другом регионе или в другой облачной учётной записи:

- **Резервные копии.** В Docker Compose `BACKUP_OFFSITE_DESTINATION` копирует каждую из них за пределы сервера: см. [Скопируйте резервные копии за пределы сервера](/docs/installation/docker-compose#скопируйте-резервные-копии-за-пределы-сервера). Enterprise Edition записывает свои резервные копии в выбранное вами хранилище: выберите хранилище не на том же сервере или кластере. Храните снимки вашего облака в другом регионе или учётной записи, если облако это позволяет.
- **Ключи.** В Docker Compose — `config.env`: `BACKUP_OFFSITE_INCLUDE_CONFIG=true` копирует его рядом с каждой резервной копией, зашифрованным парольной фразой, которую вы храните в другом месте, например в менеджере паролей. Ключа, который OneUptime читает из файла (см. [Чтение секретов из файлов](/docs/self-hosted/hardening#чтение-секретов-из-файлов)), в этой копии нет: храните и этот файл. В Kubernetes — ваши значения Helm и Secret `<release>-secrets`: см. [Скопируйте значения и ключи](/docs/installation/move#скопируйте-значения-и-ключи). Без `ENCRYPTION_SECRET` OneUptime не запускается на восстановленной базе данных.
- **Место назначения резервных копий.** В Enterprise Edition — бакет, его регион или эндпоинт и ключ, у которого есть право его читать. OneUptime хранит их в той базе данных, которую восстанавливают резервные копии, поэтому новой установке они нужны из другого источника, чтобы найти резервные копии.
- **Лицензия.** Сохраните лицензионный ключ: восстановленная база данных возвращает свою лицензию, а новой, пустой базе для активации нужен ключ. Офлайн-токен лицензии работает только на той установке, для которой он выдан. См. [Лицензирование](/docs/self-hosted/enterprise#лицензирование).

### Offline Enterprise license continuity during DR

An Enterprise installation's `instanceId` lives in PostgreSQL (`GlobalConfig`), and every signed offline license token is bound to that `instanceId`:

- Cold restore (PostgreSQL backup or snapshot): restoring PostgreSQL onto a replacement server or cluster restores the original `instanceId`. The production offline license token (whether restored in PostgreSQL or mounted via `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE`) stays valid immediately after restore.
- Warm standby (separate empty PostgreSQL database): a standby initialized from scratch generates a different `instanceId`. Give a warm standby its own offline token if it runs before failover, or point it at a replicated/restored copy of production PostgreSQL so it inherits production's `instanceId` on promotion.
- See [Declarative GitOps offline licensing](/docs/self-hosted/enterprise#declarative-gitops-offline-licensing) for Kubernetes Secret rotation and non-production tokens.

## Когда включать VALKEY_APPEND_ONLY

Редко. Valkey хранит кэш OneUptime, а также недолговечные счётчики и блокировки. В исходной конфигурации он ничего не хранит на диске, поэтому его перезапуск из-за перезагрузки сервера, обновления образа или сбоя очищает его, и OneUptime заполняет его снова по ходу работы. Задания, ожидающие выполнения, находятся в PostgreSQL, поэтому ни одно не теряется.

Включите его, чтобы сохранять счётчики, например счётчики ограничений частоты, после перезапуска. В Docker Compose задайте его в `config.env`, затем выполните `npm start`:

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

Тогда Valkey пишет в свой том файл, в который данные только добавляются, с отставанием не более секунды. Он занимает место на диске примерно до `VALKEY_MAX_MEMORY`, а копия, которую Valkey делает при перезаписи файла, занимает память. В Kubernetes то же самое делает `valkey.master.persistence.enabled: true`.

Когда Valkey не может записать свой файл, **Состояние OneUptime** показывает находку **Сохранение на диск Valkey** (`valkey-persistence-failed`).

## Дальнейшие шаги

:::cards
- [Резервное копирование и восстановление](/docs/installation/docker-compose#резервное-копирование-и-восстановление): `npm run backup` и `npm run restore` в Docker Compose.
- [Резервные копии](/docs/installation/backups): Резервные копии Enterprise Edition по расписанию в ваше собственное хранилище.
- [Перенос OneUptime](/docs/installation/move): Восстановите установку на новом сервере или кластере.
:::
