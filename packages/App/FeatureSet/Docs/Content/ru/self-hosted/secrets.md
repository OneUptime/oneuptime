# Секреты

Самостоятельно размещённый OneUptime шифрует сохранённые учётные данные одним ключом — `ENCRYPTION_SECRET`. Храните его копию вместе с резервными копиями: в резервной копии, восстановленной без него, все учётные данные читаются как пустые. На этой странице перечислены все секреты установки: что каждый из них защищает, что ломает его смена и как его сменить.

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): Что он защищает и где задаётся.
- [Как OneUptime его проверяет](#как-oneuptime-его-проверяет): Известный текст в базе данных, который читается при каждом запуске.
- [Когда он не совпадает](#когда-encryption_secret-не-совпадает-с-базой-данных): Верните ему значение, с которым были записаны данные.
- [Ротация ENCRYPTION_SECRET](#ротация-encryption_secret): Одна команда в Docker Compose, Job в Kubernetes.
- [Другие секреты](#другие-секреты): Ключ кластера, ключи зондов и Runner-ов, пароли хранилищ данных, ключи VAPID и Let's Encrypt.
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` шифрует все учётные данные, которые хранит OneUptime: настройки SMTP, Twilio и почтового провайдера сервера, секреты клиентов единого входа, секреты мониторов, переменные рабочих процессов, токены интеграций и закрытые ключи сертификатов, которые OneUptime получает от Let's Encrypt. Это также ключ каждого хеша пароля и хеша, по которому ищется каждый ключ API, зонда, Runner-а, агента и приёма.

| Установка | Где задаётся |
| --- | --- |
| Docker Compose | `ENCRYPTION_SECRET` в `config.env`. При новой установке `npm start` задаёт ему случайное значение. |
| Kubernetes | `encryptionSecret` в ваших значениях Helm, ключ `encryption-secret` в Secret `<release>-secrets`, который создаёт чарт, или `externalSecrets.encryptionSecret` для вашего собственного Secret. |

Никогда не меняйте его, просто отредактировав значение, на установке, которая хранит учётные данные: тогда все они будут читаться как пустые. Вместо этого [выполните ротацию](#ротация-encryption_secret).

## Как OneUptime его проверяет

База данных хранит известный текст, зашифрованный с `ENCRYPTION_SECRET` при первом запуске OneUptime. Каждый запуск читает его, выполняя одну расшифровку:

- **Расшифровывается**: сообщать нечего.
- **Не расшифровывается**: OneUptime не запускается, поэтому ничего не записывается с неправильным ключом. Его журнал сообщает причину одной строкой при любом `LOG_LEVEL`, кроме `OFF`, как и `npm run doctor` и `diagnose.sh`.

У установки, которая работала на выпуске, вышедшем до этой проверки, известного текста ещё нет. Вместо этого её первый запуск читает выборку хранимых учётных данных и записывает известный текст, только если все они расшифровываются с `ENCRYPTION_SECRET`. Если нет, страница **Состояние OneUptime** в Admin Dashboard и журнал сообщают, что `ENCRYPTION_SECRET` — не тот ключ, а OneUptime всё равно запускается.

`npm run restore` так же проверяет резервную копию, прежде чем что-либо менять, а восстановление в Enterprise Edition просит отметить флажок, прежде чем восстановить резервную копию, созданную с другим `ENCRYPTION_SECRET`.

## Когда ENCRYPTION_SECRET не совпадает с базой данных

OneUptime сообщает:

> ENCRYPTION_SECRET — не тот ключ, которым зашифрована эта база данных: сохранённые учётные данные читаются как пустые, вход по паролю не удаётся, а ключи API, ключи зондов и ключи приёма не совпадают.

Так бывает, когда `ENCRYPTION_SECRET` изменился после записи данных: переезд на новый сервер с новым `config.env`, резервная копия, восстановленная на другой установке, переустановка через Helm, создавшая новый Secret `<release>-secrets`, или опечатка.

:::steps
### Найдите значение, с которым были записаны данные

Поищите его в резервной копии `config.env`, в своём хранилище секретов или в Secret релиза, который записал данные:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

В [автономном быстром старте](/docs/installation/docker-compose#автономный-быстрый-старт-без-клонирования-и-без-nodejs) ищите его в резервной копии его `.env`, если тот задавал `ENCRYPTION_SECRET`, или в `oneuptime-secrets.tar` — [его резервной копии](/docs/installation/docker-compose#резервное-копирование-быстрого-старта) тома `server-secrets`, где быстрый старт хранит ключ. Эта команда выводит ключ из резервной копии:

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### Верните это значение в ENCRYPTION_SECRET

В Docker Compose укажите его в `config.env` и выполните `npm start`. В Kubernetes задайте его в `encryptionSecret` (или в Secret, который вы передаёте чарту) и выполните `helm upgrade`. Если `ENCRYPTION_SECRET_FILE` указывает на файл, OneUptime берёт ключ из этого файла и читает его только при запуске: запишите значение в этот файл или в хранилище секретов, из которого он берётся, а затем перезапустите OneUptime (`npm start` или `kubectl rollout restart deployment -n <namespace>`).

В автономном быстром старте укажите его в `ENCRYPTION_SECRET` в файле `.env` рядом с `compose.quickstart.yml` и выполните `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress`: его `init-secrets` записывает значение в том `server-secrets` до запуска OneUptime.
:::

Без этого значения сохранённые учётные данные прочитать не удастся. Чтобы всё равно запустить OneUptime с тем ключом, который у него есть, задайте `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`: в `config.env` в Docker Compose или в `extraEnv` чарта в Kubernetes:

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

В автономном быстром старте задайте `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` в файле `.env` рядом с `compose.quickstart.yml`, затем выполните `docker compose -f compose.quickstart.yml up -d`.

Тогда OneUptime запускается, при каждом запуске сообщает, что ключ не совпадает, и с этого момента шифрует то, что записывает, имеющимся ключом. Введите все сохранённые учётные данные заново и создайте новые ключи API, ключи зондов и ключи приёма. Уберите эту настройку, как только `ENCRYPTION_SECRET` станет правильным: смесь значений под двумя ключами восстановить труднее, чем значения под любым одним из них. Если ключ, которым были записаны данные, потерян навсегда, вместо этого завершите одним осознанным шагом: сделайте ключ, который есть у OneUptime, ключом базы данных. Этот шаг просит ввести `adopt`, записывает проверку ключа базы данных этим ключом, чтобы OneUptime снова проверял его при каждом запуске, и показывает сохранённые значения, которые им по-прежнему не расшифровываются, по таблицам, столбцам и строкам: это и есть учётные данные, которые нужно ввести заново. Затем уберите эту настройку, и находка **Секрет шифрования** в **Состояние OneUptime** исчезнет:

:::tabs
@tab Docker Compose
Из папки, в которую установлен OneUptime, сначала посмотрите, что он покажет, затем сделайте ключ ключом базы данных:

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

Затем уберите `ALLOW_ENCRYPTION_SECRET_MISMATCH` из `config.env` и выполните `npm start`.
@tab Kubernetes
Нажмите **Принять ENCRYPTION_SECRET** у этой находки. В большой базе данных её список может остановиться через 20 секунд: пробный запуск в поде приложения показывает все значения и ничего не меняет:

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

Затем уберите `ALLOW_ENCRYPTION_SECRET_MISMATCH` из `extraEnv` и выполните `helm upgrade`.
:::

В автономном быстром старте нажмите **Принять ENCRYPTION_SECRET** у этой находки, затем уберите `ALLOW_ENCRYPTION_SECRET_MISMATCH` из файла `.env` рядом с `compose.quickstart.yml` и выполните `docker compose -f compose.quickstart.yml up -d`.

## Ротация ENCRYPTION_SECRET

Выполняйте ротацию `ENCRYPTION_SECRET`, если он всё ещё равен заглушке, которую поставляет `config.example.env`, или если он мог утечь. При ротации OneUptime работает с новым ключом в `ENCRYPTION_SECRET` и старым в `ENCRYPTION_SECRET_PREVIOUS`, а затем заново шифрует новым ключом каждое сохранённое значение:

- Пока задан `ENCRYPTION_SECRET_PREVIOUS`, OneUptime читает то, что зашифровано любым из ключей, а записывает только с новым, поэтому он продолжает работать всё это время, а под, перезапущенный в это время, читает всё.
- Все сохранённые учётные данные расшифровываются ключом, которым они были записаны, и шифруются заново, таблица за таблицей, небольшими пакетами. Хеши для поиска ключей зондов, Runner-ов, агентов, приёма, мониторов и рабочих процессов создаются заново из самих ключей, поэтому эти ключи продолжают работать.
- Пароли, ключи API, главный API-ключ, токены SCIM bearer и секреты фидов списка блокировки хранятся только в виде хеша, вычисленного с ключом, а не в виде текста, поэтому зашифровать их заново нельзя. Пока задан `ENCRYPTION_SECRET_PREVIOUS`, каждый из них продолжает работать и при первом использовании хешируется заново с новым ключом.
- Все пользователи выходят из системы, потому что токены входа подписаны с `ENCRYPTION_SECRET`, и все резервные коды двухфакторной аутентификации перестают работать: пользователи входят заново и создают новые резервные коды. Уже отправленные ссылки для сброса пароля и подтверждения тоже перестают работать.
- Исключения, обнаружения безопасности и эпизоды, которые открывают приватные инциденты и оповещения, группируются по отпечаткам, созданным с `ENCRYPTION_SECRET`: те, что приходят после ротации, начинают новые группы, а не присоединяются к прежним. Поиск воспроизведений сеансов конечного пользователя находит сеансы, записанные до ротации, только пока задан `ENCRYPTION_SECRET_PREVIOUS`. Запрос на стирание по пользователю стирает сеансы человека и до, и после ротации, какой бы из его ключей в нём ни был указан.
- Резервные копии, сделанные до ротации, восстанавливаются только со старым ключом. Храните его вместе с ними.

Пробный запуск ничего не меняет: он считает строки с зашифрованными значениями, проверяет, что их выборка расшифровывается старым ключом, и перечисляет ключи API и токены SCIM, которые ещё не хешированы заново, а также сколько пользователей с тех пор не входили. Ротацию, которая остановилась на полпути по любой причине, запускают снова тем же способом, и она продолжается: то, что она уже зашифровала заново, читается с новым ключом и остаётся как есть.

:::tabs
@tab Docker Compose
:::steps
### Посмотрите, что сделает ротация

Из папки, в которую установлен OneUptime:

```bash
npm run rotate-encryption-secret
```

Команда останавливается, ничего не меняя, если `ENCRYPTION_SECRET` — не тот ключ, которым зашифрована база данных.

### Выполните ротацию одной командой

```bash
npm run rotate-encryption-secret -- --apply
```

Перед началом команда просит подтверждения. Затем она копирует `config.env` рядом с ним, задаёт `ENCRYPTION_SECRET` новое случайное значение, а `ENCRYPTION_SECRET_PREVIOUS` — старое, перезапускает OneUptime с обоими и заново шифрует новым ключом каждое сохранённое значение.

When `ENCRYPTION_SECRET` is read from a file (`ENCRYPTION_SECRET_FILE`), `npm run rotate-encryption-secret -- --apply` changes nothing and prints the steps to rotate it without putting either key in `config.env`: copy the current key into a second secret file, mount it for the app, set `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` to its path, put a new key (`openssl rand -hex 32`) in the file `ENCRYPTION_SECRET_FILE` names, then run `npm run rotate-encryption-secret -- --apply` again. When the rotation has no API keys or SCIM tokens left to hash again, remove `ENCRYPTION_SECRET_PREVIOUS_FILE` from `config.env`, remove the old key file, and run `npm start`.

### Уберите старый ключ из config.env

Время от времени снова запускайте `npm run rotate-encryption-secret`. Когда команда больше не покажет ни одного ключа API или токена SCIM, которые нужно хешировать заново, или вы создадите новые вместо тех, что она показывает, уберите `ENCRYPTION_SECRET_PREVIOUS` из `config.env` и выполните `npm start`. Пользователь, который к тому времени не входил, войдёт после сброса пароля. Пока ротация не завершена, OneUptime не запускается без старого ключа: верните его и запустите ротацию снова.
:::
@tab Kubernetes
:::steps
### Сохраните старый ключ в Secret

Скопируйте значение, с которым работает релиз, в отдельный Secret. С собственным Secret чарта:

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

With the key in a file that `ENCRYPTION_SECRET_FILE` names (for example, mounted from a Secrets Store CSI volume), you do not need to copy the old key into a Kubernetes Secret: store the old key in a second file in the same secret store (such as `/mnt/secrets/encryption-secret-previous`) and point `encryptionSecretRotation.previousSecret.file` at it in the next step.

### Запустите поды с обоими ключами

Задайте новый ключ (`encryptionSecret` или Secret, который указан в `externalSecrets.encryptionSecret`), укажите старый и выполните обновление:

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

Дождитесь, пока все поды заработают на новом релизе: под, который всё ещё работает только со старым ключом, записывает значения, которые ротации придётся найти снова.

With the key in a file, which wins over `encryptionSecret`, leave `encryptionSecret` as it is: point `encryptionSecretRotation.previousSecret.file` at the mounted file holding the old key (which sets `ENCRYPTION_SECRET_PREVIOUS_FILE`, keeping the old key out of Kubernetes Secrets), upgrade, and wait for every pod to run the new release. Then put the new key in the file's secret store, and restart the pods, which read the file only as they start: `kubectl rollout restart deployment -n <namespace>`. The rotation Job mounts the same chart-wide volumes and reads both files:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### Запустите Job ротации

Выполните обновление ещё раз с `encryptionSecretRotation.runJob: true`. Job `<release>-rotate-encryption-secret-<revision>` заново шифрует новым ключом каждое сохранённое значение. Его журнал сообщает, что он сделал, и перечисляет ключи API и токены SCIM, которые ещё не хешированы заново:

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

Если он завершится ошибкой, выполните обновление снова, чтобы запустить его ещё раз: он продолжит с того места, где остановился.

### Уберите старый ключ из релиза

Когда журнал Job или его более поздний запуск больше не покажет ни одного ключа API или токена SCIM, которые нужно хешировать заново, верните `runJob` в `false`, очистите `encryptionSecretRotation.previousSecret` и выполните обновление. Пока ротация не завершена, поды не запускаются без старого ключа.
:::
:::

## Другие секреты

Ни один из них не шифрует то, что хранит OneUptime, поэтому каждый можно сменить, просто изменив настройку, — ценой, указанной ниже.

Пока `ONEUPTIME_SECRET` или `REGISTER_PROBE_KEY` не задан или всё ещё равен значению, которое поставляет репозиторий OneUptime, или такое значение всё ещё у пароля хранилища данных, страница **Состояние OneUptime** в Admin Dashboard сообщает об этом, называя настройку, но никогда не её значение.

### ONEUPTIME_SECRET

Ключ кластера, который собственные сервисы OneUptime предъявляют друг другу. В Docker Compose задайте новое значение в `config.env` и выполните `npm start` — это пересоздаст с ним каждый контейнер. В Kubernetes задайте `oneuptimeSecret` (или `externalSecrets.oneuptimeSecret`) и выполните обновление: пока все поды не заработают на новом релизе, вызовы между старым и новым подом отклоняются.

### REGISTER_PROBE_KEY

То, что зонд предъявляет, чтобы зарегистрироваться как глобальный зонд. Уже зарегистрированные зонды продолжают работать. Зонд, который вы запускаете вне установки, с этого момента регистрируется с новым значением: задайте его и там. В Docker Compose задайте его в `config.env` и выполните `npm start`; в Kubernetes задайте `registerProbeKey` (или `externalSecrets.registerProbeKey`) и выполните обновление.

### Ключи зондов и Runner-ов

Встроенные глобальные зонды и Runner предъявляют `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` и `GLOBAL_RUNNER_KEY` и при каждом запуске регистрируются с ними заново: задайте новое значение в `config.env` и выполните `npm start` — мониторинг не прервётся. У зонда или Runner-а, добавленного в проект, есть ключ, созданный OneUptime: кнопка **Сбросить ключ зонда** на странице зонда или кнопка **Сбросить ключ Runner-а** на странице Runner-а создаёт новый, который вы затем передаёте зонду или Runner-у. Ротация `ENCRYPTION_SECRET` сохраняет работоспособность всех этих ключей.

### Пароли хранилищ данных

`DATABASE_PASSWORD` — пароль PostgreSQL, и PostgreSQL принимает его только при создании своей базы данных: сначала смените пароль в PostgreSQL (`ALTER USER`), затем задайте то же значение в `config.env` и выполните `npm start`. ClickHouse и Valkey, которые запускает Docker Compose, принимают `CLICKHOUSE_PASSWORD` и `VALKEY_PASSWORD` при каждом запуске, поэтому достаточно нового значения в `config.env` и `npm start`, а ClickHouse сохраняет свои данные. Хранилищу данных, которое запускает не OneUptime, новый пароль задаётся сначала там, где им управляют, а затем в настройках OneUptime или ваших значениях Helm.

### Ключи VAPID

`VAPID_PUBLIC_KEY` и `VAPID_PRIVATE_KEY` (значения `vapid` чарта) подписывают push-уведомления браузера. Новая пара отключает каждый браузер, подписанный со старой: пользователи снова включают уведомления в браузере. Задайте оба ключа вместе, затем выполните `npm start` или обновление.

### Ключ учётной записи Let's Encrypt

`LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` чарта или `letsEncrypt.existingSecret`) — учётная запись, с которой OneUptime заказывает сертификаты для пользовательских доменов. Если оставить его пустым, OneUptime создаёт ключ сам и хранит его зашифрованным с `ENCRYPTION_SECRET`. Новый ключ — это новая учётная запись: уже выданные сертификаты продолжают работать, а продления заказываются с новой учётной записью.
