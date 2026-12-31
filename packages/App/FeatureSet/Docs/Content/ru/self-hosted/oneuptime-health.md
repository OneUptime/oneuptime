# Состояние OneUptime

OneUptime проверяет себя каждые 5 минут: свои базы данных, фоновые задания, зонды, адрес и настройки. То, что требует внимания, перечислено вверху страницы **Состояние OneUptime** в Admin Dashboard, начиная с самого серьёзного. На сервере те же находки выводят `npm run doctor` в Docker Compose, `docker compose -f compose.quickstart.yml run --rm doctor` в автономном быстром старте, а также `helm test` и `diagnose.sh` в Kubernetes. Каждая находка ссылается на свой раздел на этой странице или на руководство, где она описана полностью.

:::cards
- [Перед началом](#перед-началом): Где перечислены находки и какие команды использует эта страница.
- [Хранилища данных, которые не отвечают](#хранилища-данных-которые-не-отвечают): PostgreSQL, ClickHouse и Valkey.
- [Состояние PostgreSQL](#состояние-postgresql): Подключения, пул OneUptime, ожидания блокировок, долгие транзакции, раздувание таблиц, возраст ID транзакций, диск и слоты репликации, реплика чтения, пулер и сертификат TLS PostgreSQL.
- [Состояние Valkey](#состояние-valkey): Политика вытеснения, память, подключения и сохранение на диск.
- [Состояние ClickHouse](#состояние-clickhouse): Отклонённые вставки, мутации, части, диск и схема.
- [Телеметрия и часы](#телеметрия-и-часы): Отклонённая телеметрия и расходящиеся часы.
- [Зонды](#зонды): Пакетирование, пинги, синтетический браузер и реплики.
- [Адрес и сертификаты](#адрес-и-сертификаты): Адреса посетителей, обновления в реальном времени, прокси перед OneUptime, сертификаты TLS и собственный центр сертификации.
- [Настройки, лицензия и сообщения](#настройки-лицензия-и-сообщения): Переменные окружения, миграции при запуске, двухфакторная аутентификация главных администраторов, лицензия Enterprise, каналы сообщений и пользовательские каналы, а также Slack и Microsoft Teams.
- [Со стороны хоста и кластера](#со-стороны-хоста-и-кластера): Что doctor по расписанию нашёл на сервере или в кластере и когда его отчёты прекращаются.
- [Проверки, которые не удалось выполнить](#проверки-которые-не-удалось-выполнить): Когда OneUptime не смог прочитать то, что проверяет.
- [Находки с отдельным руководством](#находки-с-отдельным-руководством): Миграции и обновления, фоновые и запланированные задания, процессы и выпуски, отклонённые вставки и хранение данных ClickHouse, секреты, сигнал доступности, сеть, обратные вызовы Twilio и обновления.
:::

## Перед началом

Команды для Docker Compose выполняются на сервере, в папке, куда установлен OneUptime. Команды для Kubernetes используют имя релиза `my-oneuptime`, как в [Kubernetes и Helm](/docs/installation/kubernetes): подставьте вместо него своё и добавьте к каждой команде `-n <namespace>`, если OneUptime работает не в текущем пространстве имён kubectl. Они обращаются к PostgreSQL, ClickHouse и Valkey, которые поставляются с OneUptime. Если вы используете собственные, выполните те же запросы своим клиентом.

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs -- app
```
@tab Автономный быстрый старт
```bash
# What OneUptime says is wrong, with each fix
docker compose -f compose.quickstart.yml run --rm doctor

# The containers, and the last lines of one's log
docker compose -f compose.quickstart.yml ps
docker compose -f compose.quickstart.yml logs --tail=200 app
```

Запускайте их рядом с `compose.quickstart.yml`. Сам doctor работает на собственном образе OneUptime, поэтому ему не нужны ни репозиторий, ни Node.js: см. [Автономный быстрый старт](/docs/installation/docker-compose#автономный-быстрый-старт-без-клонирования-и-без-nodejs).
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

`diagnose.sh` выводит то же самое, а также проверяет поды, тома и ingress: см. [Устранение неполадок](/docs/installation/kubernetes#устранение-неполадок).
:::

## Хранилища данных, которые не отвечают

### PostgreSQL не отвечает

PostgreSQL хранит проекты, мониторы, инциденты, страницы статуса и пользователей. Пока он не отвечает, OneUptime не может ничего прочитать или сохранить. Обычные причины, начиная с самой вероятной: его контейнер или под остановился или постоянно перезапускается, его диск заполнен, пароль, с которым подключается OneUptime, не совпадает с паролем PostgreSQL, ему не хватило памяти или заняты все подключения.

Если находка говорит, что диск PostgreSQL заполнен, см. [Диск PostgreSQL](#диск-postgresql). Если она говорит, что пул OneUptime заполнен, хотя PostgreSQL отвечает, значит, PostgreSQL работает: см. [Пул подключений PostgreSQL](#пул-подключений-postgresql).

:::tabs
@tab Docker Compose
Проверьте, работает ли он, и узнайте, почему он остановился:

```bash
npm run ps
npm run logs -- postgres
df -h
```

Диск заполнен: освободите место на сервере, затем выполните `npm start`. В журнале есть `password authentication failed`: верните в `DATABASE_PASSWORD` в `config.env` пароль, с которым был создан PostgreSQL, затем выполните `npm start`. В остальных случаях выполните `npm start`, чтобы снова запустить его.
@tab Kubernetes
Проверьте, работает ли он, и узнайте, почему он остановился:

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`OOMKilled` в `kubectl describe`: увеличьте `postgresql.primary.resources.limits.memory` в своих значениях Helm. Диск заполнен: увеличьте `postgresql.primary.persistence.size`. Затем выполните `helm upgrade`. С собственным PostgreSQL (`externalPostgres`) проверьте, что он работает и что этот кластер может до него достучаться.
:::

### ClickHouse не отвечает

ClickHouse хранит журналы, метрики, трассировки и результаты мониторов. Пока он не отвечает, ничего из этого не сохраняется. Мониторы журналов, метрик и трассировок ждут его. Все остальные мониторы, инциденты и вызовы дежурных продолжают работать. OneUptime запускается и без него и начинает использовать его, как только он ответит. Обычные причины: его контейнер или под остановился, его диск заполнен или ему не хватило памяти.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- clickhouse
df -h
```

Диск заполнен: освободите место на сервере и включите автоматическую очистку на странице **ClickHouse** раздела «Состояние OneUptime», затем выполните `npm start`.
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`OOMKilled` в `kubectl describe`: увеличьте `clickhouse.resources.limits.memory`. Диск заполнен: увеличьте `clickhouse.persistence.size`. Затем выполните `helm upgrade`.
:::

### Valkey не отвечает

Valkey хранит кэш OneUptime, счётчики ограничений частоты и блокировки и передаёт обновления в реальном времени. Пока он не отвечает, обновления в реальном времени останавливаются и никто не может войти, потому что попытки нельзя подсчитать. Мониторы, вызовы дежурных и остальные фоновые задания продолжают работать. OneUptime запускается и без него и начинает использовать его, как только он ответит. Обычные причины: его контейнер или под остановился, ему не хватило памяти или пароль, с которым подключается OneUptime, не совпадает с паролем Valkey.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

Последняя команда отвечает `PONG`, если Valkey работает. Выполните `npm start`, чтобы снова запустить его. Если Valkey у вас свой, проверьте, что `VALKEY_HOST` в `config.env` указывает на него и что сервер может до него достучаться.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

`OOMKilled` в `kubectl describe pod`: увеличьте `valkey.master.resources.limits.memory`, затем выполните `helm upgrade`.
:::

## Состояние PostgreSQL

### Подключения PostgreSQL

PostgreSQL близок к `max_connections`. Когда все подключения заняты, он отклоняет новые, и запросы к OneUptime и фоновые задания завершаются ошибкой.

«Состояние OneUptime» сравнивает число всех подключений с тем, сколько их может открыть роль OneUptime, и оценивает его по одному правилу: в своих находках, на странице **Состояние > Ёмкость** и в её письмах, а также в уведомлениях о сбоях. От 80% стоит взглянуть: страница «Ёмкость» сообщает, что число подключений близко к пределу, и отправляет письмо главным администраторам. От 90% нужно исправлять: письмо о ёмкости помечается как критичное, и отправляется уведомление о сбое. Уведомление сообщает, что сбой закончился, когда число подключений снова опускается ниже 80%.

:::tabs
@tab Docker Compose
Посмотрите, кто занимает подключения:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Запустите PgBouncer: включите профиль `pgbouncer` из `docker-compose.scale.yml`, указав `DATABASE_HOST=pgbouncer` и `DATABASE_PORT=6432` в `config.env`. Или увеличьте `POSTGRES_MAX_CONNECTIONS` в `config.env`. Затем выполните `npm start`.
@tab Kubernetes
Посмотрите, кто занимает подключения:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Задайте `pgbouncer.enabled: true` в своих значениях Helm. Или увеличьте `max_connections` PostgreSQL и уменьшите `deployment.databaseMaxOpenConnections` — число подключений, которые открывает каждый под. Затем выполните `helm upgrade`.
:::

### Пул подключений PostgreSQL

Каждый процесс OneUptime открывает к PostgreSQL не больше заданного числа подключений — свой пул: по умолчанию 50. Пул был заполнен и в начале проверки, и в её конце, а запросы ждали подключения. Запрос, который ждёт слишком долго, завершается ошибкой. Обычная причина — медленные или заблокированные запросы, которые удерживают свои подключения: **Ожидания блокировок PostgreSQL** и **Долгие транзакции PostgreSQL** называют мешающие им сеансы, поэтому сначала исправьте их. Когда запросы процесса ждут, пока не завершатся ошибкой, его находка **PostgreSQL** сообщает, что пул заполнен, хотя PostgreSQL отвечает, и это исправление подходит и для неё.

:::tabs
@tab Docker Compose
Посмотрите, какие контейнеры занимают подключения, в каком они состоянии и какие запросы выполняются дольше всего:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Если OneUptime нужно больше подключений, задайте в `config.env` значение `DATABASE_MAX_OPEN_CONNECTIONS` больше 50 (значения по умолчанию) так, чтобы пулы всех контейнеров укладывались в `max_connections` PostgreSQL (`POSTGRES_MAX_CONNECTIONS`). Затем выполните `npm start`.
@tab Kubernetes
Посмотрите, какие поды занимают подключения, в каком они состоянии и какие запросы выполняются дольше всего:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Если OneUptime нужно больше подключений, увеличьте `deployment.databaseMaxOpenConnections` в своих значениях Helm или собственный `databaseMaxOpenConnections` компонента так, чтобы пулы всех подов укладывались в `max_connections` PostgreSQL. Затем выполните `helm upgrade`.
:::

### Ожидания блокировок PostgreSQL

Запросы ждут блокировок, которые удерживают другие запросы. Запросы к OneUptime и фоновые задания, которым нужны те же строки, ждут вместе с ними. Обычная причина — одна долгая транзакция или запрос, который продолжает выполняться после остановки запустившего его процесса.

Страница **PostgreSQL** раздела «Состояние OneUptime» показывает их в разделе **Ожидания блокировок** во всех редакциях: каждый ожидающий запрос, запрос, который удерживает его блокировку, и команды, которые его завершают. Выполните их через `psql`, как показано ниже: первая отменяет запрос, а вторая закрывает его подключение, что завершает и оставленную открытой транзакцию.

:::tabs
@tab Docker Compose
Выведите каждый ожидающий запрос, запрос, который его блокирует, и время ожидания:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Завершите блокирующий запрос по его `blocking_pid`, сначала мягко:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Выведите каждый ожидающий запрос, запрос, который его блокирует, и время ожидания:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Завершите блокирующий запрос по его `blocking_pid`, сначала мягко:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### Долгие транзакции PostgreSQL

Транзакция открыта больше часа, поэтому vacuum не может удалить строки, которые она ещё может видеть: таблицы и их индексы растут, а запросы замедляются. Собственные сеансы OneUptime не могут держать транзакцию открытой так долго. Другой клиент его базы данных может: `psql`, оставленный открытым после `BEGIN`, долгий `pg_dump`, инструмент отчётности, подготовленная транзакция, которую никто не зафиксировал, или слот репликации, чей резервный сервер или потребитель отстал. Находка называет, что именно: сеанс с его идентификатором процесса, подготовленную транзакцию с её gid или слот репликации. После 6 часов или когда транзакция задерживает vacuum более чем на 100 миллионов ID транзакций, это нужно исправлять. Дайте резервному копированию или восстановлению завершиться, если оно не зависло, и никогда не завершайте сеанс, который выполняет миграцию OneUptime: прерванная на полпути миграция начнётся заново при следующем запуске.

:::tabs
@tab Docker Compose
Выведите транзакции, открытые дольше всего, и подготовленные транзакции:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Завершите сеанс, который называет находка, по его идентификатору процесса — это откатит его транзакцию. Зафиксируйте или откатите подготовленную транзакцию по её gid, как это сделало бы приложение, которое её подготовило:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Удалите слот репликации, чьего резервного сервера или потребителя больше нет, как показано в разделе [Слот репликации PostgreSQL](#слот-репликации-postgresql).
@tab Kubernetes
Выведите транзакции, открытые дольше всего, и подготовленные транзакции:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Завершите сеанс, который называет находка, по его идентификатору процесса — это откатит его транзакцию. Зафиксируйте или откатите подготовленную транзакцию по её gid, как это сделало бы приложение, которое её подготовило:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Удалите слот репликации, чьего резервного сервера или потребителя больше нет, как показано в разделе [Слот репликации PostgreSQL](#слот-репликации-postgresql).
:::

### Раздувание таблиц PostgreSQL

В таблице больше миллиона мёртвых строк — больше пятой части её живых строк, — и vacuum не очищал её уже сутки. Мёртвые строки остаются после обновлений и удалений, пока vacuum их не удалит: до тех пор таблица и её индексы растут, а запросы, которые её читают, замедляются. Если что-то задерживает vacuum, находка это называет: сначала завершите его, как показано в разделе [Долгие транзакции PostgreSQL](#долгие-транзакции-postgresql), ведь vacuum не может удалить строку, которую ещё удерживают.

:::tabs
@tab Docker Compose
Посмотрите таблицы с наибольшим числом мёртвых строк, когда для каждой последний раз выполнялся vacuum и включён ли autovacuum:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Выполните vacuum для таблицы, которую называет находка:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Если это повторится, проверьте, что autovacuum включён — для PostgreSQL и для этой таблицы.
@tab Kubernetes
Посмотрите таблицы с наибольшим числом мёртвых строк, когда для каждой последний раз выполнялся vacuum и включён ли autovacuum:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Выполните vacuum для таблицы, которую называет находка:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Если это повторится, проверьте, что autovacuum включён — для PostgreSQL и для этой таблицы.
:::

### Возраст ID транзакций PostgreSQL

PostgreSQL нумерует транзакции и должен замораживать старые строки, пока номера не закончились. Когда autovacuum не успевает, возраст самого старого ID транзакции растёт к пределу, на котором PostgreSQL перестаёт принимать записи, чтобы защитить данные. Обычные причины: autovacuum выключен или работает слишком медленно либо транзакция, которая давно остаётся открытой, не даёт ему замораживать строки.

:::tabs
@tab Docker Compose
Посмотрите возраст каждой базы данных, самые старые таблицы и транзакции, которые остаются открытыми:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Завершите транзакцию, открытую уже несколько часов, с помощью `pg_terminate_backend(<pid>)` и заморозьте самые старые таблицы:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Посмотрите возраст каждой базы данных, самые старые таблицы и транзакции, которые остаются открытыми:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Завершите транзакцию, открытую уже несколько часов, с помощью `pg_terminate_backend(<pid>)` и заморозьте самые старые таблицы:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### Диск PostgreSQL

Том PostgreSQL заполняется, или PostgreSQL отклонил запись, потому что его диск заполнен. Каждый инцидент, оповещение, смена статуса монитора и событие дежурства сохраняются в PostgreSQL. Когда его диск заполнен, он отклоняет любую запись, а когда не может записать свой WAL, останавливается, и OneUptime останавливается вместе с ним. OneUptime сравнивает размер всех баз данных и WAL с размером тома: при заполнении от 80% стоит взглянуть, от 90% нужно исправлять. **Состояние > Ёмкость** также отправляет письма главным администраторам. Об отклонённой записи сообщается в течение 10 минут после последней такой записи, при любой установке. Если неиспользуемый слот репликации удерживает WAL на томе, находка называет его: см. [Слот репликации PostgreSQL](#слот-репликации-postgresql).

:::tabs
@tab Docker Compose
Встроенный PostgreSQL хранит данные в томе `postgres` на собственном диске сервера, за которым уже следит находка **Диск ClickHouse**. Посмотрите, насколько заполнен диск и что занимает место:

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Освободите место на диске сервера или увеличьте его. Если у PostgreSQL отдельный диск, задайте в `config.env` его размер в `POSTGRES_VOLUME_SIZE_BYTES` (`500G`, `500Gi` или в байтах) и выполните `npm start`, чтобы OneUptime мог сообщать, насколько он заполнен. Задайте значение заново, когда увеличите диск.
@tab Kubernetes
Чарт сообщает OneUptime размер тома PostgreSQL: `postgresql.primary.persistence.size` (по умолчанию 25Gi) или `postgresOperator.cnpg.persistence.size` с CloudNativePG. Для собственного PostgreSQL задайте в `externalPostgres.volumeSize` размер его диска. Посмотрите, насколько заполнен том и может ли его StorageClass его увеличить:

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

Увеличьте размер в своих значениях Helm и выполните `helm upgrade`: том увеличится на месте, если его StorageClass разрешает расширение томов. Диск собственного PostgreSQL увеличьте там, где он работает, затем задайте в `externalPostgres.volumeSize` его новый размер.

Хранилище вроде `local-path`, которое использует k3s, `hostPath` или NFS не ограничивает том его размером: тогда `df` выше показывает диск под томом, на котором места больше, чем считает находка. Сообщите OneUptime размер этого диска через `extraEnv` в своих значениях Helm, выполните `helm upgrade` и задайте значение заново, когда увеличите диск:

```yaml title="values.yaml"
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

Если на этом же диске хранит данные и ClickHouse, находка **Диск ClickHouse** следит за диском целиком.
:::

### Слот репликации PostgreSQL

Слот репликации хранит каждый сегмент WAL, который ещё не получил его резервный сервер или потребитель. Когда слот больше ничем не используется — например, резервный сервер удалили или остановился инструмент резервного копирования или захвата изменений данных, — он хранит их навсегда, и диск PostgreSQL заполняется. Находка называет неиспользуемый слот, который удерживает больше 1 ГБ WAL, и считает, что его нужно исправлять, когда объём превышает 10 ГБ или пятую часть тома. Удаляйте его, только если он больше ничему не нужен. Если он ещё нужен резервному серверу или инструменту, верните их в работу, чтобы они догнали изменения.

:::tabs
@tab Docker Compose
Выведите слоты, используется ли каждый из них и сколько WAL удерживает каждый:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Удалите слот, который называет находка:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Выведите слоты, используется ли каждый из них и сколько WAL удерживает каждый:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Удалите слот, который называет находка:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

С собственным PostgreSQL выполните те же команды своим клиентом.
:::

### Реплика чтения PostgreSQL

OneUptime отправляет запросы только на чтение в реплику чтения, но реплика не отвечает, поэтому они идут на основной сервер. Ничего не теряется, но всю работу выполняет основной сервер.

:::tabs
@tab Docker Compose
Реплику задают `DATABASE_READ_REPLICA_HOST` и `DATABASE_READ_REPLICA_PORT` в `config.env`. Посмотрите их значения и узнайте, почему приложению не удалось до неё достучаться:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs -- app | grep -i replica
```

Запустите реплику или исправьте её адрес, затем выполните `npm start`. Чтобы перестать её использовать, очистите `DATABASE_READ_REPLICA_HOST` и выполните `npm start`.
@tab Kubernetes
С CloudNativePG чарт направляет OneUptime на свой Service только для чтения, если `postgresOperator.cnpg.instances` больше 1. С собственным PostgreSQL реплику задают `externalPostgres.readReplica.host` и `externalPostgres.readReplica.port`. Проверьте, работают ли реплики:

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

Запустите реплику или исправьте её адрес, затем выполните `helm upgrade`. Чтобы перестать её использовать, задайте `postgresOperator.cnpg.readReplica.enabled: false` или очистите `externalPostgres.readReplica.host`.
:::

### Настройки сессии PostgreSQL

Если заданы `DATABASE_LOCK_TIMEOUT_MS` и `DATABASE_DISABLE_JIT`, при подключении OneUptime запрашивает у PostgreSQL `lock_timeout` и `jit=off`. Пулер подключений перед PostgreSQL, например ваш собственный PgBouncer, отбросил их, поэтому запрос может ждать блокировку бесконечно.

:::tabs
@tab Docker Compose
Подключитесь своим клиентом через пулер и выполните `SHOW lock_timeout; SHOW jit;`, чтобы увидеть, что получает сеанс. Задайте их на уровне базы данных, чтобы они были у каждого сеанса, что бы ни отбрасывал пулер:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Или добавьте `options` в `ignore_startup_parameters` в конфигурации своего PgBouncer.
@tab Kubernetes
Собственный PgBouncer чарта уже передаёт их дальше (`pgbouncer.ignoreStartupParameters`), а его PostgreSQL поставляется с `lock_timeout`. С собственным пулером или PostgreSQL задайте их на уровне базы данных:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Для внешнего PostgreSQL выполните те же команды своим клиентом.
:::

### Сертификат TLS PostgreSQL

OneUptime подключается к PostgreSQL по TLS, не проверяя сертификат PostgreSQL. Подключение зашифровано, но тот, кто сможет встать между ними, может выдать себя за базу данных и читать то, что OneUptime ей отправляет. Когда проверка сертификата включена, OneUptime подключается, только если сертификат для хоста, к которому он подключается, подписан указанным вами центром сертификации, а если он не указан, — публичным.

:::tabs
@tab Docker Compose
Посмотрите, что задано в `config.env`:

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

Задайте `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, укажите в `DATABASE_SSL_CA` центр сертификации, который подписал сертификат PostgreSQL, если это не публичный центр, и выполните `npm start`. Если сертификат не проходит проверку, OneUptime не подключается, а журнал приложения объясняет почему:

```bash
npm run logs -- app | grep "TLS failed"
```
@tab Kubernetes
Посмотрите, что приложение получает из ваших значений:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

Задайте `externalPostgres.ssl.verify: true`, указав в `externalPostgres.ssl.ca` центр сертификации, который подписал сертификат PostgreSQL, если это не публичный центр, и выполните `helm upgrade`. Если сертификат не проходит проверку, OneUptime не подключается, а приложение и Job migrate записывают причину в журнал:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS failed"
```
:::

## Состояние Valkey

### Политика вытеснения Valkey

Valkey удаляет ключи, чтобы освободить место, если его `maxmemory-policy` — не `noeviction`. Блокировки и счётчики OneUptime хранятся в Valkey, поэтому он может молча удалить блокировку или счётчик.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

Собственный Valkey OneUptime запускается с `noeviction`. Для своего Valkey задайте `maxmemory-policy noeviction` в его конфигурации.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

Valkey чарта запускается с `noeviction`: сохраните это значение, если задаёте `valkey.commonConfiguration`. Для собственного или управляемого Valkey задайте `maxmemory-policy noeviction` там.
:::

### Память Valkey

Valkey близок к своему `maxmemory` или работает без него. Заполнившись, он отклоняет запись: никто не может войти, а телеметрия отклоняется.

«Состояние OneUptime» оценивает её по одному правилу: в своих находках, на странице **Состояние > Ёмкость** и в её письмах, а также в уведомлениях о сбоях. От 70% `maxmemory` стоит взглянуть: страница «Ёмкость» сообщает, что память близка к пределу, и отправляет письмо главным администраторам. От 85% нужно исправлять: с этого порога OneUptime отклоняет телеметрию (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`; если задать его ниже, исправлять нужно уже начиная с его собственного значения), письмо о ёмкости помечается как критичное, и отправляется уведомление о сбое. Уведомление сообщает, что сбой закончился, когда заполнение Valkey снова опускается ниже 70%. На Valkey без `maxmemory` тоже стоит взглянуть: он растёт, пока на его сервере не закончится память, а затем его принудительно завершают.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

Увеличьте `VALKEY_MAX_MEMORY` в `config.env` (`2gb`, если значение пустое), затем выполните `npm start`. OneUptime не хранит там ни телеметрию, ни фоновые задания, поэтому выясните, что его заполняет, например другая программа, которая использует тот же Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

Увеличьте `valkey.master.resources.limits.memory` (`maxmemory` Valkey — его доля) или задайте `valkey.maxmemory`. Затем выполните `helm upgrade`.
:::

### Вытеснение ключей Valkey

Valkey удалил ключи, чтобы освободить место, а вместе с ними счётчики ограничения частоты, блокировки или данные кэша. Так бывает, когда политика вытеснения — не `noeviction` и память заполнена. Исправьте и то и другое, как в разделах [Политика вытеснения Valkey](#политика-вытеснения-valkey) и [Память Valkey](#память-valkey).

Valkey считает вытесненные ключи с момента своего запуска. «Состояние OneUptime» сообщает, сколько ключей он вытеснил за последние 30 минут и сколько с момента запуска: для этого каждые несколько минут оно сохраняет показания счётчиков Valkey в самом Valkey и сравнивает их. Через полчаса после последнего вытеснения находка исчезает, и уведомление о сбое закрывается, без перезапуска Valkey. Если более раннего показания нет, вытеснения на Valkey, запущенном меньше часа назад, считаются недавними; о вытеснениях на Valkey, который работает дольше, не сообщается, так как OneUptime не может определить, когда они произошли.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep evicted_keys
```
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep evicted_keys
```
:::

### Отклонённые подключения Valkey

Valkey отклонил подключения, потому что достиг `maxclients`. Учитывается каждое подключение приложения и воркера.

Как и с вытесненными ключами, «Состояние OneUptime» сообщает, сколько подключений он отклонил за последние 30 минут, и находка исчезает через полчаса после последнего. От 100 за это время нужно исправлять.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

Запустите меньше контейнеров `app` и `worker` или увеличьте `maxclients` в конфигурации своего Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

Уменьшите максимальное число реплик, до которого масштабируются приложение, воркер и обработчик записи телеметрии, или увеличьте `maxclients` через `valkey.commonConfiguration`, затем выполните `helm upgrade`.
:::

### Сохранение на диск Valkey

Valkey не удалось записать данные на диск. Пока это не удастся, он может отклонять любую запись с ошибкой `MISCONF`. Обычные причины: заполненный диск, том, в который он не может писать, или хост, который не даёт ему выполнить fork.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs -- valkey
df -h
```

Освободите место на сервере. Если в журнале сказано, что fork не удался, задайте на хосте `vm.overcommit_memory = 1` с помощью `sysctl`. Затем выполните `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

Том заполнен: увеличьте `valkey.master.persistence.size`, затем выполните `helm upgrade`.
:::

### Valkey перезапустился

Valkey перезапустился за последние сутки: его контейнер или под был перезапущен, остановлен из-за памяти или перенесён на другой узел, либо его сервер был перезагружен. По умолчанию Valkey ничего не хранит на диске, поэтому возвращается пустым. Ни одно задание из очередей не теряется: очереди OneUptime находятся в PostgreSQL. Кэши, счётчики ограничений частоты и блокировки, которые хранил Valkey, OneUptime создаёт заново по ходу работы, поэтому остаётся выяснить, почему он перезапустился.

Valkey может сохранять свои данные после перезапуска, но у этого есть цена: он записывает каждое изменение на диск, в файл, в который данные только добавляются и который синхронизируется каждую секунду. Это занимает место на диске и добавляет небольшую задержку на медленном диске. В Kubernetes его лимит памяти также задаётся ниже, чтобы оставить место для перезаписи файла.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs -- valkey
```

Чтобы сохранять данные Valkey после перезапуска, задайте `VALKEY_APPEND_ONLY=yes` в `config.env`, затем выполните `npm start`. Для включения Valkey один раз перезапускается, и при этом перезапуске его данные не сохраняются.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

Чтобы сохранять данные Valkey после перезапуска, задайте `valkey.master.persistence.enabled: true` на быстром диске, затем выполните `helm upgrade`. Kubernetes не позволяет обновлению добавить том в StatefulSet Valkey, поэтому перед этим удалите StatefulSet, оставив его под работающим: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## Состояние ClickHouse

### Обратное давление записи ClickHouse

ClickHouse отклоняет вставки, поэтому OneUptime придерживает телеметрию, а его воркеры ждут. Обычные причины: его диск почти заполнен, слияния отстают ([Активные части ClickHouse](#активные-части-clickhouse)) или одновременно выполняется слишком много вставок.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```

Освободите место на диске, затем уменьшите `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` в `config.env`, чтобы одновременно выполнялось меньше вставок, и выполните `npm start`.
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Увеличьте `clickhouse.persistence.size`, если диск почти заполнен, и уменьшите `app.telemetryFanInMaxConcurrentInserts` (и `worker.telemetryFanInMaxConcurrentInserts` при `worker.enabled`), чтобы одновременно выполнялось меньше вставок. Затем выполните `helm upgrade`.
:::

На странице **ClickHouse** раздела «Состояние OneUptime» раздел **Ёмкость ClickHouse** показывает диски и то, сколько занимает каждая таблица, а **Мутации и слияния** — выполняющиеся слияния и настройки, которые ограничивают вставки и слияния.

### Мутации ClickHouse

ClickHouse не удалось выполнить мутации — команды `ALTER TABLE ... DELETE` и `UPDATE`, которыми пользуются удаление по сроку хранения и очистка. Неудачная мутация повторяется и задерживает следующие за ней мутации своей таблицы.

Страница **ClickHouse** раздела «Состояние OneUptime» показывает их в разделе **Мутации и слияния** во всех редакциях: каждую мутацию, которую ClickHouse не завершил, почему каждая завершилась ошибкой, и команду, которая её прерывает. Исправьте причину ошибки — часто это заполненный диск. Чтобы прервать мутацию, которая не может завершиться успешно, выполните её команду через `clickhouse-client`, как показано ниже.

:::tabs
@tab Docker Compose
Выведите неудачные мутации и причину ошибки каждой:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Исправьте то, что указано в `latest_fail_reason`, — часто это заполненный диск. Чтобы остановить мутацию, которая не может завершиться успешно, вставьте между кавычками команду, которую показывает страница:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Выведите неудачные мутации и причину ошибки каждой:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Исправьте то, что указано в `latest_fail_reason`, — часто это заполненный диск. Чтобы остановить мутацию, которая не может завершиться успешно, вставьте между кавычками команду, которую показывает страница:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### Активные части ClickHouse

Каждая вставка записывает часть, а ClickHouse в фоне сливает части. Если в разделе таблицы слишком много активных частей, значит, слияния отстают; при 300 частях ClickHouse отклоняет вставки в этот раздел. Обычные причины: много мелких вставок или ClickHouse не хватает CPU или скорости диска для слияний.

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime уже объединяет вставки телеметрии в пакеты. Сделайте пакеты крупнее и реже: задайте `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS=1` в `config.env`, затем выполните `npm start`. Тогда вставки идут одна за другой, каждая с тем, что пришло за это время, и новая телеметрия появляется на одну-две секунды позже. Если слияния всё ещё отстают, дайте серверу больше CPU.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime уже объединяет вставки телеметрии в пакеты. Сделайте пакеты крупнее и реже, если телеметрию принимает только один под: задайте для `app.telemetryFanInMaxConcurrentInserts` значение `1` (то же самое в `worker` при `worker.enabled`). Тогда вставки идут одна за другой, каждая с тем, что пришло за это время, и новая телеметрия появляется на одну-две секунды позже. Если таких подов несколько, оставьте `4`: ClickHouse сам объединяет их вставки, а меньшее число может дать больше частей. Дайте ClickHouse больше CPU через `clickhouse.resources`. Затем выполните `helm upgrade`.
:::

### Диск ClickHouse

Диск ClickHouse заполняется. Когда он заполнится, ClickHouse перестанет сохранять телеметрию.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

Увеличьте диск сервера или сделайте так, чтобы OneUptime хранил меньше: включите автоматическую очистку в разделе **Политика ёмкости ClickHouse** на странице **ClickHouse** раздела «Состояние OneUptime» и сократите срок хранения для проектов, которые отправляют больше всего.
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

Увеличьте `clickhouse.persistence.size` и выполните `helm upgrade`: чарт увеличит том на месте, если его класс хранения это разрешает. Или включите автоматическую очистку в разделе **Политика ёмкости ClickHouse** на странице **ClickHouse** раздела «Состояние OneUptime».
:::

Для диска, который по прогнозу скоро заполнится, исправление то же: в разделе [Когда он заполняется](/docs/self-hosted/clickhouse-disk#когда-он-заполнится) рассказано, как OneUptime это прогнозирует.

### Схема ClickHouse

Каждое обновление синхронизирует таблицы ClickHouse с моделями выпуска. Синхронизация только добавляет: столбец, тип которого отличается от модели, остаётся как есть, а материализованное представление, которое она не может создать, пропускается, поэтому телеметрия, которую заполняет это представление, перестаёт поступать. Страница **Миграции** раздела «Состояние OneUptime» перечисляет, что не удалось сделать последней синхронизации. Это ещё может исправить миграция данных выпуска. Если таких миграций не осталось, откройте issue в GitHub OneUptime с тем, что перечисляет эта страница: изменить столбец или перестроить представление — задача миграции данных.

:::tabs
@tab Docker Compose
OneUptime синхронизирует схему при запуске. Прочитайте, что синхронизация записала в журнал, и тип столбца в ClickHouse:

```bash
npm run logs -- app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Схему синхронизирует Job migrate чарта — один раз на каждый `helm upgrade`. Прочитайте, что синхронизация записала в журнал, и тип столбца в ClickHouse:

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

С `migrate.enabled: false` её синхронизируют поды приложения при запуске: тогда читайте `kubectl logs deploy/my-oneuptime-app --tail=2000`.
:::

### Записи журнала аудита не сохранены

Воркер сохраняет каждую запись журнала аудита в ClickHouse и, если ClickHouse её отклоняет, повторяет попытки около суток. Находка сообщает, сколько записей как минимум всё ещё не сохранено: очередь журнала аудита хранит задания с ними — последние 10 000 заданий, — пока главный администратор не повторит или не отбросит их, и больше нигде эти записи не хранятся. Сначала выясните, почему ClickHouse отклоняет вставки, — например, на диске нет места: см. [Когда ClickHouse отклоняет телеметрию](/docs/self-hosted/clickhouse-disk#когда-clickhouse-отклоняет-телеметрию). Когда он снова будет их принимать, нажмите **Повторить** под этой находкой на первой странице **Состояние OneUptime** в Admin Dashboard. **Отбросить** удаляет их навсегда. См. [Когда записи журнала аудита не удалось сохранить](/docs/self-hosted/architecture#когда-записи-журнала-аудита-не-удалось-сохранить).

:::tabs
@tab Docker Compose
`npm run doctor` сообщает, сколько записей не сохранено, пока они не будут сохранены или отброшены:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` сообщает, сколько записей не сохранено, пока они не будут сохранены или отброшены:

```bash
helm test my-oneuptime --logs
```
:::

## Телеметрия и часы

### Телеметрия отклоняется

OneUptime отклоняет телеметрию, с которой не успевает справиться, и просит отправителей повторить попытку позже. Он отклоняет телеметрию всех проектов, пока Valkey использует больше `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` своей памяти. У буфера, где телеметрия ждёт ClickHouse, свои пределы: см. [Буфер телеметрии почти заполнен](#буфер-телеметрии-почти-заполнен). Мониторы в любом случае продолжают проверять.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs -- app
```

Для всех проектов: дайте Valkey больше памяти через `VALKEY_MAX_MEMORY` в `config.env`. OneUptime не хранит там ни телеметрию, ни фоновые задания, поэтому выясните, что его заполняет, например другая программа, которая использует тот же Valkey. Для одного проекта: задайте его бюджеты на его странице **Бюджеты приема**. Затем выполните `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

Для всех проектов: увеличьте `valkey.master.resources.limits.memory`. OneUptime не хранит там ни телеметрию, ни фоновые задания, поэтому выясните, что его заполняет, например другая программа, которая использует тот же Valkey. Для одного проекта: задайте его бюджеты на его странице **Бюджеты приема**. Затем выполните `helm upgrade`.
:::

### Буфер телеметрии почти заполнен

Каждый процесс OneUptime, принимающий телеметрию, держит её в буфере на своём диске, пока ClickHouse её не сохранит. Когда ClickHouse сохраняет телеметрию медленнее, чем она поступает, буфер заполняется: начиная с 85% процесс отклоняет телеметрию всех проектов, пока заполнение буфера снова не опустится ниже 68%, а начиная с половины отклоняет телеметрию проекта, на который приходится половина буфера или больше. Отправителям предлагается повторить попытку позже. Мониторы в любом случае продолжают проверять.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Сначала устраните то, что замедляет ClickHouse: как это сделать, описано в разделах [Обратное давление записи ClickHouse](#обратное-давление-записи-clickhouse) и [Диск ClickHouse](#диск-clickhouse). Для проекта, на который приходится большая часть буфера: задайте его бюджеты на его странице **Бюджеты приема**. Чтобы буфер вмещал больше, пока ClickHouse наверстывает отставание, увеличьте `TELEMETRY_FANIN_MAX_PENDING_BYTES` в `config.env`: на диске буфер может занять вчетверо больше. Затем выполните `npm start`.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Сначала устраните то, что замедляет ClickHouse: как это сделать, описано в разделах [Обратное давление записи ClickHouse](#обратное-давление-записи-clickhouse) и [Диск ClickHouse](#диск-clickhouse). Для проекта, на который приходится большая часть буфера: задайте его бюджеты на его странице **Бюджеты приема**. У каждого пода приложения свой буфер: чтобы он вмещал больше, пока ClickHouse наверстывает отставание, увеличьте `app.telemetryFanInMaxPendingBytes`; на диске пода буфер может занять вчетверо больше. Затем выполните `helm upgrade`.
:::

### Часы расходятся

Часы приложения OneUptime и часы хранилища данных расходятся. OneUptime сравнивает время, которое записывают оба, поэтому мониторы и зонды могут выглядеть запаздывающими или отключёнными, а на графиках могут пропадать данные. Включите синхронизацию времени с помощью chrony или systemd-timesyncd везде, где часы сбиты.

:::tabs
@tab Docker Compose
Контейнеры используют часы хоста. Проверьте их на сервере, а также на хосте хранилища данных, если оно работает в другом месте:

```bash
timedatectl status
```

`System clock synchronized: no`: включите синхронизацию времени, например `sudo timedatectl set-ntp true`.
@tab Kubernetes
Поды используют часы своего узла. Сравните часы приложения и каждого хранилища данных со своими:

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

Включите синхронизацию времени на каждом узле, где часы сбиты, а также на хосте хранилища данных, если оно работает вне кластера.
:::

## Зонды

### Пакетирование зондов

Зонд запускает много воркеров мониторинга, каждый из которых за раз забирает мало мониторов, поэтому он запрашивает у PostgreSQL работу гораздо чаще, чем нужно. Меньшее число воркеров, каждый из которых забирает больше мониторов, проверяет столько же мониторов меньшим числом запросов.

:::tabs
@tab Docker Compose
`config.env` задаёт два зонда, которые запускает OneUptime: увеличьте `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` (например, до `50`) и уменьшите `GLOBAL_PROBE_1_MONITORING_WORKERS`, и то же самое для `GLOBAL_PROBE_2_`. Затем выполните `npm start`. Зонд, который вы запускаете сами, принимает `PROBE_MONITOR_FETCH_LIMIT` и `PROBE_MONITORING_WORKERS`.
@tab Kubernetes
Увеличьте `probes.<name>.monitorFetchLimit` (например, до `50`) и уменьшите `probes.<name>.monitoringWorkers` в своих значениях Helm, затем выполните `helm upgrade`. Зонд, который вы запускаете сами, принимает `PROBE_MONITOR_FETCH_LIMIT` и `PROBE_MONITORING_WORKERS`.
:::

### ICMP-пинги зонда

Зонд не может отправлять нативные ICMP-пинги, поэтому мониторы Ping переключаются на запасной способ или завершаются ошибкой. Зонду нужна привилегия `NET_RAW` или `net.ipv4.ping_group_range`, в который входит его пользователь.

См. [Что нужно зонду для пинга](/docs/probe/custom-probe#что-нужно-зонду-для-пинга).

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```

Зонды OneUptime `probe-1` и `probe-2` получают `NET_RAW`. Если в замечании названо `no-new-privileges`, ваши файлы Compose старше образа зонда: выполните `npm run update`, и оба будут одного выпуска. Для зонда, который вы запускаете сами, добавьте `--cap-add NET_RAW` к его `docker run` или `cap_add: [NET_RAW]` к его сервису Compose.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Чарт задаёт для подов своих зондов sysctl `net.ipv4.ping_group_range` равным `0 2147483647`, поэтому они пингуют без привилегии `NET_RAW`. Если зонд всё равно не может пинговать, добавьте этот sysctl в `probes.<name>.podSecurityContext.sysctls` в значениях Helm: заданный там список заменяет список чарта.
:::

### Синтетический браузер зонда

Зонд не может выполнять синтетические проверки в браузере, потому что ему не отвечает `browser-runner`. Браузеры работают во втором контейнере рядом с зондом. Находка говорит, что обнаружил зонд, а синтетический монитор, который не проверяет ни один другой зонд, не проверяется, пока ответа нет.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- browser-runner
```

`npm start` запускает `browser-runner` рядом с `probe-1`: выполните его, если в списке его нет. Если журнал сообщает, что порт 4100 занят, задайте в `config.env` свободный порт в `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT`, затем выполните `npm start`. Зонду, который вы запускаете сами, или `probe-2` нужен свой: см. [Запуск синтетических мониторов](/docs/probe/custom-probe#запуск-синтетических-мониторов).
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one -c browser-runner --tail=200
```

Чарт запускает `browser-runner` в поде каждого зонда. Если в поде нет такого контейнера, значит, `probes.<name>.browserRunner.enabled` в ваших значениях Helm равно `false`: задайте `true`, затем выполните `helm upgrade`. Зонду, который вы запускаете сами, нужен свой: см. [Запуск синтетических мониторов](/docs/probe/custom-probe#запуск-синтетических-мониторов).
:::

Зонд версии ниже 18.8 запускает браузеры сам. Обновите его или дайте ему Chromium и не меньше 512 МиБ `/dev/shm`.

### Состояние реплик зонда

У копий зонда проблемы, поэтому их мониторы проверяются с опозданием или не проверяются вовсе. Каждый вид проблемы — отдельная находка: она называет копии по имени хоста и единственную настройку для этого вида. В разделе **Реплики зондов** на странице **Глобальные зонды** раздела «Состояние OneUptime» каждая копия каждого подключённого зонда указана с именем хоста, версией, временем последнего отчёта и тем, что с ней не так.

- **Отброшенные результаты**: зонд не смог передать результаты проверок в OneUptime. OneUptime перезапускался, был недоступен или отвечал «занят», пока его очередь была заполнена, — журнал зонда говорит, что именно. Никакая настройка зонда их не вернёт: исправьте причину, затем перезапустите зонд, так как счёт ведётся с момента его запуска.
- **Синтетические проверки ожидают**: у него больше синтетических проверок, чем он выполняет одновременно. Разрешите ему выполнять больше и дайте для них память: до 1,5 ГиБ на каждую.
- **Опросы устройств ожидают**: он одновременно опрашивает столько сетевых устройств, сколько ему разрешено. Разрешите ему опрашивать больше и выделите ему достаточно CPU.
- **Не хватает CPU**: он подвисает, поэтому его проверки могут не укладываться в тайм-аут, а их мониторы выглядят упавшими. Дайте ему больше CPU.

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
docker stats --no-stream
```

Задайте их в `config.env` для `probe-1` или то же самое с `GLOBAL_PROBE_2_` для `probe-2`, затем выполните `npm start`:

- Синтетические проверки ожидают: увеличьте `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`. Когда оно задано, `npm start` не ставит зонду ограничение памяти, поэтому памяти должно хватать серверу.
- Опросы устройств ожидают: увеличьте `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`.
- Не хватает CPU: у зондов нет настройки CPU. Дайте серверу больше CPU или уменьшите `GLOBAL_PROBE_1_MONITORING_WORKERS`.
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Задайте их в своих значениях Helm, затем выполните `helm upgrade`:

- Синтетические проверки ожидают: увеличьте `probes.<name>.syntheticMonitorMaxConcurrency` и соответственно `probes.<name>.browserRunner.resources.limits.memory` — примерно по 1,5 ГиБ на каждую. Зонд выполняет одновременно столько проверок, сколько помещается в его ограничение памяти, но не больше 4: пока ограничение не даёт ему выполнять больше, увеличьте ограничение.
- Опросы устройств ожидают: увеличьте `probes.<name>.networkDevicePollConcurrency`.
- Не хватает CPU: увеличьте `probes.<name>.resources.requests.cpu`, а вместе с ним и ограничение CPU, если оно задано.
:::

Зонд, который вы запускаете сами, принимает `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` и `PROBE_MONITORING_WORKERS`.

### Часы зонда

Когда глобальный зонд выходил на связь, его часы расходились с часами OneUptime больше чем на 30 секунд — на величину, которую называет находка. Одноразовые коды, которые он создаёт для мониторов, входящих с их помощью, могут не срабатывать, а время, которым он помечает свои проверки, сдвинуто на столько же. Больше пяти минут — это находка, которую нужно исправлять. Включите синхронизацию времени с помощью chrony или systemd-timesyncd там, где работает зонд.

:::tabs
@tab Docker Compose
Зонды OneUptime `probe-1` и `probe-2` используют часы сервера. Проверьте их:

```bash
timedatectl status
```

`System clock synchronized: no`: включите синхронизацию времени, например `sudo timedatectl set-ntp true`.
@tab Kubernetes
Поды зонда используют часы своего узла. Сравните часы зонда с часами приложения:

```bash
kubectl exec deploy/my-oneuptime-probe-one -- oneuptime in-container date
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
```

Включите синхронизацию времени на узле, где часы сбиты.
:::

### Доступ зонда в интернет

Глобальный зонд имел доступ в интернет, а затем потерял его. При запуске и каждые десять минут он обращается к известным сайтам по HTTPS через свои собственные настройки прокси, и со времени, которое называет находка, не достучался ни до одного из них. Пока он снова не достучится до них, он придерживает результаты своих неудачных проверок публичных адресов, чтобы их мониторы сохраняли свой статус, а не открывали каждый по инциденту, и по-прежнему отправляет результаты проверок частных адресов. Запуск **Протестировать монитор** никогда не придерживается. Восстановите выход зонда в интернет: его правила брандмауэра, прокси (`HTTP_PROXY`, `HTTPS_PROXY`), DNS-резолвер и NAT-шлюз. Зонд, который не достучался до этих сайтов с момента запуска, считается работающим в изолированной сети и отправляет результаты неудачных проверок, как раньше. Зонд, который вы запускаете сами, отправляет их все с `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`.

Чтобы глобальный зонд без доступа в интернет сообщал о каждой неудачной проверке публичного адреса, а не придерживал её результат, в Docker Compose задайте `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` в `config.env` (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` для `probe-2`) и выполните `npm start`, а в Kubernetes задайте `probes.<name>.holdResultsWhenOffline: false` в значениях Helm и выполните `helm upgrade`. В сети, намеренно отделённой от интернета, выключите саму проверку там же, с помощью `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` или `probes.<name>.internetAccessCheckEnabled: false`: тогда зонд не обращается ни к одному из этих сайтов, и эта находка для него не появляется.

Журнал зонда показывает, когда он потерял доступ, почему и когда снова получил доступ в интернет:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1 | grep -i internet
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=500 | grep -i internet
```
:::

### Согласованность зондов

За последние 10 минут глобальный зонд провалил большинство своих проверок мониторов, которые другие зонды видели работающими, поэтому скорее виноват путь от этого зонда к этим мониторам, чем сами мониторы. Учитываются только мониторы, которые проверяют два зонда или больше. Сравните, до чего может достучаться этот зонд и до чего — другие зонды: его правила брандмауэра, прокси, DNS-резолвер и маршруты к адресам этих мониторов. Его журнал показывает, почему не прошла каждая проверка:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```
:::

### Глобальный зонд перестал присылать отчёты

Глобальный зонд не присылал отчётов со времени, которое называет находка, тогда как другой глобальный зонд по-прежнему присылает. Его мониторы проверяются только другими их зондами, а монитор, который не проверяет ни один другой зонд, не проверяется вовсе: находка сообщает, сколько мониторов каждого вида. Обычные причины: его контейнер или под остановился или постоянно перезапускается, он не может достучаться до адреса OneUptime или сервер больше не знает его ключ. Если вы больше не используете этот зонд, перенесите его мониторы на другой глобальный зонд с помощью **Переместить мониторы** в разделе **Настройки > Глобальные зонды**, затем удалите его там.

:::tabs
@tab Docker Compose
Проверьте, работает ли он, и узнайте, почему он остановился:

```bash
npm run ps
npm run logs -- probe-1
```

Затем выполните `npm start`, чтобы снова запустить его. Для второго зонда используйте `probe-2`.
@tab Kubernetes
Проверьте, работает ли он, и узнайте, почему он остановился:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Затем снова запустите его командой `kubectl rollout restart deploy/my-oneuptime-probe-one`. Каждый зонд из `probes` в значениях Helm работает как `my-oneuptime-probe-<key>`.
:::

## Адрес и сертификаты

**Сеть и домены** в разделе **Состояние OneUptime** в Admin Dashboard собирает на одной странице всё, что проверяет этот раздел, с исправлением для каждой проверки, которая не проходит: ваш адрес, открытый так, как его открывают посетители (его имя, имя хоста и HTTPS, с которыми он доходит до OneUptime, WebSocket-соединения, запросы размером 50 МБ, OTLP по gRPC, HSTS и сертификат, который получают люди), то, как OneUptime различает адреса посетителей, сколько пользовательских доменов у проектов, сколько их сертификатов не продлеваются или истекают, и почему, а также каждый внешний сервис из настроек сервера, к которому он подключается напрямую или через ваш исходящий прокси. Страница обращается только к хостам, названным в ваших настройках. Пользовательские домены она только считает, не называя ни одного: каждый принадлежит своему проекту, и что с ним не так, говорит **Состояние настройки** этого проекта. При открытии она показывает последние результаты проверок и запускает их, если за последние сутки они не выполнялись; **Запустить снова** запускает их сейчас. **Скопировать для поддержки** копирует всё это, а пакет поддержки содержит то же самое в `networkAndDomains`.

### Общий адрес посетителей

Несколько человек вошли с одного адреса частной сети. OneUptime считает посетителей по адресу, поэтому принимает их за одного: неудачные попытки входа одного человека могут заблокировать остальных. Обычно что-то перед OneUptime передаёт ему всех посетителей со своего собственного адреса. Ничего менять не нужно, если эти люди пользуются одним компьютером или одним VPN.

Ваш собственный прокси может передавать адрес каждого посетителя, но OneUptime может доверять ему, только пока прокси — единственный путь внутрь: любой, кто доберётся до OneUptime в обход прокси, сам выбирает адрес, который видит OneUptime. Поэтому сначала сделайте прокси единственным путём внутрь, а затем учтите его.

:::tabs
@tab Docker Compose
Без собственного прокси это делает Docker: всех, кто приходит по IPv6, он передаёт OneUptime с одного адреса. Включите IPv6 для сети OneUptime, как показано в разделе [Адреса посетителей](/docs/installation/docker-compose#адреса-посетителей).

За собственным прокси на этом сервере публикуйте порты OneUptime только на loopback-адресе, чтобы посетители попадали к нему только через прокси. Затем учтите прокси:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` учитывает ваш прокси и ingress OneUptime: добавьте по единице на каждый следующий прокси, который дописывает `X-Forwarded-For`, например CDN. Затем выполните `npm start`. Если прокси на другой машине, разрешите брандмауэром доступ к портам 80 и 443 только прокси. Все шаги — в разделе [Ваш собственный обратный прокси](/docs/installation/docker-compose#ваш-собственный-обратный-прокси). Балансировщик нагрузки, который сам завершает каждое подключение, например у DigitalOcean или Hetzner, не добавляет `X-Forwarded-For`: настройте его на отправку протокола PROXY и задайте `INGRESS_PROXY_PROTOCOL=true` с его адресами в `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, как показано в разделе [За балансировщиком нагрузки, который отправляет протокол PROXY](/docs/installation/docker-compose#за-балансировщиком-нагрузки-который-отправляет-протокол-proxy).
@tab Kubernetes
Если Service шлюза чарта имеет тип `LoadBalancer` или `NodePort`, сохраняйте адрес каждого посетителя на пути к шлюзу. Задайте это в своих значениях Helm, затем выполните `helm upgrade`:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

За собственным ingress-контроллером (`ingress.enabled`) вместо этого задайте `externalTrafficPolicy: Local` для собственного Service контроллера. Чарт делает Service шлюза внутренним, чтобы контроллер был единственным путём внутрь, и задаёт `trustedProxyHops` для класса контроллера.

Балансировщик нагрузки, который сам завершает подключение, например AWS Classic Load Balancer, показывает свой собственный адрес при любой политике: настройте его на отправку протокола PROXY и задайте `nginx.proxyProtocol.enabled: true` с его адресами в `nginx.proxyProtocol.trustedAddresses`, как показано в разделе [За балансировщиком нагрузки, который отправляет протокол PROXY](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) руководства чарта, или поставьте впереди ingress-контроллер, который читает протокол PROXY, и пускайте людей через Ingress чарта. Не увеличивайте `trustedProxyHops`, чтобы компенсировать общий адрес: за пределами прокси, через которые посетитель действительно проходит, OneUptime прочитает запись, которую пишет сам посетитель.
:::

### Обновления в реальном времени

Страницы обновляются сами через подключение к `/realtime/socket`. Прокси перед OneUptime, который не передаёт дальше заголовки `Upgrade` и `Connection`, останавливает WebSocket-соединения; прокси, который закрывает подключения, остающиеся открытыми, обрывает их; прокси, который распределяет запросы long-polling одной страницы между серверами App, ломает запасной способ. Если ни одно подключение за целые сутки не использовало WebSocket, OneUptime сообщает, что прокси перед ним блокирует WebSocket, и даёт исправление для прокси, который в последний раз назвала [проверка адреса](#прокси-перед-oneuptime); одно подключение по WebSocket снимает находку.

:::tabs
@tab Docker Compose
Ваш прокси должен передавать заголовки `Upgrade` и `Connection` для `/realtime/socket` и держать подключения открытыми дольше минуты. Настройки для Caddy, NGINX и Traefik — в разделе [Настройте прокси](/docs/installation/docker-compose#настройте-прокси).
@tab Kubernetes
Шлюз OneUptime пропускает WebSocket. За собственным ingress-контроллером увеличьте его тайм-ауты чтения и отправки больше чем до минуты и разрешите ему пропускать WebSocket: см. [Обновления в реальном времени не доходят до браузера](/docs/installation/kubernetes#обновления-в-реальном-времени-не-доходят-до-браузера).
:::

### Прокси перед OneUptime

`npm run doctor` и `diagnose.sh` заставляют OneUptime открыть адрес, который открывают люди, через всё, что стоит перед ним, так, как это делают браузеры и экспортёры. Всё, что не проходит, становится находкой со строкой, которую нужно изменить в ответившем прокси:

- **Имя хоста.** OneUptime отличает свой собственный адрес, страницы статуса и пользовательские домены друг от друга по заголовку `Host`, поэтому прокси должен передавать тот, который отправил браузер. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** Прокси, который завершает TLS, должен отправлять `X-Forwarded-Proto: https`, иначе OneUptime пишет ссылки с `http://` и cookie входа не сохраняются по HTTPS. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSocket-соединения.** Обновления в реальном времени открывают WebSocket на `/realtime/`. Без него страницы переходят на long-polling, который медленнее и требует, чтобы запросы каждой страницы доходили до одного и того же сервера App. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` и `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets** в разделе **Network**.
- **Запросы размером 50 МБ.** OneUptime принимает запросы размером до 50 МБ: вложения, снимки экрана зондов, пакеты телеметрии. Nginx по умолчанию отклоняет запросы больше 1 МБ: `client_max_body_size 50M;`. ingress-nginx: аннотация `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP по gRPC.** Менять ничего не нужно, если экспортёры не отправляют OTLP по gRPC на этот адрес. Если отправляют, прокси должен поддерживать HTTP/2 и быть настроен, как описано в разделе [Через собственный прокси](/docs/installation/docker-compose#через-собственный-прокси).

OneUptime узнаёт прокси по его ответам: заголовкам `Server` и `Via` и страницам ошибок. Для Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare и балансировщиков нагрузки AWS и Google Cloud даётся своя строка; для любого другого прокси — строки самых распространённых. Проверка отправляет через прокси около 55 МБ, из которых OneUptime ничего не сохраняет. `HOST`, принадлежащий самому серверу, например `localhost`, не проверяется.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Измените в своём прокси строку, которую называет находка, перезагрузите прокси, затем снова выполните `npm run doctor`. В разделе [Настройте прокси](/docs/installation/docker-compose#настройте-прокси) есть конфигурации для Caddy и Nginx, которые пропускают всё. Без собственного прокси отвечает ingress OneUptime, и он пропускает всё.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` выполняет проверку из пода приложения через всё, что стоит перед выпуском: как его получить, описано в разделе [Проверьте установку](/docs/installation/kubernetes#проверьте-установку). Шлюз чарта пропускает всё, как и ingress-контроллер класса `nginx` (`ingress.enabled`) с аннотациями, которые чарт задаёт для своего Ingress. Для другого класса добавьте то, что нужно его контроллеру, в `ingress.annotations` в своих значениях Helm, затем снова выполните `helm upgrade` и `diagnose.sh`. Балансировщик нагрузки или CDN перед кластером настраивается в его собственной консоли.
:::

### Сертификат TLS

Срок действия сертификата одного из доменов OneUptime истёк, поэтому браузеры его отклоняют. Сертификаты, полученные от Let's Encrypt, OneUptime продлевает сам; если продление не удаётся, обычные причины — DNS-запись, которая больше не указывает на сервер, или порты 80 и 443, до которых Let's Encrypt не может достучаться.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

Направьте DNS-запись домена на сервер, откройте порты 80 и 443 для интернета, затем выполните `npm start`.
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Направьте DNS-запись домена на балансировщик нагрузки кластера и дайте Let's Encrypt доступ к портам 80 и 443. С cert-manager `kubectl describe certificate` показывает, почему сертификат не продлился.
:::

### Сертификаты пользовательских доменов

OneUptime не может продлить сертификаты пользовательских доменов некоторых проектов, и причина на этом сервере: порт 80 закрыт для интернета, сервер не может достучаться до Let's Encrypt, или его учётная запись Let's Encrypt достигла ограничения. Проблема показывается, когда продление не удаётся уже сутки, а у сертификата осталось меньше трёх недель, поэтому есть время, прежде чем браузеры отклонят домен. Домен, у которого причина своя, например его DNS-запись, не считается: вместо этого письмо получают владельцы его проекта.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```

Откройте порт 80 для интернета в брандмауэре сервера и у облачного провайдера и направьте его на OneUptime: прокси перед ним должен пропускать `/.well-known/acme-challenge/`. Дайте серверу доступ к `acme-v02.api.letsencrypt.org` по HTTPS.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Дайте Let's Encrypt доступ к порту 80 балансировщика нагрузки кластера, а прокси перед OneUptime должен пропускать `/.well-known/acme-challenge/`. Дайте подам OneUptime доступ к `acme-v02.api.letsencrypt.org` по HTTPS.
:::

Перезапускать ничего не нужно: OneUptime сам попробует снова не позже чем через шесть часов после последней попытки. **Сеть и домены** показывает, сколько пользовательских доменов ещё не продлеваются, по причинам.

### Проверка сертификатов TLS

`NODE_TLS_REJECT_UNAUTHORIZED=0` отключает проверку сертификатов для всех HTTPS-подключений, которые устанавливает OneUptime, поэтому любой в сети может читать и изменять то, что он отправляет. Вместо этого доверьтесь центру сертификации, который использует ваша сеть, с помощью одной настройки: все шаги — в разделе [Доверие собственному центру сертификации](/docs/self-hosted/private-network-access#доверие-собственному-центру-сертификации).

:::tabs
@tab Docker Compose
Удалите `NODE_TLS_REJECT_UNAUTHORIZED` из `docker-compose.override.yml`, который его задаёт: `config.env` не передаёт ни его, ни `NODE_EXTRA_CA_CERTS` ни в один контейнер. Поместите сертификат своего центра сертификации в PEM-файл на сервере и укажите этот файл в `TRUSTED_CA_CERTIFICATES_FILE` в `config.env`. Затем выполните `npm start`.
@tab Kubernetes
Задайте `ssl.skipVerification` равным `false` и удалите `NODE_TLS_REJECT_UNAUTHORIZED` из всех `extraEnv`. Передайте сертификат своего центра сертификации в `ssl.trustedCaBundle`: он монтируется в каждый под, в котором работает код OneUptime. Затем выполните `helm upgrade`.
:::

### Ваш собственный центр сертификации

Помимо публичных центров сертификации, OneUptime доверяет переданным ему вашим собственным: для SMTP-ретранслятора, провайдера SSO, вебхука, отслеживаемого сайта или прокси с инспекцией TLS. Находка сообщает, что файл с ними не удалось прочитать или в нём нет ни одного сертификата, поэтому OneUptime отклоняет серверы, которые они подписали, либо что срок действия одного из них скоро истекает или уже истёк.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

Вторая команда выводит сертификаты из файла, указанного в `TRUSTED_CA_CERTIFICATES_FILE`: срок действия каждого, затем его субъект. Поместите в этот файл сертификаты своих центров сертификации в формате PEM, включая продлённые, и дайте всем право на его чтение (`chmod 644`). Затем перезапустите OneUptime: `npm stop`, затем `npm start`. `npm run doctor` тоже проверяет этот файл.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

Последняя команда выводит сертификаты из набора: срок действия каждого, затем его субъект; с `ssl.trustedCaBundle.pem` поместите их в `ca.pem` сами; с ключом, отличным от `ca.crt`, укажите его вместо `ca\.crt`. Поместите в набор сертификаты своих центров сертификации в формате PEM, включая продлённые. Затем выполните `helm upgrade` и перезапустите поды OneUptime, если набор — ваш собственный ConfigMap или Secret: они читают его при запуске.
:::

Все шаги — в разделе [Доверие собственному центру сертификации](/docs/self-hosted/private-network-access#доверие-собственному-центру-сертификации).

## Настройки, лицензия и сообщения

### Конфигурация окружения

У настройки, которую OneUptime прочитал при запуске, значение, которое он не может использовать, поэтому он вернулся к значению по умолчанию. Находка называет каждую такую настройку.

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

Исправьте значение в `config.env`: число там, где ожидается число, `true` или `false` для переключателя. Затем выполните `npm start`.
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

Исправьте значение в своих значениях Helm, затем выполните `helm upgrade`.
:::

### Миграция при запуске

При каждом запуске OneUptime и в каждом Job migrate в Kubernetes миграции при запуске применяют то, что задаёт окружение, например провайдера LLM из `GLOBAL_LLM_PROVIDER_*`. Миграция, которая завершилась ошибкой, пропускается, чтобы OneUptime всё равно запустился, и то, что она применяет, не применено. Её ошибка — на странице **Миграции** раздела «Состояние OneUptime» и в журнале — называет, что исправить, чаще всего настройку. Находка исчезает, когда миграция выполнится без ошибки.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -A 5 "Startup Migration Failed"
```

Исправьте настройку в `config.env`, затем выполните `npm start`: OneUptime выполняет миграции при запуске.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

Исправьте значение в своих значениях Helm и выполните `helm upgrade` или, если ни одно значение не меняется, перезапустите поды приложения: каждый выполняет миграции при запуске.
:::

### Двухфакторная аутентификация для главных администраторов

Главный администратор может менять любую настройку этого сервера и управлять любым проектом и пользователем, поэтому украденного пароля было бы достаточно, чтобы захватить сервер. Находка называет каждого главного администратора, который входит только по паролю. Каждый из них включает двухфакторную аутентификацию в своём профиле в панели управления, как показано в разделе [Включите двухфакторную аутентификацию](/docs/introduction/your-account#включите-двухфакторную-аутентификацию). Или включите **Требовать двухфакторную аутентификацию от каждого главного администратора** в **Admin Dashboard > Настройки > Аутентификация**: тогда каждый из них настроит приложение-аутентификатор или ключ безопасности при следующем входе. Пока это не сделали все, находка никого не называет: она сообщает, сколько ещё осталось, и вам ничего не нужно делать. Главные администраторы, чьи учётные записи создал единый вход, не учитываются: второй фактор у них запрашивает поставщик удостоверений.

:::tabs
@tab Docker Compose
`npm run doctor` называет главных администраторов, которые всё ещё входят только по паролю. Запустите его снова, когда они включат двухфакторную аутентификацию:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` называет главных администраторов, которые всё ещё входят только по паролю. Запустите его снова, когда они включат двухфакторную аутентификацию:

```bash
helm test my-oneuptime --logs
```
:::

### Лицензия Enterprise

Лицензия Enterprise истекла или недействительна, поэтому функции Enterprise Edition ограничены. Откройте **Настройки > Лицензия** в Admin Dashboard, чтобы посмотреть её, и продлите или замените её там. Функции Community продолжают работать.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i license
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i license
```
:::

### Канал сообщений

Уведомления через один из каналов сообщений сервера, например WhatsApp или Telegram, не доходят — с ошибкой, которую называет находка. Проверьте учётные данные канала на его странице в разделе **Настройки** в Admin Dashboard и отправьте оттуда тестовое сообщение.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i -E 'whatsapp|telegram'
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i -E 'whatsapp|telegram'
```
:::

### Пользовательский канал

Вызовы через один из пользовательских каналов сервера не доходят со времени, которое называет находка. **Статус** канала в разделе **Настройки > Пользовательские каналы** в Admin Dashboard объясняет причину: статус, которым ответил его сервис, или то, что сервис не ответил вовремя, отклонил подключение, имеет имя хоста, которое не находится, или сертификат TLS, который OneUptime отклоняет. Исправьте сервис, затем выберите там **Отправить тест**: следующий дошедший вызов или тест снимает находку. См. [Когда канал перестаёт доставлять](/docs/self-hosted/custom-notification-channels#когда-канал-перестаёт-доставлять).

Чтобы проверить, может ли OneUptime достучаться до сервиса, отправьте запрос с собственного сервера OneUptime. Любой HTTP-статус, даже статус ошибки, означает, что может; иначе ошибка объяснит почему:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime in-container fetch '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container fetch '<channel URL>'
```
:::

### Slack и Microsoft Teams

Настройки приложений Slack и Microsoft Teams принадлежат серверу, поэтому, когда одно из них перестаёт работать, оно перестаёт работать сразу во всех проектах. Каждая находка сообщает, что не так и как это исправить, и ссылается на руководство своего приложения: [Slack](/docs/self-hosted/slack-integration#когда-состояние-oneuptime-сообщает-что-приложение-slack-не-работает) или [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#когда-состояние-oneuptime-сообщает-что-приложение-microsoft-teams-не-работает). Скопируйте значения заново со страницы своего приложения Slack на api.slack.com или из регистрации приложения на портале Azure, затем задайте их:

:::tabs
@tab Docker Compose
```ini title="config.env"
SLACK_APP_CLIENT_ID=
SLACK_APP_CLIENT_SECRET=
SLACK_APP_SIGNING_SECRET=
MICROSOFT_TEAMS_APP_CLIENT_ID=
MICROSOFT_TEAMS_APP_CLIENT_SECRET=
MICROSOFT_TEAMS_APP_TENANT_ID=
```

Затем выполните `npm start`.
@tab Kubernetes
```yaml title="values.yaml"
slackApp:
  clientId:
  clientSecret:
  signingSecret:
microsoftTeamsApp:
  clientId:
  clientSecret:
  tenantId:
```

Затем выполните `helm upgrade`.
:::

### Уведомления о сбоях никому не доходят

Когда электронная почта этого сервера перестаёт работать, OneUptime не может сообщить об этом главным администраторам по почте. Он сообщает им push-уведомлением на каждое устройство, на котором они вошли в приложение OneUptime, или по SMS на номер, указанный в карточке **Уведомления о сбоях** в разделе **Состояние OneUptime** в Admin Dashboard. Находка сообщает, что ни то ни другое никому не дойдёт: ни у одного главного администратора нет устройства, до которого доходят push-уведомления, и не указан номер для SMS. Войдите в приложение OneUptime как главный администратор или укажите в этой карточке номер для SMS — они отправляются через собственные настройки SMS сервера. Затем выберите там **Отправить тест**: он покажет, что сделал каждый способ. См. [Узнавать, когда почта или зонды перестают работать](/docs/emails/email-providers#узнавать-когда-почта-или-зонды-перестают-работать).

:::tabs
@tab Docker Compose
`npm run doctor` сообщает об этом, пока push-уведомление или SMS не сможет дойти до главного администратора:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` сообщает об этом, пока push-уведомление или SMS не сможет дойти до главного администратора:

```bash
helm test my-oneuptime --logs
```
:::

### Вызовы дежурных не доставляются

За последний час вызовы дежурных во всех проектах не удалось доставить: находка сообщает, сколько их, и коды, которыми ответили провайдеры. Раздел **Доставка** в **Состояние OneUptime** в Admin Dashboard показывает каждый код с его значением, числом затронутых проектов и тем, шли ли эти вызовы через настройки сервера или собственные настройки проекта. Исправьте настройки или учётную запись провайдера, которые называет код: настройки сервера — на их странице в разделе **Настройки** в Admin Dashboard, а собственную учётную запись Twilio, SMTP-сервер или подключение рабочего пространства проекта — в этом проекте. Каждое сообщение и ответ провайдера есть в [журналах уведомлений](/docs/notifications/notification-logs) его проекта.

Находка исчезает через час после того, как сбои прекратятся:

:::tabs
@tab Docker Compose
`npm run doctor` показывает её до этого момента:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` показывает её до этого момента:

```bash
helm test my-oneuptime --logs
```
:::

### Политики дежурства, которые не запускаются

За последний час не удалось начать запуски политик дежурства, поэтому они никого не вызвали: находка сообщает, сколько их. Запуск не начинается, например, когда истекает тайм-аут базы данных или его политику удалили мгновением раньше. Журнал называет политику каждого запуска, инцидент, оповещение или эпизод, для которого он был, и причину — в строке с `could not be started`. Вкладка дежурства этой записи показывает запуски, которые начались: всех остальных, кто нужен, вызовите вручную. Находка исчезает через час после последнего запуска, который не начался.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep "could not be started"
```

Если работают контейнеры `worker`, прочитайте также `npm run logs -- worker`.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

При `worker.enabled` прочитайте также `kubectl logs deploy/my-oneuptime-worker`.
:::

### Возвраты писем и жалобы на спам

Собственный почтовый сервис сервера сообщил, что слишком многие письма, отправленные сервером за последние 24 часа, окончательно вернулись или были помечены как спам: см. [Получать возвраты и жалобы на спам](/docs/emails/email-providers#получать-возвраты-и-жалобы-на-спам). Почтовые сервисы проверяют аккаунт, доля возвратов которого достигает 5% или доля жалоб превышает 0,1%, а Amazon SES может приостановить его при 10% или 0,5%: тогда любое письмо, которое отправляет сервер, не доходит. Обе доли — в карточке **Возвраты писем и жалобы на спам** в разделе **Настройки > Уведомления > Email** в Admin Dashboard.

- Возвраты: карточка **Адреса, отклонённые почтовым сервером** на той же странице перечисляет каждый адрес, письмо на который вернулось, а **Email Журнал** каждого проекта помечает такие письма. Уберите эти адреса из подписчиков страниц статуса и способов уведомления.
- Жалобы на спам: отправляйте письма страниц статуса только подписчикам, которые их запросили, и оставляйте отписку на расстоянии одного клика.

Доли учитывают только события, которые сервер принял. Запрос, который он отклонил, и событие, которое он не смог сохранить, есть в журнале приложения:

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "email event"
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -i "email event"
```
:::

## Со стороны хоста и кластера

OneUptime проверяет себя изнутри, поэтому не видит собственный контейнер, который постоянно перезапускается, заполняющийся диск сервера или под, который так и не запускается. doctor по расписанию проверяет это снаружи и передаёт найденное в «Состояние OneUptime»: в Docker Compose — в раздел **Со стороны хоста**, в Kubernetes — в раздел **Со стороны кластера**, каждый со временем последнего отчёта. О находке, которую нужно исправить, главным администраторам сообщается один раз, как и о собственных находках OneUptime. Отчёт содержит формулировку и исправление каждой находки и никогда не содержит строк журнала или настроек.

- В Docker Compose `npm start` планирует запуск `npm run doctor -- --report` каждые 15 минут с помощью таймера systemd, а там, где systemd использовать нельзя, — строкой cron. Как часто, задаёт `DOCTOR_SCHEDULE` в `config.env`: `5m`, `10m`, `15m`, `30m` или `1h`, либо `off`.
- В Kubernetes CronJob doctor из Helm-чарта каждые 15 минут запускает `diagnose.sh` в пространстве имён OneUptime. Его роль читает там поды, события, Job, Deployment, заявки на тома и автомасштабировщики OneUptime — и ни секретов, ни журналов, ни оболочки. Как часто, задаёт `doctor.schedule.everyMinutes` в ваших значениях Helm, а `doctor.schedule.enabled: false` выключает его.

### Со стороны хоста или кластера

Каждая находка говорит, что нашёл doctor, и как это исправить. Проверка, которую не удалось выполнить, указана под ними, с причиной и тем, что нужно сделать. Если doctor ничего не смог проверить, находка — именно это, с причиной и тем, что ему нужно. Запустите doctor, чтобы увидеть каждую полностью:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Исправьте то, что он называет. Следующий отчёт не включает исправленное, и находка исчезает.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Исправьте то, что он называет. Следующий отчёт CronJob не включает исправленное, и находка исчезает.
:::

### Нет отчёта от doctor по расписанию

«Состояние OneUptime» сообщает об этом, когда отчёта нет дольше двух интервалов расписания: то, что видно только хосту или кластеру, не проверяется, пока отчёт не придёт.

:::tabs
@tab Docker Compose
Посмотрите, работает ли расписание и почему запуск не прислал отчёт:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Без systemd его строку показывает `crontab -l` или, от имени root, `/etc/cron.d/oneuptime-doctor`. `npm start` восстанавливает расписание. Чтобы остановить его, задайте `DOCTOR_SCHEDULE=off` в `config.env` и выполните `npm start`.
@tab Kubernetes
Посмотрите последние запуски CronJob и прочитайте журнал одного из них:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

Job, завершившийся ошибкой, пишет причину в своём журнале. Пока OneUptime устанавливается или обновляется, запуск, который застал его ещё не готовым, завершается без ошибки, а следующий проверяет снова. Kubernetes удаляет завершившийся ошибкой Job через сутки.

Чтобы остановить его, задайте `doctor.schedule.enabled` значение `false` в ваших значениях Helm и выполните `helm upgrade`. «Состояние OneUptime» перестаёт ждать его отчётов через 7 дней после последнего.
:::

## Проверки, которые не удалось выполнить

OneUptime сообщает, когда не смог прочитать то, что проверяет, а не называет это исправным: часы своих хранилищ данных, отклоняет ли он телеметрию или является ли `ENCRYPTION_SECRET` тем ключом, которым зашифрована база данных. Причина — в журнале приложения, в строке, где упоминается `AdminHealth`. Чаще всего не ответило хранилище данных: сначала исправьте эту находку. Затем нажмите **Проверить снова**.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep AdminHealth
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep AdminHealth
```
:::

## Находки с отдельным руководством

Эти находки ссылаются на руководство, которое их описывает, для Docker Compose и Kubernetes:

| Находка | Руководство |
| --- | --- |
| Миграции базы данных завершились ошибкой или ещё выполняются, и обновление, которое остановилось | [Запустите миграции снова](/docs/installation/upgrading#запустите-миграции-снова) |
| Фоновые задания, воркеры очередей, запланированные задания и собственные проверки OneUptime | [Когда очереди не обрабатывает ни один сервер](/docs/self-hosted/architecture#когда-очереди-не-обрабатывает-ни-один-сервер) |
| Фоновые задания, которые постоянно завершаются ошибкой | [Когда фоновые задания постоянно завершаются ошибкой](/docs/self-hosted/architecture#когда-фоновые-задания-постоянно-завершаются-ошибкой) |
| Запланированные задания, которые не выполняются, постоянно завершаются ошибкой или пропускаются | [Когда запланированное задание останавливается или постоянно завершается ошибкой](/docs/self-hosted/architecture#когда-запланированное-задание-останавливается-или-постоянно-завершается-ошибкой) |
| Перезапуски процессов, память, цикл событий и отсутствующие процессы | [Когда процесс постоянно перезапускается](/docs/self-hosted/architecture#когда-процесс-постоянно-перезапускается) |
| Смешанные версии, настройки, которые различаются между подами, и выпуск глобального зонда | [Когда части OneUptime работают на разных выпусках или с разными настройками](/docs/self-hosted/architecture#когда-части-oneuptime-работают-на-разных-выпусках-или-с-разными-настройками) |
| Глобальные Runner-ы | [Когда глобальный Runner перестаёт присылать сигналы доступности](/docs/runbooks/agents#когда-глобальный-runner-перестаёт-присылать-сигналы-доступности) |
| Отклонённые вставки ClickHouse, таблицы только для чтения, Keeper и распределённые вставки | [Когда ClickHouse отклоняет телеметрию](/docs/self-hosted/clickhouse-disk#когда-clickhouse-отклоняет-телеметрию) |
| Телеметрия сверх срока хранения | [Телеметрия сверх срока хранения](/docs/self-hosted/clickhouse-disk#телеметрия-сверх-срока-хранения) |
| Диск ClickHouse, который по прогнозу заполнится | [Когда он заполняется](/docs/self-hosted/clickhouse-disk#когда-он-заполнится) |
| Сигнал доступности | [Следите за OneUptime снаружи](/docs/installation/docker-compose#наблюдение-за-oneuptime-извне), в [Kubernetes](/docs/installation/kubernetes#следите-за-oneuptime-снаружи) |
| Данные не поступают, и потерянная телеметрия | [Когда OneUptime не получает данные](/docs/monitor/when-oneuptime-is-not-receiving) |
| Глобальные зонды отстают, и раздача работы зондам | [Зонд отстаёт](/docs/probe/custom-probe#зонд-отстаёт) |
| Адрес и сертификат, который люди получают по нему | [Включите HTTPS](/docs/installation/self-hosting-guide#включите-https) |
| DNS и сеть | [Другие исходящие соединения](/docs/self-hosted/private-network-access#другие-исходящие-соединения) |
| Секрет шифрования | [Когда ENCRYPTION_SECRET не совпадает с базой данных](/docs/self-hosted/secrets#когда-encryption_secret-не-совпадает-с-базой-данных), а также [Смените ENCRYPTION_SECRET](/docs/self-hosted/secrets#ротация-encryption_secret) для значения, которое поставлялось с OneUptime |
| Регистрация глобальных зондов | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| Ключ кластера | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| Пароли хранилищ данных | [Пароли хранилищ данных](/docs/self-hosted/secrets#пароли-хранилищ-данных) |
| Входящая почта | [Настройте OneUptime](/docs/self-hosted/sendgrid-inbound-email#настройте-oneuptime) |
| Отклонённые обратные вызовы Twilio | [Настройте сетевой доступ](/docs/self-hosted/twilio-integration#3-настройте-сетевой-доступ) |
| Обратные вызовы Twilio, которые не доходят до этого сервера | [Публикация обратных вызовов из частной установки](/docs/self-hosted/twilio-integration#публикация-обратных-вызовов-из-частной-установки) |
| Helm-чарт в Kubernetes | [О чём предупреждает чарт](/docs/installation/kubernetes#о-чём-предупреждает-чарт) |
| Запись телеметрии | [Настройки, у которых изменилось значение по умолчанию](/docs/installation/upgrading#настройки-у-которых-изменилось-значение-по-умолчанию) |
| Версия, незавершённое обновление и база данных, к которой применены миграции более новой версии | [Обновление](/docs/installation/upgrading), а для автономного быстрого старта — [Обновление быстрого старта](/docs/installation/docker-compose#обновление-быстрого-старта) |
| Версии хранилищ данных: старше, чем нужно OneUptime, с истёкшим сроком поддержки или новее, чем те, на которых OneUptime проверяется | [Версии хранилищ данных](/docs/installation/upgrading#версии-хранилищ-данных) |
