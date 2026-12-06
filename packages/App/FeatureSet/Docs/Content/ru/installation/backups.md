# Резервные копии

Создавайте резервные копии самостоятельно размещённого OneUptime в собственном хранилище по расписанию и восстанавливайте их из Admin Dashboard. Резервная копия содержит PostgreSQL — ваши проекты, мониторы, инциденты, страницы статуса и пользователей — и ClickHouse — ваши логи, трассировки и метрики. Резервные копии хранятся столько дней, сколько вы выберете, более старые удаляются автоматически, и любую копию можно восстановить на месте. Резервное копирование входит в Редакцию Enterprise.

:::cards
- [Настроить резервное копирование](#настроить-резервное-копирование): Выберите место назначения, проверьте его и задайте расписание.
- [Места назначения](#места-назначения): Что нужно каждому рекомендуемому месту назначения.
- [Восстановить резервную копию](#восстановить-резервную-копию): Что заменяется и как текущие данные остаются в безопасности.
- [Переехать на новый сервер](#переехать-на-новый-сервер): Восстановите резервные копии одной установки на другой.
:::

## Как работает резервное копирование

```mermaid title="Одна резервная копия, шаг за шагом"
flowchart TB
    start["Время по расписанию<br/>или Создать копию сейчас"] --> check["Проверка места назначения"]
    check --> postgres["Копирование PostgreSQL"]
    postgres --> clickhouse["Копирование ClickHouse"]
    clickhouse --> verify["Проверка резервной копии"]
    verify --> retention["Удаление старых<br/>резервных копий"]
```

- **Согласованность.** PostgreSQL выгружается в одной транзакции, поэтому дамп — это база данных в том виде, в каком она была в один момент, пока OneUptime продолжает работать. ClickHouse копирует каждую таблицу в том виде, в каком она была, когда он прочитал её части.
- **Сразу в место назначения.** Вывод `pg_dump` передаётся в хранилище потоком по мере записи, а ClickHouse сам записывает свою резервную копию в хранилище. На диск сервера ничего не записывается, каким бы ни был объём данных.
- **Checked.** Before a backup counts, the dump at the destination must be the size that was written, `pg_restore` must read the dump's table of contents back from the destination, and ClickHouse's record of its backup must be there. This shows the dump is a whole `pg_dump` archive, not that its data restores: a [restore drill](#restore-drills) shows that. The dump's SHA-256 is kept with the backup, and a restore checks it before it replaces anything. A backup that fails or is cancelled deletes what it wrote, so the destination only holds whole backups.
- **Шифрование.** Резервные копии передаются в хранилище по HTTPS, если вы не указали эндпоинт `http://`. Amazon S3, Google Cloud Storage, Azure Blob Storage и Cloudflare R2 шифруют всё, что хранят; в другом хранилище включите шифрование бакета в состоянии покоя. Учётные данные места назначения хранятся в зашифрованном виде и больше никогда не показываются.
- **One at a time.** One backup, restore or restore drill runs on the whole installation at a time. The others wait their turn: a scheduled backup that falls due while another runs starts once that one finishes.
- **Run again after a restart.** When OneUptime restarts during a scheduled backup, as an upgrade does, what the backup had written is deleted and the backup runs again 10 minutes later. It runs again once: if that run is cut short too, the next backup runs on the schedule.

Каждая резервная копия — это отдельная папка в папке места назначения (`oneuptime/backups/`, если вы не выберете другую), названная по времени начала в UTC:

```text
oneuptime/backups/20261024T020000Z-3f2a9c1b/manifest.json
oneuptime/backups/20261024T020000Z-3f2a9c1b/postgres.dump
oneuptime/backups/20261024T020000Z-3f2a9c1b/clickhouse/
```

`manifest.json` записывается последним: в нём указано, что содержит копия и какая версия OneUptime её создала.

## Перед началом

- **Редакция Enterprise** с лицензией, включающей резервное копирование. Резервные копии создаются во время пробного и льготного периодов. Без лицензии новые резервные копии не создаются, а восстановление и удаление резервных копий по-прежнему работают. См. [Редакция Enterprise](/docs/self-hosted/enterprise).
- **Главный администратор.** Резервное копирование настраивается в Admin Dashboard.
- **Бакет или контейнер только для резервных копий** и учётные данные, которым разрешено читать, записывать, перечислять и удалять в нём.
- **Место назначения, доступное и для ClickHouse.** ClickHouse сам записывает свою резервную копию в хранилище, поэтому его сеть должна иметь доступ к хранилищу, как и сеть OneUptime.
- **Для восстановления PostgreSQL — пользователь базы данных, которому разрешено создавать базы данных.** Восстановление записывает данные в новую базу рядом с рабочей. PostgreSQL, поставляемый с OneUptime, подключается как суперпользователь, которому это разрешено.

## Настроить резервное копирование

:::steps
### Откройте страницу резервных копий

В Admin Dashboard перейдите в **Настройки → Резервные копии** и нажмите **Настроить резервное копирование**.

### Выберите, куда сохранять резервные копии

Выберите одно из рекомендуемых мест назначения. Что нужно каждому из них, описано в разделе [Места назначения](#места-назначения).

### Заполните подключение

Заполните то, что требует место назначения. Папка, регион и настройки, которые большинство оставляет как есть, находятся в разделе **Дополнительные поля**, а **Руководство по настройке** открывает раздел этого места назначения на этой странице.

### Проверьте место назначения

Нажмите **Проверить место назначения**. OneUptime записывает, читает, перечисляет и удаляет небольшой тестовый файл, проверяет, что `pg_dump` может скопировать ваш PostgreSQL, и просит ClickHouse записать тестовую резервную копию определений своих таблиц. Ничего не сохраняется, а проверка, которая не прошла, сообщает, что нужно изменить.

### Выберите, когда создавать копии

Выберите **Как часто** и время в поле **Время (UTC)**, а для еженедельных копий — **День недели**. **Хранить резервные копии (дней)** равно 30, если вы его не измените. Выключите **Также копировать ClickHouse**, чтобы копировать только PostgreSQL.

### Начните резервное копирование

Нажмите **Начать резервное копирование**. Первая резервная копия создаётся в следующее время по расписанию, а **Создать копию сейчас** сразу запускает копирование.
:::

После этого страница показывает, как идут дела с резервными копиями: когда была создана последняя, каков её размер и сколько она заняла времени, и когда будет создана следующая. Выполняющаяся копия показывает текущий шаг, а **Показать шаги** показывает каждый шаг по мере выполнения.

## Места назначения

| Место назначения | Хранилище | Вход с помощью |
| --- | --- | --- |
| [Amazon S3](#amazon-s3) | Amazon S3 | Ключа доступа |
| [Cloudflare R2](#cloudflare-r2) | S3-совместимое хранилище | API-токена R2 |
| [Backblaze B2](#backblaze-b2) | S3-совместимое хранилище | Ключа приложения |
| [Wasabi](#wasabi) | S3-совместимое хранилище | Ключа доступа |
| [MinIO](#minio) | S3-совместимое хранилище | Ключа доступа |
| [Google Cloud Storage](#google-cloud-storage) | Google Cloud Storage | Ключа HMAC |
| [Azure Blob Storage](#azure-blob-storage) | Azure Blob Storage | Токена SAS или ключа доступа |
| [Другое S3-совместимое хранилище](#другое-s3-совместимое-хранилище) | S3-совместимое хранилище | Ключа доступа |

Ключу для Amazon S3 или другого S3-совместимого хранилища нужны `s3:PutObject`, `s3:GetObject`, `s3:ListBucket`, `s3:DeleteObject` и `s3:AbortMultipartUpload` на папку, и ничего больше:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "s3:ListBucket",
      "Resource": "arn:aws:s3:::my-backups"
    },
    {
      "Effect": "Allow",
      "Action": [
        "s3:PutObject",
        "s3:GetObject",
        "s3:DeleteObject",
        "s3:AbortMultipartUpload"
      ],
      "Resource": "arn:aws:s3:::my-backups/oneuptime/backups/*"
    }
  ]
}
```

### Amazon S3

| Поле | Что ввести |
| --- | --- |
| **Бакет** | Бакет, в который записываются резервные копии. Используйте его только для них. |
| **Регион** | Регион бакета. Изначально `us-east-1`. |
| **Идентификатор ключа доступа** | Ключ доступа с разрешениями, указанными выше. |
| **Секретный ключ доступа** | Секрет ключа. |
| **Папка** | В разделе **Дополнительные поля**. Если оставить пустым, копии сохраняются в `oneuptime/backups/`. |

Amazon S3 шифрует каждый хранимый файл, и OneUptime запрашивает это (SSE-S3) для каждого записываемого файла.

### Cloudflare R2

Укажите в поле **Эндпоинт** адрес S3 API вашего аккаунта, `https://<account-id>.r2.cloudflarestorage.com`, из настроек бакета в R2. Затем укажите **Бакет**, а также **Идентификатор ключа доступа** и **Секретный ключ доступа** API-токена R2, которому разрешено читать и записывать объекты в нём. Чтение резервных копий из R2 бесплатно.

### Backblaze B2

Укажите в поле **Эндпоинт** S3-эндпоинт бакета, показанный на его странице Buckets в Backblaze, например `https://s3.us-west-004.backblazeb2.com`. Затем укажите **Бакет**, а идентификатор и сам ключ приложения — в полях **Идентификатор ключа доступа** и **Секретный ключ доступа**. Регион определяется по эндпоинту.

### Wasabi

Укажите в поле **Эндпоинт** URL сервиса региона бакета, например `https://s3.us-east-1.wasabisys.com`, затем **Бакет** и ключ доступа. Регион определяется по эндпоинту.

### MinIO

Укажите в поле **Эндпоинт** адрес S3 API вашего сервера MinIO, например `https://minio.example.com:9000`, затем **Бакет** и ключ доступа, политика которого разрешает читать, записывать, перечислять и удалять в нём. И OneUptime, и ClickHouse должны иметь доступ к этому адресу.

### Google Cloud Storage

Укажите **Бакет**, а также **Ключ доступа HMAC** и **Секрет HMAC** сервисного аккаунта с ролью Storage Object Admin для бакета. Создайте ключ в настройках Cloud Storage, на вкладке «Совместимость». OneUptime и ClickHouse обращаются к бакету через S3-совместимый API Cloud Storage.

### Azure Blob Storage

Укажите **Учётная запись хранения** и **Контейнер** и выберите в поле **Способ входа** способ входа: **Токен SAS** с правами «Чтение», «Добавление», «Создание», «Запись», «Удаление» и «Список» для контейнера или **Ключ доступа** учётной записи хранения. Токен SAS можно ограничить контейнером, поэтому это более безопасный вариант. **Облако** и **Папка** находятся в разделе **Дополнительные поля**.

### Другое S3-совместимое хранилище

Для Ceph, DigitalOcean Spaces, Hetzner Object Storage и любого хранилища с S3 API укажите его S3-адрес в поле **Эндпоинт**, затем **Бакет** и ключ доступа. **Регион** в разделе **Дополнительные поля** нужен, только если хранилище его требует. Если оставить его пустым, регион определяется по эндпоинту, иначе используется `us-east-1`.

## Расписание и хранение

| Настройка | Что она делает |
| --- | --- |
| **Как часто** | **Каждый час**, **Каждые 6 часов**, **Каждые 12 часов**, **Каждый день** или **Каждую неделю**. Ежедневное копирование подходит для большинства установок. |
| **Время (UTC)** | Час начала резервного копирования в UTC, рядом показано ваше местное время. Интервалы в 6 или 12 часов отсчитываются от него: при `02:00` копии каждые 6 часов создаются в 02:00, 08:00, 14:00 и 20:00. Ежечасные копии создаются в начале каждого часа. |
| **День недели** | День, в который создаются еженедельные копии. |
| **Хранить резервные копии (дней)** | От 1 до 3650 дней. 30, если вы не измените. |
| **Также копировать ClickHouse** | Включено, если вы его не выключите. PostgreSQL копируется всегда. |
| **Weekly restore drill** | Under **Дополнительные поля**. Off unless you turn it on. See [Restore drills](#restore-drills). |

После каждого резервного копирования копии, начатые более **Хранить резервные копии (дней)** назад, удаляются — в месте назначения и из списка, — кроме самой новой успешной копии, которая сохраняется, каким бы ни был её возраст. Поэтому выключенное резервное копирование или истёкшая лицензия никогда не оставят вас без копии для восстановления.

With scheduled backups on, an upgrade that has database migrations to run backs PostgreSQL up first, listed as **Before an upgrade**: see [The backup taken before an upgrade](/docs/installation/upgrading#the-backup-taken-before-an-upgrade). The newest of these is kept too, however old it is, until the next upgrade's backup succeeds.

**Выключить резервное копирование по расписанию** в меню карточки состояния останавливает расписание. **Создать копию сейчас** по-прежнему работает, и ни одна копия не удаляется. **Включить** снова запускает расписание.

## Восстановить резервную копию

:::warning Что заменяет восстановление
Восстановление заменяет текущие данные данными резервной копии. Всё, что изменилось с момента создания копии, будет потеряно, если сначала не создать копию текущих данных.
:::

:::steps
### Выберите резервную копию

В таблице **Резервные копии** нажмите **Восстановить** у копии, к которой нужно вернуться. Сначала OneUptime проверяет копию: что её файлы находятся в месте назначения и не изменены, какая версия OneUptime её создала и может ли этот сервер её восстановить.

### Выберите, что восстановить

Отметьте **PostgreSQL: проекты, мониторы, инциденты, пользователи**, **ClickHouse: логи, трассировки, метрики** или оба пункта. В диалоге показано, сколько проектов, пользователей и мониторов содержит копия и сколько их сейчас.

### Сохраните текущие данные

Флажок **Сначала создать копию текущих данных** установлен: восстановление начинается с резервной копии заменяемых данных, чтобы к ним можно было вернуться. Снимайте его, только если у вас есть другая копия, потому что без неё восстановление нельзя отменить.

### Подтвердите

Введите `restore` и нажмите **Восстановить**.
:::

Восстановление выполняется шаг за шагом, и страница показывает каждый шаг:

| Шаг | Что происходит |
| --- | --- |
| **Проверка резервной копии** | Файлы копии на месте, и эта установка может её восстановить. |
| **Копирование текущих данных** | Резервная копия текущих данных, если вы не сняли флажок. |
| **Восстановление PostgreSQL** | Копия восстанавливается в новую базу данных рядом с рабочей и проверяется. |
| **Восстановление ClickHouse** | Рабочая телеметрия откладывается в сторону, а телеметрия из копии восстанавливается на её место. |
| **Переключение на восстановленные данные** | Восстановленная база данных за мгновение получает имя рабочей. |
| **Обновление восстановленных данных** | На восстановленных данных выполняются миграции базы данных этой версии. |
| **Очистка** | То, что было отложено, удаляется. |

До переключения OneUptime продолжает работать на текущих данных, и ничего из того, что он использует, до этого момента не меняется. Восстановление, которое завершилось ошибкой или было отменено до переключения, оставляет всё как было, а восстановление, завершившееся ошибкой во время переключения, возвращает отложенное на место. Телеметрия, поступающая во время восстановления ClickHouse, не сохраняется. После восстановления PostgreSQL может потребоваться снова войти: используйте учётную запись, которая есть в резервной копии.

:::details Восстановление сообщает, что копия создана с другим ENCRYPTION_SECRET
Учётные данные, которые хранит OneUptime, например ключ места назначения, зашифрованы с помощью `ENCRYPTION_SECRET`. Перед восстановлением задайте `ENCRYPTION_SECRET`, с которым была создана копия, иначе эти учётные данные потом не удастся прочитать.
:::

## Restore drills

A backup that was written is not yet a backup that restores. Turn on **Weekly restore drill**, under **Дополнительные поля** where you choose when backups run, and once a week OneUptime restores the newest backup that succeeded, as a restore would, but into scratch databases beside the live ones. Nothing OneUptime uses changes, and the scratch databases are dropped whether the drill passes or fails.

| Step | What happens |
| --- | --- |
| **Проверка резервной копии** | The newest backup that succeeded is at the destination, unchanged, and this installation can restore it. |
| **Восстановление PostgreSQL** | The dump is restored into a scratch database, its SHA-256 is checked, and its projects, users, monitors and status pages are counted against the backup's. |
| **Восстановление ClickHouse** | The telemetry is restored into a scratch database, and its tables and rows are counted. |
| **Очистка** | The scratch databases are dropped. |

The drill runs at the backups' time on their **День недели**, Sunday unless you set weekly backups to another day. It waits for the backup that runs then, so it restores that backup. The Backups page shows when the drill runs, beside the schedule.

A drill needs room for a second copy of the data. PostgreSQL's scratch database takes as much disk on the PostgreSQL server as the database does. ClickHouse is restored only when its disk has about 1.25 times the backup's size free. Otherwise the step says why, and the drill restores and checks PostgreSQL alone.

The status card shows how the last drill went, **Restore Drills** lists every drill, and **Показать шаги** shows what each step found. A drill that fails is emailed to every master admin. Server Setup, in the Admin Dashboard, shows when a drill last passed and how long the restore took. With drills on and none passed in 30 days, it says the backups are not proven restorable, and OneUptime Health warns.

A drill needs a license that includes backups, as a new backup does. When OneUptime restarts during a drill, its scratch databases are dropped, and the next drill runs a week later. Such a drill says it could not run, as one does that found no backup to restore or could not make its scratch database: it says nothing about the backup, and Server Setup does not count it as a failed restore.

## Переехать на новый сервер

:::steps
### Set ENCRYPTION_SECRET first

Before the new server starts for the first time, give it the old installation's `ENCRYPTION_SECRET` and its other keys: in `config.env` on Docker Compose, in the chart's values on Kubernetes, as [Move OneUptime](/docs/installation/move) says. A backup restores on either, so this also moves an installation from Docker Compose to the Helm chart. Without the old `ENCRYPTION_SECRET`, the credentials the backup holds cannot be read, password sign-ins fail, and OneUptime may not start on the restored data.

### Установите OneUptime на новый сервер

Установите Редакцию Enterprise той версии, которая создала резервные копии, или более новой.

### Настройте то же место назначения

В разделе **Настройки → Резервные копии** настройте место назначения, где лежат ваши резервные копии. Страница найдёт уже имеющиеся там копии и покажет их, готовые к восстановлению. **Найти резервные копии** в меню карточки состояния ищет снова.

### Восстановите самую новую копию

Восстановите её, как описано выше. Копия, созданная более старой версией OneUptime, обновляется до этой версии. Копию, созданную более новой версией, можно восстановить после обновления.
:::

## Когда резервное копирование не удаётся

The status card says **Последнее резервное копирование не удалось**, with the error, and **Показать шаги** shows the step it stopped on and why. Every master admin also receives an email, at most once every 12 hours while backups keep failing. A failed restore or restore drill is always emailed.

## Устранение неполадок

:::details ClickHouse не может связаться с местом назначения
ClickHouse подключается к хранилищу сам. Откройте его сети доступ к адресу места назначения, как и сети OneUptime, затем снова проверьте место назначения.
:::

:::details pg_dump отсутствует или устарел
Образ Enterprise содержит `pg_dump` и `pg_restore` 16, 17 и 18, которые копируют PostgreSQL 18 и все более ранние версии. В другом образе установите клиентские инструменты PostgreSQL или задайте в `BACKUP_POSTGRES_BIN_DIR` каталог, где они находятся. `pg_dump` должен быть не старше вашего сервера PostgreSQL.
:::

:::details Для восстановления PostgreSQL нужно одно изменение
A restore, and a restore drill, creates a database, which OneUptime's database user must be allowed to do. Run this on PostgreSQL as a superuser, with your `DATABASE_USERNAME` in place of `oneuptime`, then restore again:

```sql
ALTER USER oneuptime CREATEDB;
```
:::

:::details Резервная копия находится в прежнем месте назначения
После смены места назначения копии, созданные в прежнем, остаются в списке с пометкой **В прежнем месте назначения**. Снова настройте то место назначения, чтобы восстановить одну из них, или удалите её из списка: её файлы останутся на месте.
:::

## Дальнейшие шаги

:::cards
- [Редакция Enterprise](/docs/self-hosted/enterprise): Лицензии и возможности Редакции Enterprise.
- [Обновление](/docs/installation/upgrading): Создавайте резервную копию перед каждым обновлением.
- [Docker Compose](/docs/installation/docker-compose): Запустите OneUptime на одном сервере.
- [Disaster Recovery](/docs/installation/disaster-recovery): What each backup can lose, and how to rehearse a restore.
:::
