# Kubernetes и Helm

Запускайте OneUptime в собственном кластере Kubernetes с помощью Helm-чарта. Ваш сервер OneUptime сам отдаёт эту страницу, поэтому она открывается без выхода в интернет и описывает чарт той версии, которую вы запускаете. Все значения, которые принимает чарт, описаны в документации самого чарта на [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Установите чарт](#установите-чарт): Один файл значений и две команды.
- [Сделайте резервную копию данных](#сделайте-резервную-копию-данных): PostgreSQL и ClickHouse, в хранилище за пределами кластера.
- [Сохраните ключи](#сохраните-ключи): То, без чего резервные копии не прочитать.
- [Следите за OneUptime снаружи](#следите-за-oneuptime-снаружи): Узнайте из другого места, что он остановился.
- [Устранение неполадок](#устранение-неполадок): diagnose.sh, журналы подов, «Состояние OneUptime» и что проверять в первую очередь.
:::

## Установите чарт

Создайте `values.yaml` с доменным именем или IP-адресом, по которому будут открывать OneUptime, без `http://`, и размером, с которым его запускать:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` задаёт размер каждого пода и тома. `small` запускает по одному поду каждого сервиса — для одной команды или для ознакомления. `medium` запускает по два с автомасштабированием — для продакшена. С `scale: auto` чарт выбирает между ними по узлам вашего кластера. [Подбор размеров и планирование ёмкости](/docs/installation/sizing) говорит, сколько телеметрии хранит каждый из них. Без `scale` каждый сервис запускается одним подом с небольшим объёмом CPU и памяти, а заметки к установке говорят, чего при этом не будет.

Затем установите чарт:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Сработало, если** `kubectl get pods` показывает каждый под в состоянии `Running`, а адрес открывает OneUptime. [Руководство по самостоятельному хостингу](/docs/installation/self-hosting-guide) продолжает с этого места: HTTPS, учётная запись администратора, а также почта, SMS и звонки.

Чтобы проверить его изнутри кластера, выполните `helm test my-oneuptime --logs`. Тест спрашивает OneUptime, что с ним не так, например база данных, до которой он не может достучаться, или миграция, которая не прошла, и выводит каждую проблему с её решением. Шаги настройки, которые новый сервер ещё не прошёл, например почта и HTTPS, перечисляются и не делают тест проваленным.

### Создайте учётную запись администратора

Первая учётная запись на новом сервере становится его главным администратором, и создать её может только ссылка для регистрации с токеном настройки сервера. Чарт хранит токен в Secret `my-oneuptime-secrets`, а `helm install` выводит команду, которая выводит ссылку:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Чтобы OneUptime создал учётную запись при запуске, без браузера, положите её пароль в Secret и укажите этот Secret в `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Когда на сервере есть учётная запись, ни то ни другое больше не используется, и этот Secret можно удалить. Чтобы регистрация была выключена с первого запуска и учётную запись могли создать только люди, приглашённые в проект, задайте также `disableSignup: true`. OneUptime читает это значение один раз, пока сервер новый: дальше решает **Разрешить регистрацию** в разделе **Настройки > Аутентификация** в Admin Dashboard.

### Проверьте установку

Если что-то не работает, запустите `diagnose.sh` на компьютере, где `kubectl` достаёт до кластера. Он проверяет установку Helm так же, как doctor проверяет Docker Compose: каждый под и почему он не запускается, зависшее обновление, PostgreSQL, ClickHouse и Valkey, что OneUptime считает неисправным в себе, адрес, который открывают пользователи, и его сертификат, а также ingress. Он только читает и в конце перечисляет найденное, начиная с самого серьёзного, — каждое со своим исправлением. Каждый OneUptime отдаёт скрипт своего выпуска:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Он сам находит релиз и его пространство имён; если не может, укажите их через `--namespace` и `--release`. Пока OneUptime не отвечает, скачайте скрипт последнего выпуска с `https://oneuptime.com/install/diagnose`: он проверяет и более ранние выпуски. Он завершается с кодом `1`, когда что-то нужно исправить, и с кодом `2`, когда не смог выполнить проверку.

### Check it without bash

On a computer without bash, Windows included, the [OneUptime CLI](/docs/cli/index) checks the release with `kubectl` alone:

```bash
oneuptime doctor --kubernetes
```

It finds the release and its namespace as `diagnose.sh` does, and takes `--namespace`, `--release`, `--context`, `--logs` and `--json` as it does. It checks what goes wrong first, with the ids `diagnose.sh` gives its findings and the same exit codes: each pod and why one does not start, the nodes, the migrate Job of an upgrade, the volumes, autoscaling, what the chart found in your values, what OneUptime says is wrong with itself, and the address people open, from your computer. `diagnose.sh` also checks the databases from inside their pods, resource use and the ingress, and writes the support bundle.

## Сделайте резервную копию данных

OneUptime хранит данные на постоянных томах кластера: в PostgreSQL — ваши проекты, мониторы, инциденты, страницы статуса и пользователи, в ClickHouse — ваши логи, трейсы и метрики. Делайте резервные копии обеих баз в хранилище за пределами кластера одним из этих способов:

- **Плановые резервные копии Enterprise Edition.** Настройте их в Admin Dashboard в разделе **Настройки > Резервные копии**. См. [Резервные копии](/docs/installation/backups).
- **Резервные копии постоянных томов у вашего облачного провайдера**, например плановые снимки дисков PostgreSQL и ClickHouse.
- **Резервные копии CloudNativePG на основе снимков томов**, если PostgreSQL работает под оператором CloudNativePG. Включите их в `values.yaml`, затем примените изменение:

```yaml title="values.yaml"
postgresOperator:
  cnpg:
    enabled: true
    backup:
      enabled: true
      schedule: "0 0 3 * * *"
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

По этому расписанию резервная копия PostgreSQL делается каждый день в 03:00. CloudNativePG не удаляет старые снимки томов, поэтому удаляйте ненужные сами. [Аварийное восстановление](/docs/installation/disaster-recovery) говорит, сколько данных может потерять каждый способ и как отрепетировать восстановление.

### Сообщайте OneUptime о резервных копиях

OneUptime не видит ваши снимки, если они не сообщают ему о себе. Пусть ваш инструмент резервного копирования выполняет эту команду каждый раз, когда резервное копирование завершается, с `failed` вместо `succeeded` для неудачного:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

Команда выполняется в поде приложения OneUptime, где хранится ключ кластера, и сообщает OneUptime, что резервное копирование только что завершилось. Выполняйте её там, где `kubectl` достаёт до вашего кластера.

Команда может также сообщить размер резервной копии через `--size-bytes` и время её завершения через `--finished-at`, например `--finished-at 2026-12-04T03:00:00Z`. Без `--finished-at` OneUptime берёт время выполнения команды.

Тогда пункт «Резервные копии» на странице **Настройка сервера** в Admin Dashboard показывает, когда завершилась последняя резервная копия. Он сообщает, если последняя не удалась, и показывает ваши резервные копии устаревшими, если за 7 дней не завершилась ни одна.

Если резервные копии CloudNativePG включены, чарт сам сообщает о них OneUptime: каждый час небольшой CronJob сообщает, как прошла самая новая. Чтобы это выключить, задайте `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`.

С Velero добавьте в свой Schedule хук, который выполняется после резервного копирования. Velero запускает его в поде app OneUptime, у которого есть ключ кластера, после того как сделает резервную копию этого пода. Хук сообщает OneUptime, что резервное копирование прошло, но не то, что сработала каждая его часть:

```yaml title="velero-schedule.yaml"
apiVersion: velero.io/v1
kind: Schedule
metadata:
  name: oneuptime
  namespace: velero
spec:
  schedule: "0 3 * * *"
  template:
    includedNamespaces:
      - default # OneUptime's namespace
    hooks:
      resources:
        - name: tell-oneuptime
          labelSelector:
            matchLabels:
              app: my-oneuptime-app
          post:
            - exec:
                container: my-oneuptime-app
                command:
                  - node
                  - /usr/src/app/scripts/backup-check-in.js
                  - succeeded
                onError: Continue
```

С любым другим инструментом заканчивайте скрипт, который запускает резервное копирование, этой командой, чтобы неудачное резервное копирование тоже сообщало о себе:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js "$outcome"
```

Если ваше резервное копирование не может выполнить команду, нажмите **Для этого сервера есть резервные копии** в пункте «Резервные копии», и OneUptime поверит вам на слово.

## Сохраните ключи

То, что шифрует OneUptime, можно прочитать только с тем `encryptionSecret`, которым оно было зашифровано. Задайте `oneuptimeSecret` и `encryptionSecret` сами в `values.yaml`, чтобы ни одно обновление их не заменило, и храните копию вместе с резервными копиями, за пределами кластера:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Следите за OneUptime снаружи

OneUptime сообщает своим главным администраторам, когда отказывают его почта, его зонды или его базы данных, но сообщает изнутри. Когда останавливаются кластер, PostgreSQL, Valkey или поды worker, ничто внутри не может никому об этом сказать. Поэтому следите за ним и из другого места: из OneUptime Cloud, из второго OneUptime или из любого сервиса мониторинга доступности.

Отправляйте heartbeat: запрос, который OneUptime отправляет каждую минуту, пока он здоров, то есть пока PostgreSQL, ClickHouse и Valkey отвечают и какой-нибудь сервер берёт его фоновые задачи. В OneUptime Cloud или другом OneUptime [создайте монитор входящих запросов](/docs/monitor/incoming-request-monitor#создание-монитора-входящих-запросов), который переходит в офлайн, когда запросы не приходят, как в разделе [Оповещение, когда пинги прекращаются](/docs/monitor/incoming-request-monitor#пометить-как-офлайн-если-heartbeat-не-приходил-10-минут-выключатель-мертвеца). Укажите его URL для heartbeat в `values.yaml`, затем примените изменение:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Каждый запрос — это POST с версией OneUptime, и ничего больше. Вверху страницы **Состояние OneUptime** в Admin Dashboard видно, когда был отправлен последний и что ответил URL.

Также направьте HTTP-монитор на `https://<host>/status/health`. Он отвечает `200`, пока на странице **Состояние OneUptime** нечего исправлять, и `503`, пока есть что, или пока OneUptime не может этого сказать. Он не требует входа, поэтому сообщает не больше чем `ok`, `degraded` или `unknown`. `/status/database`, `/status/global-cache` и `/status/analytics-database` отвечают `200`, пока отвечают PostgreSQL, Valkey и ClickHouse.

## Устранение неполадок

Начните с [`diagnose.sh`](#проверьте-установку) на компьютере, где `kubectl` достаёт до кластера. Он проверяет поды, базы данных, тома, ingress и адрес, который открывают пользователи, затем выводит, что OneUptime считает неисправным в себе, — каждое с исправлением и ссылкой на руководство:

```bash
bash diagnose.sh
```

Admin Dashboard показывает те же находки вверху страницы **Состояние OneUptime**, а страница [Состояние OneUptime](/docs/self-hosted/oneuptime-health) объясняет каждую из них с командами, которые её подтверждают и исправляют. `helm test my-oneuptime --logs` запрашивает их у OneUptime изнутри кластера, ничего не скачивая.

Чтобы увидеть ещё и ошибки, которые каждый под OneUptime записал за последний час, — каждую строку с её подом и временем, — добавьте `--logs`. `--since` заглядывает дальше в прошлое, а `--component` читает поды одного компонента, например nginx:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

Он читает каждую реплику и каждый контейнер, включая init-контейнеры, а для перезапущенного контейнера — запуск перед перезапуском, журнал которого говорит, почему он остановился. Для каждого компонента показываются его последние 10 ошибок и их общее число. Без скрипта те же журналы читает `kubectl`, так как у каждого пода OneUptime есть метка `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

С меткой `kubectl logs` читает только последние 10 строк каждого журнала, если `--tail=-1` не говорит иного, и останавливается на первом ещё запускающемся поде, если `--ignore-errors` не говорит иного.

### О чём предупреждает чарт

`helm install` и `helm upgrade` заканчиваются предупреждениями чарта о ваших значениях: входящая почта, которая отклоняется, настройки, которые больше не доходят до кэша, второй путь в обход вашего ingress-контроллера, автомасштабирование, которое не может работать, и другое. В журнале CI они уходят за пределы экрана, а Argo CD и Flux их вообще не показывают. Чарт также записывает их в ConfigMap `<release>-chart-findings`, который монтируют поды приложения: **Состояние OneUptime** показывает каждое предупреждение с его исправлением, а `diagnose.sh` выводит их раньше всего остального.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

Измените значение, которое называет каждое предупреждение, в своих значениях Helm и выполните `helm upgrade` или синхронизируйте приложение в Argo CD: предупреждение исчезает, как только чарт рендерится без него. Когда **Состояние OneUptime** сообщает, что не смогло их прочитать, снова выполните `helm upgrade` или синхронизацию, чтобы чарт заново записал ConfigMap.

### Поды не готовы

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** ни на одном узле нет CPU или памяти, которые запрашивает под, или его заявка на том не привязана. `kubectl describe pod` говорит, что именно.
- **Running, но не готов:** при запуске каждый под приложения, воркеров, обработчика записи телеметрии и приёма ждёт, пока ответят PostgreSQL, Valkey и ClickHouse, поэтому Kubernetes его не перезапускает. Его журнал говорит, кого он ждёт и почему, например пароль, который отклоняет база данных. Исправьте то, что называет строка, в своих значениях Helm, затем выполните `helm upgrade`. После обновления новые поды также ждут миграций выпуска: см. [Задание migrate не выполнилось](#задание-migrate-не-выполнилось).
- **CrashLoopBackOff:** журнал запуска перед последним перезапуском говорит, почему он остановился, а `diagnose.sh` называет контейнер, чем закончился его последний запуск и первую строку ошибки в журнале этого запуска. `OOMKilled` в `kubectl describe pod` означает, что ему нужно больше памяти: увеличьте `resources.limits.memory` в его разделе значений Helm, затем выполните `helm upgrade`.
- **ImagePullBackOff:** кластер не может скачать образ. Проверьте, что его узлы достают до реестра.

Чего ждут поды приложения, видно в их журнале:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### Задание migrate не выполнилось

Со значением чарта по умолчанию `migrate.hook: false` команда `helm upgrade` возвращается сразу: задание migrate применяет миграции базы данных нового выпуска в фоне, а новые поды ждут их, не готовые, пока старые поды продолжают обслуживать запросы. С `migrate.hook: true` `helm upgrade` ждёт задание и завершается ошибкой, когда оно не выполняется. `diagnose.sh` сообщает, когда задание завершилось ошибкой, вместе с концом его журнала, или выполняется дольше 15 минут. Прочитайте его журнал:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

Исправьте то, что называет журнал, затем снова запустите миграции, как показано в разделе [Запустите миграции снова](/docs/installation/upgrading#запустите-миграции-снова).

### Адрес не открывается или его сертификату нет доверия

`diagnose.sh` обращается к адресу, который открывают пользователи, изнутри кластера и с вашего компьютера и сообщает, что нашёл. Затем посмотрите, что стоит перед OneUptime:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

С собственным ingress-контроллером (`ingress.enabled`) проверьте, что у Ingress есть адрес и что его хост — ваш `host`. С cert-manager `kubectl describe certificate` говорит, почему сертификат не был выпущен или продлён. Раздел [Включите HTTPS](/docs/installation/self-hosting-guide#включите-https) описывает каждый способ.

### Том заполнен

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Увеличьте размер тома в своих значениях Helm — `postgresql.primary.persistence.size` или `clickhouse.persistence.size`, — затем выполните `helm upgrade`: чарт увеличивает заявку на месте, когда это позволяет её класс хранилища. Автоматическая очистка на странице **ClickHouse** раздела «Состояние OneUptime» не даёт диску ClickHouse заполниться.

### Фоновые задания не выполняются

Фоновые задания выполняют поды `app`, если только `worker.enabled` не переносит их в поды `my-oneuptime-worker`. Пока ни один под не берёт задания очереди, вызовы и уведомления ждут:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

Раздел [Когда очереди не обрабатывает ни один сервер](/docs/self-hosted/architecture#когда-очереди-не-обрабатывает-ни-один-сервер) говорит, как снова запустить их обработку.

### Обновления в реальном времени не доходят до браузера

Страницы обновляются сами через WebSocket к `/realtime/socket` или через long polling там, где WebSocket не открывается. Шлюз чарта пропускает и то, и другое и держит запросы long polling каждой страницы на одном поде приложения. За собственным ingress-контроллером проверьте, что:

- Ingress указывает на шлюз, как это и есть, если вы не задали `ingress.serviceName`;
- контроллер передаёт заголовки `Upgrade` и `Connection`: ingress-nginx и Traefik делают это по умолчанию;
- контроллер держит подключение открытым дольше минуты. С `ingress.className: nginx` чарт задаёт тайм-ауты в 300 секунд. Для другого контроллера задайте его тайм-ауты чтения и отправки больше 60 секунд в `ingress.annotations`, затем выполните `helm upgrade`.

Вверху страницы **Состояние OneUptime** проверяются обновления в реальном времени из вашего браузера и сообщается, что их остановило.

## Дальнейшие шаги

:::cards
- [Руководство по самостоятельному хостингу](/docs/installation/self-hosting-guide): От пустого кластера до сервера, который вызывает вас.
- [Обновление](/docs/installation/upgrading): Делайте резервную копию перед каждым обновлением.
- [Резервные копии](/docs/installation/backups): Плановые резервные копии Enterprise Edition.
- [Перенос OneUptime](/docs/installation/move): Из Docker Compose или другого кластера, с вашими данными и ключами.
:::
