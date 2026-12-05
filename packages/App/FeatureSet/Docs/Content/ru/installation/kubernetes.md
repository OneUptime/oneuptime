# Kubernetes и Helm

Запускайте OneUptime в собственном кластере Kubernetes с помощью Helm-чарта. Ваш сервер OneUptime сам отдаёт эту страницу, поэтому она открывается без выхода в интернет и описывает чарт той версии, которую вы запускаете. Все значения, которые принимает чарт, описаны в документации самого чарта на [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Установите чарт](#установите-чарт): Один файл значений и две команды.
- [Сделайте резервную копию данных](#сделайте-резервную-копию-данных): PostgreSQL и ClickHouse, в хранилище за пределами кластера.
- [Сохраните ключи](#сохраните-ключи): То, без чего резервные копии не прочитать.
- [Следите за OneUptime снаружи](#следите-за-oneuptime-снаружи): Узнайте из другого места, что он остановился.
:::

## Установите чарт

Создайте `values.yaml` с доменным именем или IP-адресом, по которому будут открывать OneUptime, без `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
```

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

По этому расписанию резервная копия PostgreSQL делается каждый день в 03:00. CloudNativePG не удаляет старые снимки томов, поэтому удаляйте ненужные сами.

### Сообщайте OneUptime о резервных копиях

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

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

With any other tool, end the script that runs your backups with the command, so that a failed backup says so too:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js "$outcome"
```

If your backups cannot run the command, click **This server is backed up** on the Backups item instead, and OneUptime takes your word for it.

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

## Дальнейшие шаги

:::cards
- [Руководство по самостоятельному хостингу](/docs/installation/self-hosting-guide): От пустого кластера до сервера, который вызывает вас.
- [Обновление](/docs/installation/upgrading): Делайте резервную копию перед каждым обновлением.
- [Резервные копии](/docs/installation/backups): Плановые резервные копии Enterprise Edition.
:::
