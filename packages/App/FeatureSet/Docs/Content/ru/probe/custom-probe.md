# Пользовательские зонды

Пользовательский зонд — это небольшой агент, который вы запускаете в своей сети. Он проверяет мониторы, в которые вы его добавили, например внутренние сайты, API и серверы за вашим межсетевым экраном, и отправляет результаты в OneUptime. Он открывает только исходящие соединения по HTTPS, поэтому ничему в вашей сети не нужно принимать соединения из интернета. Чтобы выбрать между зондом, агентом, коллектором и Runner, см. [Что выбрать?](/docs/introduction/which-one#зонд-агент-коллектор-или-runner).

:::cards
- [Как это работает](#как-это-работает): Что делает зонд и как OneUptime узнаёт, что он работает.
- [Установка зонда](#установка-зонда): Создайте его в OneUptime, запустите через Docker, Docker Compose или Kubernetes и добавьте в мониторы.
- [Переменные окружения](#переменные-окружения): Каждая настройка, которую читает зонд, со значением по умолчанию.
- [Диагностика отключённого зонда](#диагностика-отключённого-зонда): Найдите, где останавливаются запросы зонда к OneUptime.
:::

## Как это работает

```mermaid title="Что делает пользовательский зонд"
sequenceDiagram
    participant P as Пользовательский зонд
    participant O as OneUptime
    P->>O: Я работаю<br/>(каждую минуту)
    P->>O: Каким мониторам<br/>пора на проверку?
    O-->>P: Мониторы для проверки
    Note over P: Проверяет каждый<br/>в вашей сети
    P->>O: Отправить результаты
    Note over O: Обновляет статус,<br/>открывает инциденты<br/>или оповещения
```

- **Зонд подключается наружу.** Каждый запрос идёт от зонда к `ONEUPTIME_URL` по HTTPS. Ничто снаружи вашей сети не должно достучаться до зонда.
- **Он проверяет только свои мониторы.** Зонд запрашивает у OneUptime мониторы, в которые он добавлен, проверяет каждый, когда подходит его время, и отправляет результат обратно. По результатам OneUptime решает, меняется ли статус монитора.
- **OneUptime следит, что он работает.** Каждый запрос зонда считается признаком жизни, и зонд отправляет хотя бы один в минуту. Примерно через три минуты без запросов зонд показывает **Отключено**, и его владельцы получают уведомление. Если у зонда нет владельцев, уведомление получают Владельцы проекта. Чтобы получать оповещения, как при любом сбое, с одним инцидентом до возвращения зонда, добавьте [монитор состояния зондов](/docs/monitor/probe-status-monitor): его создаёт **Отслеживать этот зонд** на странице зонда.

## Перед началом

- **Тариф Growth в OneUptime Cloud.** Он нужен для создания зонда. У самостоятельно размещённой установки нет ограничений по тарифам.
- **Право создавать зонды.** Оно есть у Владельцев проекта, Администраторов проекта и Участников проекта, а также у всех, чья роль позволяет создавать зонды.
- **Машина в сети, которую вы хотите отслеживать.** На ней нужны Docker, Docker Compose или Kubernetes, маршрут до сервисов, которые будет проверять зонд, и исходящий HTTPS до `ONEUPTIME_URL`. Исходящий HTTPS в интернет необязателен: см. [Когда зонд теряет доступ в интернет](#когда-зонд-теряет-доступ-в-интернет).

## Установка зонда

:::steps
### Создайте зонд

Откройте **Мониторы → Настройки → Зонды** и нажмите **Создать: Зонд**. Задайте ему **Имя** и **Описание**: оба поля обязательны. В **Дополнительные поля** находятся **Логотип зонда**, **Добавлять к новым мониторам**, благодаря чему каждый новый монитор создаётся с уже выбранным этим зондом, и **Метки**.

В самостоятельно размещённом OneUptime главный администратор может вместо этого создать глобальный зонд, которым может пользоваться любой проект: в Admin Dashboard в разделе **Настройки > Глобальные зонды**. Там **Добавлять в новые мониторы** в **Дополнительные поля** включено с самого начала: новые мониторы создаются с уже выбранным зондом, кроме проектов, где на этой странице выключено **Добавлять глобальные зонды к новым мониторам**. Чтобы добавить зонд в уже существующие мониторы, выберите в его меню **Добавить в существующие мониторы**: прежде чем добавить зонд, это действие говорит, во сколько мониторов он попадёт. Зонд добавляется в каждый монитор, который проверяют зонды, но не в этих проектах и не в монитор, созданный для сетевого устройства: тот сохраняет зонд своего устройства. Монитор, из которого кто-то убрал этот зонд, получает его обратно.

### Скопируйте его ID и ключ

Зонду для подключения нужны его ID и ключ. Чтобы скопировать их, откройте меню зонда в таблице **Пользовательские зонды** и выберите **Показать ID и ключ**. Любой, кто видит таблицу, может скопировать ID зонда; его ключ показывается только Владельцам проекта и Администраторам проекта, которые видят **Показать ID и ключ** там, где остальные видят **Показать ID**.

Владельцы проекта и Администраторы проекта могут также нажать на зонд: карточка **Set up your Custom Probe** на его странице показывает команду Docker с уже подставленными ID и ключом.

### Запустите зонд

Запустите его на выбранной машине с ID и ключом зонда. Если вы размещаете OneUptime сами, укажите в `ONEUPTIME_URL` адрес своей установки вместо `https://oneuptime.com`.

Каждый OneUptime раздаёт скрипт установки своего релиза: команда ниже скачивает его с `https://oneuptime.com`, поэтому на самостоятельно размещённом OneUptime замените этот адрес на свой URL. Скрипт установки сначала сохраняется в файл `install.sh`, чтобы вы могли прочитать его перед запуском.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
    network_mode: host
    restart: unless-stopped
```

Затем запустите его командой `docker compose up -d`.
@tab Kubernetes
Сначала поместите ключ зонда в Secret, чтобы Deployment его не содержал:

```bash
kubectl create secret generic oneuptime-probe --from-literal=PROBE_KEY=<probe-key>
```

```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```

Затем примените его командой `kubectl apply -f oneuptime-probe.yaml`.
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

Сеть хоста (`--network host`, `network_mode: host`) позволяет зонду пользоваться собственной сетью хоста, включая IPv6. Прочитайте [Мониторинг адресов IPv6](#мониторинг-адресов-ipv6), прежде чем запускать его без сети хоста.

Каждый из этих способов запускает зонд заново после его сбоя и после перезапуска его хоста: Docker и Docker Compose — с политикой перезапуска `unless-stopped`, которую задаёт и скрипт установки, а Kubernetes — со своим Deployment. Зонд, запущенный более старой командой, без `--restart`, после перезагрузки остаётся остановленным: задайте ему политику командой `docker update --restart unless-stopped oneuptime-probe`.

Каждый из этих способов запускает зонд из образа того выпуска, на котором работает этот OneUptime, — `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, как это делают скрипт установки и команда на странице зонда, поэтому зонд выполняет любую проверку, которую ему поручает OneUptime. Эта документация называет выпуск того OneUptime, который её отдаёт: в самостоятельно размещённом OneUptime откройте её там или скопируйте команду со страницы зонда.

Без сети хоста, как в Deployment для Kubernetes выше или с Docker в bridge-сети, проверки зонда покидают машину с собственного адреса хоста, которого зонд не видит из своего контейнера. `PROBE_HOST_IP_ADDRESSES` сообщает ему этот адрес, чтобы [События безопасности](/docs/telemetry/security-events) узнавали опросы, обнаружение и проверки мониторов зонда как его собственную работу. Deployment для Kubernetes задаёт её из `status.hostIPs`, где оба адреса узла с двойным стеком; в Kubernetes старше 1.29 используйте `status.hostIP`. В bridge-сети Docker укажите адрес хоста сами, например `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

Deployment для Kubernetes также задаёт `enableServiceLinks: false`. Иначе Kubernetes передаёт зонду переменную для каждого Service в его пространстве имён, и Service с именем `redis`, `database` или `clickhouse` передаёт ему значение вроде `REDIS_PORT=tcp://10.96.12.7:6379` под именем настройки OneUptime: зонд его игнорирует и сообщает об этом в журнале. Kubernetes перезапускает зонд, когда `/status/live` перестаёт отвечать, и считает его готовым, как только `/status/ready` сообщает, что он подключился к OneUptime.

Так выполняются мониторы всех видов, кроме синтетических. Для них зонду нужен рядом `browser-runner`, который скрипт установки тоже запускает: см. [Запуск синтетических мониторов](#запуск-синтетических-мониторов).

### Убедитесь, что он подключился

Через минуту-другую **Статус** зонда в таблице **Пользовательские зонды** показывает **Подключено**. Если там по-прежнему **Отключено**, причина есть в журнале зонда: см. [Диагностика отключённого зонда](#диагностика-отключённого-зонда).

### Поручите зонду проверку монитора

Зонд проверяет только мониторы, в которые он добавлен. Новый монитор выбирает свои зонды на шаге **Зонды и интервал** в **Создать монитор**. Для существующего монитора откройте его и перейдите в **Конфигурация → Зонды и интервал**. На странице три карточки:

- **Интервал мониторинга**: как часто каждый из зондов монитора его проверяет. Выберите интервал, и он сразу сохранится. Для синтетических мониторов, мониторов Custom Code и SSL-сертификатов предлагаются интервалы от 5 минут; монитор, у которого уже более короткий интервал или расписание, заданное через API, сохраняет его и показывает в списке.
- **Зонды**: нажмите **Добавить зонд** и выберите свой пользовательский зонд. Чтобы зонд перестал проверять этот монитор, выключите его через **Редактировать** в меню строки или удалите строку.
- **Согласие зондов**: сколько зондов монитора должны увидеть один и тот же результат, прежде чем изменится его статус; число вводится в предложение «Менять статус этого монитора, когда согласны зонды: ...». Оставьте поле пустым, чтобы учитывались все. Участвуют только включённые и подключённые зонды, поэтому число больше их количества тоже означает все. Зонд, который 15 минут или дольше не может проверить этот монитор, например зонд без браузера у синтетического монитора, не участвует, пока снова не проверит монитор. Число сохраняется, когда вы покидаете поле или нажимаете **Enter**.

У мониторов, которые зонды не проверяют (ручной, входящий запрос, входящая почта, сервер, сетевое устройство и мониторы телеметрии), страницы Зонды и интервал нет.
:::

> [!TIP]
> Зонду, который должен проверять частные адреса, например `http://10.0.0.5/health`, нужно `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Зонды отклоняют частные адреса, пока вы их не разрешите: см. [Доступ к частной сети](/docs/self-hosted/private-network-access). Если вам не нужен пассивный сбор Syslog или потоков на портах хоста, задайте `PROBE_SYSLOG_RECEIVER_ENABLED=false` и `PROBE_NETFLOW_RECEIVER_ENABLED=false` (или используйте скрипт `/install/probe` вашего сервера, который отключает их по умолчанию).

## Запуск синтетических мониторов

Своих браузеров у зонда нет. [Синтетические мониторы](/docs/monitor/synthetic-monitor) выполняются во втором контейнере рядом с ним, `browser-runner` (`oneuptime/browser-runner`), в котором есть Chromium и Firefox. Без него зонд проверяет мониторы всех остальных видов, но синтетический монитор, который не проверяет никакой другой зонд, не проверяется совсем: об этом сказано на его странице, и его владельцам сообщают об этом один раз. Скрипт установки запускает `browser-runner` рядом с зондом. При других способах настройте зонд так:

:::tabs
@tab Docker
Запустите `browser-runner`:

```bash
docker run --name oneuptime-browser-runner --network host --restart unless-stopped \
  --user 65532:65532 \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner \
  -d oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
```

Затем удалите зонд командой `docker rm -f oneuptime-probe` и запустите его снова, добавив три строки:

```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner:ro \
  -e PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100 \
  -e PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100
      - PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner:ro
    network_mode: host
    restart: unless-stopped

  browser-runner:
    image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
    user: "65532:65532"
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner
    network_mode: host
    restart: unless-stopped

volumes:
  browser-runner-key:
```

Затем запустите оба командой `docker compose up -d`.
@tab Kubernetes
Добавьте `browser-runner` в под зонда в `oneuptime-probe.yaml`, а в собственный контейнер зонда добавьте эти строки:

```yaml title="oneuptime-probe.yaml"
spec:
  template:
    spec:
      containers:
        - name: oneuptime-probe
          env:
            - name: PROBE_BROWSER_RUNNER_URL
              value: "http://127.0.0.1:4100"
            - name: PROBE_BROWSER_RUNNER_KEY_FILE
              value: "/run/oneuptime-browser-runner/key"
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
              readOnly: true
        - name: browser-runner
          image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
          securityContext:
            runAsUser: 65532
            runAsGroup: 65532
          resources:
            requests:
              memory: 256Mi
            limits:
              memory: 2Gi
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
      volumes:
        - name: browser-runner-key
          emptyDir:
            medium: Memory
```

Затем примените его командой `kubectl apply -f oneuptime-probe.yaml`. С ограничением памяти 2Gi `browser-runner` выполняет по одной синтетической проверке за раз: что нужно для большего числа одновременных проверок, сказано в разделе [Синтетический мониторинг](/docs/monitor/synthetic-monitor#ограничения).
@tab install.sh
Скрипт установки запускает оба. Для зонда, установленного до OneUptime 18.8, снова запустите `install.sh` с теми же ID и ключом: он добавит `browser-runner` и сохранит настройки в `.env` зонда.
:::

`browser-runner` слушает только `127.0.0.1` и принимает проверку только с ключом, который он записывает в общую папку при каждом запуске, поэтому им пользуется только зонд. Он работает от имени пользователя зонда, `65532`, чтобы зонд мог прочитать ключ.

Если порт 4100 занят другой программой, например на сервере, где работает сам OneUptime, задайте в `PORT` у `browser-runner` свободный порт и тот же порт в `PROBE_BROWSER_RUNNER_URL`. Скрипт установки принимает `PROBE_BROWSER_RUNNER_PORT`. Если зонд работает [через прокси](#подключение-через-прокси), дайте `browser-runner` те же `HTTP_PROXY_URL`, `HTTPS_PROXY_URL` и `NO_PROXY`: его браузеры тоже ходят через прокси.

:::details Второй глобальный зонд в Docker Compose
Docker Compose запускает один `browser-runner`, для `probe-1`. Если вы запускаете и `probe-2` из `docker-compose.base.yml`, задайте для него собственный в `docker-compose.override.yml`, а затем выполните `npm start`:

```yaml title="docker-compose.override.yml"
services:
  probe-2:
    image: oneuptime/probe:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: probe-2
    environment:
      PROBE_BROWSER_RUNNER_URL: http://127.0.0.1:4101
      PROBE_BROWSER_RUNNER_KEY_FILE: /run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

  browser-runner-2:
    image: oneuptime/browser-runner:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: browser-runner
    environment:
      PORT: 4101
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

volumes:
  browser-runner-2-key:
```
:::

## Что нужно зонду для пинга

Образ зонда работает от имени пользователя `65532`, а не root. Docker, а также Kubernetes с большинством сред выполнения контейнеров, даёт контейнеру возможность `NET_RAW`, и образ передаёт её `ping`, обнаружению сети и захвату пакетов. Зонду, запущенному одной из команд выше, больше ничего не нужно.

Зонд, который не может пинговать, сообщает об этом на своей странице в разделе **Самопроверки** вместе с причиной. Ему нужно одно из следующего:

- **Возможность `NET_RAW`.** Добавьте её с помощью `--cap-add NET_RAW` в Docker, `cap_add` в Docker Compose или `securityContext.capabilities.add` в Kubernetes. С выпуском Docker до 26 уберите `no-new-privileges`: этот параметр не даёт возможность никому, кроме root.
- **Диапазон `net.ipv4.ping_group_range`, в который входит его пользователь.** При сети хоста действует значение хоста: `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"`. В Kubernetes задайте его в `securityContext.sysctls` пода зонда. Этого достаточно для мониторов Ping и IP и для обнаружения, но не для захвата пакетов.

Приёмнику на порту ниже 1024, например UDP 162 для SNMP-ловушек, точно так же нужна возможность `NET_BIND_SERVICE` или значение `net.ipv4.ip_unprivileged_port_start` не выше этого порта.

## Обновите зонд

Зонд работает на выпуске того образа, из которого он запущен. Чтобы обновить его, запустите его снова с теми же ID и ключом зонда из образа выпуска, на котором работает OneUptime, — `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. Образ `oneuptime/probe:release` — всегда самый новый выпуск, который может быть новее самостоятельно размещённого OneUptime.

Зонд сервера, который следует стабильному каналу, может вместо этого работать на `oneuptime/probe:stable` — самом новом стабильном выпуске: см. [Каналы выпусков](/docs/installation/upgrading#каналы-выпусков).

[`browser-runner`](#запуск-синтетических-мониторов) рядом с зондом берётся из того же выпуска: обновляйте `oneuptime/browser-runner` вместе с зондом и тем же способом. `update.sh` обновляет оба.

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Затем снова выполните команду из раздела [Запустите зонд](#запустите-зонд).
@tab Docker Compose

Задайте `image` зонда в `docker-compose.yml` равным `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, затем:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Запишите тот же образ в `oneuptime-probe.yaml`, чтобы он сохранился при повторном применении файла.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` находится в папке зонда — `./oneuptime-probe`, если вы не задали `ONEUPTIME_PROBE_DIR`. Он спрашивает OneUptime, на каком выпуске тот работает, запускает зонд из образа этого выпуска и записывает выпуск в `.env` зонда. Если OneUptime недоступен, скрипт ничего не меняет и сообщает об этом. Для зонда, установленного до того, как скрипт установки стал создавать `update.sh`, снова выполните `install.sh` с теми же ID и ключом.

Чтобы зонд оставался на выпуске OneUptime без того, чтобы кто-то запускал `update.sh`, задайте `ONEUPTIME_PROBE_DAILY_UPDATE=true` при запуске `install.sh`: он добавит в crontab запускающего его пользователя запуск `update.sh` раз в сутки.
:::

Страница зонда показывает версию, на которой он работает, в разделе **Статус зонда**. Зонд старше 17.1.0 не умеет создавать коды [секрета для одноразовых кодов](/docs/monitor/monitor-secrets#вход-с-одноразовым-кодом): об этом говорит его страница, а также форма монитора, который он проверяет. То же касается зонда, слишком старого, чтобы отправить тело запроса API-монитора, которое является массивом JSON, одним значением или текстом, или чтобы запросить [ответ LDAP](/docs/monitor/port-monitor#серверы-каталогов), которого требует монитор порта.

Зонд на более позднем выпуске, чем OneUptime, например запущенный из `oneuptime/probe:release` до того, как самостоятельно размещённый OneUptime был обновлён до этого выпуска, тоже сообщает об этом на своей странице и называет образ выпуска OneUptime, из которого его нужно запустить.

Когда зонд отстаёт от OneUptime на основной выпуск или больше, его владельцы получают оповещение один раз — с тем, чего ему не хватает, и ссылкой на этот раздел; зонд без владельцев оповещает Владельцев проекта. Повторно они получают оповещение, только когда он отстаёт от более позднего основного выпуска или снова отстаёт после обновления. Каждый выбирает, как узнавать об этом, в пункте **Зонд отстаёт на основной выпуск** в разделе **Настройки пользователя → Настройки уведомлений**: сначала по электронной почте. Зонд, отстающий только на дополнительные выпуски, сообщает об этом на своей странице, и никто не получает оповещения.

## Что зонд отправляет при выходе на связь

Каждый запрос зонда несёт его ID и ключ, выпуск, на котором он работает, и то, что он умеет, а раз в минуту зонд выходит на связь с адресами, по которым он себя знает, и с тем, что пошло не так с прошлого выхода на связь. Ничего другого о вашей сети не отправляется, кроме результатов его проверок и того, что говорят его предупреждения и ошибки.

Каждый запрос также называет зонд и его выпуск в заголовке `User-Agent`, например `OneUptime-Probe/19.0.0`. Межсетевой экран перед самостоятельно размещённым OneUptime может пропускать зонды по этому имени: см. [Пропустите зонды, агенты и CLI через межсетевой экран](/docs/installation/docker-compose#пропустите-зонды-агенты-и-cli-через-межсетевой-экран).

| Поле | Когда отправляется | Что OneUptime с ним делает |
| --- | --- | --- |
| `probeVersion` | С каждым запросом | Хранит версию, на которой работает зонд. Его страница и **Пользовательские зонды** показывают, когда он старше OneUptime, а его владельцы получают оповещение один раз, когда он отстаёт на основной выпуск. |
| `probeCapabilities` | С каждым запросом | Даёт зонду только ту работу, которую он умеет выполнять. Проверка, которой нужен более новый зонд, завершается ошибкой с предложением обновить его. |
| `probeInterfaceAddresses` | Раз в минуту | Хранит адреса сетевых интерфейсов зонда и те, что ему передаёт `PROBE_HOST_IP_ADDRESSES`. [События безопасности](/docs/telemetry/security-events) узнают по ним собственные опросы, обнаружение и проверки мониторов зонда в ваших сетевых потоках, а список блокировки никогда их не блокирует. Адреса loopback, link-local и multicast не учитываются. |
| `recentProblems` | При выходе на связь, когда есть что-то новое | Хранит 24 часа, только в Valkey, предупреждения и ошибки, которые зонд записал в журнал (не больше 50 последних), каждый случай, когда он не мог достучаться до OneUptime, и настройки, которые он вывел при запуске, — они отправляются один раз, а затем раз в час. Ключи и пароли скрыты, как и в его журнале. Его страница показывает их в разделах **Недавние проблемы** и **Настройки запуска** Владельцам проекта и Администраторам проекта. Не отправляется, если зонд запущен с `PROBE_SEND_RECENT_LOGS=false`. |

OneUptime также хранит адрес, с которого зонд выходит на связь, — таким, каким его видит OneUptime: адрес NAT вашей сети, если он есть. Страница зонда показывает оба в разделе **Статус зонда** как **Адрес выхода на связь** и **Адреса интерфейсов** тем, кто может читать зонд, и ни один из них для зонда, который ещё не выходил на связь.

То, что зонд говорит о своих адресах, — его слово, и любой, у кого есть его ключ, мог бы указать любой адрес. Поэтому События безопасности никогда не откладывают трафик в сторону только из-за адреса: каждый достигнутый хост и порт тоже должен быть из тех, которых зонд должен достигать, а обо всём, что сверх этого, сообщается с указанием зонда.

## Подключение через прокси

Если зонду нужно идти через прокси, чтобы достучаться до OneUptime или проверяемых сайтов, укажите ему адрес прокси:

| Переменная | Что она делает |
| --- | --- |
| `HTTPS_PROXY_URL` | Прокси для адресов HTTPS, включая сам OneUptime и большинство сайтов. |
| `HTTP_PROXY_URL` | Прокси для обычных адресов HTTP. |
| `NO_PROXY` | Хосты, к которым зонд обращается напрямую, через запятую. |

Записывайте адрес прокси как `http://proxy.example.com:8080` или как `http://username:password@proxy.example.com:8080`, если он требует имя пользователя и пароль. Большинство прокси обслуживают оба вида адресов, поэтому задайте обеим переменным один и тот же URL.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -e HTTP_PROXY_URL=http://proxy.example.com:8080 \
  -e HTTPS_PROXY_URL=http://proxy.example.com:8080 \
  -e NO_PROXY=localhost,.internal.example.com \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - HTTP_PROXY_URL=http://proxy.example.com:8080
      - HTTPS_PROXY_URL=http://proxy.example.com:8080
      - NO_PROXY=localhost,.internal.example.com
    network_mode: host
    restart: unless-stopped
```
@tab Kubernetes
```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: HTTP_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: HTTPS_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: NO_PROXY
              value: "localhost,.internal.example.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```
:::

Что идёт через прокси:

- **Собственные запросы зонда к OneUptime.**
- **HTTP-проверки мониторов**: мониторы Website, API, Внешняя страница статуса, SSL-сертификатов, синтетические и доменные. Мониторы SSL-сертификатов и синтетические используют `HTTPS_PROXY_URL`, а если задана только она, то `HTTP_PROXY_URL`. Запросы мониторов Custom Code идут напрямую, без прокси.
- **Не остальные проверки.** Ping, Port, DNS, SNMP и прочие проверки, которые не являются HTTP, подключаются напрямую.

Запись `NO_PROXY` — это имя хоста (`api.internal`), домен с точкой или `*.` в начале для всех имён под ним (`.internal.example.com`), любое из них с `:port`, адрес (`10.0.0.5`, `fd00::5`), диапазон адресов (`10.0.0.0/8`, `fd00::/8`) или `*` для всего. Диапазону соответствует монитор, URL которого содержит адрес из этого диапазона, а не имя хоста, которое в него разрешается: такие имена тоже перечислите. Каждый монитор читает этот список одинаково, а для каждой записи, которую зонд не может прочитать, он при запуске пишет в журнал предупреждение и игнорирует её. Имена в нижнем регистре `http_proxy`, `https_proxy` и `no_proxy`, а также `HTTP_PROXY` и `HTTPS_PROXY` тоже работают.

## Мониторинг адресов IPv6

Зонд может отслеживать адрес IPv6, только если в его собственной сети есть IPv6:

- **Docker с `--network host` или Compose с `network_mode: host`** (варианты выше): зонд делит сеть с хостом, поэтому у него есть IPv6 ровно тогда, когда он есть у хоста.
- **Сеть bridge в Docker** (то, что вы получаете без сети хоста): IPv6 нет, если только IPv6 не включён для этой сети (см. ниже).
- **Kubernetes**: у подов есть IPv6 только в кластере с двойным стеком или только с IPv6.

Чтобы проверить, выполните ping публичного адреса IPv6 изнутри зонда:

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe ping -6 -c 1 2001:4860:4860::8888
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- ping -6 -c 1 2001:4860:4860::8888
```
:::

`1 received` означает, что зонд может достучаться до адресов IPv6. Если у зонда нет рабочего IPv6, `ping` сразу завершается ошибкой, и ошибка объясняет почему:

| Ошибка | Что она означает |
| --- | --- |
| `Network is unreachable` | В сети зонда нет маршрута IPv6: сеть bridge в Docker без IPv6, кластер Kubernetes только с IPv4 или хост без подключения IPv6. |
| `Cannot assign requested address` | IPv6 выключен в сетевом пространстве имён зонда. Проверьте `net.ipv6.conf.all.disable_ipv6` и `net.ipv6.conf.lo.disable_ipv6`: в [контейнере, который использует сеть зонда](#проверка-изнутри-зонда), `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` выводит `1`, когда он выключен. При сети хоста это настройки хоста. |
| `Address family not supported by protocol` | Ядро загружено с `ipv6.disable=1`, поэтому у машины вообще нет IPv6. Уберите это из командной строки ядра и перезагрузитесь или запустите зонд на другой машине. |

Во всех этих случаях на адрес ничего не отправлялось, поэтому зонд не может сказать, работает ли он. Проверка всё равно завершается ошибкой, но причина сбоя монитора Ping называет зонд, а не утверждает, что адрес не ответил:

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

Сетевой путь, записанный вместе с ошибкой, сообщает `Traceroute could not run: this probe cannot send IPv6 traffic (...)`. Исправьте сеть зонда или перенесите монитор на зонд с IPv6.

### IPv6 без сети хоста

Если вы не можете использовать сеть хоста, подключите зонд к сети Docker с включённым IPv6. Самому хосту по-прежнему нужен IPv6.

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 и новее выбирает для сети подсеть IPv6 и маскирует исходящий IPv6 зонда за адресом хоста. Более старым версиям нужна явная подсеть IPv6 (например, `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`) и `"ip6tables": true` вместе с `"experimental": true` в `/etc/docker/daemon.json`. В Docker Compose уберите `network_mode: host` и задайте `enable_ipv6: true` для сети зонда.

## Поиск имён NetBIOS при сканировании обнаружения

[Сканирование обнаружения сети](/docs/monitor/network-device-monitor) с включённым **Искать имена Windows (NetBIOS)** отправляет с зонда запросы имён NetBIOS (NBSTAT) каждому хосту без системного имени SNMP. Для сканирований, которые это используют, разрешите такой трафик:

- **Какие хосты опрашиваются:** все обнаруженные хосты, у которых нет системного имени SNMP, и только по частным адресам (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) или адресам NAT операторского уровня (`100.64.0.0/10`). Публичные адреса никогда не опрашиваются. Сначала опрашиваются хосты, у которых нет и обратного DNS-имени (PTR), а затем те, у которых оно есть.
- **Исходящий:** UDP с одного эфемерного (случайного, высокого) порта источника на зонде на UDP-порт 137 этих хостов. Настройки прокси выше к нему не применяются.
- **Входящий:** ответы с UDP-порта 137 каждого хоста обратно на этот эфемерный порт. Межсетевой экран с отслеживанием состояния разрешает их автоматически. Без них хосты так и называются по своим IP-адресам.

Поиску не нужны дополнительные возможности контейнера, и он работает из сети подов Kubernetes. Он опрашивает не более 2 000 хостов за сканирование (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` поднимает это до 4 000), отправляет каждому неответившему хосту ещё один запрос, распределяет запросы примерно по 100 в секунду и останавливается на пределе времени, рассчитанном на эту работу - около 54 секунд для полного поиска по 2 000 хостам и никогда не больше двух минут. Глобальные зонды никогда не отправляют запросы NetBIOS, что бы ни говорило сканирование, поэтому запускайте сканирования, которым нужны имена NetBIOS, с пользовательского зонда. Для новых сканирований эта опция включена. Запросы NBSTAT ко многим хостам могут срабатывать на правилах обнаружения вторжений, поэтому выключайте её при сканировании сетей, где это важно, или заранее предупредите свою службу безопасности.

## Переменные окружения

Зонд читает свои настройки из окружения при запуске: измените настройку, затем перезапустите зонд. Число, которое зонд не может прочитать, или число вне диапазона, допустимого для переменной, игнорируется, и используется значение по умолчанию; пределы захвата пакетов вместо этого приводятся к своему диапазону.

### Обязательные

| Переменная | Что это |
| --- | --- |
| `PROBE_KEY` | Ключ зонда из **Показать ID и ключ**. Без него зонд останавливается при запуске. |
| `PROBE_ID` | ID зонда из **Показать ID и ключ**. Без него зонд останавливается при запуске. |
| `ONEUPTIME_URL` | Где находится OneUptime: `https://oneuptime.com` или адрес вашей собственной установки. Без него зонд останавливается при запуске. |

### Проверка мониторов

| Переменная | По умолчанию | Что она делает |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | Сколько пакетов мониторов зонд проверяет одновременно. |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | Сколько мониторов в одном пакете. |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | Повторы после первой попытки неудачной проверки монитора, если шаг не задаёт своё число повторов, то есть до 4 попыток. `0` отключает повторы. |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Срок проверки одного монитора. Проверка, которая к этому времени не закончилась, считается неудачной, а монитор проверяется снова в следующем цикле. Значение по умолчанию растёт, когда увеличен тайм-аут синтетических скриптов, чтобы скрипт никогда не обрывался. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Тайм-аут скриптов синтетических мониторов, в миллисекундах. |
| `PROBE_BROWSER_RUNNER_URL` | нет | Где отвечает `browser-runner` зонда, например `http://127.0.0.1:4100`. Без этого зонд не запускает синтетические мониторы. См. [Запуск синтетических мониторов](#запуск-синтетических-мониторов). |
| `PROBE_BROWSER_RUNNER_KEY_FILE` | нет | Файл, в который `browser-runner` записывает свой ключ. Зонд отправляет ключ с каждой проверкой. |
| `PROBE_BROWSER_RUNNER_KEY` | нет | Сам ключ, для зонда и `browser-runner`, у которых нет общей папки: задайте обоим один и тот же. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Параметр `browser-runner`: установите там `true`, чтобы Chromium в синтетических мониторах запускался в собственной песочнице. Включайте, только если его контейнер работает с профилем seccomp, который разрешает песочницу, например профилем Playwright: без него Chromium не запустится. Пока параметр выключен, `browser-runner` при запуске пишет в журнал предупреждение. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Максимальное число запусков синтетических мониторов, ожидающих слот браузера на этом зонде, прежде чем он перестанет брать новые проверки, минимум 1. По умолчанию равно четырёхкратной синтетической параллельности зонда (не менее 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Тайм-аут скриптов мониторов Custom Code, в миллисекундах. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Установите `true`, чтобы мониторы Website, API, Внешняя страница статуса и Custom Code на этом зонде могли обращаться к частным адресам. См. [Доступ к частной сети](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | Мониторы SSL-сертификат, Website и API на этом зонде спрашивают издателя сертификата, не отозвал ли он сертификат, как это делают браузеры. Установите `false`, чтобы перестать спрашивать, например на зонде без доступа к интернету. Недоступный для зонда издатель никогда не считается отзывом: зонд ждёт несколько секунд ответа от каждого респондера, до которого не может достучаться, примерно раз в 5 минут. См. [Мониторинг SSL-сертификатов](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Память в мегабайтах, в которой этот зонд хранит списки отозванных сертификатов (CRL), минимум 1. Каждый CRL хранится до следующего обновления у издателя, но не дольше часа, а затем скачивается заново, только если он изменился. Если CRL, которые используют ваши мониторы, не помещаются, зонд скачивает некоторые из них раньше срока и записывает в журнал предупреждение не чаще раза в час. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Сколько сетевых устройств зонд опрашивает одновременно. Увеличьте для зонда, который опрашивает много устройств. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Максимальное число трассировок маршрута, которые зонд запускает одновременно после неудачных проверок сетевых мониторов, от 1 до 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Установите `false`, чтобы сообщать о каждой неудачной проверке публичного адреса, пока зонд лишён доступа в интернет, который у него был, вместо того чтобы придерживать её результат до возвращения зонда. См. [Когда зонд теряет доступ в интернет](#когда-зонд-теряет-доступ-в-интернет). |
| `PROBE_INTERNET_ACCESS_CHECK_ENABLED` | `true` | Установите `false` в сети без доступа в интернет: тогда зонд не спрашивает ни у одного сайта в интернете, есть ли у него связь, и сообщает о каждой неудачной проверке как есть. См. [Когда зонд теряет доступ в интернет](#когда-зонд-теряет-доступ-в-интернет). |

Пределы, в которых работает синтетический монитор (сколько одновременно, их память и их диск), описаны на странице [Синтетический мониторинг](/docs/monitor/synthetic-monitor).

### Связь с OneUptime

| Переменная | По умолчанию | Что она делает |
| --- | --- | --- |
| `HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY` | нет | Настройки прокси: см. [Подключение через прокси](#подключение-через-прокси). |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | Срок для каждого запроса, который зонд отправляет в OneUptime. |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | Записывать предупреждение для запросов к OneUptime медленнее этого значения. |
| `PROBE_HOST_IP_ADDRESSES` | нет | IP-адреса хоста через запятую для зонда без сети хоста: перечисляются рядом с собственными адресами зонда при каждом выходе на связь. См. [Запустите зонд](#запустите-зонд). |
| `PROBE_INGEST_BATCH_SIZE` | `50` | Максимальное число результатов проверок, объединяемых зондом в один пакетный запрос к OneUptime, от 1 до 200. |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | Максимальное ожидание в миллисекундах перед отправкой неполного пакета результатов, от 0 до 10000. |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Максимальное число неотправленных результатов в памяти зонда при занятости или недоступности OneUptime, от 1 до 50000. Вместе они занимают не более 256 МБ. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Максимальное число результатов опроса сетевых устройств, объединяемых зондом в один пакетный запрос к OneUptime, от 1 до 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Максимальное ожидание в миллисекундах перед отправкой неполного пакета результатов опроса сетевых устройств, от 0 до 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Максимальное число неотправленных результатов опроса сетевых устройств в памяти зонда при занятости OneUptime, от 1 до 20000. Вместе они занимают не более 256 МБ. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Установите `false`, чтобы не отправлять при выходе на связь ни предупреждения и ошибки, которые зонд пишет в журнал, ни случаи, когда он не мог достучаться до OneUptime, ни его настройки запуска: они остаются только в его собственном журнале. См. [Что зонд отправляет при выходе на связь](#что-зонд-отправляет-при-выходе-на-связь). |

Для зондов, которые запускает самостоятельно размещённый OneUptime, `PROBE_SEND_RECENT_LOGS` с Docker Compose задаётся как `GLOBAL_PROBE_1_SEND_RECENT_LOGS` в `config.env` (`GLOBAL_PROBE_2_SEND_RECENT_LOGS` для зонда с именем из `GLOBAL_PROBE_2_NAME`), а в Helm-чарте как `probes.<name>.sendRecentLogs` в значениях.

### Обнаружение сети

| Переменная | По умолчанию | Что она делает |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (90 минут) | Срок одного прохода обнаружения сети, после которого он бросается и сканирование помечается неудачным. |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | Как часто идущий проход обнаружения выгружает найденные к этому моменту хосты, чтобы длинное сканирование показывало прогресс, а его устройства можно было импортировать до завершения. Минимум `5000`. |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | Фиксированное число адресов, которые проход обнаружения проверяет одновременно. Оставьте пустым (или `0`), чтобы оно рассчитывалось по цели сканирования; это то, что нужно, если только контейнер зонда не слишком мал или не слишком велик. |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | Предел времени, в миллисекундах, на поиск обратных DNS-имён (PTR) для хостов, найденных проходом. См. ниже. |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | Сколько хостов может опросить поиск NetBIOS одного сканирования. См. ниже. |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | Максимум независимых сканирований обнаружения, одновременно идущих на этом зонде, от 1 до 16. См. ниже. |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS`: оставьте пустым (или `0`), чтобы предел рассчитывался по числу хостов: 60 секунд примерно до 860 хостов, с ростом максимум до 10 минут. Можно задать от 1000 до 1200000. Хосты, до которых поиски не дошли вовремя, не получают обратного DNS-имени (они показываются по IP-адресу, если их не называет SNMP или NetBIOS), а сообщение о статусе сканирования говорит, сколько пропущено. Поиск, завершившийся тайм-аутом или ошибкой, повторяется один раз, пока позволяет предел, с опросом каждого DNS-сервера зонда по очереди. Увеличьте его для большой сети за медленным DNS-сервером.

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`: для сканирований с включёнными именами NetBIOS поиск опрашивает каждый хост без системного имени SNMP, сначала хосты без обратного DNS-имени. Оставьте пустым (или `0`), чтобы сохранить встроенный предел в 2 000; можно задать от 1 до 4000. Хосты сверх предела не опрашиваются, и сообщение о статусе сканирования говорит, сколько их. Увеличение также удлиняет поиск (его предел времени рассчитывается от этого числа: около 104 секунд на 4 000 хостов) и выпускает в сеть больше датаграмм NBSTAT, за которыми следят правила обнаружения вторжений.

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS`: зонд каждую минуту ищет ещё одно ожидающее сканирование, пока есть свободная ёмкость, чтобы длинное сканирование не блокировало все остальные. Когда все места заняты, дополнительные сканирования ждут, пока место освободится. У каждого сканирования свой параллелизм по хостам, поэтому расход ресурсов растёт с обеими настройками; для маленьких контейнеров уменьшите любой из пределов. Установите 1, чтобы выполнять сканирования по очереди.

Обновите сервер OneUptime, прежде чем обновлять пользовательские зонды для параллельного обнаружения. Сервер должен уметь исключать сканирования, которые зонд ещё выполняет, чтобы правка идущего сканирования безопасно ставила его новую конфигурацию в очередь. Подключая обновлённый зонд к более старому серверу, задайте `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1` до обновления сервера.

### Захват пакетов

| Переменная | По умолчанию | Что она делает |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | выключено | Установите `true`, чтобы пользователи с соответствующим правом могли запускать захват пакетов на этом зонде из панели. Для захвата также нужны сеть хоста и возможность `NET_RAW`. См. [Захват пакетов](/docs/probe/packet-capture). |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | Самый долгий захват пакетов, который выполняет этот зонд, от 5 до 1800. |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | Самый большой файл захвата, который создаёт этот зонд, от 1 до 25. |

### Что слушает зонд

Зонд открывает только исходящие соединения, если только вы не включите слушатель или не оставите тот, что включён по умолчанию:

| Слушатель | Настройка | По умолчанию | Подробнее |
| --- | --- | --- | --- |
| Входящие запросы и heartbeat | `PROBE_INGRESS_PORT` | Выключен | [Ingress для входящих запросов](/docs/probe/incoming-request-ingress) |
| Трапы SNMP | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Включён, UDP 162 | [Мониторинг сетевых устройств](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | Включён, UDP и TCP 5140 | [Сетевые события](/docs/monitor/network-events) |
| NetFlow, IPFIX и sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | Включён, UDP 2055, 4739 и 6343 | [Сетевой трафик](/docs/monitor/network-traffic) |
| Проверки работоспособности | `PORT` | Включён, TCP 3874 | `/status/live` и `/status/ready` |

Внутри контейнера порт доступен с других машин только при сети хоста или если вы его опубликуете.

Приёмник syslog пересылает не более `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` сообщений в минуту, по умолчанию `600`. Сверх этого он всё равно пересылает сообщения устройства, которое отправило меньше десятой этой части, — ещё столько же, и сообщения, которые читает как сетевые события, — ещё столько же. Остальные он отбрасывает и пишет в журнал, сколько отбросил и какой адрес отправил больше всех.

Пока OneUptime недоступен, в том числе когда зонд запускается раньше OneUptime, зонд хранит приходящие SNMP-трапы, сообщения syslog и записи потоков и отправляет их, как только OneUptime ответит, начиная с самых старых. Он хранит до 2 000 трапов, 5 000 сообщений и 15 000 записей потоков, меньше, если они большие; сверх этого отбрасывает самые старые и пишет в журнал, сколько отбросил. Они находятся только в памяти зонда, поэтому при его перезапуске теряются.

Зонд хранит и то, что за это время находят его проверки, и отправляет это со временем каждой проверки. Результат ждёт, пока не подойдёт время следующей проверки его монитора, но не дольше суток, и опускается, если за ним следует более новый. Ждут не более `PROBE_INGEST_MAX_QUEUE_SIZE` результатов, тоже только в памяти зонда.

`PROBE_NAME` и `PROBE_DESCRIPTION` читают только зонды, которые сами регистрируются с `REGISTER_PROBE_KEY`, например зонды, которые самостоятельно размещённая установка запускает для всех проектов. Такой зонд заново задаёт своё имя и описание при каждом запуске, поэтому они меняются в этих переменных, а не в Admin Dashboard. Пользовательский зонд берёт своё имя и описание из панели.

## Устранение неполадок

### Диагностика отключённого зонда

Зонд помечается как `Disconnected`, когда его запросы к OneUptime перестают выполняться успешно. Журнал зонда сообщает, где застрял каждый неудавшийся запрос, так что гадать приходится редко.

Когда зонд снова достучится до OneUptime, то же самое можно прочитать на его странице, без оболочки на его хосте. **Недавние проблемы** говорит, с какого и до какого времени он не мог достучаться до OneUptime, сколько запросов не удалось, где они застряли и чем закончилась его самопроверка связи, и перечисляет предупреждения и ошибки, которые он записал в журнал. **Настройки запуска** показывает блок окружения, который он вывел при запуске. Оба раздела показываются Владельцам проекта и Администраторам проекта в течение 24 часов; у глобального зонда они находятся в разделе **Состояние OneUptime > Глобальные зонды** в Admin Dashboard. Пока зонд не может достучаться до OneUptime, он ничего не может отправить, поэтому читайте его журнал.

:::steps
#### Прочитайте блок окружения, который выводится при запуске

При запуске каждый зонд выводит свои настройки в строке, которая начинается с `Settings of this probe`: URL OneUptime, который он использует, срок ожидания запроса, настройки прокси, унаследованные DNS-резолверы, свою версию и операционную систему, на которой он работает. Его страница показывает их в разделе **Настройки запуска**. Прикладывайте их к каждому сообщению о проблеме.

#### Найдите отчёт о сбое

Каждый неудавшийся запрос к OneUptime записывает строку с `stalledAt` и пояснением, что это значит. `stalledAt` — это фаза, которую запрос так и не прошёл:

| `stalledAt` | Что это означает |
| --- | --- |
| `SocketAssignment` | С машины ничего не ушло. Пул сокетов был переполнен, или настроенный прокси так и не установил свой туннель CONNECT. |
| `TcpConnect` | Машина отправила SYN и ничего не получила в ответ: межсетевой экран или устройство безопасности отбрасывает пакеты, или хост недоступен. |
| `TlsHandshake` | TCP подключился, TLS так и не завершился. Обычно это промежуточное устройство, проверяющее TLS. |
| `RequestSend` | Подключено, но запрос так и не был записан полностью: другая сторона перестала читать. |
| `WaitingForServerResponse` | Запрос доставлен, а сервер ничего не прислал в ответ. **Сеть зонда в порядке**: проверьте сервер OneUptime, его балансировщик нагрузки и обратный прокси. |
| `ResponseBody` | Сервер начал отвечать и застрял на полпути. |
| `Unknown` | Зонд не смог определить, где остановился запрос. Дальше читайте самопроверку подключения ниже. |

#### Прочитайте самопроверку подключения

После трёх неудач подряд зонд проверяет тот же сервер слой за слоем (DNS, затем TCP, затем TLS, затем настоящий обмен HTTP) и записывает каждый этап с его временем. Первый этап, который не прошёл, и есть ваш ответ. Если настроен прокси, зонд проверяет участок до прокси, потому что это единственный участок, который он действительно проходит. Проверка выполняется не чаще раза в пять минут.

#### Замечайте медленные запросы до того, как они станут сбоями

Запросы, которые выполняются успешно, но дольше `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS`, записываются с их длительностью. Зонд, который начинает записывать запросы по 20 секунд, движется к превышению 45-секундного срока.
:::

На стороне сервера OneUptime запрос зонда, на который отвечают медленно, или от которого зонд отказался до отправки ответа, тоже записывается в журнал, с id зонда. Эти два журнала вместе показывают, на какой стороне соединения проблема.

### Зонд отстаёт

Зонд **Отстаёт**, когда его мониторы ждут больше минуты после своего времени проверки и поэтому проверяются реже, чем задано. Его **Статус** в таблице **Пользовательские зонды** тогда показывает, насколько он отстаёт, например на 15 минут: столько его монитор, ждущий дольше всех, прождал после своего времени проверки. Его страница в разделе **Проверки мониторов** говорит то же самое и с какого времени. О зондах, которые самостоятельно размещённый OneUptime запускает сам, тоже сообщает Состояние OneUptime в панели администратора, с указанием, насколько и с какого времени. То же касается сетевых устройств, которые он опрашивает: когда они ждут больше минуты после своего времени опроса, его **Статус** тоже показывает **Отстаёт**, а его страница показывает **Опросы сетевых устройств** с указанием, насколько и с какого времени. Устройство, ждущее своей очереди, тогда сохраняет состояние своих мониторов, а не становится недоступным, и владельцы зонда получают одно уведомление: см. [Мониторинг сетевых устройств](/docs/monitor/network-device-monitor#по-одному-устройству). Главные администраторы получают уведомление, когда глобальный зонд начинает отставать, а [мониторинг состояния зондов](/docs/monitor/probe-status-monitor) может создать оповещение, когда отстаёт один из ваших.

Зонд может отставать и потому, что OneUptime не передаёт ему его работу: App-реплики OneUptime отвечают «занято» на большинство запросов зондов на работу, и все зонды начинают отставать одновременно. Тогда его страница говорит об этом и с какого времени вместо того, что изменить в зонде. Менять в зонде ничего не нужно: он наверстает отставание, как только OneUptime снова начнёт раздавать работу. В самостоятельно размещённом OneUptime Состояние OneUptime в панели администратора называет эти App-реплики и говорит, что делать, начиная с их перезапуска. Главные администраторы получают уведомления через [Уведомления о сбоях](/docs/emails/email-providers#узнавать-когда-почта-или-зонды-перестают-работать), а каждая из этих реплик пишет в свой журнал строку `Probe alarm:`.

Зонд проверяет до `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` мониторов одновременно, 500 с настройками по умолчанию, и просит ещё, как только у него есть место. Он запрашивает свои мониторы в один и тот же момент каждой минуты, а когда обработка того, что подошло к проверке, заходит в следующую минуту, с этого момента он запрашивает их раньше в минуте, чтобы его мониторы по-прежнему проверялись каждую минуту. Он отстаёт, когда к проверке подошло больше мониторов, чем он может проверить, например когда многие их проверки идут до тайм-аута. Чтобы он наверстал:

- Обновите зонд. Старый зонд просит свои мониторы только раз в минуту, поэтому проверяет не больше `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` мониторов в минуту.
- Дайте ему проверять больше мониторов одновременно: увеличьте `PROBE_MONITORING_WORKERS`, затем перезапустите зонд. Для зондов, которые запускает самостоятельно размещённый OneUptime, это `GLOBAL_PROBE_1_MONITORING_WORKERS` в `config.env` с Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` для зонда с именем из `GLOBAL_PROBE_2_NAME`) или `monitoringWorkers` зонда в значениях Helm-чарта.
- Дайте ему больше CPU и памяти или запустите ещё одну копию с тем же `PROBE_ID` и тем же `PROBE_KEY`: копии делят его мониторы между собой.

Зонд опрашивает до `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` сетевых устройств одновременно, 25 с настройками по умолчанию, и просит ещё, как только у него есть место. Он отстаёт с ними, когда к опросу подошло больше устройств, чем он может опросить, например когда многие из них не отвечают и их опросы идут до тайм-аута. Чтобы он наверстал:

- Обновите зонд. Более старый зонд просит свои устройства только раз в минуту и поэтому опрашивает не больше `NETWORK_DEVICE_POLL_FETCH_LIMIT` устройств в минуту, по умолчанию 250.
- Дайте ему опрашивать больше устройств одновременно: увеличьте `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, затем перезапустите зонд. Для зондов, которые запускает самостоятельно размещённый OneUptime, это `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` в `config.env` с Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` для зонда с именем из `GLOBAL_PROBE_2_NAME`) или `networkDevicePollConcurrency` зонда в значениях Helm-чарта.
- Дайте ему больше CPU и памяти или запустите ещё одну копию с тем же `PROBE_ID` и тем же `PROBE_KEY`: копии делят его устройства между собой.
- Перенесите часть его устройств на другой зонд.

Пока он отстаёт с устройствами, его страница показывает, сколько устройств он опрашивает в минуту, сколько ему нужно опрашивать, чтобы опрашивать каждое так часто, как задано, и какое значение `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` задать и на скольких копиях, чтобы успевать. То же сказано в уведомлении, которое получают его владельцы. Для зондов, которые самостоятельно размещённый OneUptime запускает сам, Состояние OneUptime в панели администратора показывает, что задать.

### Когда зонд теряет доступ в интернет

Зонд, у которого есть доступ в интернет, проверяет, что он сохраняется, при запуске и каждые десять минут: он обращается к google.com, facebook.com, microsoft.com, youtube.com и apple.com по HTTPS, с учётом своих настроек прокси. Если раньше он достигал одного из них, а теперь не достигает ни одного, он потерял выход наружу (изменился брандмауэр или прокси, на его хосте отказал DNS-резолвер, сбой NAT-шлюза), и вместе с ним не проходит каждая проверка публичного адреса. Тогда зонд:

- пишет об этом одну строку в журнал и при выходе на связь сообщает, когда и почему это случилось: «Состояние OneUptime» в Admin Dashboard называет его, а страница пользовательского зонда сообщает об этом в разделе **Доступ в интернет**;
- придерживает результаты своих неудачных проверок публичных адресов, пока снова не достигнет этих сайтов, как это делают зонды OneUptime Cloud, поэтому их мониторы сохраняют свой статус, а не падают все разом. Неудачная проверка снова обращается к сайтам, поэтому придерживание начинается с первой же из них. О проверках частных адресов (адреса RFC 1918, CGNAT и уникальные локальные адреса IPv6, имена из одной метки, имена, заканчивающиеся на `.local` или `.internal`, и имена, которые разрешаются в такие адреса) по-прежнему сообщается, как и о каждом запуске «Протестировать монитор». Неудачные проверки синтетического монитора и монитора собственного кода тоже придерживаются, если все адреса, записанные в скрипте, публичные.

Задайте `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`, чтобы сообщать о каждой неудачной проверке как есть. Зонд, который с момента запуска не достиг ни одного из этих сайтов, например в изолированной сети, никогда не придерживает результат: он сообщает о каждой проверке, как всегда.

В сети, отделённой от интернета, задайте `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`, чтобы ваш брандмауэр не видел попыток обратиться к этим сайтам. Тогда зонд не обращается ни к одному из них: ни при запуске, ни каждые десять минут, ни после неудачной проверки. Не обращается он и к почтовым серверам Google, Microsoft и Apple, как это делает зонд, который не может отправлять ping-запросы, когда почтовый сервер в интернете не отвечает на порту 25. Он сообщает о каждой неудачной проверке как есть, а на странице пользовательского зонда в разделе **Доступ в интернет** написано **Проверка выключена**.

Для зондов, которые запускает самостоятельно размещённый OneUptime, с Docker Compose задайте `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` в `config.env` (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` для зонда с именем из `GLOBAL_PROBE_2_NAME`) и выполните `npm start` либо задайте `probes.<name>.holdResultsWhenOffline: false` в значениях Helm-чарта и выполните `helm upgrade`. `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` и `probes.<name>.internetAccessCheckEnabled: false` выключают эту проверку таким же образом.

Когда одни и те же мониторы проверяют несколько зондов, OneUptime также называет зонд, у которого не проходит то, что проходит у других: больше 80 % его проверок не меньше чем 10 мониторов, которые другой зонд за последние 10 минут видел работающими. Об этом сообщают «Состояние OneUptime» и страница пользовательского зонда в разделе **Другие зонды**.

### Проверка изнутри зонда

Зонд может достигать других адресов и находить другие имена, чем ваш компьютер. Эти команды, запущенные в контейнере зонда, показывают, что видит зонд:

| Команда | Что она показывает |
| --- | --- |
| `ping -c 3 <address>` | Отвечает ли адрес на ping. |
| `traceroute <address>` | Маршрут до адреса. |
| `oneuptime lookup <name>` | Адреса имени в том виде, в каком их находят проверки зонда. |
| `oneuptime lookup <address>` | Имя адреса по данным каждого DNS-сервера зонда. По нему сканирования сети называют хосты. |
| `oneuptime in-container fetch <URL>` | HTTP-статус, с которым отвечает URL, или почему он не отвечает. |
| `oneuptime in-container date` | Часы зонда. |

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe oneuptime lookup fileserver.example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- oneuptime lookup fileserver.example.com
```
:::

В зондах до 19.1 есть `nslookup` вместо `oneuptime lookup`.

В образе зонда нет ни оболочки, ни других инструментов. Чтобы использовать свои, запустите контейнер, который использует сеть зонда:

:::tabs
@tab Docker
```bash
docker run --rm -it --network container:oneuptime-probe alpine sh
```
@tab Kubernetes
```bash
kubectl debug -it <probe-pod> --image=alpine -- sh
```
:::

### Другие проблемы

:::details Зонд останавливается сразу после запуска
Его журнал называет, чего не хватает: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set` или `PROBE_ID is not set`. Если заданы все три, но ID и ключ не соответствуют ни одному зонду, OneUptime их отклоняет, и зонд сразу останавливается с ответом OneUptime в журнале: `No probe has this ID and key`. Скопируйте ID и ключ заново через **Показать ID и ключ**.

Если ID принадлежит зонду, а ключ — нет, об этом сообщает и страница зонда, под статусом его подключения: когда зонду в последний раз отказали и с какого адреса, — в течение 24 часов.
:::

:::details Зонд запустился, когда OneUptime был недоступен
Он продолжает попытки и подключается, как только OneUptime ответит: через 30 секунд после первой неудачи, затем примерно раз в минуту. Каждая неудача записывается в журнал строкой, начинающейся с `Failed to register probe`, с тем, что пошло не так и когда зонд попробует снова. Пока он не подключится, `/status/ready` отвечает, что он ещё не зарегистрирован.
:::

:::details Зонд показан как «Отключено» после перезапуска его хоста
Он был запущен без политики перезапуска, поэтому остался остановленным. Запустите его командой `docker start oneuptime-probe`, затем задайте ему политику командой `docker update --restart unless-stopped oneuptime-probe`, чтобы после следующего перезапуска он запустился сам.
:::

:::details Зонд работал, пока кто-то не сбросил его ключ
**Сбросить ключ зонда** на странице зонда создаёт новый ключ, и старый сразу перестаёт работать. Скопируйте новый ключ через **Показать ID и ключ**, задайте его в `PROBE_KEY` и перезапустите зонд.

До тех пор страница зонда сообщает об этом под статусом его подключения: когда зонду в последний раз отказали, с какого адреса и что ключ, который он отправляет, — тот, что был у него до сброса.
:::

:::details Глобальный зонд самостоятельно размещённого сервера показан дважды, а старый остаётся в состоянии «Отключено»
Глобальный зонд узнают только по его ключу. Запущенный с новым ключом, он регистрируется как новый глобальный зонд с тем же именем, а все мониторы остаются на старом, который остаётся в состоянии **Отключено**. Так бывает, когда ключ генерируется заново, например Helm-чартом под Argo CD или `helm template` без `gitops: argocd`. Тогда журнал сервера называет новый зонд и говорит, что делать. OneUptime никогда не переносит мониторы сам: любой, у кого есть `REGISTER_PROBE_KEY`, может зарегистрировать зонд с любым именем, поэтому имя ничего не доказывает. Глобальный зонд, который находится в состоянии **Отключено** больше суток, больше не добавляется в новые мониторы.

Чтобы мониторы снова проверялись, сделайте одно из следующего в Admin Dashboard, в разделе **Настройки > Глобальные зонды**:

- Верните зонду его старый ключ. Выберите **Показать ID и ключ** в старой строке, задайте этот ключ как `PROBE_KEY` зонда (`key` зонда в значениях Helm-чарта или `GLOBAL_PROBE_1_KEY` в `config.env`), перезапустите зонд, затем удалите новую строку.
- Или выберите **Переместить мониторы** в старой строке и укажите новый зонд. Все мониторы старого зонда во всех проектах переходят на него за один шаг. Монитор, который уже работает на обоих, сохраняет оба. Затем удалите старую строку.

Закрепите ключ, чтобы он больше не менялся: в Helm-чарте задайте `key` или `existingSecret` зонда либо `gitops: argocd` (см. раздел чарта [Argo CD и `helm template`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
:::

:::details Монитор сообщает, что не может достучаться до частного адреса
Зонды отклоняют частные адреса, пока вы их не разрешите. Задайте на зонде `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` и перезапустите его: см. [Доступ к частной сети](/docs/self-hosted/private-network-access).
:::

Если проблема не решается, создайте issue на [GitHub](https://github.com/oneuptime/oneuptime) или [обратитесь в поддержку](https://oneuptime.com/support).

## Дальнейшие шаги

:::cards
- [Создание монитора](/docs/monitor/create-monitor): Выберите, что проверять и какими зондами.
- [Ingress для входящих запросов](/docs/probe/incoming-request-ingress): Пусть сервисы без доступа в интернет отправляют heartbeat через зонд.
- [Захват пакетов](/docs/probe/packet-capture): Захватывайте трафик, который видит зонд, прямо из панели.
- [Доступ к частной сети](/docs/self-hosted/private-network-access): Разрешите зонду проверять частные адреса.
:::
