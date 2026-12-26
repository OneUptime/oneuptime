# Перенос OneUptime

Перенесите самостоятельно размещённый OneUptime вместе с его пользователями, мониторами, инцидентами, сохранёнными учётными данными и зондами на новый сервер Docker Compose, из Docker Compose в Kubernetes, в новый кластер Kubernetes или со встроенного PostgreSQL на PostgreSQL, которым управляет ваш облачный провайдер. Команды приведены для OneUptime 18.4, его скриптов и его Helm-чарта.

:::cards
- [Перед переносом](#перед-переносом): Порядок, которого придерживается каждый перенос, и почему.
- [Из Docker Compose в Docker Compose](#из-docker-compose-в-docker-compose): Та же установка на новом сервере.
- [Из Docker Compose в Kubernetes](#из-docker-compose-в-kubernetes): От `config.env` к Helm-чарту.
- [Из Kubernetes в Kubernetes](#из-kubernetes-в-kubernetes): Релиз в новом кластере.
- [На управляемый PostgreSQL](#на-управляемый-postgresql): Amazon RDS, Cloud SQL или Azure Database for PostgreSQL вместо встроенного.
- [Настройки и значения чарта](#настройки-и-значения-чарта): Каким значением чарта становится каждая настройка `config.env`.
:::

## Перед переносом

Каждый перенос состоит из одних и тех же шагов в таком порядке:

1. **Сначала ключи.** Передайте новой установке `ENCRYPTION_SECRET` и другие ключи старой до её первого запуска. OneUptime шифрует сохранённые учётные данные с помощью `ENCRYPTION_SECRET` и не запускается на базе данных, зашифрованной другим ключом. PostgreSQL принимает пароль только при создании своей базы данных, а зонд сохраняет свои мониторы только со своим собственным ключом.
2. **Одна и та же версия на обеих.** Сначала обновите старую установку, затем установите эту версию на новую. Резервная копия восстанавливается и на более новую версию, но перенос и обновление одновременно дают две возможные причины одной проблемы.
3. **Сделайте резервную копию, остановив OneUptime.** Остановите OneUptime, оставьте его базы данных работающими и сделайте их резервные копии: после резервной копии ничего не записывается.
4. **Восстанавливайте в пустую базу данных.** На базе данных новой установки OneUptime ещё ни разу не запускался.
5. **Перенесите ClickHouse или начните без своей телеметрии.** ClickHouse хранит ваши журналы, трассировки и метрики. Их переносят его собственные `BACKUP` и `RESTORE`. Пропустите оба, и новая установка начнёт без них.
6. **Запустите и проверьте.** OneUptime запускается, только если `ENCRYPTION_SECRET` — тот ключ, которым зашифрованы его данные. Войдите, найдите свои мониторы и откройте **Состояние OneUptime** в Admin Dashboard: исправлять там нечего.
7. **Переключите DNS и направьте зонды на новую установку.** Держите старую остановленной: две установки с одними и теми же данными обе будут оповещать вашу команду.

Там, где работает Valkey, как в Kubernetes, он хранит кэши, счётчики, блокировки и одобрения в рабочих процессах, на которые ещё никто не ответил, и из него ничего не переносится: сначала добейтесь ответа на эти одобрения. Без него, как в Docker Compose, одобрения находятся в PostgreSQL и переносятся вместе с ним. Сохраняйте старую установку, её тома и её резервные копии, пока новая несколько дней не проработает так, как вы ожидаете.

В Enterprise Edition резервные копии, которые создаёт Admin Dashboard, восстанавливаются на новой установке, в Docker Compose или в Kubernetes, поэтому они переносят установку и из Docker Compose в Helm-чарт: см. [Переехать на новый сервер](/docs/installation/backups#переехать-на-новый-сервер). Его первый шаг — первый шаг этой страницы: ключи.

## Из Docker Compose в Docker Compose

Выполняйте каждую команду в папке `oneuptime` того сервера, который назван в шаге.

:::steps
### Скопируйте config.env на новый сервер

На новом сервере клонируйте ветку release, как в разделе [Установка OneUptime](/docs/installation/docker-compose#установка-oneuptime), и скопируйте `config.env` старого сервера в новую папку. Подставьте адрес и папку своего старого сервера вместо `you@old-server:oneuptime`:

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

Пока не запускайте `npm start`: первый запуск создаёт базы данных с паролями из `config.env`. Оставьте `HOST` как есть: его используют ссылки в письмах, страницы статуса, зонды и агенты. Ключа, который OneUptime читает из файла (см. [Чтение секретов из файлов](/docs/self-hosted/hardening#чтение-секретов-из-файлов)), нет в `config.env`: скопируйте и этот файл, и свой `docker-compose.override.yml` по тем же путям.

### Обновите старый сервер

Обновите старый сервер до последнего выпуска, как описано в разделе [Обновление OneUptime](/docs/installation/docker-compose#обновление-oneuptime), чтобы на обоих работала одна и та же версия:

```bash
git checkout release
npm run update
```

Затем проверьте, что версия, на которой работает старый сервер, совпадает с той, что в новой папке:

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

Первую строку выполните где угодно, со своим адресом, а вторую — в папке `oneuptime` нового сервера.

### Остановите старый сервер и сделайте его резервную копию

На старом сервере остановите OneUptime, запустите только PostgreSQL и ClickHouse и сделайте их резервные копии:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup` записывает резервную копию PostgreSQL в `Backups/db-<date>T<time>Z-v<version>.backup` и поручает ClickHouse записать собственную, `move`, в его том. Последняя строка копирует её в папку `move-clickhouse`. Резервной копии ClickHouse нужно место для его данных дважды: в его томе и в `move-clickhouse`. Чтобы не переносить телеметрию, выполните только `npm run backup` и пропустите шаг [Восстановите ClickHouse на новом сервере](#восстановите-clickhouse-на-новом-сервере).

Затем остановите и базы данных старого сервера:

```bash
npm stop
```

### Скопируйте резервные копии на новый сервер

Со старого сервера:

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### Запустите базы данных нового сервера

На новом сервере запустите только PostgreSQL и ClickHouse. PostgreSQL создаёт свою базу данных с паролем из `config.env`, и база данных пуста:

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### Восстановите ClickHouse на новом сервере

Скопируйте резервную копию ClickHouse в его том, сделайте ClickHouse её владельцем и восстановите её:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Последняя строка выводит идентификатор восстановления и `RESTORED`. `oneuptime` — это `CLICKHOUSE_DATABASE` из `config.env`: если вы его меняли, подставьте своё значение. ClickHouse восстанавливается раньше PostgreSQL, потому что OneUptime запускается, как только восстановлен PostgreSQL, командой `npm start` ниже.

### Восстановите PostgreSQL на новом сервере

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore` проверяет, что `ENCRYPTION_SECRET` — тот ключ, которым зашифрована резервная копия, и останавливается, если это не так. Он восстанавливает резервную копию в новую базу данных, обновляет её до этой версии и ставит её на место пустой. `--no-safety-backup` пропускает резервную копию пустой базы данных. OneUptime не был запущен, поэтому восстановление оставляет его запуск `npm start`, который завершается строкой **OneUptime is up!** Что восстановление делает на каждом шаге, см. в разделе [Резервное копирование и восстановление](/docs/installation/docker-compose#резервное-копирование-и-восстановление).

### Проверьте новый сервер

OneUptime запустился, значит `ENCRYPTION_SECRET` — тот ключ, которым зашифрованы ваши данные: на базе данных, зашифрованной другим ключом, OneUptime не запускается. Войдите с учётной записью старого сервера и найдите свои проекты, мониторы и инциденты. В Admin Dashboard на странице **Состояние OneUptime** нечего исправлять. Затем удалите копии резервной копии ClickHouse на обоих серверах:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

На старом сервере `move` лежит в томе `clickhouse`, который остаётся как есть, пока вы не удалите том.

### Направьте DNS на новый сервер

Направьте DNS-запись `HOST` на новый сервер. Его зонд и его Runner работают со старыми ключами, поэтому это зонд и Runner старого сервера со всеми их мониторами. Зонды, агенты и коллекторы, которые вы запускаете в других местах, подключаются к `HOST` и следуют за DNS-записью. Держите старый сервер остановленным, вместе с его томами, пока новый несколько дней не проработает так, как вы ожидаете.
:::

## Из Docker Compose в Kubernetes

`npm run export-helm-values` превращает `config.env` в значения Helm-чарта, а данные переносятся в виде резервных копий. Сначала задайте эти переменные на компьютере, где вы запускаете `helm` и `kubectl`:

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Экспортируйте config.env в значения Helm

На сервере Docker Compose, в папке `oneuptime`:

```bash
npm run export-helm-values
```

Он записывает `oneuptime-values.yaml`: значения чарта для каждой настройки, которую `config.env` изменил относительно `config.example.env`, и всегда — для адреса, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, ключей зонда и Runner-а и паролей баз данных. Настройка, которую читает OneUptime, но для которой у чарта нет собственного значения, попадает в `extraEnv`. Он выводит, каким значением стала каждая настройка, и называет каждую настройку, которую не перенёс, с причиной: прочитайте этот список. Файл содержит ваши ключи, поэтому храните его так же надёжно, как `config.env`. Скопируйте его на компьютер, где вы запускаете `helm`.

Настройка, которая всё ещё стоит на значении по умолчанию из более старого `config.example.env`, например `VAPID_SUBJECT=mailto:support@oneuptime.com`, выбрана не вами. Если `npm run update` сам меняет это значение по умолчанию, экспорт оставляет настройку значению по умолчанию чарта. Если `npm run update` оставляет решение вам, экспорт её переносит. В обоих случаях экспорт называет настройку и объясняет почему. Настройка, которую называет `ONEUPTIME_KEEP_OLD_DEFAULTS`, переносится как ваша.

Собственный PostgreSQL, ClickHouse или Valkey, указанный в `DATABASE_HOST`, `CLICKHOUSE_HOST` или `VALKEY_HOST`, попадает в `externalPostgres`, `externalClickhouse` или `externalValkey`, а встроенный в чарт выключается. Ваши данные уже там: пропустите его резервное копирование и восстановление ниже.

### Установите чарт той же версии

Узнайте версию, на которой работает сервер Docker Compose, затем установите чарт этой версии, пока без собственных подов OneUptime: `deployment.disableDeployments` запускает только PostgreSQL, ClickHouse и Valkey.

```bash
curl -s https://oneuptime.example.com/version
VERSION=18.4.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

Добавьте `-f values.yaml` с тем, что нужно кластеру и не было нужно Docker Compose, например его ingress: см. [Установите чарт](/docs/installation/kubernetes#установите-чарт). Дождитесь, пока `kubectl get pods -n $NAMESPACE` не покажет поды PostgreSQL, ClickHouse и Valkey в состоянии `Running`.

### Остановите Docker Compose и сделайте резервную копию

На сервере Docker Compose остановите OneUptime, запустите только PostgreSQL и ClickHouse и сделайте их резервные копии:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

Скопируйте `Backups/db-<date>T<time>Z-v<version>.backup` и папку `move-clickhouse` на компьютер, где вы запускаете `kubectl`. Чтобы не переносить телеметрию, выполните только `npm run backup` и пропустите шаг [Восстановите ClickHouse в Kubernetes](#восстановите-clickhouse-в-kubernetes).

### Восстановите PostgreSQL в Kubernetes

Скопируйте резервную копию в под PostgreSQL и проверьте, что база данных пуста:

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

Он выводит `0`: OneUptime на ней ещё не запускался. Восстановите в неё резервную копию с теми же флагами, что использует `npm run restore`, затем удалите копию:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` — это база данных чарта, `postgresql.auth.database`, в которую экспортирован ваш собственный `DATABASE_NAME`, если вы его задали. Эти шаги — для встроенного PostgreSQL чарта. Для CloudNativePG сначала перенесите данные на встроенный PostgreSQL, затем выполните шаги из [Переход на CloudNativePG](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md).

### Восстановите ClickHouse в Kubernetes

Скопируйте резервную копию ClickHouse в его под, сделайте ClickHouse её владельцем, восстановите её, затем удалите копию:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

Восстановление выводит свой идентификатор и `RESTORED`. Эти шаги — для встроенного ClickHouse чарта, который хранит данные на томе пода: ему нужно место для резервной копии рядом с данными.

### Запустите OneUptime в Kubernetes

Обновите релиз без `deployment.disableDeployments`, с той же версией и теми же файлами значений:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

Сначала выполняется Job миграции, которому нечего делать с данными этой версии, затем запускаются поды OneUptime. Когда `kubectl get pods -n $NAMESPACE` покажет все поды в состоянии `Running` и готовыми, `helm test $RELEASE -n $NAMESPACE --logs` спросит у OneUptime, что с ним не так. Войдите с учётной записью сервера Docker Compose, найдите свои мониторы и откройте **Состояние OneUptime** в Admin Dashboard.

### Направьте DNS на кластер

Направьте DNS-запись `HOST` на ingress кластера. Зонд чарта, `probes.one`, использует в качестве ключа `GLOBAL_PROBE_1_KEY`: это `probe-1` сервера Docker Compose со всеми его мониторами. Держите сервер Docker Compose остановленным, вместе с его томами, пока кластер несколько дней не проработает так, как вы ожидаете.
:::

## Из Kubernetes в Kubernetes

Выполняйте каждую команду `kubectl` и `helm` в кластере, который назван в её шаге: `kubectl config use-context` переключает оба. Сначала задайте эти переменные:

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Скопируйте значения и ключи

В старом кластере сохраните значения релиза и выведите ключи и пароли, созданные чартом:

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

Задайте каждый выведенный ключ в `values.yaml` под его именем в чарте:

| Выводится как | Задайте как |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

Ключи, которые вы храните в собственных Secret, указанных в значениях `existingSecret` или `externalSecrets`, остаются там: создайте эти Secret и в новом кластере. Теперь `values.yaml` содержит ваши ключи: храните его так же надёжно, как их.

### Установите ту же версию в новом кластере

`helm list -n $NAMESPACE` в старом кластере показывает чарт, на котором работает релиз, например `oneuptime-18.4.0`. Установите эту версию в новом кластере, пока без собственных подов OneUptime:

```bash
VERSION=18.4.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### Остановите старый кластер и сделайте его резервную копию

В старом кластере остановите поды OneUptime, оставив его базы данных работающими:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

Сделайте дамп PostgreSQL в его поде, скопируйте дамп наружу и проверьте, что копия совпадает:

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

Затем поручите ClickHouse сделать собственную резервную копию и скопируйте её наружу:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`BACKUP` выводит свой идентификатор и `BACKUP_CREATED`. Чтобы не переносить телеметрию, пропустите его.

### Восстановите данные в новом кластере

В новом кластере восстановите PostgreSQL и ClickHouse командами из шагов [Восстановите PostgreSQL в Kubernetes](#восстановите-postgresql-в-kubernetes) и [Восстановите ClickHouse в Kubernetes](#восстановите-clickhouse-в-kubernetes), с `DUMP=oneuptime-move.dump`.

### Запустите OneUptime в новом кластере

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

Проверьте его, как в шаге [Запустите OneUptime в Kubernetes](#запустите-oneuptime-в-kubernetes).

### Направьте DNS на новый кластер

Направьте DNS-запись `HOST` на ingress нового кластера. У зондов их старые ключи, поэтому это зонды старого кластера со всеми их мониторами. Держите старый релиз остановленным, вместе с его томами, пока новый кластер несколько дней не проработает так, как вы ожидаете.
:::

## На управляемый PostgreSQL

Перенесите PostgreSQL OneUptime на PostgreSQL, которым управляет ваш облачный провайдер, например Amazon RDS, Google Cloud SQL или Azure Database for PostgreSQL. OneUptime, ClickHouse и ключи остаются на месте.

:::steps
### Создайте базу данных

Создайте в управляемом PostgreSQL пользователя для OneUptime и базу данных, владельцем которой он будет. Пользователю также должно быть разрешено создавать базы данных: `npm run restore` восстанавливает в новую базу данных, а затем переименовывает её.

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

В Docker Compose используйте основную версию, на которой работает ваша установка, — `POSTGRES_VERSION` в `config.env` (17 в новой установке, 15, если параметр не задан): `npm run backup` делает дамп с помощью `pg_dump` этой версии, который не может выгрузить более новый сервер.

### Остановите OneUptime и сделайте резервную копию PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
Остановите поды OneUptime и сделайте дамп PostgreSQL в его поде, как в шаге [Остановите старый кластер и сделайте его резервную копию](#остановите-старый-кластер-и-сделайте-его-резервную-копию), но не копируйте дамп наружу. `VERSION` — версия чарта, на которой работает релиз; её показывает `helm list -n $NAMESPACE`.
:::

### Направьте OneUptime на управляемый PostgreSQL

:::tabs
@tab Docker Compose
Задайте это в `config.env`, с адресом вашей базы данных. Настройки `DATABASE_BACKUP_*` направляют на неё ночное резервное копирование, а настройки `DATABASE_RESTORE_*` указывают, куда восстанавливает следующий шаг:

```ini title="config.env"
DATABASE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_PORT=5432
DATABASE_USERNAME=oneuptime
DATABASE_PASSWORD=<password>
DATABASE_NAME=oneuptimedb
DATABASE_BACKUP_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_BACKUP_PORT=5432
DATABASE_BACKUP_USERNAME=oneuptime
DATABASE_BACKUP_NAME=oneuptimedb
DATABASE_RESTORE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_RESTORE_PORT=5432
DATABASE_RESTORE_USERNAME=oneuptime
DATABASE_RESTORE_NAME=oneuptimedb
```

Если ваш провайдер требует TLS, задайте `DATABASE_SSL_ENABLED=true` и `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, чтобы OneUptime проверял сертификат базы данных. Укажите центр сертификации, подписавший его, в `DATABASE_SSL_CA`, если его не подписал публичный центр сертификации, как у Azure Database for PostgreSQL: у Amazon RDS и Google Cloud SQL он свой ([какой центр сертификации нужен каждому провайдеру](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Задавайте `DATABASE_SSL_CERT` и `DATABASE_SSL_KEY`, только когда провайдер требует клиентский сертификат.
@tab Kubernetes
Выключите PostgreSQL чарта и укажите свой в `values.yaml`, с которым работает релиз:

```yaml title="values.yaml"
postgresql:
  enabled: false
externalPostgres:
  host: oneuptime.abc123.eu-west-1.rds.amazonaws.com
  port: 5432
  username: oneuptime
  password: <password>
  database: oneuptimedb
```

Если ваш провайдер требует TLS, задайте `externalPostgres.ssl.enabled: true` и `externalPostgres.ssl.verify: true`, чтобы OneUptime проверял сертификат базы данных, а центр сертификации, подписавший его, — в `externalPostgres.ssl.ca`, если его не подписал публичный центр сертификации ([какой центр сертификации нужен каждому провайдеру](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Задавайте `externalPostgres.ssl.cert` и `externalPostgres.ssl.key`, только когда провайдер требует клиентский сертификат.
:::

### Восстановите данные в управляемый PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
Восстановление переносит самую новую резервную копию, только что сделанную вами, в новую базу данных в управляемом PostgreSQL и ставит её на место пустой. Затем `npm start` запускает на ней OneUptime.
@tab Kubernetes
Восстановите дамп из пода PostgreSQL в управляемый PostgreSQL, до которого под должен достучаться:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

Затем запустите OneUptime с новыми значениями:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### Проверьте OneUptime на управляемом PostgreSQL

Войдите, найдите свои мониторы и откройте **Состояние OneUptime** в Admin Dashboard. Данные встроенного PostgreSQL остаются на месте: в Docker Compose — в томе `postgres`, на котором продолжает работать контейнер `postgres`, а в Kubernetes — в `PersistentVolumeClaim` для `$RELEASE-postgresql`. Удалите их, когда OneUptime несколько дней проработает на управляемом PostgreSQL так, как вы ожидаете.
:::

## Настройки и значения чарта

`npm run export-helm-values` даёт чарту значение для каждой настройки `config.env`, у которой оно есть, и называет остальные. Те, что нужнее всего при переносе:

| `config.env` | Значение чарта |
| --- | --- |
| `HOST`, `HTTP_PROTOCOL` | `host`, `httpProtocol` |
| `ENCRYPTION_SECRET` | `encryptionSecret` |
| `ONEUPTIME_SECRET` | `oneuptimeSecret` |
| `REGISTER_PROBE_KEY` | `registerProbeKey` |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_1_NAME`, `GLOBAL_PROBE_1_DESCRIPTION` | `probes.one.key`, `probes.one.name`, `probes.one.description` |
| `GLOBAL_RUNNER_KEY` | `globalRunner.key` |
| `DATABASE_PASSWORD` | `postgresql.auth.postgresPassword`, or `externalPostgres.password` |
| `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_USERNAME`, `DATABASE_NAME` | `externalPostgres.host`, `externalPostgres.port`, `externalPostgres.username`, `externalPostgres.database` |
| `DATABASE_SSL_CA`, `DATABASE_SSL_CERT`, `DATABASE_SSL_KEY` | `externalPostgres.ssl.ca`, `externalPostgres.ssl.cert`, `externalPostgres.ssl.key` |
| `DATABASE_SSL_ENABLED`, `DATABASE_SSL_REJECT_UNAUTHORIZED` | `externalPostgres.ssl.enabled`, `externalPostgres.ssl.verify` |
| `CLICKHOUSE_PASSWORD` | `clickhouse.auth.password`, or `externalClickhouse.password` |
| `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_DATABASE` | `externalClickhouse.host`, `externalClickhouse.port`, `externalClickhouse.username`, `externalClickhouse.database` |
| `VALKEY_PASSWORD` | `valkey.auth.password`, or `externalValkey.password` |
| `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_USERNAME`, `VALKEY_DB` | `externalValkey.host`, `externalValkey.port`, `externalValkey.username`, `externalValkey.database` |
| `VALKEY_TLS_ENABLED`, `VALKEY_TLS_CA` | `externalValkey.tls.enabled`, `externalValkey.tls.ca` |
| `APP_TAG` образа Enterprise Edition или `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| Настройка, которую читает OneUptime, но для которой у чарта нет значения, например `HSTS_MAX_AGE_SECONDS` | `extraEnv` |

Когда `DATABASE_HOST`, `CLICKHOUSE_HOST` или `VALKEY_HOST` указывает на ваш собственный сервер, встроенный в чарт выключается: `postgresql.enabled`, `clickhouse.enabled` или `valkey.enabled` равен `false`. Образы выбирает версия чарта, поэтому версия из `APP_TAG` — это `--version`, которую вы устанавливаете.

## Устранение неполадок

:::details RESTORE сообщает, что таблица уже содержит данные
OneUptime запустился на новом ClickHouse до восстановления и записал в него данные. Снова остановите OneUptime, оставив базы данных работающими, затем удалите базу данных ClickHouse новой установки, в которой ещё нет ничего вашего, и восстановите снова. В Docker Compose:

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

В Kubernetes отправьте ту же строку в `clickhouse-client` в поде ClickHouse, как это делает восстановление.
:::

:::details RESTORE сообщает «Permission denied»
Копия резервной копии принадлежит пользователю, который её скопировал, и ClickHouse не может её прочитать. Снова выполните строку `chown` из восстановления, а затем само восстановление.
:::

:::details Резервное копирование сообщает, что резервная копия File уже существует
Предыдущая попытка оставила свою резервную копию в томе ClickHouse. Удалите её, затем снова сделайте резервную копию. В Docker Compose:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

В Kubernetes выполните `rm -rf /var/lib/clickhouse/backups/move` в поде ClickHouse.
:::

:::details pg_restore останавливается, потому что что-то уже существует
OneUptime запустился на базе данных чарта до восстановления и создал свои таблицы. На новой установке, где в базе данных ещё нет ничего вашего, удалите её, создайте заново и восстановите снова:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime не запускается: ENCRYPTION_SECRET — не тот ключ
У новой установки другой `ENCRYPTION_SECRET`, чем тот, которым зашифрованы ваши данные. Задайте старый, как описано в разделе [Когда ENCRYPTION_SECRET не совпадает с базой данных](/docs/self-hosted/secrets#когда-encryption_secret-не-совпадает-с-базой-данных), и снова запустите OneUptime.
:::

## Дальнейшие шаги

:::cards
- [Резервные копии](/docs/installation/backups): Резервные копии Enterprise Edition по расписанию, которые тоже переносят установку.
- [Kubernetes и Helm](/docs/installation/kubernetes): Запустите OneUptime в собственном кластере.
- [Секреты](/docs/self-hosted/secrets): Все ключи установки и что ломается при их изменении.
:::
